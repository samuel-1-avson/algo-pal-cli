//! `algopal candles`: closed provider bars as a table, CSV, or JSON.
//!
//! The window ends at the caller's clock and is `(limit + 1)` intervals wide, so
//! the venue has enough history to return `limit` bars after the forming one is
//! dropped. Bars are sorted by open time and only then truncated, so `--limit`
//! always selects the most recent closed bars.

use ap_core::enums::Timeframe;
use ap_core::{Clock, WallClock};
use ap_data::{BackfillRequest, Bar, timeframe_millis};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;

use super::{ProviderSet, canonical_symbol, parse_timeframe, timeframe_name};
use crate::cli::CandlesArgs;
use crate::error::CliError;
use crate::output::{Outcome, Output};

/// Run `algopal candles`.
///
/// # Errors
///
/// Returns a typed error for an unknown symbol, provider, timeframe, or limit,
/// and the mapped venue error when the public endpoint fails.
pub async fn run(args: &CandlesArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let timeframe = parse_timeframe(&args.tf)?;
    let limit = usize::try_from(args.limit)
        .map_err(|_| CliError::validation("limit", "does not fit this platform"))?;
    if limit == 0 {
        return Err(CliError::validation("limit", "must be at least 1"));
    }

    let symbol = canonical_symbol(&args.symbol);
    let provider = ProviderSet::resolve(&symbol, args.provider)?;
    let providers = ProviderSet::from_env()?;
    let now = WallClock.now();
    let bars = fetch(&providers, provider, &symbol, args, timeframe, limit, now).await?;

    if args.csv {
        out.text("time,open,high,low,close,volume,trades")?;
        for bar in &bars {
            out.text(&csv_row(bar))?;
        }
    } else {
        out.text(
            "TIME                  OPEN          HIGH          LOW           CLOSE         VOLUME",
        )?;
        for bar in &bars {
            out.text(&table_row(bar))?;
        }
    }

    if bars.is_empty() {
        out.text("no closed bars in the requested window")?;
    }

    Ok(Outcome::Done {
        data: json!({
            "symbol": symbol,
            "timeframe": timeframe_name(timeframe),
            "count": bars.len(),
            "bars": bars,
        }),
    })
}

/// Fetches, closes, sorts, and truncates the requested bars.
async fn fetch(
    providers: &ProviderSet,
    provider: super::Provider,
    symbol: &str,
    args: &CandlesArgs,
    timeframe: Timeframe,
    limit: usize,
    now: Timestamp,
) -> Result<Vec<Bar>, CliError> {
    let width = i64::from(args.limit)
        .checked_add(1)
        .and_then(|count| count.checked_mul(timeframe_millis(timeframe)))
        .ok_or_else(|| CliError::validation("limit", "window is not representable"))?;
    let start = now
        .checked_sub(SignedDuration::from_millis(width))
        .map_err(|_| CliError::validation("limit", "window starts before representable time"))?;

    let request = BackfillRequest::new(symbol.to_owned(), timeframe, start, now);
    let mut bars = providers.bars(provider, &request).await?;
    // The adapters already drop forming bars; this is a second, clock-based
    // guard so a misbehaving payload can never leak a future bar.
    bars.retain(|bar| bar.is_closed(now));
    bars.sort_by_key(|bar| bar.open_time);
    if bars.len() > limit {
        bars.drain(..bars.len() - limit);
    }
    Ok(bars)
}

/// One CSV row with exact decimal text.
fn csv_row(bar: &Bar) -> String {
    format!(
        "{},{},{},{},{},{},{}",
        bar.open_time,
        bar.open,
        bar.high,
        bar.low,
        bar.close,
        bar.volume,
        trades(bar)
    )
}

/// One aligned table row.
fn table_row(bar: &Bar) -> String {
    format!(
        "{:<20}  {:>12}  {:>12}  {:>12}  {:>12}  {:>14}",
        bar.open_time, bar.open, bar.high, bar.low, bar.close, bar.volume
    )
}

/// Trade count as text, or `-` when the venue did not report one.
fn trades(bar: &Bar) -> String {
    bar.trades
        .map_or_else(|| "-".to_owned(), |count| count.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use ap_core::enums::{ProviderId, Timeframe};
    use ap_core::{Price, Qty};
    use jiff::Timestamp;

    use super::{csv_row, table_row};

    fn bar() -> ap_data::Bar {
        ap_data::Bar {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Kraken,
            timeframe: Timeframe::H1,
            open_time: Timestamp::from_millisecond(1_767_225_600_000).unwrap(),
            open: Price::try_from("60000").unwrap(),
            high: Price::try_from("60200").unwrap(),
            low: Price::try_from("59800").unwrap(),
            close: Price::try_from("60100").unwrap(),
            volume: Qty::try_from("12.5").unwrap(),
            trades: Some(42),
            received_at: Timestamp::from_millisecond(1_767_229_200_000).unwrap(),
        }
    }

    #[test]
    fn csv_rows_keep_exact_decimals() {
        let row = csv_row(&bar());

        assert_eq!(row, "2026-01-01T00:00:00Z,60000,60200,59800,60100,12.5,42");
        assert!(table_row(&bar()).contains("60100"));
    }
}
