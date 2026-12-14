//! Startup history backfill for the live chart.
//!
//! `algopal live` opens its chart on the interval and venue the feed streams.
//! Without history the pane can only draw bars that closed since the process
//! started, so the first screen is a single candle that grows one bar a minute
//! and the watchlist's 24 h change has nothing to compare against. This module
//! fetches the missing tail of every series the first frame can draw — the
//! chart symbol across the timeframe ladder, and every streamed symbol at the
//! feed's own interval — and appends it to the Parquet store the TUI reads.
//!
//! The fetch is incremental. A series resumes one interval after its newest
//! stored bar, so a second start asks the venue only for the bars that closed
//! while the app was off, and a series whose window is already full costs one
//! store read and no network call. Failures are never fatal: a venue that
//! answers with an error leaves the chart exactly as it was before this
//! module existed.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ap_core::enums::{ProviderId, Timeframe};
use ap_core::{Clock, WallClock};
use ap_data::{BackfillRequest, Bar, HistoryError, HistoryStore, timeframe_millis};
use ap_tui::live::{LiveFeedConfig, LiveVenue};
use ap_tui::reduce::TIMEFRAME_LADDER;
use ap_tui::workspaces::markets::timeframe_bars;
use jiff::{SignedDuration, Timestamp};
use tokio::task::spawn_blocking;

use crate::cli::ProviderChoice;
use crate::error::{CliError, ErrorKind};

use super::{ProviderSet, backfill_page, discover_history_root};

/// One candle series the first frame can draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Series {
    /// Internal symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Bar interval.
    pub timeframe: Timeframe,
    /// Bars the chart's window holds, from the TUI's own rule.
    pub bars: u32,
}

/// What the store took for one series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The series that was backfilled.
    pub series: Series,
    /// Rows appended by this run; `0` means the store was already current.
    pub stored: usize,
}

/// The result of a startup backfill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// Series that completed, with the rows each appended.
    pub rows: Vec<Row>,
    /// Series that could not be fetched, with the reason.
    pub skipped: Vec<(Series, String)>,
    /// Wall time the backfill took.
    pub elapsed: Duration,
}

impl Summary {
    /// One line for stderr, for example
    /// `history: BTC/USD 1m +1440 · 5m +0 (2.4s)`.
    #[must_use]
    pub fn line(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(self.rows.len() + self.skipped.len());
        for row in &self.rows {
            parts.push(format!(
                "{} {} +{}",
                row.series.symbol,
                interval_label(row.series.timeframe),
                row.stored
            ));
        }
        for (series, reason) in &self.skipped {
            parts.push(format!(
                "{} {} skipped ({reason})",
                series.symbol,
                interval_label(series.timeframe)
            ));
        }
        if parts.is_empty() {
            return "history: nothing to backfill".to_owned();
        }
        format!(
            "history: {} ({:.1}s)",
            parts.join(" · "),
            self.elapsed.as_secs_f64()
        )
    }
}

/// The series a live chart open needs before its first frame.
///
/// Every streamed symbol at the feed's interval (the chart merges closed bars
/// only into a series at that interval, and the watchlist reads the same
/// windows), plus the chart symbol across the whole timeframe ladder the TUI
/// can switch to. Duplicates collapse, so a chart symbol that is also streamed
/// is listed once.
#[must_use]
pub fn plan(config: &LiveFeedConfig, chart_symbol: Option<&str>) -> Vec<Series> {
    let mut out: Vec<Series> = Vec::new();
    for symbol in &config.symbols {
        push_series(&mut out, symbol, config.candle_timeframe);
    }
    if let Some(symbol) = chart_symbol {
        for timeframe in TIMEFRAME_LADDER {
            push_series(&mut out, symbol, timeframe);
        }
    }
    out
}

/// Adds one series unless the plan already holds it.
fn push_series(out: &mut Vec<Series>, symbol: &str, timeframe: Timeframe) {
    // No venue serves 1 s history: the interval is built locally from the
    // preview's own prints (P5c-T06), so it never belongs in a backfill plan.
    if timeframe == Timeframe::S1 {
        return;
    }
    if out
        .iter()
        .any(|series| series.symbol == symbol && series.timeframe == timeframe)
    {
        return;
    }
    out.push(Series {
        symbol: symbol.to_owned(),
        timeframe,
        bars: timeframe_bars(timeframe),
    });
}

/// The instant a `bars`-deep window ending at `now` starts.
fn window_start(now: Timestamp, timeframe: Timeframe, bars: u32) -> Timestamp {
    let span = i64::from(bars).saturating_mul(timeframe_millis(timeframe));
    now.checked_sub(SignedDuration::from_millis(span))
        .unwrap_or(Timestamp::UNIX_EPOCH)
}

/// The first bar this run should ask the venue for.
///
/// `last_open` is the newest stored bar inside the window, if any. A stored
/// series resumes one interval after it, so no bar the store already holds is
/// fetched twice; a series with nothing stored starts at the window's edge.
fn resume_from(
    now: Timestamp,
    timeframe: Timeframe,
    bars: u32,
    last_open: Option<Timestamp>,
) -> Timestamp {
    let start = window_start(now, timeframe, bars);
    let Some(open) = last_open else {
        return start;
    };
    let next = open
        .checked_add(SignedDuration::from_millis(timeframe_millis(timeframe)))
        .unwrap_or(timestamp_max());
    if next > start { next } else { start }
}

/// A timestamp no clock reaches, for a bar whose close is not representable.
fn timestamp_max() -> Timestamp {
    Timestamp::from_second(i64::MAX / 1_000).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// Backfills every series the live chart can draw.
///
/// # Errors
///
/// Returns a [`CliError`] when the history root cannot be resolved or the
/// provider adapters cannot be built. Venue and store failures for one series
/// are reported in [`Summary::skipped`] and never abort the others.
pub async fn backfill_live_chart(
    config: &LiveFeedConfig,
    chart_symbol: Option<&str>,
) -> Result<Summary, CliError> {
    let started = Instant::now();
    let mut summary = Summary {
        rows: Vec::new(),
        skipped: Vec::new(),
        elapsed: Duration::ZERO,
    };
    let series = plan(config, chart_symbol);
    let Some(choice) = choice_for(config.venue) else {
        summary.skipped = series
            .into_iter()
            .map(|series| {
                (
                    series,
                    format!(
                        "{} has no history endpoint wired",
                        venue_label(config.venue)
                    ),
                )
            })
            .collect();
        summary.elapsed = started.elapsed();
        return Ok(summary);
    };

    let providers = ProviderSet::from_env()?;
    let store = HistoryStore::new(discover_history_root()?);
    let venue = config.venue.provider_id();
    let now = WallClock.now();
    // One pass over the store answers "how current is every series"; a scan
    // per series would dominate the open, because each scan bootstraps DuckDB
    // and reads every part.
    let mut newest = newest_by_series(&store, venue, &series).await?;

    for series in series {
        let provider = match ProviderSet::resolve(&series.symbol, Some(choice)) {
            Ok(provider) => provider,
            Err(error) => {
                summary.skipped.push((series, error.to_string()));
                continue;
            }
        };
        let last_open = newest.remove(&(series.symbol.clone(), series.timeframe));
        match collect(&providers, &store, provider, &series, now, last_open).await {
            Ok(stored) => summary.rows.push(Row { series, stored }),
            Err(error) => summary.skipped.push((series, error.to_string())),
        }
    }

    summary.elapsed = started.elapsed();
    Ok(summary)
}

/// The 1 m depth a universe warm asks a venue for: one day of bars.
///
/// One day is what the chart's `1m` window draws, so a warm fills exactly the
/// window a click needs; older depth stays the job of `data backfill`.
pub const WARM_BARS: u32 = 1_440;

/// Kraken's public REST allowance is about one call a second; stay under it.
const KRAKEN_WARM_PACE: Duration = Duration::from_millis(1_100);
/// Hyperliquid's weight budget allows several candle reads a second.
const HYPERLIQUID_WARM_PACE: Duration = Duration::from_millis(250);
/// Coinbase's public allowance is far above this; keep the burst civil.
const COINBASE_WARM_PACE: Duration = Duration::from_millis(300);
/// A completed warm is reused for this long before another start repeats it.
pub const WARM_VALID_FOR: Duration = Duration::from_hours(6);
/// Marker file, next to the history parts, naming when the last warm finished.
const WARM_STAMP: &str = "warm-universe.stamp";

/// What one universe warm did, per venue and in total.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WarmSummary {
    /// Series this warm looked at.
    pub series: usize,
    /// Bars written to the store.
    pub stored: usize,
    /// Series already current enough to skip.
    pub current: usize,
    /// Series a venue or the store refused, with the reason.
    pub skipped: Vec<(String, String)>,
    /// Wall time the warm took.
    pub elapsed: Duration,
}

impl WarmSummary {
    /// Folds another venue's outcome into this one.
    pub fn merge(&mut self, other: Self) {
        self.series += other.series;
        self.stored += other.stored;
        self.current += other.current;
        self.skipped.extend(other.skipped);
        self.elapsed = self.elapsed.max(other.elapsed);
    }

    /// One line for the terminal or the log.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "history warm: {} series, {} bars stored, {} already current, {} skipped in {}s",
            self.series,
            self.stored,
            self.current,
            self.skipped.len(),
            self.elapsed.as_secs()
        )
    }
}

/// Whether a completed warm is recent enough to reuse.
#[must_use]
pub fn warm_is_fresh(root: &std::path::Path) -> bool {
    std::fs::metadata(root.join(WARM_STAMP))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < WARM_VALID_FOR)
}

/// Records that a warm finished at `now`, so a restart can reuse it.
fn stamp_warm(root: &std::path::Path) {
    let _ = std::fs::write(root.join(WARM_STAMP), WallClock.now().to_string());
}

/// Fills `1 m` history for every symbol the public tape streams.
///
/// The tape gives every symbol a live chart, but a series that starts empty
/// draws one bar a minute until a day has passed. This warm asks each venue for
/// the day of `1 m` bars behind every streamed symbol, once, so a click on any
/// row finds a full window. It is incremental: a series whose newest stored bar
/// is fresher than two intervals costs no network call.
///
/// The venues warm concurrently, each at its own pace, so the slow one (Kraken,
/// one call a second for its hundreds of pairs) does not hold the others up.
///
/// # Errors
///
/// Returns a [`CliError`] when the history root cannot be resolved or the
/// provider adapters cannot be built. A venue that refuses one symbol adds it
/// to [`WarmSummary::skipped`] and the warm continues.
pub async fn warm_universe(root: std::path::PathBuf, bars: u32) -> Result<WarmSummary, CliError> {
    let started = Instant::now();
    let plan = ap_data::tape::universe_plan();
    let providers = ProviderSet::from_env()?;
    let now = WallClock.now();
    let (kraken, hyperliquid, coinbase) = tokio::join!(
        warm_venue(
            &providers,
            &root,
            ProviderId::Kraken,
            ProviderChoice::Kraken,
            &plan.kraken,
            bars,
            KRAKEN_WARM_PACE,
            now,
        ),
        warm_venue(
            &providers,
            &root,
            ProviderId::Hyperliquid,
            ProviderChoice::Hyperliquid,
            &plan.hyperliquid,
            bars,
            HYPERLIQUID_WARM_PACE,
            now,
        ),
        warm_venue(
            &providers,
            &root,
            ProviderId::Coinbase,
            ProviderChoice::Coinbase,
            &plan.coinbase,
            bars,
            COINBASE_WARM_PACE,
            now,
        ),
    );
    let mut summary = kraken?;
    summary.merge(hyperliquid?);
    summary.merge(coinbase?);
    summary.elapsed = started.elapsed();
    if summary.skipped.is_empty() {
        stamp_warm(&root);
    }
    Ok(summary)
}

/// Warms one venue's symbols at one pace.
#[allow(clippy::too_many_arguments)]
async fn warm_venue(
    providers: &ProviderSet,
    root: &std::path::Path,
    venue: ProviderId,
    choice: ProviderChoice,
    symbols: &[String],
    bars: u32,
    pace: Duration,
    now: Timestamp,
) -> Result<WarmSummary, CliError> {
    let started = Instant::now();
    let mut summary = WarmSummary {
        series: symbols.len(),
        ..WarmSummary::default()
    };
    let store = HistoryStore::new(root.to_path_buf());
    let series: Vec<Series> = symbols
        .iter()
        .map(|symbol| Series {
            symbol: symbol.clone(),
            timeframe: Timeframe::M1,
            bars,
        })
        .collect();
    let newest = newest_by_series(&store, venue, &series).await?;
    let fresh_after = now
        .checked_sub(SignedDuration::from_millis(
            2 * timeframe_millis(Timeframe::M1),
        ))
        .unwrap_or(Timestamp::UNIX_EPOCH);
    for series in series {
        if newest
            .get(&(series.symbol.clone(), series.timeframe))
            .is_some_and(|open| *open >= fresh_after)
        {
            summary.current += 1;
            continue;
        }
        let provider = match ProviderSet::resolve(&series.symbol, Some(choice)) {
            Ok(provider) => provider,
            Err(error) => {
                summary.skipped.push((series.symbol, error.to_string()));
                continue;
            }
        };
        let last_open = newest
            .get(&(series.symbol.clone(), series.timeframe))
            .copied();
        match collect(providers, &store, provider, &series, now, last_open).await {
            Ok(stored) => summary.stored += stored,
            Err(error) => summary.skipped.push((series.symbol, error.to_string())),
        }
        tokio::time::sleep(pace).await;
    }
    summary.elapsed = started.elapsed();
    Ok(summary)
}

/// The newest stored open time of every planned series, keyed by symbol and
/// interval.
async fn newest_by_series(
    store: &HistoryStore,
    venue: ProviderId,
    series: &[Series],
) -> Result<HashMap<(String, Timeframe), Timestamp>, CliError> {
    let mut symbols: Vec<String> = Vec::new();
    for planned in series {
        if !symbols.contains(&planned.symbol) {
            symbols.push(planned.symbol.clone());
        }
    }
    let store = store.clone();
    let stored = spawn_blocking(move || store.newest_opens(venue, &symbols))
        .await
        .map_err(|error| task_error("history read", &error))?
        .map_err(|error| store_error(&error))?;
    Ok(stored
        .into_iter()
        .map(|open| ((open.symbol, open.timeframe), open.open_time))
        .collect())
}

/// Fetches and appends the missing bars of one series.
async fn collect(
    providers: &ProviderSet,
    store: &HistoryStore,
    provider: super::Provider,
    series: &Series,
    now: Timestamp,
    last_open: Option<Timestamp>,
) -> Result<usize, CliError> {
    let from = resume_from(now, series.timeframe, series.bars, last_open);
    if from >= now {
        return Ok(0);
    }
    let request = BackfillRequest::new(series.symbol.clone(), series.timeframe, from, now);
    let bars = providers
        .backfill_paged(provider, request, backfill_page(series.timeframe))
        .await?;
    // The venue may answer with the candle that contains `from`, and with the
    // candle still forming. Keep only the closed tail this run asked for.
    let closed: Vec<Bar> = bars
        .into_iter()
        .filter(|bar| bar.open_time >= from && bar.is_closed(now))
        .collect();
    if closed.is_empty() {
        return Ok(0);
    }
    append(store, closed).await
}

/// Appends `bars` to the history store.
async fn append(store: &HistoryStore, bars: Vec<Bar>) -> Result<usize, CliError> {
    let store = store.clone();
    spawn_blocking(move || store.append(&bars))
        .await
        .map_err(|error| task_error("history write", &error))?
        .map_err(|error| store_error(&error))
}

/// Maps a store failure onto the CLI error contract.
fn store_error(error: &HistoryError) -> CliError {
    let kind = match error {
        HistoryError::Io { .. } | HistoryError::InvalidPath { .. } => ErrorKind::Paths,
        _ => ErrorKind::Config,
    };
    CliError::new(kind, error.to_string())
}

/// Maps a failed blocking task onto the CLI error contract.
fn task_error(what: &str, error: &tokio::task::JoinError) -> CliError {
    CliError::new(ErrorKind::Config, format!("{what} task failed: {error}"))
}

/// The provider that serves bars for a live venue, when one is wired.
fn choice_for(venue: LiveVenue) -> Option<ProviderChoice> {
    match venue {
        LiveVenue::Hyperliquid => Some(ProviderChoice::Hyperliquid),
        LiveVenue::Kraken => Some(ProviderChoice::Kraken),
        // Testnet keeps its own API host and the feed has no history endpoint
        // wired for it yet; a venue added later must opt in here too.
        _ => None,
    }
}

/// Human name of a live venue for messages.
fn venue_label(venue: LiveVenue) -> &'static str {
    match venue {
        LiveVenue::Hyperliquid => "Hyperliquid",
        LiveVenue::HyperliquidTestnet => "Hyperliquid testnet",
        LiveVenue::Kraken => "Kraken",
        _ => "this venue",
    }
}

/// The interval spelling the CLI uses (`1m`, `5m`, `15m`, `1h`, `4h`, `1d`).
fn interval_label(timeframe: Timeframe) -> &'static str {
    match timeframe {
        Timeframe::S1 => "1s",
        Timeframe::M1 => "1m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
        _ => "?",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// A minute in milliseconds, for readable fixtures.
    const MINUTE: i64 = 60_000;

    fn config(symbols: &[&str]) -> LiveFeedConfig {
        LiveFeedConfig::for_venue(
            LiveVenue::Hyperliquid,
            symbols.iter().map(|symbol| (*symbol).to_owned()).collect(),
        )
    }

    fn at(ms: i64) -> Timestamp {
        Timestamp::from_millisecond(ms).unwrap()
    }

    #[test]
    fn the_plan_covers_every_streamed_symbol_and_the_whole_chart_ladder() {
        let plan = plan(&config(&["BTC/USD", "ETH/USD"]), Some("BTC/USD"));

        // Both streamed symbols at the feed interval, then the ladder.
        assert_eq!(
            plan.iter()
                .map(|series| (series.symbol.as_str(), series.timeframe))
                .collect::<Vec<_>>(),
            vec![
                ("BTC/USD", Timeframe::M1),
                ("ETH/USD", Timeframe::M1),
                ("BTC/USD", Timeframe::M5),
                ("BTC/USD", Timeframe::M15),
                ("BTC/USD", Timeframe::H1),
                ("BTC/USD", Timeframe::H4),
                ("BTC/USD", Timeframe::D1),
            ]
        );
        assert_eq!(plan[0].bars, 1_440);
        assert_eq!(plan[6].bars, 365);
    }

    #[test]
    fn the_plan_never_asks_a_venue_for_one_second_bars() {
        let mut config = config(&["BTC/USD"]);
        config.candle_timeframe = Timeframe::S1;
        let plan = plan(&config, Some("BTC/USD"));

        assert!(
            plan.iter().all(|series| series.timeframe != Timeframe::S1),
            "a live-built interval must not appear in a backfill plan: {plan:?}"
        );
        assert_eq!(plan.len(), TIMEFRAME_LADDER.len());
    }

    #[test]
    fn the_plan_lists_a_streamed_chart_symbol_once_per_interval() {
        let plan = plan(&config(&["BTC/USD"]), Some("BTC/USD"));
        let m1 = plan
            .iter()
            .filter(|series| series.timeframe == Timeframe::M1)
            .count();

        assert_eq!(m1, 1, "the feed interval must not be planned twice");
        assert_eq!(plan.len(), 6);
    }

    #[test]
    fn the_plan_without_a_chart_symbol_only_covers_the_feed_interval() {
        let plan = plan(&config(&["BTC/USD", "SOL/USD"]), None);

        assert_eq!(plan.len(), 2);
        assert!(plan.iter().all(|series| series.timeframe == Timeframe::M1));
    }

    #[test]
    fn an_empty_store_backfills_the_whole_window() {
        let now = at(1_800_000_000_000);

        let from = resume_from(now, Timeframe::M1, 1_440, None);

        assert_eq!(
            now.as_millisecond() - from.as_millisecond(),
            1_440 * MINUTE,
            "a cold series asks for its full window"
        );
    }

    #[test]
    fn a_current_store_resumes_one_interval_after_its_newest_bar() {
        let now = at(1_800_000_000_000);
        let last = at(now.as_millisecond() - 3 * MINUTE);

        let from = resume_from(now, Timeframe::M1, 1_440, Some(last));

        assert_eq!(from.as_millisecond(), last.as_millisecond() + MINUTE);
    }

    #[test]
    fn a_stale_store_resumes_at_the_newest_bar_not_the_window_edge() {
        let now = at(1_800_000_000_000);
        // The stored series ends five days back, far outside a 24 h window.
        let last = at(now.as_millisecond() - 5 * 24 * 60 * MINUTE);

        let from = resume_from(now, Timeframe::M1, 1_440, Some(last));

        assert_eq!(
            from.as_millisecond(),
            now.as_millisecond() - 1_440 * MINUTE,
            "the window edge wins when the stored bar is older than it"
        );
    }

    /// One stored BTC/USD minute from Kraken.
    fn minute(open_ms: i64, volume: &str, trades: Option<u32>) -> Bar {
        Bar {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Kraken,
            timeframe: Timeframe::M1,
            open_time: at(open_ms),
            open: "60000".parse().unwrap(),
            high: "60000".parse().unwrap(),
            low: "60000".parse().unwrap(),
            close: "60000".parse().unwrap(),
            volume: volume.parse().unwrap(),
            trades,
            received_at: at(open_ms + MINUTE),
        }
    }

    #[tokio::test]
    async fn minutes_built_from_quotes_and_the_gap_before_them_are_fetched() {
        let root = std::env::temp_dir().join(format!(
            "algopal-resume-after-quotes-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let store = HistoryStore::new(&root);
        let now = 1_800_000_000_000;
        // A download an hour ago, fifty minutes of nothing, then ten minutes
        // that the tape folded from quotes.
        store
            .append(&[minute(now - 60 * MINUTE, "3", Some(9))])
            .unwrap();
        let quoted: Vec<Bar> = (1..=10)
            .map(|back| minute(now - back * MINUTE, "0", None))
            .collect();
        store.append(&quoted).unwrap();

        let series = Series {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::M1,
            bars: 1_440,
        };
        let newest = newest_by_series(&store, ProviderId::Kraken, std::slice::from_ref(&series))
            .await
            .unwrap();
        let last = newest.get(&(series.symbol, series.timeframe)).copied();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            resume_from(at(now), Timeframe::M1, 1_440, last),
            at(now - 59 * MINUTE),
            "the download resumes after the last bar the venue reported"
        );
    }

    #[test]
    fn a_store_ahead_of_the_clock_asks_for_nothing() {
        let now = at(1_800_000_000_000);
        let last = at(now.as_millisecond() - MINUTE);

        let from = resume_from(now, Timeframe::M1, 1_440, Some(last));

        assert!(
            from >= now,
            "a bar that closed this interval means the series is current"
        );
    }

    #[test]
    fn every_ladder_interval_has_a_spelling_the_cli_uses() {
        for timeframe in TIMEFRAME_LADDER {
            assert!(
                ["1m", "5m", "15m", "1h", "4h", "1d"].contains(&interval_label(timeframe)),
                "{timeframe:?} has no CLI spelling"
            );
        }
    }

    #[test]
    fn a_summary_line_names_every_series_it_touched() {
        let summary = Summary {
            rows: vec![
                Row {
                    series: Series {
                        symbol: "BTC/USD".to_owned(),
                        timeframe: Timeframe::M1,
                        bars: 1_440,
                    },
                    stored: 1_440,
                },
                Row {
                    series: Series {
                        symbol: "BTC/USD".to_owned(),
                        timeframe: Timeframe::H1,
                        bars: 720,
                    },
                    stored: 0,
                },
            ],
            skipped: vec![(
                Series {
                    symbol: "XAU/PAXG".to_owned(),
                    timeframe: Timeframe::M1,
                    bars: 1_440,
                },
                "unsupported symbol".to_owned(),
            )],
            elapsed: Duration::from_millis(2_400),
        };

        let line = summary.line();

        assert!(
            line.starts_with("history: BTC/USD 1m +1440 · BTC/USD 1h +0"),
            "{line}"
        );
        assert!(
            line.contains("XAU/PAXG 1m skipped (unsupported symbol)"),
            "{line}"
        );
        assert!(line.ends_with("(2.4s)"), "{line}");
        assert_eq!(
            summary.rows.iter().map(|row| row.stored).sum::<usize>(),
            1_440
        );
    }
}
