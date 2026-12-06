//! The 14 built-in strategy identifiers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Identifier of one built-in strategy.
///
/// The variants and their wire strings are a fixed parity contract: they are
/// the `StrategyId` union of `lib/types.ts`, the ids of
/// `STRATEGY_REGISTRY`, and the `strategyId` field of every golden strategy
/// fixture. [`StrategyId::ALL`] keeps the reference registry order, so index 0
/// is `ema_crossover`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StrategyId {
    /// EMA(20)/EMA(50) trend crossover with an RSI confirmation filter.
    EmaCrossover,
    /// RSI(14) oversold-cross mean reversion.
    RsiMeanReversion,
    /// MACD line/signal crossover momentum.
    MacdMomentum,
    /// Bollinger lower-band reclamation.
    BollingerReversion,
    /// Donchian 20-bar channel breakout.
    DonchianBreakout,
    /// VWAP minus one ATR reversion.
    VwapReversion,
    /// ATR-scaled range expansion breakout.
    VolatilityBreakout,
    /// ADX-gated blend of trend and mean-reversion entries.
    RegimeAdaptive,
    /// Six-factor confluence score.
    MultiFactorConfluence,
    /// Supertrend plus Ichimoku cloud fusion.
    SupertrendIchimokuFusion,
    /// Triple-confluence oversold dip sniper.
    MeanReversionSniper,
    /// Keltner/Bollinger squeeze release.
    KeltnerSqueezeBreakout,
    /// OBV/CMF/MFI accumulation with HMA location.
    SmartMoneyFlow,
    /// Regime-weighted meta-ensemble of five sub-engines.
    AiAdaptiveEnsemble,
}

impl StrategyId {
    /// Number of built-in strategies.
    pub const COUNT: usize = 14;

    /// Every id in the reference's `STRATEGY_REGISTRY` order.
    pub const ALL: [Self; Self::COUNT] = [
        Self::EmaCrossover,
        Self::RsiMeanReversion,
        Self::MacdMomentum,
        Self::BollingerReversion,
        Self::DonchianBreakout,
        Self::VwapReversion,
        Self::VolatilityBreakout,
        Self::RegimeAdaptive,
        Self::MultiFactorConfluence,
        Self::SupertrendIchimokuFusion,
        Self::MeanReversionSniper,
        Self::KeltnerSqueezeBreakout,
        Self::SmartMoneyFlow,
        Self::AiAdaptiveEnsemble,
    ];

    /// The canonical wire string, for example `ema_crossover`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EmaCrossover => "ema_crossover",
            Self::RsiMeanReversion => "rsi_mean_reversion",
            Self::MacdMomentum => "macd_momentum",
            Self::BollingerReversion => "bollinger_reversion",
            Self::DonchianBreakout => "donchian_breakout",
            Self::VwapReversion => "vwap_reversion",
            Self::VolatilityBreakout => "volatility_breakout",
            Self::RegimeAdaptive => "regime_adaptive",
            Self::MultiFactorConfluence => "multi_factor_confluence",
            Self::SupertrendIchimokuFusion => "supertrend_ichimoku_fusion",
            Self::MeanReversionSniper => "mean_reversion_sniper",
            Self::KeltnerSqueezeBreakout => "keltner_squeeze_breakout",
            Self::SmartMoneyFlow => "smart_money_flow",
            Self::AiAdaptiveEnsemble => "ai_adaptive_ensemble",
        }
    }
}

impl fmt::Display for StrategyId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for StrategyId {
    type Err = ParseStrategyIdError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|id| id.as_str() == value)
            .ok_or_else(|| ParseStrategyIdError::new(value))
    }
}

impl TryFrom<&str> for StrategyId {
    type Error = ParseStrategyIdError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::from_str(value)
    }
}

/// Failure returned when a string is not one of the 14 strategy ids.
///
/// The reference's `getStrategyDefinition` silently falls back to the first
/// registry entry for an unknown id. Phase 3 rejects the id instead (the
/// corrected behavior in ROADMAP §6.3, DV-09 for CLI names), so a typo cannot
/// run a different strategy than the operator asked for.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown strategy id `{value}`")]
pub struct ParseStrategyIdError {
    /// The rejected spelling.
    value: String,
}

impl ParseStrategyIdError {
    fn new(value: &str) -> Self {
        Self {
            value: value.to_owned(),
        }
    }

    /// The rejected spelling.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;

    #[test]
    fn all_ids_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for id in StrategyId::ALL {
            assert!(seen.insert(id.as_str()), "duplicate id {}", id.as_str());
        }
        assert_eq!(seen.len(), StrategyId::COUNT);
    }

    #[test]
    fn wire_strings_round_trip() {
        for id in StrategyId::ALL {
            assert_eq!(id.as_str().parse::<StrategyId>(), Ok(id));
            assert_eq!(id.to_string(), id.as_str());
        }
    }

    #[test]
    fn unknown_ids_are_rejected() {
        assert!("".parse::<StrategyId>().is_err());
        assert!("ema-crossover".parse::<StrategyId>().is_err());
        assert!("EMA_CROSSOVER".parse::<StrategyId>().is_err());
        assert!("regime_adaptive ".parse::<StrategyId>().is_err());
    }

    #[test]
    fn serde_matches_the_wire_strings() {
        for id in StrategyId::ALL {
            let json = serde_json::to_string(&id).expect("id serializes");
            assert_eq!(json, format!("\"{}\"", id.as_str()));
            let parsed: StrategyId = serde_json::from_str(&json).expect("id deserializes");
            assert_eq!(parsed, id);
        }
    }
}
