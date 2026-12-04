"""Strictly causal Machine Learning pipeline for QUANT//OS.

Implements:
- Leakage-free causal feature engineering from OHLCV candles (returns, volatility, RSI, EMA spread, volume z-score)
- Chronological train / validation / test split with embargo gap (never random shuffle on time series)
- Classical & tree-based baselines: Logistic Regression, Random Forest, Gradient Boosting, optional XGBoost
- Unsupervised Isolation Forest regime anomaly detector
- Population Stability Index (PSI) feature drift detector
- Local JSON model registry for reproducible versioned tracking

Disclaimer: ML probability outputs are strictly advisory research features and never guarantee future returns.
"""

from __future__ import annotations

from dataclasses import asdict, dataclass
from datetime import datetime, timezone
import json
import math
from pathlib import Path
from typing import Any

from quant_os.core.indicators import ema, rsi
from quant_os.core.models import Candle


@dataclass
class MlEvaluationReport:
    model_id: str
    symbol: str
    timeframe: str
    model_family: str
    samples_train: int
    samples_val: int
    samples_test: int
    embargo_bars: int
    test_accuracy: float
    test_roc_auc: float | None
    anomaly_rate_test: float
    max_feature_psi: float
    drift_status: str
    trained_at_utc: str
    disclaimer: str


def build_causal_features(candles: list[Candle], horizon: int = 3) -> tuple[list[list[float]], list[int], list[str]]:
    """Construct strictly causal feature matrix X and forward-return binary labels y.

    Features at index i depend ONLY on bars <= i.
    Label y[i] = 1 if close[i + horizon] > close[i] else 0.
    Last `horizon` rows are omitted from supervised training because their future label is unknown.
    """
    if len(candles) < 60:
        raise ValueError(f"At least 60 candles required for ML feature pipeline (got {len(candles)}).")

    closes = [c.close for c in candles]
    vols = [c.volume for c in candles]
    e12 = ema(closes, 12)
    e26 = ema(closes, 26)
    r14 = rsi(closes, 14)

    feature_names = [
        "ret_1",
        "ret_3",
        "ret_6",
        "ema_spread_pct",
        "rsi_14_norm",
        "hl_range_pct",
        "realized_vol_10",
        "vol_ratio_10",
    ]
    x_rows: list[list[float]] = []
    y_rows: list[int] = []

    for i in range(30, len(candles) - horizon):
        c = closes[i]
        if c <= 0 or e12[i] is None or e26[i] is None or r14[i] is None:
            continue
        ret1 = (closes[i] - closes[i - 1]) / max(closes[i - 1], 1e-9)
        ret3 = (closes[i] - closes[i - 3]) / max(closes[i - 3], 1e-9)
        ret6 = (closes[i] - closes[i - 6]) / max(closes[i - 6], 1e-9)
        ema_spread = (e12[i] - e26[i]) / c  # type: ignore[operator]
        rsi_norm = (r14[i] - 50.0) / 50.0  # type: ignore[operator]
        hl_range = (candles[i].high - candles[i].low) / c

        window_rets = [
            math.log(closes[j] / max(closes[j - 1], 1e-9))
            for j in range(i - 9, i + 1)
            if closes[j] > 0 and closes[j - 1] > 0
        ]
        mean_r = sum(window_rets) / max(1, len(window_rets))
        vol10 = math.sqrt(sum((r - mean_r) ** 2 for r in window_rets) / max(1, len(window_rets)))
        avg_v = sum(vols[i - 9 : i + 1]) / 10.0
        vol_ratio = vols[i] / max(avg_v, 1e-9)

        x_rows.append([ret1, ret3, ret6, ema_spread, rsi_norm, hl_range, vol10, vol_ratio])
        y_rows.append(1 if closes[i + horizon] > c else 0)

    return x_rows, y_rows, feature_names


def compute_psi(expected: list[float], actual: list[float], bins: int = 5) -> float:
    """Population Stability Index (PSI) between training and test feature distributions."""
    if len(expected) < bins or len(actual) < bins:
        return 0.0
    lo = min(min(expected), min(actual))
    hi = max(max(expected), max(actual))
    if hi - lo <= 1e-12:
        return 0.0
    step = (hi - lo) / bins
    psi = 0.0
    for b in range(bins):
        left = lo + b * step
        right = hi + 1e-9 if b == bins - 1 else lo + (b + 1) * step
        e_pct = max(1e-4, sum(1 for v in expected if left <= v < right) / len(expected))
        a_pct = max(1e-4, sum(1 for v in actual if left <= v < right) / len(actual))
        psi += (a_pct - e_pct) * math.log(a_pct / e_pct)
    return float(psi)


def train_and_evaluate_pipeline(
    symbol: str,
    timeframe: str,
    candles: list[Candle],
    model_family: str = "gradient_boosting",
    embargo_bars: int = 3,
    registry_path: Path | None = None,
) -> MlEvaluationReport:
    """Run chronological train/val/test split + IsolationForest anomaly & PSI drift evaluation."""
    try:
        from sklearn.ensemble import GradientBoostingClassifier, IsolationForest, RandomForestClassifier
        from sklearn.linear_model import LogisticRegression
        from sklearn.metrics import accuracy_score, roc_auc_score
        from sklearn.pipeline import Pipeline
        from sklearn.preprocessing import StandardScaler
    except ImportError as exc:
        raise RuntimeError(
            "ML dependencies not installed. Run `pip install -e \".[ml]\"` to install scikit-learn."
        ) from exc

    x_all, y_all, _ = build_causal_features(candles, horizon=embargo_bars)
    n = len(x_all)
    if n < 45:
        raise ValueError(f"Insufficient feature samples ({n}) for chronological split.")

    # Strict chronological split with embargo gap between train, val, and test
    train_end = int(n * 0.60)
    val_start = min(n - 10, train_end + embargo_bars)
    val_end = int(n * 0.80)
    test_start = min(n - 5, val_end + embargo_bars)

    x_train, y_train = x_all[:train_end], y_all[:train_end]
    x_val, _y_val = x_all[val_start:val_end], y_all[val_start:val_end]
    x_test, y_test = x_all[test_start:], y_all[test_start:]

    if len(set(y_train)) < 2:
        raise ValueError("Training slice contains only a single class; try a wider candle history.")

    if model_family == "xgboost":
        try:
            from xgboost import XGBClassifier

            clf: Any = XGBClassifier(
                n_estimators=80, max_depth=3, learning_rate=0.05, eval_metric="logloss", random_state=42
            )
        except ImportError:
            model_family = "gradient_boosting"
            clf = GradientBoostingClassifier(n_estimators=80, max_depth=3, random_state=42)
    elif model_family == "random_forest":
        clf = RandomForestClassifier(n_estimators=100, max_depth=5, random_state=42)
    elif model_family == "logistic_regression":
        clf = Pipeline([("scaler", StandardScaler()), ("lr", LogisticRegression(max_iter=300))])
    else:
        clf = GradientBoostingClassifier(n_estimators=80, max_depth=3, random_state=42)

    clf.fit(x_train, y_train)
    preds = clf.predict(x_test)
    acc = float(accuracy_score(y_test, preds))
    roc: float | None = None
    if len(set(y_test)) == 2 and hasattr(clf, "predict_proba"):
        probs = clf.predict_proba(x_test)[:, 1]
        roc = float(roc_auc_score(y_test, probs))

    # Unsupervised regime anomaly detector trained ONLY on training slice
    iso = IsolationForest(contamination=0.08, random_state=42)
    iso.fit(x_train)
    anom_preds = iso.predict(x_test)
    anom_rate = float(sum(1 for a in anom_preds if a == -1) / max(1, len(anom_preds)))

    # PSI feature drift check between train and unseen test
    num_features = len(x_train[0])
    psi_scores = [
        compute_psi([row[col] for row in x_train], [row[col] for row in x_test]) for col in range(num_features)
    ]
    max_psi = max(psi_scores) if psi_scores else 0.0
    drift_status = "DRIFT_ALERT" if max_psi >= 0.25 else "MODERATE_SHIFT" if max_psi >= 0.10 else "STABLE"

    now_iso = datetime.now(timezone.utc).isoformat()
    report = MlEvaluationReport(
        model_id=f"ML-{symbol.replace('/', '')}-{model_family[:4].upper()}-{int(datetime.now(timezone.utc).timestamp())}",
        symbol=symbol.upper(),
        timeframe=timeframe,
        model_family=model_family,
        samples_train=len(x_train),
        samples_val=len(x_val),
        samples_test=len(x_test),
        embargo_bars=embargo_bars,
        test_accuracy=round(acc, 4),
        test_roc_auc=round(roc, 4) if roc is not None else None,
        anomaly_rate_test=round(anom_rate, 4),
        max_feature_psi=round(max_psi, 4),
        drift_status=drift_status,
        trained_at_utc=now_iso,
        disclaimer="Research-only chronological out-of-sample evaluation. Not a guarantee of live profitability.",
    )

    if registry_path is not None:
        registry_path.parent.mkdir(parents=True, exist_ok=True)
        existing: list[dict[str, Any]] = []
        if registry_path.exists():
            try:
                existing = json.loads(registry_path.read_text(encoding="utf-8"))
            except Exception:
                existing = []
        existing.insert(0, asdict(report))
        registry_path.write_text(json.dumps(existing[:50], indent=2), encoding="utf-8")

    return report
