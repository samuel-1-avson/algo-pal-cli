//! `algopal scan`: rank the 14 built-in strategies at the latest closed bar.
//!
//! # Deviation from the web reference
//!
//! `lib/quant/scanner.ts` is a live cross-market alert stream: it consumes
//! fetched quotes, scores quote-level anomalies (funding, 24h change), and
//! appends indicator alerts for a fixed basket of liquid symbols. This CLI
//! command cannot and must not fetch quotes (no network on the quant surface),
//! and the roadmap's Phase 3 deliverable is a *strategy* scan. It therefore
//! implements the closest deterministic research-only analogue: every built-in
//! strategy is evaluated on the same closed bars at the latest bar, and the
//! rows are ranked by consensus.
//!
//! Ranking is deterministic: `score` is the share of the 14 strategies that
//! emitted the same `BUY`/`SELL`/`HOLD` signal, ties break `BUY` then `SELL`
//! then `HOLD`, and remaining ties keep registry order. The score is a
//! consensus measure, explicitly **not** a probability of profit. Nothing here
//! reads a clock for market state, opens a socket, or reaches an order path.

use std::cmp::Ordering;

use ap_core::Clock;
use ap_core::WallClock;
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_strategy::{
    IndicatorSnapshot, StrategyId, StrategyRegistry, StrategySignal, evaluate_strategy_at_bar,
};
use jiff::Timestamp;
use serde_json::{Value, json};

use super::backtest::{load_history, missing_history, require_minimum, venue_name};
use super::{canonical_symbol, parse_date, parse_timeframe, timeframe_name};
use crate::cli::ScanArgs;
use crate::error::CliError;
use crate::output::{Outcome, Output};

/// Fixed methodology sentence carried by every scan payload.
const METHOD: &str = concat!(
    "Every built-in strategy is evaluated at the latest closed bar with the full indicator ",
    "warm-up; rows are ranked by the share of the registry that emitted the same signal, ",
    "then BUY/SELL/HOLD, then registry order. The score is a consensus measure, not a ",
    "probability of profit."
);

/// Fixed statement of how this differs from the web scanner.
const REFERENCE_NOTE: &str = concat!(
    "lib/quant/scanner.ts streams live quote and indicator alerts per symbol; this research ",
    "command never fetches quotes and ranks strategies for one symbol instead."
);

/// Run `algopal scan`.
///
/// # Errors
///
/// Returns a typed [`CliError`] for an unknown symbol or timeframe, an invalid
/// limit, a missing or too-short history sample.
pub async fn run(args: &ScanArgs, out: &mut Output) -> Result<Outcome, CliError> {
    if args.limit == 0 || args.limit > StrategyId::COUNT {
        return Err(CliError::validation(
            "limit",
            format!("must be between 1 and {}", StrategyId::COUNT),
        ));
    }
    let timeframe = parse_timeframe(&args.tf)?;
    let symbol = canonical_symbol(&args.symbol);
    let end = WallClock.now();
    let start = match &args.from {
        Some(text) => parse_date(text, "from")?,
        None => Timestamp::from_millisecond(0).map_err(|error| {
            CliError::validation(
                "from",
                format!("could not build the default range: {error}"),
            )
        })?,
    };
    if start >= end {
        return Err(CliError::validation(
            "from",
            "--from must be before the current time (the range is half-open)",
        ));
    }

    let history = load_history(&symbol, timeframe, start, end).await?;
    let Some(venue) = history.venue else {
        return Err(missing_history(
            &symbol,
            timeframe,
            start,
            end,
            &history.root,
        ));
    };
    require_minimum(&symbol, history.candles.len())?;

    let latest = history.candles.len() - 1;
    let (counts, rows) = rank_strategies(&history.candles, latest);
    let rows = &rows[..args.limit.min(rows.len())];
    let strategies = ranked_json(rows);

    let latest_bar = &history.bars[latest];
    let summary = ScanSummary {
        symbol: &symbol,
        timeframe,
        venue,
        candle_count: history.candles.len(),
        bar_time: latest_bar.open_time.to_string(),
        close: latest_bar.close.to_string(),
        counts,
    };
    print_scan(out, &summary, &strategies)?;

    Ok(Outcome::Done {
        data: json!({
            "symbol": summary.symbol,
            "timeframe": timeframe_name(timeframe),
            "venue": venue_name(venue),
            "historyRoot": history.root.to_string_lossy(),
            "candleCount": summary.candle_count,
            "barTime": summary.bar_time,
            "close": summary.close,
            "method": METHOD,
            "reference": REFERENCE_NOTE,
            "counts": {
                "buy": counts[0],
                "sell": counts[1],
                "hold": counts[2],
            },
            "strategies": strategies,
        }),
    })
}

/// Header fields shared by the text and JSON renderings.
struct ScanSummary<'a> {
    /// Instrument symbol.
    symbol: &'a str,
    /// Bar interval.
    timeframe: Timeframe,
    /// Venue that served the bars.
    venue: ProviderId,
    /// Number of closed bars in the sample.
    candle_count: usize,
    /// Open time of the latest bar, RFC 3339 UTC.
    bar_time: String,
    /// Close of the latest bar, exact decimal text.
    close: String,
    /// `[buy, sell, hold]` vote counts.
    counts: [u8; 3],
}

/// One scanned strategy before ranking.
#[derive(Debug, Clone, Copy)]
struct Row {
    /// Strategy that was evaluated.
    id: StrategyId,
    /// Position in the reference registry, the final tie-break.
    registry_index: usize,
    /// Signal at the latest closed bar.
    signal: StrategySignal,
    /// Share of the registry that emitted the same signal, in percent.
    score: f64,
}

/// Evaluates every built-in at `latest`, scores the votes, and ranks the rows.
fn rank_strategies(candles: &[Candle], latest: usize) -> ([u8; 3], Vec<Row>) {
    let snapshot = IndicatorSnapshot::from_candles(candles);
    let mut counts = [0_u8; 3];
    let mut rows = Vec::with_capacity(StrategyId::COUNT);
    for (registry_index, id) in StrategyId::ALL.into_iter().enumerate() {
        let signal = evaluate_strategy_at_bar(id, candles, &snapshot, latest);
        counts[signal_index(signal)] += 1;
        rows.push(Row {
            id,
            registry_index,
            signal,
            score: 0.0,
        });
    }
    for row in &mut rows {
        row.score = consensus_score(row.signal, counts);
    }
    rows.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| signal_rank(left.signal).cmp(&signal_rank(right.signal)))
            .then_with(|| left.registry_index.cmp(&right.registry_index))
    });
    (counts, rows)
}

/// Projects ranked rows onto their JSON payload, numbering from one.
fn ranked_json(rows: &[Row]) -> Vec<Value> {
    rows.iter()
        .enumerate()
        .map(|(offset, row)| {
            let definition = StrategyRegistry::definition(row.id);
            json!({
                "rank": offset + 1,
                "strategyId": row.id.as_str(),
                "name": definition.name,
                "category": definition.category.as_str(),
                "signal": row.signal.as_str(),
                "score": row.score,
            })
        })
        .collect()
}

/// Writes the human-readable table; JSON mode ignores it.
fn print_scan(
    out: &mut Output,
    summary: &ScanSummary<'_>,
    strategies: &[Value],
) -> Result<(), CliError> {
    out.text(&format!(
        "scan: {} {} at {} on the bar opened {}",
        summary.symbol,
        timeframe_name(summary.timeframe),
        venue_name(summary.venue),
        summary.bar_time
    ))?;
    out.text(&format!(
        "bars: {}  close: {}  buy: {}  sell: {}  hold: {}",
        summary.candle_count,
        summary.close,
        summary.counts[0],
        summary.counts[1],
        summary.counts[2]
    ))?;
    out.text(&format!(
        "{:<5} {:<30} {:<7} {:>6}  NAME",
        "RANK", "STRATEGY", "SIGNAL", "SCORE"
    ))?;
    for strategy in strategies {
        out.text(&format!(
            "{:<5} {:<30} {:<7} {:>6.1}  {}",
            strategy["rank"].as_u64().unwrap_or_default(),
            strategy["strategyId"].as_str().unwrap_or_default(),
            strategy["signal"].as_str().unwrap_or_default(),
            strategy["score"].as_f64().unwrap_or_default(),
            strategy["name"].as_str().unwrap_or_default()
        ))?;
    }
    Ok(())
}

/// Position of a signal in the ranking array.
const fn signal_index(signal: StrategySignal) -> usize {
    match signal {
        StrategySignal::Buy => 0,
        StrategySignal::Sell => 1,
        _ => 2,
    }
}

/// Ranking position: `BUY` first, then `SELL`, then `HOLD`.
const fn signal_rank(signal: StrategySignal) -> u8 {
    match signal {
        StrategySignal::Buy => 0,
        StrategySignal::Sell => 1,
        _ => 2,
    }
}

/// Share of the registry that agrees with `signal`, in percent.
fn consensus_score(signal: StrategySignal, counts: [u8; 3]) -> f64 {
    f64::from(counts[signal_index(signal)]) / f64::from(count()) * 100.0
}

/// Registry size as an exact `f64`; every strategy count is far below `2^53`.
fn count() -> u8 {
    u8::try_from(StrategyId::COUNT).unwrap_or(u8::MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]
mod tests {
    use ap_strategy::StrategySignal;

    use super::{consensus_score, signal_rank};

    #[test]
    fn consensus_score_is_the_registry_share() {
        assert_eq!(consensus_score(StrategySignal::Buy, [14, 0, 0]), 100.0);
        assert_eq!(consensus_score(StrategySignal::Sell, [7, 7, 0]), 50.0);
        assert_eq!(consensus_score(StrategySignal::Hold, [0, 0, 14]), 100.0);
    }

    #[test]
    fn buy_precedes_sell_precedes_hold() {
        assert!(signal_rank(StrategySignal::Buy) < signal_rank(StrategySignal::Sell));
        assert!(signal_rank(StrategySignal::Sell) < signal_rank(StrategySignal::Hold));
    }
}
