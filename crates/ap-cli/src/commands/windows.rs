//! The closed bars a bot has not seen (B-66, B-68).
//!
//! A bot decides on a window of closed bars that lives in memory. One that has
//! just been started or resumed, or that came back with the daemon, knows nothing
//! about the market before that moment, while its backtest does. One that was
//! running while the computer slept or the feed was down has a hole in its window.
//! When the daemon has a live feed it therefore hands such a bot the bars it
//! missed: those in the history store, and from the feed's own venue the ones the
//! store lacks.
//!
//! - The bars end where the bot's live bars begin. The engine puts them in front
//!   and evaluates none of them, so a bar that closed while the bot was off never
//!   causes an order.
//! - The store is usually behind, because a daemon does not write history. What
//!   is fetched is stored, so a later start or a backtest finds it.
//! - A bar the venue does not have either is a gap in its market, as it is in a
//!   backtest. A bar that closed a moment ago may only be late, so that one is
//!   asked for again.

use std::collections::BTreeMap;
use std::time::Duration;

use ap_core::enums::ProviderId;
use ap_core::types::Candle;
use ap_data::{BackfillRequest, Bar, HistoryError, HistoryQuery, HistoryStore, timeframe_millis};
use ap_engine::UnfilledSeries;
use jiff::{SignedDuration, Timestamp};
use tokio::task::spawn_blocking;

use crate::cli::ProviderChoice;
use crate::error::CliError;

use super::backtest::candle_from_bar;
use super::feed::FeedVenue;
use super::{ProviderSet, backfill_page, discover_history_root};

/// How often the venue is asked for the newest closed bar before it is taken for
/// one that never traded.
const NEWEST_BAR_TRIES: u32 = 3;

/// Wait between those requests.
const NEWEST_BAR_PAUSE: Duration = Duration::from_secs(1);

/// Where one feed's bots get their past from.
#[derive(Debug)]
pub(super) struct Windows {
    venue: ProviderId,
    choice: ProviderChoice,
    providers: ProviderSet,
    store: HistoryStore,
}

impl Windows {
    /// The history of the venue that `feed` streams from.
    ///
    /// # Errors
    ///
    /// Returns a [`CliError`] when no history endpoint is wired for the venue, the
    /// history root cannot be resolved, or the venue adapters cannot be built.
    pub(super) fn for_feed(feed: FeedVenue) -> Result<Self, CliError> {
        let choice = match feed {
            FeedVenue::Hyperliquid => ProviderChoice::Hyperliquid,
            FeedVenue::Kraken => ProviderChoice::Kraken,
            // Its prices are its own, so mainnet bars would not continue them.
            FeedVenue::HyperliquidTestnet => {
                return Err(CliError::validation(
                    "venue",
                    format!("{} has no history endpoint wired", feed.label()),
                ));
            }
        };
        Ok(Self::new(
            choice,
            ProviderSet::from_env()?,
            HistoryStore::new(discover_history_root()?),
        ))
    }

    /// The history of `choice`, read from `store` and fetched through `providers`.
    pub(super) fn new(choice: ProviderChoice, providers: ProviderSet, store: HistoryStore) -> Self {
        let venue = match choice {
            ProviderChoice::Kraken => ProviderId::Kraken,
            ProviderChoice::Hyperliquid => ProviderId::Hyperliquid,
            ProviderChoice::Coinbase => ProviderId::Coinbase,
            ProviderChoice::Yahoo => ProviderId::YahooFinance,
        };
        Self {
            venue,
            choice,
            providers,
            store,
        }
    }

    /// The venue the bars come from.
    pub(super) const fn venue(&self) -> ProviderId {
        self.venue
    }

    /// The bars of `series` that closed before its live bars begin, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a [`CliError`] when bars are missing from the store and the venue
    /// cannot be asked for them.
    pub(super) async fn closed_before(
        &self,
        series: &UnfilledSeries,
    ) -> Result<Vec<Candle>, CliError> {
        let opens = expected_opens(series);
        let (Some(oldest), Some(newest)) = (opens.first(), opens.last()) else {
            return Ok(Vec::new());
        };
        let mut bars = self.stored(series, *oldest).await;
        let mut from = opens.iter().find(|open| !bars.contains_key(open));
        let mut tries = 0;
        while let Some(start) = from {
            let provider = ProviderSet::resolve(&series.symbol, Some(self.choice))?;
            let request = BackfillRequest::new(
                series.symbol.clone(),
                series.timeframe,
                *start,
                series.until,
            );
            let mut fetched = self
                .providers
                .backfill_paged(provider, request, backfill_page(series.timeframe))
                .await?;
            fetched.retain(|bar| !bars.contains_key(&bar.open_time));
            bars.extend(
                fetched
                    .iter()
                    .map(|bar| (bar.open_time, candle_from_bar(bar))),
            );
            self.keep(fetched).await;

            tries += 1;
            if bars.contains_key(newest) || tries == NEWEST_BAR_TRIES {
                break;
            }
            tokio::time::sleep(NEWEST_BAR_PAUSE).await;
            from = Some(newest);
        }
        Ok(bars.into_values().collect())
    }

    /// The venue's bars the store holds from `start` on, by open time.
    ///
    /// A store that cannot be read is an empty one here: the venue has the bars.
    async fn stored(
        &self,
        series: &UnfilledSeries,
        start: Timestamp,
    ) -> BTreeMap<Timestamp, Candle> {
        let query = HistoryQuery::new(series.symbol.clone(), series.timeframe, start, series.until)
            .with_venue(self.venue);
        let mut bars = self
            .blocking("read", move |store| store.query(&query))
            .await
            .unwrap_or_default();
        // One open time can be stored twice. The row received last wins.
        bars.sort_by_key(|bar| (bar.open_time, bar.received_at));
        bars.iter()
            .map(|bar| (bar.open_time, candle_from_bar(bar)))
            .collect()
    }

    /// Adds `bars` to the store. The bot has them already, so a store that cannot
    /// be written only costs the next start another request.
    async fn keep(&self, bars: Vec<Bar>) {
        if !bars.is_empty() {
            self.blocking("write", move |store| store.append(&bars))
                .await;
        }
    }

    /// Runs one store operation off the async threads and logs its failure.
    async fn blocking<T: Send + 'static>(
        &self,
        what: &'static str,
        operation: impl FnOnce(&HistoryStore) -> Result<T, HistoryError> + Send + 'static,
    ) -> Option<T> {
        let store = self.store.clone();
        let reason = match spawn_blocking(move || operation(&store)).await {
            Ok(Ok(value)) => return Some(value),
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        tracing::warn!(%reason, "history {what} failed");
        None
    }
}

/// The open time of every bar in the window, oldest first, whether or not the
/// market traded in it.
fn expected_opens(series: &UnfilledSeries) -> Vec<Timestamp> {
    let width = timeframe_millis(series.timeframe);
    (1..=i64::try_from(series.bars).unwrap_or(i64::MAX))
        .rev()
        .filter_map(|back| {
            let before = SignedDuration::from_millis(width.checked_mul(back)?);
            series.until.checked_sub(before).ok()
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub(super) mod tests {
    use std::path::PathBuf;

    use ap_core::enums::Timeframe;
    use serde_json::{Value, json};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    use super::*;

    const MINUTE: i64 = 60_000;

    /// The start of the current minute: every bar before it has closed.
    fn this_minute() -> Timestamp {
        ap_engine::bars::bucket_start(Timestamp::now(), MINUTE)
    }

    fn back(from: Timestamp, minutes: i64) -> Timestamp {
        from.checked_sub(SignedDuration::from_mins(minutes))
            .unwrap()
    }

    /// A market that fell ten dollars a minute down to 53,000 at `until`.
    fn price(until: Timestamp, open: i64) -> i64 {
        53_000 + (until.as_millisecond() - open) / MINUTE * 10
    }

    /// Hyperliquid's candles for the range a request asks for, without those that
    /// open one of `absent` minutes before `until`.
    fn candles(request: &Request, until: Timestamp, absent: &[i64]) -> Value {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let edge = |key: &str| body["req"][key].as_i64().unwrap();
        (edge("startTime")..edge("endTime"))
            .step_by(60_000)
            .filter(|open| !absent.contains(&((until.as_millisecond() - open) / MINUTE)))
            .map(|open| {
                let price = price(until, open).to_string();
                json!({
                    "t": open, "T": open + MINUTE - 1, "s": "BTC", "i": "1m",
                    "o": price, "h": price, "l": price, "c": price, "v": "1.5", "n": 3,
                })
            })
            .collect()
    }

    /// Adds an answer that lacks the `absent` minutes, for `times` requests.
    async fn answer(server: &MockServer, until: Timestamp, absent: &'static [i64], times: u64) {
        Mock::given(method("POST"))
            .and(path("/info"))
            .respond_with(move |request: &Request| {
                ResponseTemplate::new(200).set_body_json(candles(request, until, absent))
            })
            .up_to_n_times(times)
            .mount(server)
            .await;
    }

    /// A venue that has every minute up to now, for tests of the daemon.
    pub(in crate::commands) async fn falling_market() -> MockServer {
        let server = MockServer::start().await;
        answer(&server, this_minute(), &[], 1_000).await;
        server
    }

    /// The history of `server`, with its store under `root`.
    pub(in crate::commands) fn windows(server: &MockServer, root: &std::path::Path) -> Windows {
        Windows::new(
            ProviderChoice::Hyperliquid,
            ProviderSet::with_base_urls(server.uri(), server.uri()).unwrap(),
            HistoryStore::new(root.join("history")),
        )
    }

    /// A directory that is removed with the test.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("algopal-window-tests/{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ten_minutes(until: Timestamp) -> UnfilledSeries {
        UnfilledSeries {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::M1,
            bars: 10,
            until,
        }
    }

    /// How many minutes before `until` each bar opened.
    fn minutes(until: Timestamp, bars: &[Candle]) -> Vec<i64> {
        bars.iter()
            .map(|bar| (until.as_millisecond() - bar.time.as_millisecond()) / MINUTE)
            .collect()
    }

    /// What `server` was asked for, as minutes before `until`.
    pub(in crate::commands) async fn asked(
        server: &MockServer,
        until: Timestamp,
    ) -> Vec<(i64, i64)> {
        let requests = server.received_requests().await.unwrap();
        requests
            .iter()
            .map(|request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let before = |key: &str| {
                    (until.as_millisecond() - body["req"][key].as_i64().unwrap()) / MINUTE
                };
                (before("startTime"), before("endTime"))
            })
            .collect()
    }

    #[tokio::test]
    async fn the_store_is_read_first_and_only_what_it_lacks_is_fetched() {
        let scratch = Scratch::new("store-first");
        let until = this_minute();
        let server = MockServer::start().await;
        answer(&server, until, &[], 1_000).await;
        let windows = windows(&server, &scratch.0);

        // Minute 8 was never stored and the last daemon stopped five minutes ago.
        // Minute 10 is stored twice, and the later copy counts.
        let stored = |minute: i64, price: &str, received: Timestamp| Bar {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Hyperliquid,
            timeframe: Timeframe::M1,
            open_time: back(until, minute),
            open: price.parse().unwrap(),
            high: price.parse().unwrap(),
            low: price.parse().unwrap(),
            close: price.parse().unwrap(),
            volume: "2".parse().unwrap(),
            trades: Some(4),
            received_at: received,
        };
        let old = [
            stored(10, "2", back(until, 1)),
            stored(10, "1", back(until, 2)),
            stored(9, "1", until),
            stored(7, "1", until),
            stored(6, "1", until),
        ];
        windows.store.append(&old).unwrap();

        let bars = windows.closed_before(&ten_minutes(until)).await.unwrap();
        assert_eq!(minutes(until, &bars), [10, 9, 8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(asked(&server, until).await, [(8, 0)]);
        assert_eq!(bars[0].close.to_string(), "2");
        assert_eq!(bars[2].close.to_string(), "53080");
        assert_eq!(bars[3].close.to_string(), "1", "stored bars are kept");

        // The next start finds all of it.
        let again = windows.closed_before(&ten_minutes(until)).await.unwrap();
        assert_eq!(again, bars);
        assert_eq!(asked(&server, until).await.len(), 1, "no second request");
    }

    #[tokio::test]
    async fn a_late_bar_is_asked_for_again_and_a_quiet_minute_is_not() {
        let scratch = Scratch::new("late");
        let until = this_minute();
        let server = MockServer::start().await;
        answer(&server, until, &[4, 1], 1).await;
        answer(&server, until, &[4], 1_000).await;
        let windows = windows(&server, &scratch.0);

        let bars = windows.closed_before(&ten_minutes(until)).await.unwrap();
        assert_eq!(minutes(until, &bars), [10, 9, 8, 7, 6, 5, 3, 2, 1]);
        assert_eq!(asked(&server, until).await, [(10, 0), (1, 0)]);
    }

    #[tokio::test]
    async fn a_venue_that_fails_gives_no_past_at_all() {
        let scratch = Scratch::new("down");
        let until = this_minute();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let windows = windows(&server, &scratch.0);
        assert!(windows.closed_before(&ten_minutes(until)).await.is_err());
    }

    #[test]
    fn a_testnet_feed_does_not_borrow_mainnet_bars() {
        let error = Windows::for_feed(FeedVenue::HyperliquidTestnet).unwrap_err();
        assert!(error.to_string().contains("testnet"), "{error}");
    }
}
