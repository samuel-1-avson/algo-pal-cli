//! Locally built 1 s series for the live preview (P5c-T06, D-074).
//!
//! No venue serves `S1` history — the backfill planner refuses it — so the
//! preview synthesises the interval from the trade prints it already streams.
//! One [`BarBuilder`] per `(symbol, venue)` opens a bucket on the whole second,
//! folds every trade into it, and hands the finished bar out when the first
//! trade of the next second arrives. A bucket therefore never closes early: a
//! quiet second simply stays open until a trade proves it is over.
//!
//! Closed bars are shown to the chart *and* appended to the local history
//! store, so the next session's `:candles … --tf 1s` opens with the series the
//! previous session built. The writer is the only process that writes `S1`
//! rows: a bar is enqueued exactly once, by the builder that closed it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ap_core::enums::{ProviderId, Timeframe};
use ap_data::bar_builder::{BarBuilder, BarBuilderConfig};
use ap_data::history::BarSource;
use ap_data::session::SessionId;
use ap_data::{Bar, DataError, HistoryStore, Trade};
use tokio::sync::mpsc as tokio_mpsc;

use crate::action::Action;
use crate::widgets::toast::ToastSeverity;

/// How long the writer buffers before appending what it has.
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
/// How many bars one Parquet append may carry.
/// Hard cap on buffered rows, whatever the interval.
///
/// The cap exists to bound memory, not to pace the disk: one append writes one
/// Parquet part per `(venue, symbol, timeframe, month)` partition, so a writer
/// that carries the universe must be paced by its [`S1Writer::spawn_for_with_flush`]
/// interval alone. Flushing a whole universe on a small row count would leave
/// thousands of parts a day (D-089).
const FLUSH_BATCH: usize = 200_000;

/// Builds one live 1 s bucket per `(symbol, venue)` from the trade stream.
///
/// Every venue the preview streams today quotes crypto, which trades around
/// the clock, so all buckets use [`SessionId::Crypto24x7`]. A future live venue
/// with a daily break needs its own session per family; the key already keeps
/// venues apart, so only the session choice would change.
#[derive(Debug, Default)]
pub struct LocalS1 {
    builders: BTreeMap<(String, ProviderId), BarBuilder>,
}

impl LocalS1 {
    /// An empty builder: the first trade of each series opens its first bucket.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Folds one trade in, returning the bar its arrival closed — if any.
    ///
    /// A trade inside the bucket's own second returns `None`; only a trade that
    /// belongs to the next second closes the previous bucket, so a bar is never
    /// emitted before its grid boundary.
    ///
    /// # Errors
    ///
    /// Returns [`DataError`] when the configured session cannot be resolved or
    /// the print disagrees with the builder it was routed to.
    pub fn on_trade(&mut self, trade: &Trade) -> Result<Option<Bar>, DataError> {
        let key = (trade.symbol.clone(), trade.venue);
        if !self.builders.contains_key(&key) {
            let config = BarBuilderConfig::new(
                trade.symbol.clone(),
                trade.venue,
                Timeframe::S1,
                SessionId::Crypto24x7,
            );
            self.builders.insert(key.clone(), BarBuilder::new(config)?);
        }
        let Some(builder) = self.builders.get_mut(&key) else {
            return Ok(None);
        };
        builder.push_trade(trade)
    }

    /// The number of series currently building a bucket.
    #[must_use]
    pub fn series(&self) -> usize {
        self.builders.len()
    }
}

/// Appends closed local bars to the history store on its own thread.
///
/// Bars are buffered until the writer's interval elapses (or the memory cap of
/// [`FLUSH_BATCH`] rows is reached) and appended as one batch, so a stream of
/// 1 s bars costs one small write a second rather than one per bar, and a
/// universe writer costs one part per symbol per hour. [`Self::finish`] drains the buffer before
/// the thread exits; the first failed append is reported once as an error
/// toast, because a read-only preview must keep running when the disk does not.
#[derive(Debug)]
pub struct S1Writer {
    sender: Sender<Bar>,
    handle: Option<JoinHandle<()>>,
}

impl S1Writer {
    /// Spawns the writer for the history store rooted at `root`.
    ///
    /// `notices` receives one error toast when a store append fails; pass
    /// `None` in tests and in contexts with no action channel.
    #[must_use]
    pub fn spawn(root: PathBuf, notices: Option<tokio_mpsc::Sender<Action>>) -> Self {
        Self::spawn_for(root, notices, "Local 1 s bars")
    }

    /// Spawns the writer with a label for its failure toasts.
    ///
    /// The machinery is the same for any closed-bar series: the local 1 s build
    /// written by the trade stream, and the venue's candle frames that the live
    /// feed streams for the session's symbols.
    #[must_use]
    pub fn spawn_for(
        root: PathBuf,
        notices: Option<tokio_mpsc::Sender<Action>>,
        label: &'static str,
    ) -> Self {
        Self::spawn_for_with_flush(root, notices, label, FLUSH_INTERVAL, BarSource::Venue)
    }

    /// Spawns the writer, buffering for at most `flush_interval` per append.
    ///
    /// One append writes one Parquet part per `(venue, symbol, timeframe,
    /// month)` partition, so a writer that carries a whole universe must flush
    /// on a much longer interval than a single series: an hourly flush writes
    /// one small part per symbol per hour instead of one per second.
    ///
    /// `source` says what the bars are: the tape's are folded from quotes and
    /// must not be stored as venue history (AP-010).
    #[must_use]
    pub fn spawn_for_with_flush(
        root: PathBuf,
        notices: Option<tokio_mpsc::Sender<Action>>,
        label: &'static str,
        flush_interval: Duration,
        source: BarSource,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let announce = notices.clone();
        let handle = thread::Builder::new()
            .name("ap-bar-writer".to_owned())
            .spawn(move || {
                let sink = Sink {
                    store: HistoryStore::new(root),
                    source,
                    notices,
                    label,
                };
                run_writer(&sink, &receiver, flush_interval);
            });
        match handle {
            Ok(handle) => Self {
                sender,
                handle: Some(handle),
            },
            Err(error) => {
                if let Some(actions) = announce {
                    let _ = actions.try_send(Action::Notify {
                        severity: ToastSeverity::Error,
                        message: format!("{label} cannot be saved: {error}"),
                    });
                }
                Self {
                    sender,
                    handle: None,
                }
            }
        }
    }

    /// Queues one closed bar for the next append.
    ///
    /// A dropped receiver means the writer thread is gone; the bar is then
    /// lost from disk but the caller keeps streaming, as a preview must.
    pub fn enqueue(&self, bar: Bar) {
        let _ = self.sender.send(bar);
    }

    /// Stops the writer, flushing everything still buffered.
    pub fn finish(mut self) {
        drop(self.sender);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Where a writer's bars go, and who hears about it when they cannot.
struct Sink {
    store: HistoryStore,
    source: BarSource,
    notices: Option<tokio_mpsc::Sender<Action>>,
    label: &'static str,
}

/// The writer thread body: buffer, flush on the interval or the batch size,
/// and drain once the sender is dropped.
fn run_writer(sink: &Sink, receiver: &Receiver<Bar>, flush_interval: Duration) {
    let mut pending: Vec<Bar> = Vec::new();
    let mut reported = false;
    // The deadline is wall time since the last append, not time since the last
    // bar: a universe closes bars every second, so an idle timeout would never
    // fire and the batch cap would do all the pacing.
    let mut deadline = Instant::now() + flush_interval;
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(wait) {
            Ok(bar) => {
                pending.push(bar);
                if pending.len() >= FLUSH_BATCH {
                    flush(sink, &mut pending, &mut reported);
                    deadline = Instant::now() + flush_interval;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                flush(sink, &mut pending, &mut reported);
                deadline = Instant::now() + flush_interval;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    flush(sink, &mut pending, &mut reported);
}

/// Appends the buffer, reporting the first failure and dropping the rows.
fn flush(sink: &Sink, pending: &mut Vec<Bar>, reported: &mut bool) {
    if pending.is_empty() {
        return;
    }
    let batch = std::mem::take(pending);
    let Err(error) = sink.store.append_from(sink.source, &batch) else {
        return;
    };
    if *reported {
        return;
    }
    *reported = true;
    if let Some(actions) = &sink.notices {
        let _ = actions.try_send(Action::Notify {
            severity: ToastSeverity::Error,
            message: format!("{} are not being saved: {error}", sink.label),
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp
    )]

    use jiff::Timestamp;

    use super::*;

    fn instant(ms: i64) -> Timestamp {
        Timestamp::from_millisecond(ms).expect("timestamps")
    }

    fn trade(symbol: &str, at_ms: i64, price: &str) -> Trade {
        Trade {
            symbol: symbol.to_owned(),
            venue: ProviderId::Hyperliquid,
            price: price.parse().expect("price"),
            qty: "2".parse().expect("qty"),
            side: None,
            trade_id: None,
            venue_time: Some(instant(at_ms)),
            received_at: instant(at_ms),
            sequence: None,
        }
    }

    #[test]
    fn a_tape_writer_never_stores_a_quoted_bar_as_venue_history() {
        let mut series = LocalS1::new();
        series.on_trade(&trade("BTC/USD", 10_000, "100")).unwrap();
        let bar = series
            .on_trade(&trade("BTC/USD", 11_000, "101"))
            .unwrap()
            .expect("the bar closes");

        for (source, apart) in [(BarSource::Ticker, true), (BarSource::Venue, false)] {
            let root = std::env::temp_dir()
                .join(format!("ap-tui-writer-{source:?}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let writer = S1Writer::spawn_for_with_flush(
                root.clone(),
                None,
                "Tape bars",
                Duration::from_secs(60),
                source,
            );
            writer.enqueue(bar.clone());
            writer.finish();

            let under_ticker = root.join("source=TICKER").is_dir();
            let under_venue = root.join("venue=HYPERLIQUID").is_dir();
            let _ = std::fs::remove_dir_all(&root);
            assert_eq!(under_ticker, apart, "{source:?} under source=TICKER");
            assert_eq!(under_venue, !apart, "{source:?} under venue=HYPERLIQUID");
        }
    }

    #[test]
    fn a_one_second_bucket_closes_on_the_next_second_and_never_early() {
        let mut series = LocalS1::new();
        assert!(
            series
                .on_trade(&trade("BTC/USD", 10_000, "100"))
                .unwrap()
                .is_none()
        );
        assert!(
            series
                .on_trade(&trade("BTC/USD", 10_400, "102"))
                .unwrap()
                .is_none()
        );
        assert!(
            series
                .on_trade(&trade("BTC/USD", 10_999, "101"))
                .unwrap()
                .is_none(),
            "a trade three milliseconds before the boundary must not close the bar"
        );

        let bar = series
            .on_trade(&trade("BTC/USD", 11_001, "99"))
            .unwrap()
            .expect("the next second closes the bar");
        assert_eq!(bar.timeframe, Timeframe::S1);
        assert_eq!(bar.open_time.as_millisecond(), 10_000);
        assert_eq!(bar.open.to_string(), "100");
        assert_eq!(bar.high.to_string(), "102");
        assert_eq!(bar.low.to_string(), "100");
        assert_eq!(bar.close.to_string(), "101");
        assert_eq!(bar.volume.to_string(), "6");
        assert_eq!(bar.trades, Some(3));
    }

    #[test]
    fn every_series_keeps_its_own_bucket() {
        let mut series = LocalS1::new();
        series.on_trade(&trade("BTC/USD", 20_000, "100")).unwrap();
        series.on_trade(&trade("ETH/USD", 20_100, "200")).unwrap();

        let closed = series.on_trade(&trade("BTC/USD", 21_000, "101")).unwrap();
        assert_eq!(closed.expect("BTC closes").symbol, "BTC/USD");
        assert_eq!(series.series(), 2);
        let eth_closed = series
            .on_trade(&trade("ETH/USD", 21_050, "201"))
            .unwrap()
            .expect("the 21 s ETH trade closes ETH's 20 s bucket");
        assert_eq!(eth_closed.symbol, "ETH/USD");
        assert_eq!(eth_closed.open_time.as_millisecond(), 20_000);
        assert_eq!(eth_closed.open.to_string(), "200");
    }
}
