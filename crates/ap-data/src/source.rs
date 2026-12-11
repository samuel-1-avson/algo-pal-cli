//! The venue-adapter contract.
//!
//! Every venue integration implements [`MarketDataSource`] and converts its
//! payloads into the normalized types in [`crate::types`] before publishing.
//! The trait is object-safe so the engine can hold `Box<dyn MarketDataSource>`
//! for the configured venues.
//!
//! Implementations must:
//!
//! - validate arguments before touching the network ([`validate_symbols`],
//!   [`validate_depth`], [`crate::BackfillRequest::validate`]);
//! - send events from one task into bounded channels and never block;
//! - treat a `false` [`Capabilities`] flag as a hard
//!   [`DataError::UnsupportedCapability`], never an empty synthetic result;
//! - carry venue errors through [`DataError::Venue`] with secrets stripped.

use async_trait::async_trait;
use tokio::sync::{mpsc, watch};

use ap_core::enums::ProviderId;

use crate::types::{BackfillRequest, Bar, BookSnapshot, Capabilities, Capability, MarketEvent};

/// Errors a market-data source returns.
///
/// Messages are safe to log: they carry the symbol or venue, never credentials,
/// tokens, or webhook URLs.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DataError {
    /// The source does not implement the requested capability.
    #[error("source does not support the {capability} capability")]
    UnsupportedCapability {
        /// Capability that was requested.
        capability: Capability,
    },
    /// The venue rejected the request or returned an error payload.
    #[error("venue {venue:?} error: {message}")]
    Venue {
        /// Venue that reported the error.
        venue: ProviderId,
        /// Sanitized venue message; never contains a secret.
        message: String,
    },
    /// The venue payload could not be parsed or violates the wire contract.
    #[error("protocol error: {message}")]
    Protocol {
        /// What was wrong with the payload.
        message: String,
    },
    /// The caller supplied an argument the source cannot accept.
    #[error("invalid request: {field}: {reason}")]
    InvalidRequest {
        /// Offending field name, in `camelCase` as it appears on the wire.
        field: &'static str,
        /// Why the value is rejected.
        reason: String,
    },
    /// The source is shutting down and will not start or continue work.
    #[error("market-data source is shutting down")]
    Shutdown,
}

/// A streaming and historical market-data adapter for one venue.
///
/// Implementations are `Send + Sync + Debug` and are shared behind an `Arc` or a
/// `Box`; the trait is deliberately object-safe. `subscribe` runs for the life of
/// the subscription, `backfill` and `snapshot_book` are single-shot requests.
#[async_trait]
pub trait MarketDataSource: Send + Sync + std::fmt::Debug {
    /// What the source can stream or serve.
    #[must_use]
    fn capabilities(&self) -> Capabilities;

    /// Streams normalized events for `symbols` into `sink` until shutdown.
    ///
    /// Runs until `shutdown` becomes `true`, the receiver behind `sink` is
    /// dropped, or a transport error occurs. The implementation must call
    /// [`validate_symbols`] first, send events in venue order, and mark a
    /// sequence gap rather than fabricating the missing trades.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] for an empty or blank symbol list,
    /// [`DataError::Shutdown`] when the source is already shutting down or the
    /// sink disappeared before the first event, and [`DataError::Venue`] /
    /// [`DataError::Protocol`] for transport and payload failures.
    async fn subscribe(
        &self,
        symbols: &[String],
        sink: mpsc::Sender<MarketEvent>,
        shutdown: watch::Receiver<bool>,
    ) -> Result<(), DataError>;

    /// Fetches closed bars for `[request.start, request.end)`.
    ///
    /// The result is ordered by `open_time` ascending and contains only closed
    /// bars; a forming bar at the venue is dropped, never returned.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] when the request is invalid (blank
    /// symbol, reversed range, zero cap), [`DataError::UnsupportedCapability`]
    /// when the source has no candles, and the venue/protocol variants on
    /// transport or parse failures.
    async fn backfill(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError>;

    /// Fetches the current order book, at most `depth` levels per side.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] when `depth` is zero or `symbol` is
    /// blank, [`DataError::UnsupportedCapability`] when the source has no book,
    /// and [`DataError::Venue`] when the venue has no data for `symbol`.
    async fn snapshot_book(&self, symbol: &str, depth: usize) -> Result<BookSnapshot, DataError>;
}

/// Rejects an empty subscription list or one containing a blank symbol.
///
/// # Errors
///
/// Returns [`DataError::InvalidRequest`] naming `symbols` when `symbols` is empty
/// or any entry is empty or whitespace.
pub fn validate_symbols(symbols: &[String]) -> Result<(), DataError> {
    if symbols.is_empty() {
        return Err(DataError::InvalidRequest {
            field: "symbols",
            reason: "at least one symbol is required".to_owned(),
        });
    }
    if symbols.iter().any(|symbol| symbol.trim().is_empty()) {
        return Err(DataError::InvalidRequest {
            field: "symbols",
            reason: "symbols must not be empty or blank".to_owned(),
        });
    }
    Ok(())
}

/// Rejects a zero book depth.
///
/// # Errors
///
/// Returns [`DataError::InvalidRequest`] naming `depth` when `depth` is zero.
pub fn validate_depth(depth: usize) -> Result<(), DataError> {
    if depth == 0 {
        return Err(DataError::InvalidRequest {
            field: "depth",
            reason: "must be at least 1".to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use ap_core::enums::Timeframe;
    use ap_core::{Price, Qty};
    use jiff::Timestamp;
    use tokio::sync::mpsc;

    use super::*;
    use crate::types::{BookLevel, Tick};

    /// `2026-01-01T00:00:00Z` in Unix milliseconds.
    const OPEN_MS: i64 = 1_767_225_600_000;
    const HOUR_MS: i64 = 3_600_000;

    fn instant(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).expect("test instant is representable")
    }

    fn price(text: &str) -> Price {
        Price::try_from(text).expect("test price is valid")
    }

    fn qty(text: &str) -> Qty {
        Qty::try_from(text).expect("test quantity is valid")
    }

    fn capabilities() -> Capabilities {
        Capabilities {
            book: true,
            trades: true,
            streaming: true,
            candles: true,
            funding: false,
            open_interest: false,
            unofficial: false,
        }
    }

    fn bar_at(hours: i64) -> Bar {
        Bar {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Hyperliquid,
            timeframe: Timeframe::H1,
            open_time: instant(OPEN_MS + hours * HOUR_MS),
            open: price("60000"),
            high: price("60200"),
            low: price("59800"),
            close: price("60100"),
            volume: qty("10"),
            trades: Some(3),
            received_at: instant(OPEN_MS + hours * HOUR_MS + HOUR_MS + 10),
        }
    }

    fn book() -> BookSnapshot {
        BookSnapshot::new(
            "BTC/USD",
            ProviderId::Hyperliquid,
            vec![
                BookLevel::new(price("59999"), qty("1")),
                BookLevel::new(price("59998"), qty("2")),
                BookLevel::new(price("59997"), qty("3")),
            ],
            vec![
                BookLevel::new(price("60001"), qty("1")),
                BookLevel::new(price("60002"), qty("2")),
            ],
            None,
            instant(OPEN_MS),
            Some(1),
        )
    }

    /// Minimal in-memory source: one tick on subscribe, three hourly bars, an
    /// ordered book. It exists to prove the trait is object-safe and usable.
    #[derive(Debug)]
    struct MockSource {
        capabilities: Capabilities,
        bars: Vec<Bar>,
        book: BookSnapshot,
    }

    impl MockSource {
        fn healthy() -> Self {
            Self {
                capabilities: capabilities(),
                bars: vec![bar_at(0), bar_at(1), bar_at(2)],
                book: book(),
            }
        }
    }

    #[async_trait]
    impl MarketDataSource for MockSource {
        fn capabilities(&self) -> Capabilities {
            self.capabilities
        }

        async fn subscribe(
            &self,
            symbols: &[String],
            sink: mpsc::Sender<MarketEvent>,
            shutdown: watch::Receiver<bool>,
        ) -> Result<(), DataError> {
            validate_symbols(symbols)?;
            if *shutdown.borrow() {
                return Err(DataError::Shutdown);
            }
            let Some(symbol) = symbols.first() else {
                return Err(DataError::InvalidRequest {
                    field: "symbols",
                    reason: "at least one symbol is required".to_owned(),
                });
            };
            let tick = Tick {
                symbol: symbol.clone(),
                venue: ProviderId::Hyperliquid,
                last: Some(price("60000")),
                bid: Some(price("59999")),
                ask: Some(price("60001")),
                bid_qty: Some(qty("1")),
                ask_qty: Some(qty("1")),
                open_24h: None,
                venue_time: Some(instant(OPEN_MS)),
                received_at: instant(OPEN_MS + 4),
                sequence: Some(1),
            };
            sink.send(MarketEvent::Tick(tick))
                .await
                .map_err(|_| DataError::Shutdown)?;
            Ok(())
        }

        async fn backfill(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
            request.validate()?;
            if !self.capabilities.candles {
                return Err(DataError::UnsupportedCapability {
                    capability: Capability::Candles,
                });
            }
            let bars = self
                .bars
                .iter()
                .filter(|bar| {
                    bar.symbol == request.symbol
                        && bar.timeframe == request.timeframe
                        && bar.open_time >= request.start
                        && bar.open_time < request.end
                })
                .cloned()
                .collect();
            Ok(bars)
        }

        async fn snapshot_book(
            &self,
            symbol: &str,
            depth: usize,
        ) -> Result<BookSnapshot, DataError> {
            validate_depth(depth)?;
            if !self.capabilities.book {
                return Err(DataError::UnsupportedCapability {
                    capability: Capability::Book,
                });
            }
            if symbol.trim().is_empty() {
                return Err(DataError::InvalidRequest {
                    field: "symbol",
                    reason: "must not be empty".to_owned(),
                });
            }
            if symbol != self.book.symbol {
                return Err(DataError::Venue {
                    venue: ProviderId::Hyperliquid,
                    message: format!("no book for {symbol}"),
                });
            }
            let mut book = self.book.clone();
            book.bids.truncate(depth);
            book.asks.truncate(depth);
            Ok(book)
        }
    }

    fn request(start_ms: i64, end_ms: i64) -> BackfillRequest {
        BackfillRequest::new("BTC/USD", Timeframe::H1, instant(start_ms), instant(end_ms))
    }

    #[tokio::test]
    async fn trait_object_streams_one_tick_and_closes_its_sink() {
        let source: Box<dyn MarketDataSource> = Box::new(MockSource::healthy());
        assert!(source.capabilities().candles);

        let (sink, mut events) = mpsc::channel(4);
        let (_shutdown_tx, shutdown) = watch::channel(false);
        source
            .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
            .await
            .expect("subscribe succeeds");

        let event = events.recv().await.expect("one tick was queued");
        match event {
            MarketEvent::Tick(tick) => {
                assert_eq!(tick.symbol, "BTC/USD");
                assert_eq!(tick.bid, Some(price("59999")));
                assert_eq!(tick.ask, Some(price("60001")));
            }
            other => panic!("expected a tick, got {other:?}"),
        }
        assert!(
            events.recv().await.is_none(),
            "the sink is closed after subscribe returns"
        );
    }

    #[tokio::test]
    async fn subscribe_rejects_an_empty_symbol_list() {
        let source = MockSource::healthy();
        let (sink, _events) = mpsc::channel(1);
        let (_shutdown_tx, shutdown) = watch::channel(false);

        let error = source
            .subscribe(&[], sink, shutdown)
            .await
            .expect_err("empty symbol list is invalid");
        assert!(matches!(
            error,
            DataError::InvalidRequest {
                field: "symbols",
                ..
            }
        ));
        assert_eq!(
            error.to_string(),
            "invalid request: symbols: at least one symbol is required"
        );
    }

    #[tokio::test]
    async fn subscribe_reports_a_preexisting_shutdown() {
        let source = MockSource::healthy();
        let (sink, _events) = mpsc::channel(1);
        let (_shutdown_tx, shutdown) = watch::channel(true);

        let error = source
            .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
            .await
            .expect_err("a tripped shutdown must be refused");
        assert!(matches!(error, DataError::Shutdown));
    }

    #[tokio::test]
    async fn backfill_returns_only_bars_inside_the_half_open_range() {
        let source: Box<dyn MarketDataSource> = Box::new(MockSource::healthy());
        let bars = source
            .backfill(&request(OPEN_MS, OPEN_MS + 2 * HOUR_MS))
            .await
            .expect("backfill succeeds");

        assert_eq!(bars.len(), 2, "the bar opening at `end` is excluded");
        assert_eq!(bars[0].open_time, instant(OPEN_MS));
        assert_eq!(bars[1].open_time, instant(OPEN_MS + HOUR_MS));
    }

    #[tokio::test]
    async fn backfill_rejects_a_reversed_range() {
        let source = MockSource::healthy();
        let error = source
            .backfill(&request(OPEN_MS + HOUR_MS, OPEN_MS))
            .await
            .expect_err("reversed ranges are invalid");
        assert!(matches!(
            error,
            DataError::InvalidRequest { field: "range", .. }
        ));
    }

    #[tokio::test]
    async fn backfill_reports_a_missing_candle_capability() {
        let mut source = MockSource::healthy();
        source.capabilities.candles = false;

        let error = source
            .backfill(&request(OPEN_MS, OPEN_MS + HOUR_MS))
            .await
            .expect_err("candles are unsupported");
        assert!(matches!(
            error,
            DataError::UnsupportedCapability {
                capability: Capability::Candles
            }
        ));
        assert_eq!(
            error.to_string(),
            "source does not support the CANDLES capability"
        );
    }

    #[tokio::test]
    async fn snapshot_book_truncates_to_depth_and_orders_the_levels() {
        let source: Box<dyn MarketDataSource> = Box::new(MockSource::healthy());
        let book = source
            .snapshot_book("BTC/USD", 2)
            .await
            .expect("snapshot succeeds");

        assert_eq!(book.bid_depth(), 2);
        assert_eq!(book.ask_depth(), 2);
        assert_eq!(book.best_bid(), Some(price("59999")));
        assert_eq!(book.best_ask(), Some(price("60001")));
        assert!(book.is_ordered());
    }

    #[tokio::test]
    async fn snapshot_book_rejects_zero_depth_and_unknown_symbols() {
        let source = MockSource::healthy();

        let error = source
            .snapshot_book("BTC/USD", 0)
            .await
            .expect_err("depth zero is invalid");
        assert!(matches!(
            error,
            DataError::InvalidRequest { field: "depth", .. }
        ));

        let error = source
            .snapshot_book("ETH/USD", 5)
            .await
            .expect_err("unknown symbols are a venue error");
        assert!(matches!(error, DataError::Venue { .. }));
        assert!(error.to_string().contains("ETH/USD"));
    }

    #[test]
    fn validates_symbol_lists_and_depth_without_touching_a_source() {
        assert!(validate_symbols(&["BTC/USD".to_owned()]).is_ok());
        assert!(validate_depth(1).is_ok());

        let blank = vec!["BTC/USD".to_owned(), "   ".to_owned()];
        assert!(matches!(
            validate_symbols(&blank),
            Err(DataError::InvalidRequest {
                field: "symbols",
                ..
            })
        ));
        assert!(matches!(
            validate_depth(0),
            Err(DataError::InvalidRequest { field: "depth", .. })
        ));
    }
}
