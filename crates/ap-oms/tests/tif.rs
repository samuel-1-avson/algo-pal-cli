//! Acceptance-time time-in-force tests for the paper venue v2 (P5-T11,
//! D-042 (2)).
//!
//! `IOC` and `FOK` are decided at acceptance, `POST_ONLY` either rests or is
//! rejected before it can take liquidity, and `GTD` expires on the first
//! `advance` at or after `expires_at` — never a millisecond before. Every
//! number is an exact decimal string and every event is written literally.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::items_after_statements
)]

use ap_core::OrderId;
use ap_core::enums::{OrderSide, OrderType, TimeInForce};
use ap_core::ledger::BookId;
use ap_core::money::{Currency, Money, Price, Qty};
use ap_oms::{
    ExecutionVenue, ExpiryReason, FeeDraft, FeeSchedule, FillDraft, L2Book, LatencyModel, Level,
    Liquidity, PaperVenue, SubmitRequest, TradePrint, VenueError, VenueEvent,
};
use jiff::Timestamp;

/// `2026-01-01T00:00:00Z` in Unix milliseconds.
const BASE_MS: i64 = 1_767_225_600_000;
/// The only instrument these tests trade.
const SYMBOL: &str = "BTC/USD";

/// An instant `offset_ms` after the base.
fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(BASE_MS + offset_ms).expect("the test instant is representable")
}

/// An exact price from its decimal string.
fn price(text: &str) -> Price {
    text.parse().expect("the test price is a valid decimal")
}

/// An exact quantity from its decimal string.
fn qty(text: &str) -> Qty {
    text.parse().expect("the test quantity is a valid decimal")
}

/// An exact USD amount from its decimal string.
fn usd(text: &str) -> Money {
    Money::parse(text, Currency::Usd).expect("the test amount is a valid decimal")
}

/// An order id with the given random component.
fn order_id(random: u128) -> OrderId {
    OrderId::from_parts(2, random).expect("the test order id is representable")
}

/// One book level.
fn level(price_text: &str, qty_text: &str) -> Level {
    Level {
        price: price(price_text),
        qty: qty(qty_text),
    }
}

/// A `BTC/USD` book snapshot.
fn book(bids: Vec<Level>, asks: Vec<Level>, at: Timestamp) -> L2Book {
    L2Book {
        symbol: SYMBOL.to_owned(),
        bids,
        asks,
        at,
    }
}

/// A limit request with explicit time in force and expiry.
fn limit(
    client: &str,
    side: OrderSide,
    qty_text: &str,
    price_text: &str,
    time_in_force: TimeInForce,
    expires_at: Option<Timestamp>,
) -> SubmitRequest {
    SubmitRequest {
        client_order_id: client.to_owned(),
        book: BookId::Manual,
        symbol: SYMBOL.to_owned(),
        side,
        order_type: OrderType::Limit,
        qty: qty(qty_text),
        limit_price: Some(price(price_text)),
        stop_price: None,
        trailing: None,
        time_in_force,
        expires_at,
        reduce_only: false,
    }
}

/// A `BTC/USD` trade print.
fn print(price_text: &str, qty_text: &str, at: Timestamp) -> TradePrint {
    TradePrint {
        symbol: SYMBOL.to_owned(),
        price: price(price_text),
        qty: qty(qty_text),
        at,
    }
}

/// A venue with the default schedule and latency.
fn venue() -> PaperVenue {
    PaperVenue::new(FeeSchedule::DEFAULT, LatencyModel::DEFAULT)
}

/// The accepted event for one order.
fn accepted(order: OrderId, at: Timestamp) -> VenueEvent {
    VenueEvent::Accepted {
        order_id: order,
        venue_order_id: "PAPER-000000000001".to_owned(),
        at,
    }
}

/// One fill event.
fn fill(
    order: OrderId,
    qty_text: &str,
    price_text: &str,
    fee_text: &str,
    bps: u32,
    liquidity: Liquidity,
    at: Timestamp,
) -> VenueEvent {
    VenueEvent::Fill(FillDraft {
        order_id: order,
        qty: qty(qty_text),
        price: price(price_text),
        fee: FeeDraft {
            amount: usd(fee_text),
            bps,
            liquidity,
        },
        liquidity,
        at,
    })
}

/// An expired event.
fn expired(order: OrderId, reason: ExpiryReason, at: Timestamp) -> VenueEvent {
    VenueEvent::Expired {
        order_id: order,
        at,
        reason,
    }
}

// --- IOC ----------------------------------------------------------------------

#[test]
fn ioc_partial_fill_expires_the_remainder_at_acceptance() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("99", "5")],
            vec![level("100", "1"), level("101", "1")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(
            limit("c-t1", OrderSide::Buy, "3", "102", TimeInForce::Ioc, None),
            order_id(1),
            ts(0),
        )
        .expect("IOC accepted");
    venue.advance(ts(50)).expect("advance");

    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(1), ts(50)),
            fill(order_id(1), "1", "100", "0.04", 4, Liquidity::Taker, ts(50)),
            fill(
                order_id(1),
                "1",
                "101",
                "0.0404",
                4,
                Liquidity::Taker,
                ts(50)
            ),
            expired(order_id(1), ExpiryReason::IocRemainder, ts(50)),
        ]
    );
    assert!(venue.open_orders().is_empty());
}

// --- FOK ----------------------------------------------------------------------

#[test]
fn fok_with_enough_depth_fills_entirely() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("99", "5")],
            vec![level("100", "1"), level("101", "1")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(
            limit("c-t2", OrderSide::Buy, "2", "101", TimeInForce::Fok, None),
            order_id(2),
            ts(0),
        )
        .expect("FOK accepted");
    venue.advance(ts(50)).expect("advance");

    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(2), ts(50)),
            fill(order_id(2), "1", "100", "0.04", 4, Liquidity::Taker, ts(50)),
            fill(
                order_id(2),
                "1",
                "101",
                "0.0404",
                4,
                Liquidity::Taker,
                ts(50)
            ),
        ]
    );
    assert!(venue.open_orders().is_empty());
}

#[test]
fn fok_one_unit_short_is_rejected_and_emits_no_fill() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("99", "5")],
            vec![level("100", "1"), level("101", "1")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(
            limit("c-t3", OrderSide::Buy, "3", "101", TimeInForce::Fok, None),
            order_id(3),
            ts(0),
        )
        .expect("FOK accepted for processing");
    venue.advance(ts(50)).expect("advance");

    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(3), ts(50)),
            VenueEvent::Rejected {
                order_id: order_id(3),
                reason: "FokUnfillable".to_owned(),
                at: ts(50),
            },
        ],
        "a FOK that cannot fill whole emits no fill at all"
    );
    assert!(venue.open_orders().is_empty());
}

// --- POST_ONLY ----------------------------------------------------------------

#[test]
fn post_only_that_would_cross_is_rejected_at_acceptance() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "5")], vec![level("100", "5")], ts(0)))
        .expect("book accepted");

    venue
        .submit(
            limit(
                "c-t4",
                OrderSide::Buy,
                "1",
                "101",
                TimeInForce::PostOnly,
                None,
            ),
            order_id(4),
            ts(0),
        )
        .expect("post-only accepted for processing");
    venue.advance(ts(50)).expect("advance");

    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(4), ts(50)),
            VenueEvent::Rejected {
                order_id: order_id(4),
                reason: "WouldTakeLiquidity".to_owned(),
                at: ts(50),
            },
        ]
    );
    assert!(
        venue.open_orders().is_empty(),
        "a rejected order never rests"
    );
}

#[test]
fn post_only_that_rests_fills_later_as_a_maker() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "2")], vec![level("100", "5")], ts(0)))
        .expect("book accepted");

    venue
        .submit(
            limit(
                "c-t5",
                OrderSide::Buy,
                "1",
                "99",
                TimeInForce::PostOnly,
                None,
            ),
            order_id(5),
            ts(0),
        )
        .expect("post-only accepted");
    venue.advance(ts(50)).expect("advance");
    assert_eq!(venue.drain(), vec![accepted(order_id(5), ts(50))]);
    assert_eq!(venue.open_orders().len(), 1);
    assert_eq!(venue.open_orders()[0].queue_ahead, qty("2"));

    // Two units of the print consume the queue ahead; the third fills the
    // resting order at its own limit with the maker rate.
    venue
        .on_trade(&print("99", "3", ts(60)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(5),
            "1",
            "99",
            "0.0099",
            1,
            Liquidity::Maker,
            ts(60)
        )]
    );
    assert!(venue.open_orders().is_empty());
}

// --- GTD ----------------------------------------------------------------------

#[test]
fn gtd_expires_exactly_at_expires_at_and_not_a_millisecond_before() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "5")], vec![level("100", "5")], ts(0)))
        .expect("book accepted");

    venue
        .submit(
            limit(
                "c-t6",
                OrderSide::Buy,
                "1",
                "99",
                TimeInForce::Gtd,
                Some(ts(1_000)),
            ),
            order_id(6),
            ts(0),
        )
        .expect("GTD accepted");
    venue.advance(ts(50)).expect("advance");
    assert_eq!(venue.drain(), vec![accepted(order_id(6), ts(50))]);
    assert_eq!(venue.open_orders().len(), 1);

    venue.advance(ts(999)).expect("advance");
    assert!(
        venue.drain().is_empty(),
        "still live one millisecond before"
    );
    assert_eq!(venue.open_orders().len(), 1);

    venue.advance(ts(1_000)).expect("advance");
    assert_eq!(
        venue.drain(),
        vec![expired(order_id(6), ExpiryReason::GtdElapsed, ts(1_000))]
    );
    assert!(venue.open_orders().is_empty());
}

#[test]
fn gtd_that_fills_completely_never_expires() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "5")], vec![level("100", "1")], ts(0)))
        .expect("book accepted");

    venue
        .submit(
            limit(
                "c-t7",
                OrderSide::Buy,
                "1",
                "101",
                TimeInForce::Gtd,
                Some(ts(1_000)),
            ),
            order_id(7),
            ts(0),
        )
        .expect("GTD accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();
    assert!(venue.open_orders().is_empty());

    venue.advance(ts(1_000)).expect("advance");
    assert!(
        venue.drain().is_empty(),
        "a filled GTD order has nothing left to expire"
    );
}

// --- GTC ----------------------------------------------------------------------

#[test]
fn gtc_stays_open_until_canceled() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "5")], vec![level("100", "5")], ts(0)))
        .expect("book accepted");

    venue
        .submit(
            limit("c-t8", OrderSide::Buy, "1", "99", TimeInForce::Gtc, None),
            order_id(8),
            ts(0),
        )
        .expect("GTC accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    venue.advance(ts(1_000_000)).expect("advance far");
    assert!(venue.drain().is_empty());
    assert_eq!(venue.open_orders().len(), 1);
    assert_eq!(venue.open_orders()[0].time_in_force, TimeInForce::Gtc);

    venue
        .cancel(order_id(8), ts(1_000_001))
        .expect("cancel queued");
    venue.advance(ts(1_000_026)).expect("cancel effective");
    assert_eq!(
        venue.drain(),
        vec![VenueEvent::Canceled {
            order_id: order_id(8),
            at: ts(1_000_026),
        }]
    );
    assert!(venue.open_orders().is_empty());
}

// --- request validation -------------------------------------------------------

#[test]
fn tif_request_validation_matches_the_d042_rules() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "5")], vec![level("100", "5")], ts(0)))
        .expect("book accepted");

    // GTD needs an expiry.
    assert_eq!(
        venue.submit(
            limit("c-v10", OrderSide::Buy, "1", "99", TimeInForce::Gtd, None),
            order_id(20),
            ts(0)
        ),
        Err(VenueError::InvalidOrder {
            reason: "a GTD order needs an expires_at instant",
        })
    );

    // No other time in force may carry one.
    assert_eq!(
        venue.submit(
            limit(
                "c-v11",
                OrderSide::Buy,
                "1",
                "99",
                TimeInForce::Gtc,
                Some(ts(1_000))
            ),
            order_id(21),
            ts(0)
        ),
        Err(VenueError::InvalidOrder {
            reason: "expires_at belongs to a GTD order only",
        })
    );

    // The expiry must not predate acceptance (submit at 0, accept at 50).
    assert_eq!(
        venue.submit(
            limit(
                "c-v12",
                OrderSide::Buy,
                "1",
                "99",
                TimeInForce::Gtd,
                Some(ts(40))
            ),
            order_id(22),
            ts(0)
        ),
        Err(VenueError::InvalidOrder {
            reason: "a GTD expiry cannot precede acceptance",
        })
    );

    // A market order cannot rest for a GTD expiry or be post-only.
    let mut market_gtd = limit(
        "c-v13",
        OrderSide::Buy,
        "1",
        "99",
        TimeInForce::Gtd,
        Some(ts(1_000)),
    );
    market_gtd.order_type = OrderType::Market;
    market_gtd.limit_price = None;
    assert_eq!(
        venue.submit(market_gtd, order_id(23), ts(0)),
        Err(VenueError::InvalidOrder {
            reason: "a market order cannot rest until a GTD expiry",
        })
    );

    let mut market_post_only = limit(
        "c-v14",
        OrderSide::Buy,
        "1",
        "99",
        TimeInForce::PostOnly,
        None,
    );
    market_post_only.order_type = OrderType::Market;
    market_post_only.limit_price = None;
    assert_eq!(
        venue.submit(market_post_only, order_id(24), ts(0)),
        Err(VenueError::InvalidOrder {
            reason: "a post-only order must be a limit order",
        })
    );

    // A stop rests until it triggers, so it cannot be IOC.
    let mut stop_ioc = limit("c-v15", OrderSide::Sell, "1", "99", TimeInForce::Ioc, None);
    stop_ioc.order_type = OrderType::StopLoss;
    stop_ioc.stop_price = Some(price("99"));
    assert_eq!(
        venue.submit(stop_ioc, order_id(25), ts(0)),
        Err(VenueError::InvalidOrder {
            reason: "a stop order rests until it triggers; it honours GTC or GTD only",
        })
    );
}
