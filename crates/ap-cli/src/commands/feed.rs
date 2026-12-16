//! The daemon's read-only live market feed (P5b-E07).
//!
//! The daemon has always needed somebody else to tell it the price; `mark set`
//! is an operator action, not a market. This module consumes one public venue
//! stream (no API key, no account, no order path) and turns every print into a
//! mark the engine can fold into bars:
//!
//! - A [`Trade`](ap_data::Trade) marks at its price, stamped with its local
//!   receipt time. Receipt time is never ahead of the process clock, so a bar
//!   cannot close early on a venue-stamped future print. It also goes to the
//!   paper venue with its quantity: trades are the only thing that fills a
//!   resting order or triggers a stop there (AP-004).
//! - A [`Tick`](ap_data::Tick) marks only when the venue reports `last`; a
//!   bare bid/ask is a quote, not a print, and the strategy layer already
//!   prices its own book from the quote source.
//! - An order book, whole or as a change to the last one, becomes the depth the
//!   paper venue trades against and the bid and ask the risk checks read
//!   (AP-016).
//! - Closed venue bars are ignored: the engine's own builder is the single
//!   owner of bar boundaries (D-080), and accepting venue bars as well would
//!   let two clocks disagree about the same minute.
//!
//! Marks here are transient quotes, not ledger events: they price positions
//! and feed the bot pump, but they are never written to the audit chain. A
//! soak at trade frequency would otherwise put every print in the ledger.
//!
//! The stream reconnects with bounded exponential backoff and reports its
//! state through `Core::set_feed`, so `daemon status` says `live`, `starting`
//! or `down: <reason>` instead of leaving an operator to read the log.

use std::sync::Arc;
use std::time::Duration;

use ap_core::money::{Price, Qty};
use ap_data::hyperliquid::{HyperliquidWs, WsChannels as HyperliquidChannels};
use ap_data::kraken::{KrakenWs, WsChannels as KrakenChannels};
use ap_data::{BookDelta, BookSnapshot, MarketDataSource, MarketEvent};
use jiff::{SignedDuration, Timestamp};
use tokio::sync::{mpsc, watch};

/// How many events the venue task may queue ahead of the pump.
const FEED_QUEUE: usize = 512;

/// First reconnect delay; doubles up to [`MAX_BACKOFF`].
const FIRST_BACKOFF: Duration = Duration::from_secs(1);

/// Longest reconnect delay, however many attempts failed.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Public venue a daemon feed can stream from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FeedVenue {
    /// Hyperliquid mainnet public WebSocket.
    #[default]
    Hyperliquid,
    /// Hyperliquid testnet public WebSocket.
    HyperliquidTestnet,
    /// Kraken Spot public WebSocket v2.
    Kraken,
}

impl FeedVenue {
    /// Parses a venue selector case-insensitively.
    ///
    /// # Errors
    ///
    /// Returns a readable reason when `raw` is not a supported venue.
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hyperliquid" | "hl" => Ok(Self::Hyperliquid),
            "hyperliquid-testnet" | "hl-testnet" | "testnet" => Ok(Self::HyperliquidTestnet),
            "kraken" | "krk" => Ok(Self::Kraken),
            other => Err(format!(
                "unsupported live venue `{other}`; expected hyperliquid, hl-testnet, or kraken"
            )),
        }
    }

    /// Human-readable label, for `daemon status` and the log.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Hyperliquid => "Hyperliquid",
            Self::HyperliquidTestnet => "Hyperliquid testnet",
            Self::Kraken => "Kraken",
        }
    }

    /// Builds a fresh adapter; each reconnect starts from a clean socket.
    fn source(self) -> Arc<dyn MarketDataSource> {
        match self {
            // Prices, trades and the book, which is each adapter's default set.
            // Naming it keeps a change of default from silently taking the
            // depth away from the paper venue.
            Self::Hyperliquid => {
                Arc::new(HyperliquidWs::new().with_channels(HyperliquidChannels::defaults()))
            }
            Self::HyperliquidTestnet => {
                Arc::new(HyperliquidWs::testnet().with_channels(HyperliquidChannels::defaults()))
            }
            Self::Kraken => Arc::new(KrakenWs::new().with_channels(KrakenChannels::defaults())),
        }
    }
}

/// What the daemon was told to stream.
pub(crate) struct FeedSpec {
    /// Venue to stream from, reconnected with backoff.
    pub(crate) venue: FeedVenue,
    /// Normalized symbols (`BTC/USD`), already canonicalized by the caller.
    pub(crate) symbols: Vec<String>,
}

/// Hands one market event to the daemon, if it says anything the daemon uses.
///
/// An event whose venue stamp runs further ahead of its receipt time than
/// [`ap_data::MAX_FUTURE_SKEW`] is dropped (`B-58c`): bars and fills use the
/// receipt clock, and a stamp that far ahead means one of the two clocks is
/// wrong. The return value is how far ahead a dropped event ran.
///
/// Apart from the task so the mapping is testable without a socket.
pub(crate) fn deliver(ingest: &dyn Ingest, event: &MarketEvent) -> Option<SignedDuration> {
    if event.exceeds_future_skew() {
        return event.future_skew();
    }
    match event {
        MarketEvent::Trade(trade) => {
            ingest.trade(&trade.symbol, trade.price, trade.qty, trade.received_at);
        }
        MarketEvent::Tick(tick) => {
            if let Some(last) = tick.last {
                ingest.mark(&tick.symbol, last, tick.received_at);
            }
        }
        MarketEvent::BookSnapshot(image) => ingest.book(image),
        MarketEvent::BookDelta(change) => ingest.book_change(change),
        _ => {}
    }
    None
}

/// How often the pump may repeat its clock-skew warning while a venue's stamps
/// stay ahead, so a stuck clock cannot flood the log.
const SKEW_WARN_EVERY: Duration = Duration::from_secs(60);

/// Spawns the feed task; it runs until `shutdown` flips.
pub(crate) fn spawn(
    ingest: Arc<dyn Ingest>,
    spec: FeedSpec,
    shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(run(ingest, spec, shutdown))
}

/// What the feed task needs from the daemon, without taking the whole `Core`.
///
/// Keeping this narrow makes the task testable against a recording double.
pub(crate) trait Ingest: Send + Sync + 'static {
    /// Prices `symbol` at `price` as of `at`.
    fn mark(&self, symbol: &str, price: Price, at: Timestamp);

    /// Prices `symbol` like [`mark`](Self::mark), and lets `qty` trade at that
    /// price against the orders resting at the paper venue.
    fn trade(&self, symbol: &str, price: Price, qty: Qty, at: Timestamp);

    /// Replaces the depth of one instrument.
    fn book(&self, image: &BookSnapshot);

    /// Changes the depth of one instrument.
    fn book_change(&self, change: &BookDelta);

    /// Reports feed state (`starting`, `live on Kraken`, `down: …`).
    fn status(&self, text: String);
}

/// The task body: connect, pump prints until the venue closes, repeat.
async fn run(ingest: Arc<dyn Ingest>, spec: FeedSpec, shutdown: watch::Receiver<bool>) {
    let mut backoff = FIRST_BACKOFF;
    loop {
        if *shutdown.borrow() {
            return;
        }
        ingest.status(format!("starting on {}", spec.venue.label()));
        let (outcome, saw_event) = pump(&ingest, &spec, shutdown.clone()).await;
        if *shutdown.borrow() {
            return;
        }
        match outcome {
            Ok(()) => {
                ingest.status("down: the venue closed the stream".to_owned());
            }
            Err(reason) => {
                ingest.status(format!("down: {reason}"));
            }
        }
        if saw_event {
            backoff = FIRST_BACKOFF;
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// One connection's lifetime; reports whether any event arrived and how it ended.
async fn pump(
    ingest: &Arc<dyn Ingest>,
    spec: &FeedSpec,
    mut shutdown: watch::Receiver<bool>,
) -> (Result<(), String>, bool) {
    let source = spec.venue.source();
    let (tx, mut rx) = mpsc::channel::<MarketEvent>(FEED_QUEUE);
    let symbols = spec.symbols.clone();
    let venue_task = {
        let shutdown = shutdown.clone();
        tokio::spawn(async move { source.subscribe(&symbols, tx, shutdown).await })
    };

    let mut saw_event = false;
    let mut failure: Option<String> = None;
    let mut skewed: u64 = 0;
    let mut last_skew_warning: Option<std::time::Instant> = None;
    loop {
        tokio::select! {
            event = rx.recv() => {
                match event {
                    Some(event) => {
                        if !saw_event {
                            saw_event = true;
                            ingest.status(format!(
                                "live on {} ({} symbols)",
                                spec.venue.label(),
                                spec.symbols.len()
                            ));
                        }
                        if let Some(ahead) = deliver(ingest.as_ref(), &event) {
                            skewed += 1;
                            let due = last_skew_warning
                                .is_none_or(|at| at.elapsed() >= SKEW_WARN_EVERY);
                            if due {
                                last_skew_warning = Some(std::time::Instant::now());
                                tracing::warn!(
                                    metric = "data.clock_skew_rejected",
                                    venue = spec.venue.label(),
                                    ahead_ms = ahead.as_millis(),
                                    dropped = skewed,
                                    "venue stamps run ahead of this computer's clock; \
                                     dropping those events (check the system clock)"
                                );
                            }
                        }
                    }
                    None => break,
                }
            }
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
        }
    }

    let joined = venue_task.await;
    match joined {
        Ok(Err(error)) => failure = Some(error.to_string()),
        Err(error) if error.is_panic() => failure = Some("the venue task panicked".to_owned()),
        Ok(Ok(())) | Err(_) => {}
    }
    if *shutdown.borrow() {
        return (Ok(()), saw_event);
    }
    if let Some(reason) = failure {
        return (Err(reason), saw_event);
    }
    (Ok(()), saw_event)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::sync::Mutex;

    use ap_core::enums::ProviderId;
    use ap_data::Trade;
    use serde_json::json;

    use super::*;

    /// A symbol, a price, the quantity if it was a trade, and the instant.
    type Heard = (String, String, Option<String>, Timestamp);

    /// Writes down what it is handed.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<Heard>>);

    impl Ingest for Recorder {
        fn mark(&self, symbol: &str, price: Price, at: Timestamp) {
            let entry = (symbol.to_owned(), price.to_string(), None, at);
            self.0.lock().unwrap().push(entry);
        }

        fn trade(&self, symbol: &str, price: Price, qty: Qty, at: Timestamp) {
            let qty = Some(qty.to_string());
            let entry = (symbol.to_owned(), price.to_string(), qty, at);
            self.0.lock().unwrap().push(entry);
        }

        fn book(&self, _: &BookSnapshot) {}

        fn book_change(&self, _: &BookDelta) {}

        fn status(&self, _: String) {}
    }

    /// What `event` makes the daemon hear.
    fn heard(event: &MarketEvent) -> Vec<Heard> {
        let recorder = Recorder::default();
        deliver(&recorder, event);
        recorder.0.into_inner().unwrap()
    }

    fn instant(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).expect("valid instant")
    }

    fn trade() -> MarketEvent {
        let value = json!({
            "symbol": "BTC/USD",
            "venue": "HYPERLIQUID",
            "price": "60000.5",
            "qty": "0.01",
            "receivedAt": 1_796_904_000_000_i64,
        });
        MarketEvent::Trade(serde_json::from_value::<Trade>(value).expect("valid trade"))
    }

    #[test]
    fn a_trade_keeps_its_price_its_quantity_and_its_receipt_time() {
        assert_eq!(
            heard(&trade()),
            [(
                "BTC/USD".to_owned(),
                "60000.5".to_owned(),
                Some("0.01".to_owned()),
                instant(1_796_904_000_000)
            )]
        );
    }

    #[test]
    fn a_print_stamped_beyond_the_skew_guard_never_reaches_the_daemon() {
        // B-58c: bars and fills use the receipt clock, so a venue stamp running
        // ahead of it means one of the clocks is wrong; drop the print.
        let stamped = |ahead_ms: i64| {
            let MarketEvent::Trade(mut print) = trade() else {
                unreachable!("the fixture is a trade")
            };
            print.venue_time = Some(instant(1_796_904_000_000 + ahead_ms));
            MarketEvent::Trade(print)
        };

        let recorder = Recorder::default();
        assert_eq!(
            deliver(&recorder, &stamped(6_000)),
            Some(SignedDuration::from_secs(6)),
            "reports how far ahead the dropped print ran"
        );
        assert!(recorder.0.into_inner().unwrap().is_empty());

        // Within the guard, and ordinary latency, are delivered as before.
        let recorder = Recorder::default();
        assert_eq!(deliver(&recorder, &stamped(4_000)), None);
        assert_eq!(deliver(&recorder, &stamped(-250)), None);
        assert_eq!(recorder.0.into_inner().unwrap().len(), 2);
    }

    #[test]
    fn a_tick_marks_only_when_the_venue_reports_a_last() {
        let bare = json!({
            "symbol": "BTC/USD",
            "venue": "KRAKEN",
            "bid": "59999",
            "ask": "60001",
            "receivedAt": 1_766_323_200_000_i64,
        });
        let bare: MarketEvent =
            MarketEvent::Tick(serde_json::from_value(bare).expect("valid tick"));
        assert!(heard(&bare).is_empty(), "a bid/ask quote is not a print");

        let printed = json!({
            "symbol": "BTC/USD",
            "venue": "KRAKEN",
            "last": "60000.5",
            "receivedAt": 1_766_323_200_000_i64,
        });
        let printed: MarketEvent =
            MarketEvent::Tick(serde_json::from_value(printed).expect("valid tick"));
        let heard = heard(&printed);
        assert_eq!(heard[0].1, "60000.5");
        assert_eq!(heard[0].2, None, "a ticker's last price is not a new trade");
    }

    #[test]
    fn a_closed_venue_bar_is_not_a_mark() {
        let bar = MarketEvent::Bar(ap_data::Bar {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Hyperliquid,
            timeframe: ap_core::enums::Timeframe::M1,
            open_time: instant(1_766_323_200_000),
            open: "1".parse().expect("price"),
            high: "2".parse().expect("price"),
            low: "0.5".parse().expect("price"),
            close: "1.5".parse().expect("price"),
            volume: "3".parse().expect("qty"),
            trades: None,
            received_at: instant(1_766_323_200_000),
        });
        assert!(
            heard(&bar).is_empty(),
            "the engine's builder owns bar boundaries"
        );
    }

    #[test]
    fn every_supported_venue_spelling_parses_and_rejects_the_rest() {
        for (raw, venue) in [
            ("hyperliquid", FeedVenue::Hyperliquid),
            ("HL", FeedVenue::Hyperliquid),
            ("hl-testnet", FeedVenue::HyperliquidTestnet),
            ("Kraken", FeedVenue::Kraken),
        ] {
            assert_eq!(FeedVenue::parse(raw).unwrap(), venue, "{raw}");
        }
        let error = FeedVenue::parse("binance").unwrap_err();
        assert!(error.contains("unsupported live venue"), "{error}");
    }

    #[test]
    fn the_trade_fixture_keeps_its_optional_field_defaults() {
        // Guards the fixture above: `Trade` gained optional fields before, and a
        // missing default would otherwise fail here rather than silently in CI.
        let MarketEvent::Trade(trade) = trade() else {
            panic!("fixture is a trade");
        };
        assert_eq!(trade.venue, ProviderId::Hyperliquid);
        assert!(trade.side.is_none(), "no side was sent");
        assert!(trade.sequence.is_none(), "no sequence was sent");
    }
}
