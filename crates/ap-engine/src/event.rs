//! The engine's event vocabulary.
//!
//! Every event the engine publishes is a fact that already happened: a bar is
//! closed, a bot evaluated a closed bar, or a bot changed state. Nothing here
//! can open, size or route an order, and nothing here writes the ledger
//! (golden rule 6). Executors consume [`BotDecision`]s and go through
//! [`ap_oms::OmsService`] like every other actor.

use ap_core::BotId;
use ap_core::enums::Timeframe;
use ap_core::money::Price;
use ap_core::types::Candle;
use ap_strategy::{StrategyId, StrategySignal};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// A bar that is closed and final.
///
/// The bar builder is the only producer: a forming bar is never emitted
/// (golden rule 4), so `candle.time` is the bar's open time and the next bar's
/// open follows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarClose {
    /// Canonical symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Interval of the series the bar belongs to.
    pub timeframe: Timeframe,
    /// The closed bar.
    pub candle: Candle,
    /// True when observation began strictly inside this bar's bucket
    /// (`T-05` / `B-65`), meaning early trades in the bucket were missed.
    #[serde(default)]
    pub partial: bool,
}

/// What a bot decided on one closed bar.
///
/// A decision is recorded for every evaluated bar, including `Hold`, so a
/// reader can tell "the bot looked and passed" from "the bot never ran". It is
/// not an order: the executor sizes and routes it through risk and the OMS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BotDecision {
    /// The bot that evaluated the bar.
    pub bot: BotId,
    /// Strategy the bot runs.
    pub strategy: StrategyId,
    /// Canonical symbol of the series.
    pub symbol: String,
    /// Interval of the series.
    pub timeframe: Timeframe,
    /// Open time of the closed bar this decision belongs to.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub bar_time: Timestamp,
    /// The signal the strategy reported at the bar's index.
    pub signal: StrategySignal,
    /// The bar's close, the price an entry is sized at.
    pub close: Price,
    /// The 14-bar ATR at the bar, once there are enough bars. The entry is sized
    /// and its stop is placed with it.
    pub atr: Option<Decimal>,
}

/// Everything the engine publishes on its bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum EngineEvent {
    /// A bar closed and is final.
    BarClosed(BarClose),
    /// A bot evaluated a closed bar.
    BotDecision(BotDecision),
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use ap_core::money::Qty;

    use super::*;

    fn candle(time_ms: i64, close: i64) -> Result<Candle, Box<dyn std::error::Error>> {
        let close = Price::new(Decimal::new(close, 2))?;
        Ok(Candle {
            time: Timestamp::from_millisecond(time_ms)?,
            open: close,
            high: close,
            low: close,
            close,
            volume: Qty::new(Decimal::new(1, 0))?,
            trades: None,
        })
    }

    fn decision() -> Result<EngineEvent, Box<dyn std::error::Error>> {
        Ok(EngineEvent::BotDecision(BotDecision {
            bot: BotId::from_parts(1, 7)?,
            strategy: StrategyId::from_str("ema_crossover")?,
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::H1,
            bar_time: Timestamp::from_millisecond(1_767_225_600_000)?,
            signal: StrategySignal::Buy,
            close: "50000".parse()?,
            atr: Some("125.5".parse()?),
        }))
    }

    #[test]
    fn every_event_round_trips_through_json() -> Result<(), Box<dyn std::error::Error>> {
        let events = [
            EngineEvent::BarClosed(BarClose {
                symbol: "BTC/USD".to_owned(),
                timeframe: Timeframe::M1,
                candle: candle(1_767_225_600_000, 10_000)?,
                partial: false,
            }),
            decision()?,
        ];
        for event in events {
            let encoded = serde_json::to_string(&event)?;
            let decoded: EngineEvent = serde_json::from_str(&encoded)?;
            assert_eq!(decoded, event);
        }
        Ok(())
    }

    #[test]
    fn the_wire_spelling_is_screaming_snake_case() -> Result<(), Box<dyn std::error::Error>> {
        let encoded = serde_json::to_string(&decision()?)?;
        assert!(encoded.contains("\"event\":\"BOT_DECISION\""), "{encoded}");
        Ok(())
    }
}
