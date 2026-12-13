//! Trade-path stop tests for the paper venue v2 (P5-T11, D-042 (1)).
//!
//! A stop reacts to the **trade path**, never to a book update or a poll
//! (audit H1): a new book snapshot alone must move nothing. Every number is an
//! exact decimal string; expected events are written literally.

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
    ExecutionVenue, FeeDraft, FeeSchedule, FillDraft, L2Book, LatencyModel, Level, Liquidity,
    PaperVenue, SubmitRequest, TradePrint, TrailingStop, VenueError, VenueEvent,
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

/// A base request carrying `client` as its idempotency key.
fn request(client: &str, side: OrderSide, order_type: OrderType, qty_text: &str) -> SubmitRequest {
    SubmitRequest {
        client_order_id: client.to_owned(),
        book: BookId::Manual,
        symbol: SYMBOL.to_owned(),
        side,
        order_type,
        qty: qty(qty_text),
        limit_price: None,
        stop_price: None,
        trailing: None,
        time_in_force: TimeInForce::Gtc,
        expires_at: None,
        reduce_only: false,
    }
}

/// A fixed stop request.
fn stop(client: &str, side: OrderSide, qty_text: &str, stop_text: &str) -> SubmitRequest {
    let mut request = request(client, side, OrderType::StopLoss, qty_text);
    request.stop_price = Some(price(stop_text));
    request
}

/// A trailing stop request.
fn trailing(client: &str, side: OrderSide, qty_text: &str, distance_bps: u32) -> SubmitRequest {
    let mut request = request(client, side, OrderType::StopLoss, qty_text);
    request.trailing = Some(TrailingStop { distance_bps });
    request
}

/// A stop-limit request.
fn stop_limit(
    client: &str,
    side: OrderSide,
    qty_text: &str,
    stop_text: &str,
    limit_text: &str,
) -> SubmitRequest {
    let mut request = request(client, side, OrderType::StopLimit, qty_text);
    request.stop_price = Some(price(stop_text));
    request.limit_price = Some(price(limit_text));
    request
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

// --- a sell stop fires on the tape, not on a book update ---------------------

#[test]
fn sell_stop_triggers_on_the_first_print_at_the_trigger_not_on_a_book_update() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("99", "2"), level("98", "2")],
            vec![level("100", "2")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(stop("c-s1", OrderSide::Sell, "1", "99"), order_id(1), ts(0))
        .expect("stop accepted");
    venue.advance(ts(50)).expect("advance");
    assert_eq!(venue.drain(), vec![accepted(order_id(1), ts(50))]);

    let open = venue.open_orders();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].order_type, OrderType::StopLoss);
    assert_eq!(open[0].stop_price, Some(price("99")));
    assert_eq!(open[0].trailing_extreme, None);

    // A book that trades through the trigger moves nothing: only a print acts.
    venue
        .on_book(book(
            vec![level("98", "2"), level("97", "2")],
            vec![level("100", "2")],
            ts(60),
        ))
        .expect("book accepted");
    assert!(
        venue.drain().is_empty(),
        "a book update never triggers a stop"
    );
    assert_eq!(venue.open_orders().len(), 1);

    // A print above the trigger does not trigger a sell stop either.
    venue
        .on_trade(&print("99.5", "1", ts(61)))
        .expect("print applied");
    assert!(venue.drain().is_empty());
    assert_eq!(venue.open_orders().len(), 1);

    // The first print at the trigger fills as a market sell against the book.
    venue
        .on_trade(&print("99", "0.1", ts(62)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(1),
            "1",
            "98",
            "0.0392",
            4,
            Liquidity::Taker,
            ts(62)
        )]
    );
    assert!(venue.open_orders().is_empty());
}

// --- a stop becomes a market order -------------------------------------------

#[test]
fn stop_fills_as_a_market_order_at_book_prices_with_taker_fees() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("99", "1"), level("98", "2")],
            vec![level("100", "1")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(stop("c-s2", OrderSide::Sell, "3", "99"), order_id(2), ts(0))
        .expect("stop accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    venue
        .on_trade(&print("99", "0.1", ts(60)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![
            fill(
                order_id(2),
                "1",
                "99",
                "0.0396",
                4,
                Liquidity::Taker,
                ts(60)
            ),
            fill(
                order_id(2),
                "2",
                "98",
                "0.0784",
                4,
                Liquidity::Taker,
                ts(60)
            ),
        ]
    );
    assert!(venue.open_orders().is_empty());
}

// --- a triggered stop-limit that cannot trade rests --------------------------

#[test]
fn stop_limit_rests_at_its_limit_when_not_marketable_after_the_trigger() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "3")], vec![level("101", "3")], ts(0)))
        .expect("book accepted");

    venue
        .submit(
            stop_limit("c-s3", OrderSide::Sell, "1", "99", "100"),
            order_id(3),
            ts(0),
        )
        .expect("stop-limit accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    // The trigger fires, but a sell at 100 does not cross a best bid of 99:
    // the order rests at its own limit and emits no fill.
    venue
        .on_trade(&print("99", "1", ts(60)))
        .expect("print applied");
    assert!(venue.drain().is_empty(), "an unmarketable stop-limit rests");
    let open = venue.open_orders();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].order_type, OrderType::Limit);
    assert_eq!(open[0].limit_price, Some(price("100")));
    assert_eq!(open[0].stop_price, None);
    assert_eq!(open[0].queue_ahead, Qty::ZERO);

    // A later print at its limit fills it as a maker.
    venue
        .on_trade(&print("100", "1", ts(61)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(3),
            "1",
            "100",
            "0.01",
            1,
            Liquidity::Maker,
            ts(61)
        )]
    );
    assert!(venue.open_orders().is_empty());
}

// --- a triggered stop-limit that can trade becomes a taker -------------------

#[test]
fn stop_limit_takes_liquidity_when_its_limit_is_marketable_after_the_trigger() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "2")], vec![level("100", "2")], ts(0)))
        .expect("book accepted");

    venue
        .submit(
            stop_limit("c-s9", OrderSide::Sell, "2", "99", "98"),
            order_id(9),
            ts(0),
        )
        .expect("stop-limit accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    venue
        .on_trade(&print("99", "0.1", ts(60)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(9),
            "2",
            "99",
            "0.0792",
            4,
            Liquidity::Taker,
            ts(60)
        )]
    );
    assert!(venue.open_orders().is_empty());
}

// --- stops are evaluated after the resting limits ----------------------------

#[test]
fn resting_limit_fills_before_a_stop_triggers_on_the_same_print() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "5")], vec![level("100", "5")], ts(0)))
        .expect("book accepted");

    let mut resting = request("c-s10a", OrderSide::Buy, OrderType::Limit, "1");
    resting.limit_price = Some(price("99"));
    venue
        .submit(resting, order_id(10), ts(0))
        .expect("resting limit accepted");
    venue
        .submit(
            stop("c-s10b", OrderSide::Sell, "1", "99"),
            order_id(11),
            ts(0),
        )
        .expect("stop accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    // The print first consumes the five units ahead of the resting buy and
    // fills it as a maker; only then does it reach the sell stop, whose market
    // fill is a taker fill. Both events are stamped at the same instant and
    // ordered maker first.
    venue
        .on_trade(&print("99", "6", ts(60)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![
            fill(
                order_id(10),
                "1",
                "99",
                "0.0099",
                1,
                Liquidity::Maker,
                ts(60)
            ),
            fill(
                order_id(11),
                "1",
                "99",
                "0.0396",
                4,
                Liquidity::Taker,
                ts(60)
            ),
        ]
    );
    assert!(venue.open_orders().is_empty());
}

// --- stop request validation --------------------------------------------------

#[test]
fn stop_request_validation_matches_the_d042_rules() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("99", "5")], vec![level("100", "5")], ts(0)))
        .expect("book accepted");

    // A trailing stop may not also carry a fixed trigger.
    let mut both = trailing("c-v1", OrderSide::Sell, "1", 100);
    both.stop_price = Some(price("99"));
    assert_eq!(
        venue.submit(both, order_id(20), ts(0)),
        Err(VenueError::InvalidOrder {
            reason: "a stop-loss order needs one positive stop price or one trailing distance",
        })
    );

    // A stop-loss has no limit price.
    let mut stop_with_limit = stop("c-v2", OrderSide::Sell, "1", "99");
    stop_with_limit.limit_price = Some(price("98"));
    assert_eq!(
        venue.submit(stop_with_limit, order_id(21), ts(0)),
        Err(VenueError::InvalidOrder {
            reason: "a stop-loss order has no limit price; use a stop-limit",
        })
    );

    // A stop-limit needs both prices and may not trail.
    let mut stop_limit_without_limit = request("c-v3", OrderSide::Sell, OrderType::StopLimit, "1");
    stop_limit_without_limit.stop_price = Some(price("99"));
    assert_eq!(
        venue.submit(stop_limit_without_limit, order_id(22), ts(0)),
        Err(VenueError::InvalidPrice {
            what: "stop-limit order",
            price: None,
        })
    );

    let mut trailing_limit = stop_limit("c-v4", OrderSide::Sell, "1", "99", "98");
    trailing_limit.trailing = Some(TrailingStop { distance_bps: 100 });
    assert_eq!(
        venue.submit(trailing_limit, order_id(23), ts(0)),
        Err(VenueError::InvalidOrder {
            reason: "a stop-limit order cannot trail",
        })
    );

    // A zero or 100 % trailing distance is not a stop.
    for (client, distance, random) in [("c-v5", 0_u32, 24_u128), ("c-v6", 10_000, 25)] {
        assert_eq!(
            venue.submit(
                trailing(client, OrderSide::Sell, "1", distance),
                order_id(random),
                ts(0)
            ),
            Err(VenueError::InvalidOrder {
                reason: "a stop-loss order needs one positive stop price or one trailing distance",
            })
        );
    }

    // A market order cannot carry a stop.
    let mut market_stop = request("c-v7", OrderSide::Buy, OrderType::Market, "1");
    market_stop.stop_price = Some(price("100"));
    assert_eq!(
        venue.submit(market_stop, order_id(26), ts(0)),
        Err(VenueError::InvalidOrder {
            reason: "a market order cannot carry a stop",
        })
    );

    // Bracket and TWAP wait for T12.
    for (client, order_type, random) in [
        ("c-v8", OrderType::Bracket, 27_u128),
        ("c-v9", OrderType::Twap, 28),
    ] {
        assert_eq!(
            venue.submit(
                request(client, OrderSide::Buy, order_type, "1"),
                order_id(random),
                ts(0)
            ),
            Err(VenueError::UnsupportedOrderType { order_type })
        );
    }
}

// --- a trailing sell ----------------------------------------------------------

#[test]
fn trailing_sell_stop_trigger_follows_new_highs_down_and_never_up() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("95", "10")],
            vec![level("100", "10")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(
            trailing("c-s4", OrderSide::Sell, "1", 100),
            order_id(4),
            ts(0),
        )
        .expect("trailing stop accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();
    assert_eq!(
        venue.open_orders()[0].stop_price,
        None,
        "no print has set an extreme yet"
    );

    venue
        .on_trade(&print("100", "1", ts(60)))
        .expect("print applied");
    assert_eq!(venue.open_orders()[0].trailing_extreme, Some(price("100")));
    assert_eq!(venue.open_orders()[0].stop_price, Some(price("99")));

    venue
        .on_trade(&print("101", "1", ts(61)))
        .expect("print applied");
    assert_eq!(venue.open_orders()[0].trailing_extreme, Some(price("101")));
    assert_eq!(venue.open_orders()[0].stop_price, Some(price("99.99")));

    // A lower high moves nothing: the trigger never rises.
    venue
        .on_trade(&print("100.5", "1", ts(62)))
        .expect("print applied");
    assert_eq!(venue.open_orders()[0].trailing_extreme, Some(price("101")));
    assert_eq!(venue.open_orders()[0].stop_price, Some(price("99.99")));

    venue
        .on_trade(&print("102", "1", ts(63)))
        .expect("print applied");
    assert_eq!(venue.open_orders()[0].stop_price, Some(price("100.98")));

    venue
        .on_trade(&print("101", "1", ts(64)))
        .expect("print applied");
    assert_eq!(venue.open_orders()[0].stop_price, Some(price("100.98")));

    venue
        .on_trade(&print("100.98", "1", ts(65)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(4),
            "1",
            "95",
            "0.038",
            4,
            Liquidity::Taker,
            ts(65)
        )]
    );
    assert!(venue.open_orders().is_empty());
}

// --- trailing buy -------------------------------------------------------------

#[test]
fn trailing_buy_stop_trigger_follows_new_lows_up_and_never_down() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("90", "10")],
            vec![level("105", "10")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(
            trailing("c-s5", OrderSide::Buy, "1", 100),
            order_id(5),
            ts(0),
        )
        .expect("trailing stop accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    venue
        .on_trade(&print("100", "1", ts(60)))
        .expect("print applied");
    assert_eq!(venue.open_orders()[0].trailing_extreme, Some(price("100")));
    assert_eq!(venue.open_orders()[0].stop_price, Some(price("101")));

    venue
        .on_trade(&print("99", "1", ts(61)))
        .expect("print applied");
    assert_eq!(venue.open_orders()[0].trailing_extreme, Some(price("99")));
    assert_eq!(venue.open_orders()[0].stop_price, Some(price("99.99")));

    // A higher low moves nothing: the trigger never falls.
    venue
        .on_trade(&print("99.5", "1", ts(62)))
        .expect("print applied");
    assert_eq!(venue.open_orders()[0].trailing_extreme, Some(price("99")));
    assert_eq!(venue.open_orders()[0].stop_price, Some(price("99.99")));

    venue
        .on_trade(&print("99.99", "1", ts(63)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(5),
            "1",
            "105",
            "0.042",
            4,
            Liquidity::Taker,
            ts(63)
        )]
    );
    assert!(venue.open_orders().is_empty());
}

// --- an empty book rejects the triggered stop --------------------------------

#[test]
fn triggered_stop_with_empty_book_is_rejected_and_leaves_nothing_open() {
    let mut venue = venue();
    venue
        .on_book(book(vec![], vec![level("100", "1")], ts(0)))
        .expect("a book with one empty side is valid");

    venue
        .submit(stop("c-s6", OrderSide::Sell, "1", "99"), order_id(6), ts(0))
        .expect("stop accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    venue
        .on_trade(&print("99", "1", ts(60)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![VenueEvent::Rejected {
            order_id: order_id(6),
            reason: "NoBook".to_owned(),
            at: ts(60),
        }]
    );
    assert!(
        venue.open_orders().is_empty(),
        "nothing rests after a rejection"
    );
}

// --- a stop that never triggers stays open -----------------------------------

#[test]
fn stop_that_never_triggers_stays_open_across_many_prints() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("90", "5")], vec![level("100", "5")], ts(0)))
        .expect("book accepted");

    venue
        .submit(stop("c-s7", OrderSide::Sell, "1", "50"), order_id(7), ts(0))
        .expect("stop accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    for step in 0..10_i64 {
        venue
            .on_trade(&print("100", "1", ts(60 + step)))
            .expect("print applied");
        assert!(venue.drain().is_empty());
        assert_eq!(venue.open_orders().len(), 1);
        assert_eq!(venue.open_orders()[0].stop_price, Some(price("50")));
    }
}

// --- a GTD stop expires -------------------------------------------------------

#[test]
fn gtd_stop_expires_at_its_instant() {
    let mut venue = venue();
    venue
        .on_book(book(vec![level("90", "5")], vec![level("100", "5")], ts(0)))
        .expect("book accepted");

    let mut request = stop("c-s11", OrderSide::Sell, "1", "50");
    request.time_in_force = TimeInForce::Gtd;
    request.expires_at = Some(ts(1_000));
    venue
        .submit(request, order_id(12), ts(0))
        .expect("GTD stop accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    venue.advance(ts(999)).expect("advance");
    assert!(venue.drain().is_empty());
    assert_eq!(venue.open_orders().len(), 1);

    venue.advance(ts(1_000)).expect("advance");
    assert_eq!(
        venue.drain(),
        vec![VenueEvent::Expired {
            order_id: order_id(12),
            at: ts(1_000),
            reason: ap_oms::ExpiryReason::GtdElapsed,
        }]
    );
    assert!(venue.open_orders().is_empty());
}

// --- trailing rounding --------------------------------------------------------

#[test]
fn trailing_trigger_rounds_to_eight_decimal_places() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("0.9", "10")],
            vec![level("2", "10")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(
            trailing("c-s8", OrderSide::Sell, "1", 33),
            order_id(8),
            ts(0),
        )
        .expect("trailing stop accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    venue
        .on_trade(&print("1.00000001", "1", ts(60)))
        .expect("print applied");
    // 1.00000001 × (1 − 33/10_000) = 0.996700009967, rounded to 8 dp.
    assert_eq!(venue.open_orders()[0].stop_price, Some(price("0.99670001")));
}
