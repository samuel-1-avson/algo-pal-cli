//! Strategy metadata: the reference `STRATEGY_REGISTRY`, ported verbatim.
//!
//! Names, categories, descriptions, rule summaries, assumptions, and default
//! parameter values are copied from `lib/quant/strategies.ts` so the TUI,
//! `strategy show`, and the DSL export text read exactly like the reference.

use crate::id::StrategyId;
use crate::params::ParamSpec;

/// Coarse family a strategy belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum StrategyCategory {
    /// Directional trend following.
    Trend,
    /// Momentum acceleration.
    Momentum,
    /// Statistical mean reversion.
    MeanReversion,
    /// Range or volatility breakout.
    Breakout,
    /// Regime-switching blend.
    Regime,
    /// Order-flow and volume accumulation.
    Flow,
    /// Multi-engine ensembles.
    Ensemble,
}

impl StrategyCategory {
    /// The wire spelling used by the reference (`TREND`, `MEAN_REVERSION`, ...).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trend => "TREND",
            Self::Momentum => "MOMENTUM",
            Self::MeanReversion => "MEAN_REVERSION",
            Self::Breakout => "BREAKOUT",
            Self::Regime => "REGIME",
            Self::Flow => "FLOW",
            Self::Ensemble => "ENSEMBLE",
        }
    }
}

impl std::fmt::Display for StrategyCategory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The reference's `rulesSummary`: human-readable entry and exit conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RulesSummary {
    /// Entry conditions, one sentence per rule.
    pub entry: &'static [&'static str],
    /// Exit conditions, one sentence per rule.
    pub exit: &'static [&'static str],
}

/// One built-in strategy's metadata.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrategyDefinition {
    /// Stable identifier.
    pub id: StrategyId,
    /// Display name from the reference registry.
    pub name: &'static str,
    /// Coarse family.
    pub category: StrategyCategory,
    /// One-paragraph description from the reference registry.
    pub description: &'static str,
    /// Entry and exit rule summary from the reference registry.
    pub rules: RulesSummary,
    /// Modeling assumptions from the reference registry.
    pub assumptions: &'static [&'static str],
    /// Declared parameters with their reference defaults.
    pub params: &'static [ParamSpec],
}

/// Parameters of `ema_crossover`.
const EMA_CROSSOVER_PARAMS: [ParamSpec; 3] = [
    ParamSpec::whole(
        "fastPeriod",
        20.0,
        2.0,
        400.0,
        "Fast EMA period; the evaluator uses the fixed EMA(20).",
    ),
    ParamSpec::whole(
        "slowPeriod",
        50.0,
        3.0,
        800.0,
        "Slow EMA period; the evaluator uses the fixed EMA(50).",
    ),
    ParamSpec::continuous(
        "rsiFilter",
        50.0,
        1.0,
        99.0,
        "Reference RSI confirmation level; the evaluator's hard-coded floor is 48.",
    ),
];

/// Parameters of `rsi_mean_reversion`.
const RSI_MEAN_REVERSION_PARAMS: [ParamSpec; 2] = [
    ParamSpec::continuous(
        "oversold",
        32.0,
        1.0,
        49.0,
        "RSI level crossed upward to enter.",
    ),
    ParamSpec::continuous(
        "exitRsi",
        60.0,
        50.0,
        99.0,
        "RSI level at or above which the trade exits.",
    ),
];

/// Parameters of `macd_momentum`.
const MACD_MOMENTUM_PARAMS: [ParamSpec; 3] = [
    ParamSpec::whole("fast", 12.0, 2.0, 100.0, "Fast EMA period."),
    ParamSpec::whole("slow", 26.0, 3.0, 200.0, "Slow EMA period."),
    ParamSpec::whole(
        "signal",
        9.0,
        2.0,
        100.0,
        "Signal EMA period over the MACD line.",
    ),
];

/// Parameters of `bollinger_reversion`.
const BOLLINGER_REVERSION_PARAMS: [ParamSpec; 2] = [
    ParamSpec::whole("period", 20.0, 2.0, 400.0, "SMA and deviation period."),
    ParamSpec::continuous(
        "stdDev",
        2.0,
        0.5,
        5.0,
        "Band width in population standard deviations.",
    ),
];

/// Parameters of `donchian_breakout`.
const DONCHIAN_BREAKOUT_PARAMS: [ParamSpec; 1] = [ParamSpec::whole(
    "channelPeriod",
    20.0,
    2.0,
    400.0,
    "Donchian channel lookback in bars.",
)];

/// Parameters of `vwap_reversion`.
const VWAP_REVERSION_PARAMS: [ParamSpec; 1] = [ParamSpec::continuous(
    "atrBand",
    1.0,
    0.1,
    10.0,
    "ATR multiple below VWAP required to enter.",
)];

/// Parameters of `volatility_breakout`.
const VOLATILITY_BREAKOUT_PARAMS: [ParamSpec; 2] = [
    ParamSpec::continuous(
        "atrMult",
        1.5,
        0.1,
        10.0,
        "ATR multiple the candle body must exceed; the evaluator uses 0.9.",
    ),
    ParamSpec::continuous(
        "volMult",
        1.2,
        0.1,
        10.0,
        "Volume multiple of SMA(20); the evaluator uses 1.15.",
    ),
];

/// Parameters of `regime_adaptive`.
const REGIME_ADAPTIVE_PARAMS: [ParamSpec; 1] = [ParamSpec::continuous(
    "adxThreshold",
    22.0,
    1.0,
    60.0,
    "ADX level separating trending from range regimes.",
)];

/// Parameters of `multi_factor_confluence`.
const MULTI_FACTOR_CONFLUENCE_PARAMS: [ParamSpec; 3] = [
    ParamSpec::whole(
        "minConfluence",
        4.0,
        1.0,
        6.0,
        "Factor score required to buy; the evaluator uses 4.",
    ),
    ParamSpec::continuous(
        "maxRsi",
        68.0,
        50.0,
        90.0,
        "Upper RSI bound of the momentum factor.",
    ),
    ParamSpec::continuous(
        "adxFloor",
        18.0,
        0.0,
        60.0,
        "ADX health floor; the evaluator uses 16.",
    ),
];

/// Parameters of `supertrend_ichimoku_fusion`.
const SUPERTREND_ICHIMOKU_PARAMS: [ParamSpec; 2] = [
    ParamSpec::continuous(
        "atrMult",
        3.0,
        0.1,
        10.0,
        "Supertrend ATR multiplier; the snapshot uses 3.0.",
    ),
    ParamSpec::continuous(
        "cmfMin",
        0.0,
        -1.0,
        1.0,
        "Chaikin Money Flow floor; the evaluator uses -0.01.",
    ),
];

/// Parameters of `mean_reversion_sniper`.
const MEAN_REVERSION_SNIPER_PARAMS: [ParamSpec; 3] = [
    ParamSpec::continuous(
        "rsiMax",
        38.0,
        10.0,
        50.0,
        "RSI ceiling for the turning-up condition.",
    ),
    ParamSpec::continuous(
        "stochMax",
        32.0,
        5.0,
        50.0,
        "Stochastic %K ceiling for the turning-up condition.",
    ),
    ParamSpec::continuous(
        "exitRsi",
        58.0,
        50.0,
        99.0,
        "RSI level that forces an exit; the evaluator uses 60.",
    ),
];

/// Parameters of `keltner_squeeze_breakout`.
const KELTNER_SQUEEZE_PARAMS: [ParamSpec; 2] = [
    ParamSpec::continuous(
        "volMult",
        1.15,
        0.1,
        10.0,
        "Volume multiple of SMA(20); the evaluator uses 1.05.",
    ),
    ParamSpec::continuous(
        "rocMin",
        0.1,
        -50.0,
        50.0,
        "Rate-of-change breakout floor; the evaluator uses 0.25.",
    ),
];

/// Parameters of `smart_money_flow`.
const SMART_MONEY_FLOW_PARAMS: [ParamSpec; 2] = [
    ParamSpec::continuous(
        "cmfMin",
        0.03,
        -1.0,
        1.0,
        "Chaikin Money Flow floor; the evaluator uses 0.02.",
    ),
    ParamSpec::continuous(
        "mfiMin",
        50.0,
        0.0,
        100.0,
        "Money Flow Index floor; the evaluator uses 48.",
    ),
];

/// Parameters of `ai_adaptive_ensemble`.
const AI_ADAPTIVE_ENSEMBLE_PARAMS: [ParamSpec; 2] = [
    ParamSpec::continuous(
        "consensusThreshold",
        0.42,
        -1.0,
        1.0,
        "Weighted vote required to buy; the evaluator uses 0.38.",
    ),
    ParamSpec::continuous(
        "adxTrendLine",
        21.0,
        1.0,
        60.0,
        "ADX level separating trending from other regimes.",
    ),
];

/// The 14 definitions, in the reference registry order.
pub(crate) static DEFINITIONS: [StrategyDefinition; StrategyId::COUNT] = [
    StrategyDefinition {
        id: StrategyId::EmaCrossover,
        name: "EMA 20/50 Trend Crossover",
        category: StrategyCategory::Trend,
        description: "Enters long when EMA(20) crosses above EMA(50) with RSI > 50 confirmation; \
                      exits on bearish crossover or ATR stop.",
        rules: RulesSummary {
            entry: &["EMA(20) crosses above EMA(50)", "RSI(14) > 50"],
            exit: &["EMA(20) crosses below EMA(50)", "ATR stop-loss triggered"],
        },
        assumptions: &[
            "Long-only cash/unlevered execution by default.",
            "Signals evaluate on candle close; orders fill on next bar open or current close with \
             slippage.",
            "Research implementation only — not a guarantee of future returns.",
        ],
        params: &EMA_CROSSOVER_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::RsiMeanReversion,
        name: "RSI(14) Mean Reversion",
        category: StrategyCategory::MeanReversion,
        description: "Buys statistical oversold dips when RSI(14) crosses up through 32; exits \
                      when RSI normalizes above 60.",
        rules: RulesSummary {
            entry: &["RSI(14) crosses above 32 from oversold territory"],
            exit: &["RSI(14) >= 60", "ATR stop-loss triggered"],
        },
        assumptions: &[
            "Vulnerable in strong downward trends (catching falling knives).",
            "Always pair with strict ATR stop-loss and drawdown limits.",
        ],
        params: &RSI_MEAN_REVERSION_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::MacdMomentum,
        name: "MACD Histogram Momentum",
        category: StrategyCategory::Momentum,
        description: "Captures directional acceleration when MACD line crosses above Signal line \
                      with positive histogram expansion.",
        rules: RulesSummary {
            entry: &["MACD line crosses above Signal line", "Close > EMA(50)"],
            exit: &[
                "MACD line crosses below Signal line",
                "ATR stop-loss triggered",
            ],
        },
        assumptions: &["Lagging momentum indicator; subject to whipsaw in range-bound regimes."],
        params: &MACD_MOMENTUM_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::BollingerReversion,
        name: "Bollinger Band Reversion",
        category: StrategyCategory::MeanReversion,
        description: "Enters when price closes below the lower 2-sigma Bollinger Band and reclaims \
                      inside; exits at the 20-period SMA.",
        rules: RulesSummary {
            entry: &[
                "Previous close < Lower BB(20,2)",
                "Current close >= Lower BB(20,2)",
            ],
            exit: &["Close >= Middle BB (SMA 20)", "ATR stop-loss triggered"],
        },
        assumptions: &[
            "Assumes mean-reverting volatility envelope; underperforms during volatility \
             breakouts.",
        ],
        params: &BOLLINGER_REVERSION_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::DonchianBreakout,
        name: "Donchian 20-Bar Channel Breakout",
        category: StrategyCategory::Breakout,
        description: "Classic Turtle-style breakout entering when price breaks above the prior \
                      20-bar high and exiting below prior 20-bar midpoint.",
        rules: RulesSummary {
            entry: &["Close > Prior bar Donchian Upper(20)"],
            exit: &[
                "Close < Prior bar Donchian Midpoint",
                "ATR stop-loss triggered",
            ],
        },
        assumptions: &[
            "Lower win rate compensated by positive skew in sustained trends.",
            "Uses strictly lagged (i-1) channel values to avoid look-ahead bias.",
        ],
        params: &DONCHIAN_BREAKOUT_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::VwapReversion,
        name: "VWAP Institutional Reversion",
        category: StrategyCategory::MeanReversion,
        description: "Enters when price deviates > 1.0x ATR below session VWAP with RSI \
                      stabilizing; exits on return to VWAP.",
        rules: RulesSummary {
            entry: &["Close < VWAP - 1.0*ATR(14)", "RSI(14) turning upward"],
            exit: &["Close >= VWAP", "ATR stop-loss triggered"],
        },
        assumptions: &[
            "Requires genuine volume data; FX/index feeds without exchange volume use equal-weight \
             proxy.",
        ],
        params: &VWAP_REVERSION_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::VolatilityBreakout,
        name: "ATR Volatility Expansion Breakout",
        category: StrategyCategory::Breakout,
        description: "Enters on upside range expansion exceeding 1.5x ATR(14) accompanied by \
                      above-average volume.",
        rules: RulesSummary {
            entry: &["Close > Open + 1.2*ATR(14)", "Volume > 1.2x Volume SMA(20)"],
            exit: &["Close < EMA(20)", "ATR stop-loss triggered"],
        },
        assumptions: &["Sensitive to slippage during rapid volatility spikes."],
        params: &VOLATILITY_BREAKOUT_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::RegimeAdaptive,
        name: "Regime-Adaptive Multi-Factor",
        category: StrategyCategory::Regime,
        description: "Applies EMA/MACD trend entries when ADX(14) >= 22 and Bollinger/RSI \
                      mean-reversion entries when ADX(14) < 22.",
        rules: RulesSummary {
            entry: &[
                "If ADX >= 22: EMA(20) > EMA(50) & MACD Hist > 0",
                "If ADX < 22: RSI(14) < 35 & Close near Lower BB",
            ],
            exit: &[
                "Regime flip or opposing indicator trigger",
                "ATR stop-loss triggered",
            ],
        },
        assumptions: &[
            "Regime classification uses strictly historical ADX/EMA values; transitions incur lag.",
        ],
        params: &REGIME_ADAPTIVE_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::MultiFactorConfluence,
        name: "Multi-Factor Alpha Confluence (6-Factor)",
        category: StrategyCategory::Ensemble,
        description: "High-selectivity 6-factor engine scoring Trend (EMA+Supertrend), Momentum \
                      (RSI+MACD), Money Flow (CMF+MFI), Cloud (Ichimoku), VWAP/HMA location, and \
                      ADX volatility health. Enters only on >=4/6 causal confluence.",
        rules: RulesSummary {
            entry: &[
                "Confluence score >= 4 of 6 independent causal factors",
                "Supertrend UP or EMA(20) > EMA(50) trend filter",
                "RSI(14) between 42 and 68 (no chase) & CMF(20) > 0",
            ],
            exit: &[
                "Confluence drops <= 1/6 OR Supertrend flips DOWN",
                "ATR bracket stop-loss / 2R take-profit",
            ],
        },
        assumptions: &[
            "Trades less frequently than single-indicator rules to filter sideways chop and \
             improve win rate.",
            "Uses strictly causal indicators through bar i; executes on bar i+1 open in backtests.",
        ],
        params: &MULTI_FACTOR_CONFLUENCE_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::SupertrendIchimokuFusion,
        name: "Supertrend + Ichimoku Cloud Fusion",
        category: StrategyCategory::Trend,
        description: "Combines ATR-adaptive Supertrend directional structure with Ichimoku \
                      Tenkan/Kijun cloud alignment and positive Chaikin Money Flow to ride \
                      sustained institutional trends.",
        rules: RulesSummary {
            entry: &[
                "Supertrend direction UP",
                "Ichimoku Tenkan > Kijun & Close > Kijun",
                "CMF(20) >= 0 and ADX(14) >= 18",
            ],
            exit: &[
                "Supertrend flips DOWN OR Close < Ichimoku Kijun",
                "ATR stop-loss triggered",
            ],
        },
        assumptions: &[
            "Optimized for directional expansion regimes; reduces whipsaw via Ichimoku baseline \
             confirmation.",
        ],
        params: &SUPERTREND_ICHIMOKU_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::MeanReversionSniper,
        name: "Triple-Confluence Mean-Reversion Sniper",
        category: StrategyCategory::MeanReversion,
        description: "High-win-rate statistical dip sniper requiring oversold RSI/Stochastic turn \
                      near Lower Bollinger or Keltner envelope with non-crash ADX filter, taking \
                      profits back at SMA(20)/VWAP.",
        rules: RulesSummary {
            entry: &[
                "Close <= Lower BB + 0.35*ATR (or below Keltner Lower)",
                "RSI(14) < 38 turning upward & Stoch %K < 35 turning up",
                "Bullish reversal candle or MFI(14) < 42",
            ],
            exit: &[
                "Close >= SMA(20) or VWAP mean target",
                "RSI(14) >= 58 or ATR stop-loss",
            ],
        },
        assumptions: &[
            "Designed for elevated win rate in range-bound or oscillating markets; relies on \
             strict ATR stop during vertical crashes.",
        ],
        params: &MEAN_REVERSION_SNIPER_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::KeltnerSqueezeBreakout,
        name: "TTM Keltner/Bollinger Squeeze Breakout",
        category: StrategyCategory::Breakout,
        description: "Detects volatility compression (Bollinger Bands tightening inside Keltner \
                      Channels) and enters upside momentum release backed by MACD histogram \
                      expansion and volume surge.",
        rules: RulesSummary {
            entry: &[
                "Recent BB/Keltner squeeze compression (last 5 bars)",
                "Close breaks above HMA(20) & MACD Hist > 0 rising",
                "ROC(12) > 0 and Volume >= 1.1x SMA(20)",
            ],
            exit: &[
                "MACD Hist turns negative OR Close < HMA(20)",
                "ATR stop-loss triggered",
            ],
        },
        assumptions: &[
            "Captures asymmetric post-compression directional bursts; skips low-volume fakeouts.",
        ],
        params: &KELTNER_SQUEEZE_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::SmartMoneyFlow,
        name: "Smart Money Flow & HMA Accumulation",
        category: StrategyCategory::Flow,
        description: "Tracks institutional volume accumulation via rising OBV, positive Chaikin \
                      Money Flow (CMF), Money Flow Index (MFI > 50), and Hull Moving Average \
                      (HMA20) reclamation above VWAP.",
        rules: RulesSummary {
            entry: &[
                "CMF(20) > 0.03 and MFI(14) > 50 rising",
                "OBV 5-bar slope positive (net accumulation)",
                "Close > VWAP and Close > HMA(20)",
            ],
            exit: &[
                "CMF(20) < -0.03 OR (Close < HMA(20) & OBV falling)",
                "ATR stop-loss triggered",
            ],
        },
        assumptions: &[
            "Requires genuine exchange volume (optimal on Hyperliquid crypto perpetuals and liquid \
             equities/ETFs).",
        ],
        params: &SMART_MONEY_FLOW_PARAMS,
    },
    StrategyDefinition {
        id: StrategyId::AiAdaptiveEnsemble,
        name: "AI-Weighted Adaptive Meta-Ensemble",
        category: StrategyCategory::Ensemble,
        description: "Regime-aware meta-algorithm that dynamically blends Trend, Mean-Reversion \
                      Sniper, Squeeze Breakout, and Smart Money Flow engines according to causal \
                      ADX, volatility state, and trend slope.",
        rules: RulesSummary {
            entry: &[
                "Detects causal bar regime (Trending / Mean-Reverting / Squeeze)",
                "Computes regime-weighted vote across 4 specialized sub-engines",
                "Enters only when weighted ensemble consensus >= +0.42 and risk filter passes",
            ],
            exit: &[
                "Weighted consensus turns negative (<= -0.25) OR regime breakdown",
                "ATR bracket SL/TP protection",
            ],
        },
        assumptions: &[
            "Meta-ensemble dynamically adapts factor weights strictly from causal indicators; \
             suppresses entries during hostile downtrends.",
        ],
        params: &AI_ADAPTIVE_ENSEMBLE_PARAMS,
    },
];
