//! `algopal tape`: one live public quote per symbol for the whole universe.
//!
//! The tape fans out across the compiled venues — Kraken `ticker`, Hyperliquid
//! `allMids`, Coinbase `ticker` — and routes every symbol to exactly one of them
//! (see [`ap_data::tape`]). This command collects a window of ticks and prints
//! one snapshot, so the whole universe can be checked without a TUI.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use ap_core::enums::ProviderId;
use ap_data::MarketEvent;
use ap_data::tape::TapePlan;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::{Provider, ProviderChoice, canonical_symbol};
use crate::cli::TapeArgs;
use crate::error::CliError;
use crate::output::{Outcome, Output};

/// Run `algopal tape`.
///
/// # Errors
///
/// Returns a validation error when a requested symbol is blank or no venue can
/// stream it, and a transport error when the tape cannot start.
pub async fn run(args: &TapeArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let plan = build_plan(args)?;
    if plan.is_empty() {
        return Err(CliError::validation(
            "symbols",
            "no requested symbol is streamed by a compiled venue".to_owned(),
        ));
    }

    let venue_filter = args.venue.map(|choice| match choice {
        ProviderChoice::Kraken => Provider::Kraken,
        ProviderChoice::Hyperliquid => Provider::Hyperliquid,
        ProviderChoice::Coinbase => Provider::Coinbase,
        ProviderChoice::Yahoo => Provider::Yahoo,
    });
    let (sink, mut events) = mpsc::channel(4096);
    let (stop_tx, stop_rx) = watch::channel(false);
    let worker = tokio::spawn(ap_data::tape::run(plan.clone(), sink, stop_rx));

    let window = Duration::from_secs(args.seconds.max(1));
    let deadline = Instant::now() + window;
    let mut rows: BTreeMap<String, TapeRow> = BTreeMap::new();
    let mut ticks: u64 = 0;

    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { break };
                if let MarketEvent::Tick(tick) = event {
                    ticks += 1;
                    rows.entry(tick.symbol.clone())
                        .and_modify(|row| row.observe(&tick))
                        .or_insert_with(|| TapeRow::from_tick(&tick));
                }
            }
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => break,
        }
    }

    let _ = stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), worker).await;

    print_snapshot(&plan, &rows, ticks, venue_filter, window, out)?;

    let payload_rows: Vec<Value> = rows
        .values()
        .filter(|row| venue_filter.is_none_or(|venue| venue_label(row.venue) == venue.as_str()))
        .map(TapeRow::to_json)
        .collect();
    Ok(Outcome::Done {
        data: json!({
            "windowSeconds": window.as_secs(),
            "planned": plan.routable(),
            "live": rows.len(),
            "ticks": ticks,
            "unrouted": plan.unrouted,
            "venues": {
                "kraken": plan.kraken.len(),
                "hyperliquid": plan.hyperliquid.len(),
                "coinbase": plan.coinbase.len(),
            },
            "quotes": payload_rows,
        }),
    })
}

/// Builds the tape plan for the requested symbols, or the whole universe.
fn build_plan(args: &TapeArgs) -> Result<TapePlan, CliError> {
    if args.symbols.is_empty() {
        return Ok(ap_data::tape::universe_plan());
    }
    let symbols: Vec<String> = args
        .symbols
        .iter()
        .map(|raw| canonical_symbol(raw))
        .collect();
    let plan = ap_data::tape::plan(&symbols);
    if !plan.unrouted.is_empty() {
        return Err(CliError::validation(
            "symbols",
            format!("no compiled venue streams {}", plan.unrouted.join(", ")),
        ));
    }
    Ok(plan)
}

/// Prints the aligned snapshot and the coverage summary.
fn print_snapshot(
    plan: &TapePlan,
    rows: &BTreeMap<String, TapeRow>,
    ticks: u64,
    venue_filter: Option<Provider>,
    window: Duration,
    out: &mut Output,
) -> Result<(), CliError> {
    out.text(
        "SYMBOL         VENUE         LAST              BID               ASK               TICKS  AGE",
    )?;
    let planned = plan
        .kraken
        .iter()
        .chain(&plan.hyperliquid)
        .chain(&plan.coinbase);
    for symbol in planned {
        let Some(row) = rows.get(symbol) else {
            if venue_filter.is_some() {
                continue;
            }
            out.text(&format!(
                "{symbol:<14} {:<12} {:<17} {:<17} {:<17} {:<6} {}",
                "-", "-", "-", "-", "-", "never"
            ))?;
            continue;
        };
        if let Some(venue) = venue_filter
            && venue_label(row.venue) != venue.as_str()
        {
            continue;
        }
        out.text(&row.line())?;
    }
    let live = rows.len();
    out.text(&format!(
        "== {} of {} symbols streamed · {} ticks in {}s",
        live,
        plan.routable(),
        ticks,
        window.as_secs()
    ))?;
    for (venue, label) in [
        (&plan.kraken, "kraken"),
        (&plan.hyperliquid, "hyperliquid"),
        (&plan.coinbase, "coinbase"),
    ] {
        let seen = rows
            .values()
            .filter(|row| label_matches(row.venue, label))
            .count();
        // A venue that planned symbols but produced nothing in a short window
        // is not broken: Hyperliquid's allMids snapshot trails about ten
        // seconds, so a ten-second run can legitimately miss it.
        let note = if seen == 0 {
            match label {
                "hyperliquid" => " (allMids pushes about every 10s; use a longer window)",
                _ => " (no frame in this window)",
            }
        } else {
            ""
        };
        out.text(&format!(
            "   {label:<12} {seen:>4} of {:<4} symbols{note}",
            venue.len()
        ))?;
    }
    if !plan.unrouted.is_empty() {
        out.text(&format!("   unrouted     {}", plan.unrouted.join(", ")))?;
    }
    Ok(())
}

/// Whether `venue` is the venue named `label`.
fn label_matches(venue: ProviderId, label: &str) -> bool {
    match label {
        "kraken" => venue == ProviderId::Kraken,
        "hyperliquid" => venue == ProviderId::Hyperliquid,
        "coinbase" => venue == ProviderId::Coinbase,
        _ => false,
    }
}

/// The latest quote seen for one symbol during the window.
#[derive(Debug)]
struct TapeRow {
    symbol: String,
    venue: ProviderId,
    last: Option<String>,
    bid: Option<String>,
    ask: Option<String>,
    ticks: u64,
    received_at: jiff::Timestamp,
}

impl TapeRow {
    /// Seeds a row from the first tick of the window.
    fn from_tick(tick: &ap_data::Tick) -> Self {
        Self {
            symbol: tick.symbol.clone(),
            venue: tick.venue,
            last: tick.last.map(|price| price.to_string()),
            bid: tick.bid.map(|price| price.to_string()),
            ask: tick.ask.map(|price| price.to_string()),
            ticks: 1,
            received_at: tick.received_at,
        }
    }

    /// Folds a later tick into the row, keeping the newest present field.
    fn observe(&mut self, tick: &ap_data::Tick) {
        self.ticks += 1;
        self.venue = tick.venue;
        self.last = tick
            .last
            .map(|price| price.to_string())
            .or(self.last.take());
        self.bid = tick.bid.map(|price| price.to_string()).or(self.bid.take());
        self.ask = tick.ask.map(|price| price.to_string()).or(self.ask.take());
        self.received_at = tick.received_at;
    }

    /// One aligned text row.
    fn line(&self) -> String {
        format!(
            "{:<14} {:<12} {:<17} {:<17} {:<17} {:<6} {}",
            self.symbol,
            venue_label(self.venue),
            cell(self.last.as_deref()),
            cell(self.bid.as_deref()),
            cell(self.ask.as_deref()),
            self.ticks,
            self.received_at,
        )
    }

    /// The machine payload for this row.
    fn to_json(&self) -> Value {
        json!({
            "symbol": self.symbol,
            "venue": venue_label(self.venue),
            "last": self.last,
            "bid": self.bid,
            "ask": self.ask,
            "ticks": self.ticks,
            "receivedAt": self.received_at.to_string(),
        })
    }
}

/// Wire name for a venue, matching the CLI's `Provider` names.
const fn venue_label(venue: ProviderId) -> &'static str {
    match venue {
        ProviderId::Kraken => "KRAKEN",
        ProviderId::Hyperliquid => "HYPERLIQUID",
        ProviderId::Coinbase => "COINBASE",
        _ => "OTHER",
    }
}

/// Renders an absent field as a placeholder rather than a price of zero.
fn cell(value: Option<&str>) -> &str {
    value.unwrap_or("-")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_row_keeps_the_newest_present_fields() {
        let mut tick = ap_data::Tick {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Kraken,
            last: Some("1".parse().unwrap()),
            bid: Some("2".parse().unwrap()),
            ask: None,
            bid_qty: None,
            ask_qty: None,
            open_24h: None,
            venue_time: None,
            received_at: jiff::Timestamp::from_millisecond(1_767_225_600_000).unwrap(),
            sequence: None,
        };
        let mut row = TapeRow::from_tick(&tick);
        tick.last = Some("3".parse().unwrap());
        tick.bid = None;
        row.observe(&tick);

        assert_eq!(row.last.as_deref(), Some("3"));
        assert_eq!(row.bid.as_deref(), Some("2"));
        assert_eq!(row.ticks, 2);
    }

    #[test]
    fn an_absent_field_renders_as_a_dash() {
        assert_eq!(cell(None), "-");
        assert_eq!(cell(Some("1.5")), "1.5");
    }
}
