//! The OMS service: the single writer to the ledger (P5-T13, D-049).
//!
//! [`OmsService`] owns the one writing [`EventStore`], the live
//! [`Projection`], the [`PaperVenue`], the instrument registry, the effective
//! [`RiskPolicy`] and the client-order-id index. Every mutation of trading state
//! goes through one private door (`commit`): the event is wrapped
//! in a [`LedgerEntry`](ap_core::ledger::LedgerEntry) that carries the caller's
//! [`Actor`](ap_core::enums::Actor), the account, the
//! current epoch and the intent or order the event belongs to, its `at` is
//! truncated to whole milliseconds (B-49 (h)), and the projection **dry-runs**
//! the event on a clone before anything is appended (D-049 (1), B-49 (a)). A
//! rejected dry run is an error and writes nothing, so a bug cannot poison the
//! log with an event that would stop every later replay at that `seq`.
//!
//! # The only trade path
//!
//! ```text
//! preview  -> INTENT_CREATED (risk evaluated, may be INTENT_REJECTED)
//! confirm  -> TTL check -> fresh quote and book -> rebuilt portfolio
//!          -> risk re-check -> INTENT_CONFIRMED -> venue submit -> ORDER_SUBMITTED
//! pump     -> ORDER_ACCEPTED / ORDER_FILLED + FEE_CHARGED / ORDER_CANCELED / ORDER_EXPIRED
//!          -> ORDER_PROGRESSED for what else a resting order must not forget (F13)
//! ```
//!
//! `confirm` never reuses the preview's quote or risk evaluation: a price that
//! moved past the policy between the two calls blocks the order and appends
//! `INTENT_REJECTED` with the reasons. Re-confirming a confirmed intent returns
//! the existing order and appends nothing.
//!
//! # Lazy day roll
//!
//! Before any risk read the service checks the projection's trading day. A fresh
//! epoch (or a new local date in the account's zone) appends `DAY_ROLLED` with
//! the equity at that exact instant, because the projection refuses to build a
//! [`PortfolioState`](ap_core::types::PortfolioState) without one and would
//! otherwise fail every order on a new
//! day (B-49 (b)). A date that goes backwards never rolls: re-arming a tripped
//! daily-loss breaker is worse than a stale baseline.
//!
//! # Reduce-only survives an undefined portfolio
//!
//! When equity, peak equity or start-of-day equity is not positive the
//! projection cannot compute its display ratios, so [`Projection::to_portfolio_state`]
//! fails. A reduce-only order that strictly reduces an existing position still
//! has to reach the market: the service evaluates it with zeros for those
//! undefined ratios, where the evaluator's risk-reducing exemption removes the
//! exposure rules, and refuses every other order (D-049 (4), B-49 (c)).
//!
//! # Actors and books
//!
//! Every method takes an [`Actor`](ap_core::enums::Actor) and a [`BookId`].
//! `Actor::Bot(x)` may act
//! only on `BookId::Bot(x)`; `Operator` and `System` act anywhere.
//! Account-level events (`KILL_SWITCH_SET`, `DAY_ROLLED`, `MARK_UPDATED`, a
//! policy or budget change) are operator/system only, refused here as well as
//! by the projection (audit M3, defence in depth).
//!
//! # No replace
//!
//! The ledger has no `REPLACED` event (D-049 (8), B-50 (d)), so the service
//! exposes [`OmsService::cancel`] plus a fresh preview/confirm instead of a
//! replacement.

pub mod error;
pub mod quote;

mod commit;
mod confirm;
mod control;
mod execution;
mod exposure;
mod funding;
mod maintenance;
mod open;
mod preview;
mod queries;
mod reconcile;
mod rehydrate;
mod risk_bridge;
mod types;
mod validation;

pub use self::control::MAX_REASON_CHARS;
pub use self::error::{Drift, FailedStep};
pub use self::maintenance::MARK_REFRESH_MS;
pub use self::rehydrate::{Rehydrated, SkippedOrder};
pub use self::types::{ConfirmOutcome, DEFAULT_STARTING_CASH_USD, OmsConfig, PreviewRequest};

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::BookId;
use ap_core::types::{Order, OrderIntent, RiskPolicy};
use ap_core::{IntentId, OrderId};
use ap_store::{EventStore, Projection, RestorePath, StoreError};

use jiff::Timestamp;

use crate::borrow::BorrowModel;
use crate::funding::FundingModel;
use crate::intent::ClientOrderIds;
use crate::paper::PaperVenue;
use crate::venue::VenueEvent;

use self::quote::{BlackoutSource, QuoteSource};

/// The single writer of the trading ledger: intent, risk, orders and events.
///
/// Construct it with [`OmsService::open`], trade through
/// [`preview`](Self::preview) and [`confirm`](Self::confirm), advance the venue
/// with [`pump`](Self::pump) or [`tick`](Self::tick), and read state through
/// [`projection`](Self::projection) and [`store`](Self::store).
#[derive(Debug)]
pub struct OmsService {
    /// The one writing event store.
    store: EventStore,
    /// The live fold of that store.
    projection: Projection,
    /// Instrument metadata for validation and funding eligibility.
    instruments: InstrumentRegistry,
    /// The policy used when the ledger holds none.
    policy: RiskPolicy,
    /// The paper venue the service drives.
    venue: PaperVenue,
    /// Prices and books.
    quotes: Arc<dyn QuoteSource>,
    /// The economic calendar, clear by default.
    blackout: Arc<dyn BlackoutSource>,
    /// Account wiring.
    config: OmsConfig,
    /// The client named on new entries (`cli`, `app`, `engine`, `mcp:<id>`),
    /// or `None` for direct library callers that do not name one.
    caller_client: Option<String>,
    /// Per-epoch client-order-id index.
    client_order_ids: ClientOrderIds,
    /// The payload of every intent of the current epoch, by id.
    intents: BTreeMap<IntentId, OrderIntent>,
    /// The payload of every order of the current epoch, by id.
    orders: BTreeMap<OrderId, Order>,
    /// The working flatten order of each `(book, symbol)`: a close submitted by
    /// [`flatten`](Self::flatten) that has not reached a terminal phase (B-53).
    /// In memory only; a restart forgets it, as it forgets the paper venue.
    flattening: BTreeMap<(BookId, String), OrderId>,
    /// Last settled funding boundary per `(book, symbol)`.
    ///
    /// It never comes from a position's `updated_at`: a fill must not move the
    /// anchor. Opening rebuilds it from the log's `FUNDING_ACCRUED` entries;
    /// their `at` is the settle instant, which [`accrue_one`](Self::accrue_one)
    /// reduces to its boundary index. The interval itself is not persisted, so
    /// a restart under a changed interval re-anchors on the new grid.
    last_funding: BTreeMap<(BookId, String), Timestamp>,
    /// Last settled borrow boundary per `(book, symbol)`; same shape and same
    /// restart rule as the funding checkpoint.
    last_borrow: BTreeMap<(BookId, String), Timestamp>,
    /// The perpetual funding schedule.
    funding_model: FundingModel,
    /// The short-borrow schedule.
    borrow_model: BorrowModel,
    /// How the projection was restored.
    restore_path: RestorePath,
    /// Counter for the random half of every new identifier.
    next_id: u128,
    /// When a `FLATTEN` in force looks again for something to close.
    flatten_again_at: Option<Timestamp>,
    /// Venue events the ledger does not hold yet, oldest first. An event leaves
    /// the queue only when its entries are stored (AP-006).
    outbox: VecDeque<VenueEvent>,
    /// Orders a failed confirm took back from the venue. The ledger never had
    /// them, so whatever the venue still says about them is not recorded.
    rolled_back: BTreeSet<OrderId>,
    /// Why the last due snapshot was not written, until one is.
    snapshot_error: Option<StoreError>,
    /// Venue events already mapped to ledger entries, for
    /// [`drain_events`](Self::drain_events).
    buffered: Vec<VenueEvent>,
    /// What [`open`](Self::open) re-registered with the venue (REM-T04a).
    rehydrated: Rehydrated,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::commit::truncate;
    use super::error::OmsError;
    use super::risk_bridge::{quote_spread_bps, risk_price};
    use ap_core::enums::{OrderSide, OrderType};
    use ap_core::money::Price;
    use ap_core::types::MarketQuote;
    use jiff::{SignedDuration, Timestamp};
    use rust_decimal::Decimal;

    /// A source with no prices: enough for a service that places no order.
    #[derive(Debug)]
    struct NoMarket;

    impl super::quote::QuoteSource for NoMarket {
        fn quote(&self, _: &str) -> Result<Option<MarketQuote>, super::quote::QuoteError> {
            Ok(None)
        }

        fn book(&self, _: &str) -> Result<Option<crate::venue::L2Book>, super::quote::QuoteError> {
            Ok(None)
        }
    }

    #[test]
    fn an_event_the_ledger_refuses_is_reported_once_and_blocks_nothing() {
        let path = std::env::temp_dir().join(format!(
            "algopal-oms-refused-event-{}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let mut service = super::OmsService::open(
            ap_store::EventStore::open(&path).expect("store"),
            Vec::new(),
            ap_core::instruments::InstrumentRegistry::load().expect("registry"),
            ap_core::types::RiskPolicy::default(),
            crate::paper::PaperVenue::default(),
            std::sync::Arc::new(NoMarket),
            super::OmsConfig::new(
                ap_core::AccountId::from_parts(1, 1).expect("id"),
                "UTC",
                None,
            ),
        )
        .expect("service");
        let at = Timestamp::from_millisecond(1_767_225_600_000).expect("instant");
        for random in [1, 2] {
            service
                .outbox
                .push_back(crate::venue::VenueEvent::Canceled {
                    order_id: ap_core::OrderId::from_parts(2, random).expect("id"),
                    at,
                });
        }
        let first = service.pump(at).expect_err("an order the ledger never had");
        assert!(
            matches!(first, OmsError::VenueEventRefused { .. }),
            "{first:?}"
        );
        assert!(service.outbox.is_empty(), "the second event was held back");
        assert!(service.pump(at).expect("pump").is_empty());
        drop(service);
        for suffix in ["", "-wal", "-shm"] {
            let mut file = path.clone().into_os_string();
            file.push(suffix);
            let _ = std::fs::remove_file(file);
        }
    }

    /// A BTC quote at `price` with a one-unit spread around it.
    fn quote_at(price: i64) -> MarketQuote {
        serde_json::from_value(serde_json::json!({
            "ask": price + 1, "assetClass": "CRYPTO", "bid": price - 1,
            "change24h": 0, "changePct24h": 0.0, "dataQualityScore": 99,
            "exchange": "Hyperliquid", "instrumentType": "PERPETUAL", "latencyMs": 1,
            "name": "BTC/USD", "prevClose": price, "price": price,
            "provider": "HYPERLIQUID", "receivedAt": 1_767_225_600_000_i64,
            "sessionState": "OPEN_24_7", "status": "LIVE", "symbol": "BTC/USD",
            "timestamp": 1_767_225_600_000_i64, "tradableInPaper": true
        }))
        .expect("quote")
    }

    fn price(amount: i64) -> Price {
        Price::new(Decimal::from(amount)).expect("price")
    }

    #[test]
    fn truncation_drops_sub_millisecond_digits() {
        let base = Timestamp::from_millisecond(1_767_225_600_123).expect("instant");
        let finer = base
            .checked_add(SignedDuration::from_nanos(999_999))
            .expect("instant");
        assert_eq!(truncate(finer).as_millisecond(), base.as_millisecond());
        assert_eq!(truncate(finer), base);
    }

    #[test]
    fn spread_uses_the_mid_price() {
        let quote = quote_at(100);
        let bps = quote_spread_bps(&quote).expect("spread");
        assert!((bps - 200.0).abs() < 1e-9, "got {bps}");
        let _ = Price::ZERO;
    }

    #[test]
    fn a_limit_order_is_risked_at_the_worst_price_it_can_transact_at() {
        let quote = quote_at(60_000);
        // A buy can never pay more than its limit. A bid resting below the mark
        // is still charged the limit: the mark is a price it cannot pay, and
        // charging it would refuse an order that can never spend that much.
        assert_eq!(
            risk_price(
                OrderType::Limit,
                Some(price(100_000)),
                OrderSide::Buy,
                &quote
            )
            .expect("price"),
            price(100_000)
        );
        assert_eq!(
            risk_price(
                OrderType::Limit,
                Some(price(50_000)),
                OrderSide::Buy,
                &quote
            )
            .expect("price"),
            price(50_000)
        );
        // A sell limit below the mark is marketable and opens at the mark, so
        // the larger figure is the exposure it creates; one above the mark can
        // only fill at its limit, which is larger still.
        assert_eq!(
            risk_price(
                OrderType::Limit,
                Some(price(50_000)),
                OrderSide::Sell,
                &quote
            )
            .expect("price"),
            price(60_000)
        );
        assert_eq!(
            risk_price(
                OrderType::Limit,
                Some(price(90_000)),
                OrderSide::Sell,
                &quote
            )
            .expect("price"),
            price(90_000)
        );
        // A stop-limit follows the same rule; every other type risks the mark.
        assert_eq!(
            risk_price(
                OrderType::StopLimit,
                Some(price(70_000)),
                OrderSide::Buy,
                &quote
            )
            .expect("price"),
            price(70_000)
        );
        assert_eq!(
            risk_price(OrderType::Market, None, OrderSide::Buy, &quote).expect("price"),
            price(60_000)
        );
    }

    #[test]
    fn a_limit_order_without_a_positive_limit_price_is_refused() {
        let quote = quote_at(60_000);
        for limit_price in [None, Some(Price::ZERO), Some(price(-1))] {
            let refused = risk_price(OrderType::Limit, limit_price, OrderSide::Buy, &quote);
            assert!(
                matches!(refused, Err(OmsError::InvalidOrder { .. })),
                "{refused:?}"
            );
        }
        assert!(matches!(
            risk_price(OrderType::StopLimit, None, OrderSide::Sell, &quote),
            Err(OmsError::InvalidOrder { .. })
        ));
    }
}
