//! One shared per-bar evaluator: the port of `evaluateStrategyAtBar`.
//!
//! The reference keeps every strategy in a single `switch`. Keeping the same
//! shape here is deliberate: the branches share a warm-up guard, a
//! current/previous candle context, and several null-coalescing rules, and a
//! reader can diff this file against `lib/quant/strategies.ts` line by line.
//! Each branch delegates to its family module.

use ap_core::types::Candle;
use ap_indicators::CandleView;
use ap_indicators::trend::TrendDirection;

use crate::breakout;
use crate::ensemble;
use crate::id::StrategyId;
use crate::mean_reversion;
use crate::momentum;
use crate::signal::StrategySignal;
use crate::snapshot::IndicatorSnapshot;
use crate::trend;
use crate::volume;

/// Evaluates one strategy at bar `index`.
///
/// Strictly causal: only candles `[0..=index]` and the matching snapshot
/// prefix are read. Returns [`StrategySignal::Hold`] for `index < 2` or
/// `index >= candles.len()`, matching the reference's early return.
///
/// # Panics
///
/// Panics only if `snapshot` was not built from the same candle series and is
/// therefore shorter than `candles`; every public code path in this crate
/// builds them together.
#[must_use]
pub fn evaluate_strategy_at_bar(
    id: StrategyId,
    candles: &[Candle],
    snapshot: &IndicatorSnapshot,
    index: usize,
) -> StrategySignal {
    if index < 2 || index >= candles.len() {
        return StrategySignal::Hold;
    }

    let context = BarContext::new(candles, snapshot, index);
    match id {
        StrategyId::EmaCrossover => trend::ema_crossover(&context),
        StrategyId::RsiMeanReversion => momentum::rsi_mean_reversion(&context),
        StrategyId::MacdMomentum => trend::macd_momentum(&context),
        StrategyId::BollingerReversion => mean_reversion::bollinger_reversion(&context),
        StrategyId::DonchianBreakout => breakout::donchian_breakout(&context),
        StrategyId::VwapReversion => mean_reversion::vwap_reversion(&context),
        StrategyId::VolatilityBreakout => breakout::volatility_breakout(&context),
        StrategyId::RegimeAdaptive => momentum::regime_adaptive(&context),
        StrategyId::MultiFactorConfluence => ensemble::multi_factor_confluence(&context),
        StrategyId::SupertrendIchimokuFusion => trend::supertrend_ichimoku_fusion(&context),
        StrategyId::MeanReversionSniper => mean_reversion::mean_reversion_sniper(&context),
        StrategyId::KeltnerSqueezeBreakout => breakout::keltner_squeeze_breakout(&context),
        StrategyId::SmartMoneyFlow => volume::smart_money_flow(&context),
        StrategyId::AiAdaptiveEnsemble => ensemble::ai_adaptive_ensemble(&context),
    }
}

/// Everything one strategy branch needs about the current bar.
///
/// `index` is always at least 2, so `previous` is a valid bar.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BarContext<'a> {
    /// The full candle series, for the meta-ensemble's recursive sub-engine
    /// calls.
    pub(crate) candles: &'a [Candle],
    /// Snapshot built from `candles`.
    pub(crate) snapshot: &'a IndicatorSnapshot,
    /// Index of the bar being evaluated (>= 2).
    pub(crate) index: usize,
    /// Current bar in `f64` form.
    pub(crate) candle: CandleView,
    /// Bar `index - 1` in `f64` form.
    pub(crate) previous: CandleView,
}

impl<'a> BarContext<'a> {
    /// Builds the context for an in-range index.
    fn new(candles: &'a [Candle], snapshot: &'a IndicatorSnapshot, index: usize) -> Self {
        Self {
            candles,
            snapshot,
            index,
            candle: CandleView::from_candle(&candles[index]),
            previous: CandleView::from_candle(&candles[index - 1]),
        }
    }

    /// The value of `series` at the current bar.
    pub(crate) fn value(&self, series: &[Option<f64>]) -> Option<f64> {
        series.get(self.index).copied().flatten()
    }

    /// The value of `series` at the previous bar.
    pub(crate) fn previous_value(&self, series: &[Option<f64>]) -> Option<f64> {
        series.get(self.index - 1).copied().flatten()
    }

    /// The Supertrend direction at the current bar.
    pub(crate) fn direction(&self) -> Option<TrendDirection> {
        self.snapshot
            .supertrend_dir
            .get(self.index)
            .copied()
            .flatten()
    }
}

/// The value of one aligned series at an arbitrary earlier bar.
pub(crate) fn value_at(series: &[Option<f64>], index: usize) -> Option<f64> {
    series.get(index).copied().flatten()
}
