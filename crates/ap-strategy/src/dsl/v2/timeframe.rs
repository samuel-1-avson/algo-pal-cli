//! Timeframe parsing and duration helpers for DSL v2.
//!
//! The reference has exactly six timeframes. DSL v2 reuses that set rather
//! than inventing new intervals, so a strategy cannot reference a timeframe
//! the data layer and backtester do not produce.

use ap_core::enums::Timeframe;

/// Resolves the reference spelling of a timeframe.
#[must_use]
pub(crate) fn parse_timeframe(text: &str) -> Option<Timeframe> {
    match text {
        "1m" => Some(Timeframe::M1),
        "5m" => Some(Timeframe::M5),
        "15m" => Some(Timeframe::M15),
        "1h" => Some(Timeframe::H1),
        "4h" => Some(Timeframe::H4),
        "1d" => Some(Timeframe::D1),
        _ => None,
    }
}

/// The canonical spelling of a supported timeframe.
#[must_use]
pub(crate) fn timeframe_label(timeframe: Timeframe) -> &'static str {
    match timeframe {
        Timeframe::M1 => "1m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
        _ => "unsupported",
    }
}

/// Duration in milliseconds, or `None` for a future unknown variant.
#[must_use]
pub(crate) fn timeframe_millis(timeframe: Timeframe) -> Option<i64> {
    Some(match timeframe {
        Timeframe::M1 => 60_000,
        Timeframe::M5 => 300_000,
        Timeframe::M15 => 900_000,
        Timeframe::H1 => 3_600_000,
        Timeframe::H4 => 14_400_000,
        Timeframe::D1 => 86_400_000,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn every_supported_timeframe_round_trips() {
        for timeframe in [
            Timeframe::M1,
            Timeframe::M5,
            Timeframe::M15,
            Timeframe::H1,
            Timeframe::H4,
            Timeframe::D1,
        ] {
            let label = timeframe_label(timeframe);
            assert_eq!(parse_timeframe(label), Some(timeframe));
            assert!(timeframe_millis(timeframe).unwrap() > 0);
        }
    }

    #[test]
    fn unsupported_spellings_are_rejected() {
        for text in ["", "2h", "1H", "1w", "15min"] {
            assert_eq!(parse_timeframe(text), None, "{text}");
        }
    }
}
