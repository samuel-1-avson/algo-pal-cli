//! Exact-decimal tests of the paper venue v2 (P5-T10, D-041).
//!
//! The file follows the brief's cases A–J, then adds the lifecycle cases the
//! brief asks the implementation to document and test (a cancel after
//! acceptance, a replacement with latency, and one print allocated across two
//! resting orders):
//!
//! - A: malformed books and unsupported or invalid requests;
//! - B: a market buy walking three ask levels with per-level taker fees;
//! - C: a market order that runs out of book expires its remainder;
//! - D: a marketable limit takes the book's prices and never pays its limit;
//! - E: a resting limit buy with a `queue_ahead` estimate and maker fills;
//! - F: a partial fill leaves the order open with the reduced remaining;
//! - G: latency gates acceptance, and a cancel before acceptance never fills;
//! - H: a stale book is rejected and does not replace the stored one;
//! - I: identical call sequences produce identical events and open orders;
//! - J: maker and taker fees are exact, half-even and never negative;
//! - K: a cancel after acceptance takes effect at the cancel latency;
//! - L: a replacement amends a resting order in place after the accept latency;
//! - M: one print is allocated across resting orders in price priority.
//!
//! Every number is an exact decimal string. There is no floating point in this
//! file and no comparison against a computed value: expected events are written
//! out literally, so a bug in the venue cannot agree with itself.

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
    Ack, ExecutionVenue, FeeDraft, FeeSchedule, FillDraft, L2Book, LatencyModel, Level, Liquidity,
    OpenOrder, PaperVenue, SETTLEMENT_CURRENCY, SubmitRequest, TradePrint, VenueError, VenueEvent,
};
use jiff::{SignedDuration, Timestamp};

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

/// A `BTC/USD` request carrying `client` as its idempotency key.
fn request(
    client: &str,
    side: OrderSide,
    order_type: OrderType,
    qty_text: &str,
    limit_text: Option<&str>,
) -> SubmitRequest {
    SubmitRequest {
        client_order_id: client.to_owned(),
        book: BookId::Manual,
        symbol: SYMBOL.to_owned(),
        side,
        order_type,
        qty: qty(qty_text),
        limit_price: limit_text.map(price),
        stop_price: None,
        trailing: None,
        time_in_force: TimeInForce::Gtc,
        expires_at: None,
    }
}

/// A market request.
fn market(client: &str, side: OrderSide, qty_text: &str) -> SubmitRequest {
    request(client, side, OrderType::Market, qty_text, None)
}

/// A limit request.
fn limit(client: &str, side: OrderSide, qty_text: &str, price_text: &str) -> SubmitRequest {
    request(client, side, OrderType::Limit, qty_text, Some(price_text))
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
fn accepted(order: OrderId, venue_order_id: &str, at: Timestamp) -> VenueEvent {
    VenueEvent::Accepted {
        order_id: order,
        venue_order_id: venue_order_id.to_owned(),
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

// --- A: malformed and unsupported inputs -------------------------------------

#[test]
fn a_rejects_malformed_books_and_unsupported_requests() {
    let mut venue = venue();

    let crossed = book(vec![level("100", "1")], vec![level("99", "1")], ts(0));
    assert!(matches!(
        venue.on_book(crossed),
        Err(VenueError::MalformedBook { .. })
    ));

    let descending_bids = book(
        vec![level("100", "1"), level("101", "1")],
        vec![level("102", "1")],
        ts(0),
    );
    assert!(matches!(
        venue.on_book(descending_bids),
        Err(VenueError::MalformedBook { .. })
    ));

    let ascending_asks = book(
        vec![level("100", "1")],
        vec![level("102", "1"), level("101", "1")],
        ts(0),
    );
    assert!(matches!(
        venue.on_book(ascending_asks),
        Err(VenueError::MalformedBook { .. })
    ));

    let zero_qty = book(vec![level("100", "0")], vec![level("101", "1")], ts(0));
    assert!(matches!(
        venue.on_book(zero_qty),
        Err(VenueError::MalformedBook { .. })
    ));

    let zero_price = book(vec![level("0", "1")], vec![level("101", "1")], ts(0));
    assert!(matches!(
        venue.on_book(zero_price),
        Err(VenueError::MalformedBook { .. })
    ));

    venue
        .on_book(book(
            vec![level("100", "5")],
            vec![level("101", "5")],
            ts(0),
        ))
        .expect("a well-formed book is accepted");

    let bracket = request("c-a1", OrderSide::Buy, OrderType::Bracket, "1", Some("100"));
    assert_eq!(
        venue.submit(bracket, order_id(1), ts(1)),
        Err(VenueError::UnsupportedOrderType {
            order_type: OrderType::Bracket,
        })
    );

    let zero = market("c-a2", OrderSide::Buy, "0");
    assert_eq!(
        venue.submit(zero, order_id(2), ts(2)),
        Err(VenueError::InvalidQuantity {
            what: "order",
            qty: Qty::ZERO,
        })
    );

    let no_price = request("c-a3", OrderSide::Buy, OrderType::Limit, "1", None);
    assert_eq!(
        venue.submit(no_price, order_id(3), ts(3)),
        Err(VenueError::InvalidPrice {
            what: "limit order",
            price: None,
        })
    );

    let no_stop = request(
        "c-a4",
        OrderSide::Buy,
        OrderType::StopLimit,
        "1",
        Some("100"),
    );
    assert_eq!(
        venue.submit(no_stop, order_id(4), ts(4)),
        Err(VenueError::InvalidOrder {
            reason: "a stop-limit order needs a positive stop price",
        })
    );

    let first = market("c-a5", OrderSide::Buy, "1");
    venue
        .submit(first, order_id(5), ts(5))
        .expect("the first submit is accepted");

    let duplicate = market("c-a5", OrderSide::Buy, "1");
    assert_eq!(
        venue.submit(duplicate, order_id(6), ts(6)),
        Err(VenueError::DuplicateClientOrderId {
            client_order_id: "c-a5".to_owned(),
        })
    );

    let mut other_symbol = market("c-a6", OrderSide::Buy, "1");
    other_symbol.symbol = "ETH/USD".to_owned();
    assert_eq!(
        venue.submit(other_symbol, order_id(7), ts(7)),
        Err(VenueError::NoBook {
            symbol: "ETH/USD".to_owned(),
        })
    );

    assert!(venue.drain().is_empty());
    assert!(venue.open_orders().is_empty());
}

// --- B: a market buy over three ask levels -----------------------------------

#[test]
fn b_market_buy_walks_three_ask_levels_with_exact_taker_fees() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("99", "10")],
            vec![level("100", "1"), level("101", "2"), level("102", "3")],
            ts(0),
        ))
        .expect("book accepted");

    let ack = venue
        .submit(market("c-b1", OrderSide::Buy, "6"), order_id(10), ts(10))
        .expect("market buy accepted");
    assert_eq!(
        ack,
        Ack {
            order_id: order_id(10),
            accepts_at: ts(60),
        }
    );
    assert!(
        venue.drain().is_empty(),
        "nothing happens before acceptance"
    );
    assert!(
        venue.open_orders().is_empty(),
        "a pending order is invisible"
    );

    venue
        .advance(ts(60))
        .expect("acceptance applies exactly at its instant");

    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(10), "PAPER-000000000001", ts(60)),
            fill(
                order_id(10),
                "1",
                "100",
                "0.04",
                4,
                Liquidity::Taker,
                ts(60)
            ),
            fill(
                order_id(10),
                "2",
                "101",
                "0.0808",
                4,
                Liquidity::Taker,
                ts(60)
            ),
            fill(
                order_id(10),
                "3",
                "102",
                "0.1224",
                4,
                Liquidity::Taker,
                ts(60)
            ),
        ]
    );
    assert!(
        venue.open_orders().is_empty(),
        "the request filled completely"
    );
    assert!(venue.drain().is_empty(), "drain clears the buffer");
}

// --- C: insufficient depth ---------------------------------------------------

#[test]
fn c_market_with_insufficient_depth_expires_its_remainder() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![],
            vec![level("100", "1"), level("101", "1")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(market("c-c1", OrderSide::Buy, "5"), order_id(20), ts(0))
        .expect("market buy accepted");
    venue.advance(ts(50)).expect("advance");

    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(20), "PAPER-000000000001", ts(50)),
            fill(
                order_id(20),
                "1",
                "100",
                "0.04",
                4,
                Liquidity::Taker,
                ts(50)
            ),
            fill(
                order_id(20),
                "1",
                "101",
                "0.0404",
                4,
                Liquidity::Taker,
                ts(50)
            ),
            VenueEvent::Expired {
                order_id: order_id(20),
                at: ts(50),
                reason: ap_oms::ExpiryReason::NoLiquidity,
            },
        ]
    );
    assert!(venue.open_orders().is_empty());
}

// --- D: a marketable limit ---------------------------------------------------

#[test]
fn d_marketable_limit_buy_fills_at_ask_prices_never_at_the_limit() {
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
            limit("c-d1", OrderSide::Buy, "2", "102"),
            order_id(30),
            ts(0),
        )
        .expect("marketable limit accepted");
    venue.advance(ts(50)).expect("advance");

    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(30), "PAPER-000000000001", ts(50)),
            fill(
                order_id(30),
                "1",
                "100",
                "0.04",
                4,
                Liquidity::Taker,
                ts(50)
            ),
            fill(
                order_id(30),
                "1",
                "101",
                "0.0404",
                4,
                Liquidity::Taker,
                ts(50)
            ),
        ]
    );
    assert!(
        venue.open_orders().is_empty(),
        "a fully filled limit leaves nothing resting and never trades at 102"
    );

    // A marketable limit larger than the book rests only its remainder, at its
    // own limit and at the front of that level (the walk consumed the levels).
    venue
        .submit(
            limit("c-d2", OrderSide::Buy, "3", "102"),
            order_id(31),
            ts(60),
        )
        .expect("second marketable limit accepted");
    venue.advance(ts(110)).expect("advance");

    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(31), "PAPER-000000000002", ts(110)),
            fill(
                order_id(31),
                "1",
                "100",
                "0.04",
                4,
                Liquidity::Taker,
                ts(110)
            ),
            fill(
                order_id(31),
                "1",
                "101",
                "0.0404",
                4,
                Liquidity::Taker,
                ts(110)
            ),
        ]
    );
    let open = venue.open_orders();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].remaining, qty("1"));
    assert_eq!(open[0].limit_price, Some(price("102")));
    assert_eq!(open[0].queue_ahead, Qty::ZERO);
}

// --- E: a resting limit buy and its queue ------------------------------------

#[test]
fn e_resting_limit_buy_joins_the_queue_and_fills_as_maker() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("100", "5")],
            vec![level("101", "5")],
            ts(0),
        ))
        .expect("book accepted");

    let ack = venue
        .submit(
            limit("c-e1", OrderSide::Buy, "2", "100"),
            order_id(40),
            ts(5),
        )
        .expect("resting limit accepted");
    assert_eq!(ack.accepts_at, ts(55));

    venue.advance(ts(55)).expect("advance");
    assert_eq!(
        venue.drain(),
        vec![accepted(order_id(40), "PAPER-000000000001", ts(55))]
    );
    let open = venue.open_orders();
    assert_eq!(open.len(), 1);
    assert_eq!(
        open[0].queue_ahead,
        qty("5"),
        "the whole bid level is ahead"
    );
    assert_eq!(open[0].remaining, qty("2"));

    // A print stamped before the order was accepted cannot fill or move it.
    venue
        .on_trade(&print("100", "5", ts(54)))
        .expect("print applied");
    assert!(venue.drain().is_empty());
    assert_eq!(venue.open_orders()[0].queue_ahead, qty("5"));

    // A trade for exactly the queue ahead moves the queue and fills nothing.
    venue
        .on_trade(&print("100", "5", ts(60)))
        .expect("print applied");
    assert!(venue.drain().is_empty());
    assert_eq!(venue.open_orders()[0].queue_ahead, Qty::ZERO);
    assert_eq!(venue.open_orders()[0].remaining, qty("2"));

    // The next trade of one fills one at the limit, as maker.
    venue
        .on_trade(&print("100", "1", ts(61)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(40),
            "1",
            "100",
            "0.01",
            1,
            Liquidity::Maker,
            ts(61),
        )]
    );
    assert_eq!(venue.open_orders()[0].remaining, qty("1"));
    assert_eq!(venue.open_orders()[0].filled_qty, qty("1"));

    // A trade through the limit fills the rest at the limit, not at the print.
    venue
        .on_trade(&print("99", "5", ts(62)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(40),
            "1",
            "100",
            "0.01",
            1,
            Liquidity::Maker,
            ts(62),
        )]
    );
    assert!(venue.open_orders().is_empty());
}

// --- F: partial fills --------------------------------------------------------

#[test]
fn f_partial_fill_leaves_the_order_open_with_the_reduced_remaining() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("100", "10")],
            vec![level("101", "10")],
            ts(0),
        ))
        .expect("book accepted");

    venue
        .submit(
            limit("c-f1", OrderSide::Sell, "5", "101"),
            order_id(50),
            ts(0),
        )
        .expect("resting sell accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();
    assert_eq!(venue.open_orders()[0].queue_ahead, qty("10"));

    // The print trades through the ask, so it fills without consuming the queue.
    venue
        .on_trade(&print("102", "2", ts(70)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(50),
            "2",
            "101",
            "0.0202",
            1,
            Liquidity::Maker,
            ts(70),
        )]
    );
    let open = venue.open_orders();
    assert_eq!(open.len(), 1, "a partial fill keeps the order open");
    assert_eq!(open[0].qty, qty("5"));
    assert_eq!(open[0].filled_qty, qty("2"));
    assert_eq!(open[0].remaining, qty("3"));
}

// --- G: latency --------------------------------------------------------------

#[test]
fn g_latency_gates_acceptance_and_a_cancel_before_acceptance_never_fills() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("100", "1")],
            vec![level("101", "1")],
            ts(0),
        ))
        .expect("book accepted");

    let ack = venue
        .submit(market("c-g1", OrderSide::Buy, "1"), order_id(60), ts(0))
        .expect("market accepted");
    assert_eq!(ack.accepts_at, ts(50));
    venue.advance(ts(49)).expect("advance");
    assert!(venue.drain().is_empty(), "no event before accepts_at");
    assert!(venue.open_orders().is_empty(), "no order before accepts_at");

    venue.advance(ts(50)).expect("advance");
    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(60), "PAPER-000000000001", ts(50)),
            fill(
                order_id(60),
                "1",
                "101",
                "0.0404",
                4,
                Liquidity::Taker,
                ts(50)
            ),
        ]
    );

    // A cancel requested before acceptance is due at t+25, before the order
    // would have been accepted at t+50. It removes the order and emits
    // `Canceled` at its own instant; the order is never accepted and never
    // fills.
    let ack = venue
        .submit(market("c-g2", OrderSide::Buy, "1"), order_id(61), ts(100))
        .expect("market accepted");
    assert_eq!(ack.accepts_at, ts(150));
    venue.cancel(order_id(61), ts(101)).expect("cancel queued");

    venue.advance(ts(125)).expect("advance");
    assert!(venue.drain().is_empty(), "the cancel is not due yet");
    venue.advance(ts(126)).expect("advance");
    assert_eq!(
        venue.drain(),
        vec![VenueEvent::Canceled {
            order_id: order_id(61),
            at: ts(126),
        }]
    );
    venue
        .advance(ts(1_000))
        .expect("advance far past acceptance");
    assert!(venue.drain().is_empty(), "the canceled order never filled");
    assert!(venue.open_orders().is_empty());
}

// --- H: stale books ----------------------------------------------------------

#[test]
fn h_a_stale_book_is_rejected_and_does_not_replace_the_stored_one() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("100", "5")],
            vec![level("101", "5")],
            ts(100),
        ))
        .expect("book accepted");

    let stale = book(vec![level("50", "5")], vec![level("200", "5")], ts(99));
    assert_eq!(
        venue.on_book(stale),
        Err(VenueError::StaleBook {
            symbol: SYMBOL.to_owned(),
            incoming_at: ts(99),
            latest_at: ts(100),
        })
    );

    // The stored book still matches: the buy pays 101, never 200.
    venue
        .submit(market("c-h1", OrderSide::Buy, "1"), order_id(70), ts(101))
        .expect("market accepted");
    venue.advance(ts(151)).expect("advance");
    assert_eq!(
        venue.drain(),
        vec![
            accepted(order_id(70), "PAPER-000000000001", ts(151)),
            fill(
                order_id(70),
                "1",
                "101",
                "0.0404",
                4,
                Liquidity::Taker,
                ts(151)
            ),
        ]
    );
}

// --- I: determinism ----------------------------------------------------------

/// Runs one fixed script and returns everything it produced.
fn run_script() -> (Vec<VenueEvent>, Vec<OpenOrder>) {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("100", "5"), level("99", "5")],
            vec![level("101", "5"), level("102", "5")],
            ts(0),
        ))
        .expect("book accepted");
    venue
        .submit(
            limit("c-i1", OrderSide::Buy, "3", "100"),
            order_id(80),
            ts(0),
        )
        .expect("limit accepted");
    venue
        .submit(market("c-i2", OrderSide::Sell, "2"), order_id(81), ts(0))
        .expect("market accepted");
    venue.advance(ts(50)).expect("advance");
    venue
        .on_trade(&print("100", "7", ts(60)))
        .expect("print applied");
    venue
        .on_book(book(
            vec![level("100", "2"), level("99", "5")],
            vec![level("101", "9")],
            ts(70),
        ))
        .expect("book accepted");
    venue
        .on_trade(&print("99", "4", ts(80)))
        .expect("print applied");
    venue.advance(ts(200)).expect("advance");
    (venue.drain(), venue.open_orders())
}

#[test]
fn i_identical_call_sequences_produce_identical_results() {
    let first = run_script();
    let second = run_script();

    assert_eq!(first, second);
    assert!(!first.0.is_empty(), "the script produces events");
}

// --- J: fees -----------------------------------------------------------------

#[test]
fn j_fees_are_exact_half_even_and_never_negative() {
    let schedule = FeeSchedule {
        maker_bps: 1,
        taker_bps: 4,
    };
    assert_eq!(schedule, FeeSchedule::DEFAULT);

    // The brief's boundary: one unit at 100 at 1 bps and at 4 bps.
    assert_eq!(
        schedule.fee(usd("100"), Liquidity::Maker).unwrap(),
        usd("0.01")
    );
    assert_eq!(
        schedule.fee(usd("100"), Liquidity::Taker).unwrap(),
        usd("0.04")
    );

    // A fee is a non-negative cost: a signed notional pays the same fee.
    assert_eq!(
        schedule.fee(usd("-100"), Liquidity::Taker).unwrap(),
        usd("0.04")
    );

    // Half-even at eight decimal places: 1.5e-8 rounds up to 2e-8, 0.5e-8
    // rounds down to zero.
    assert_eq!(
        schedule.fee(usd("0.0000375"), Liquidity::Taker).unwrap(),
        usd("0.00000002")
    );
    assert_eq!(
        schedule.fee(usd("0.0000125"), Liquidity::Taker).unwrap(),
        usd("0")
    );

    // A zero schedule charges nothing, on either side.
    let free = FeeSchedule {
        maker_bps: 0,
        taker_bps: 0,
    };
    assert_eq!(
        free.fee(usd("123.456"), Liquidity::Taker).unwrap(),
        usd("0")
    );
    assert_eq!(
        free.fee(usd("123.456"), Liquidity::Maker).unwrap(),
        Money::zero(Currency::Usd)
    );

    // The venue settles fees in USD and reports the applied rate.
    let fee = schedule.fee(usd("100"), Liquidity::Taker).unwrap();
    assert_eq!(fee.currency(), SETTLEMENT_CURRENCY);
    assert_eq!(schedule.bps(Liquidity::Maker), 1);
    assert_eq!(schedule.bps(Liquidity::Taker), 4);
}

// --- K: cancel after acceptance ----------------------------------------------

#[test]
fn k_cancel_after_acceptance_is_effective_at_the_cancel_latency() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("100", "5")],
            vec![level("101", "5")],
            ts(0),
        ))
        .expect("book accepted");
    venue
        .submit(
            limit("c-k1", OrderSide::Buy, "1", "100"),
            order_id(90),
            ts(0),
        )
        .expect("limit accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();
    assert_eq!(venue.open_orders().len(), 1);

    venue.cancel(order_id(90), ts(60)).expect("cancel queued");
    venue.advance(ts(84)).expect("advance");
    assert!(venue.drain().is_empty());
    assert_eq!(venue.open_orders().len(), 1, "the cancel is not due yet");

    venue.advance(ts(85)).expect("advance");
    assert_eq!(
        venue.drain(),
        vec![VenueEvent::Canceled {
            order_id: order_id(90),
            at: ts(85),
        }]
    );
    assert!(venue.open_orders().is_empty());

    assert_eq!(
        venue.cancel(order_id(90), ts(90)),
        Err(VenueError::UnknownOrder {
            order_id: order_id(90),
        })
    );
}

// --- L: replacement ----------------------------------------------------------

#[test]
fn l_replace_amends_a_resting_order_in_place_after_the_accept_latency() {
    let mut venue = PaperVenue::new(
        FeeSchedule::DEFAULT,
        LatencyModel::new(
            SignedDuration::from_millis(50),
            SignedDuration::from_millis(25),
        ),
    );
    venue
        .on_book(book(
            vec![level("100", "5")],
            vec![level("103", "5")],
            ts(0),
        ))
        .expect("book accepted");
    venue
        .submit(
            limit("c-l1", OrderSide::Buy, "2", "100"),
            order_id(100),
            ts(0),
        )
        .expect("limit accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();
    assert_eq!(venue.open_orders()[0].queue_ahead, qty("5"));

    // Amend the limit to 102 and the quantity to 4; effective at 50 + 50 ms.
    venue
        .replace(
            order_id(100),
            limit("c-l1", OrderSide::Buy, "4", "102"),
            ts(50),
        )
        .expect("replace queued");
    venue.advance(ts(99)).expect("advance");
    assert!(venue.drain().is_empty());
    assert_eq!(venue.open_orders()[0].limit_price, Some(price("100")));

    venue.advance(ts(100)).expect("advance");
    assert!(
        venue.drain().is_empty(),
        "an amendment of a live order emits no lifecycle event"
    );
    let open = venue.open_orders();
    assert_eq!(open[0].limit_price, Some(price("102")));
    assert_eq!(open[0].remaining, qty("4"));
    assert_eq!(open[0].queue_ahead, Qty::ZERO, "102 is not on the book");

    // A trade through the amended limit fills at the amended limit.
    venue
        .on_trade(&print("101", "1", ts(110)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![fill(
            order_id(100),
            "1",
            "102",
            "0.0102",
            1,
            Liquidity::Maker,
            ts(110),
        )]
    );

    // A replacement may not move the order to another instrument.
    let mut other = limit("c-l1", OrderSide::Buy, "4", "102");
    other.symbol = "ETH/USD".to_owned();
    assert_eq!(
        venue.replace(order_id(100), other, ts(120)),
        Err(VenueError::ReplaceConflict {
            order_id: order_id(100),
            field: "symbol",
        })
    );
}

// --- M: one print across two orders ------------------------------------------

#[test]
fn m_one_print_is_allocated_across_resting_orders_in_price_priority() {
    let mut venue = venue();
    venue
        .on_book(book(
            vec![level("100", "1"), level("99", "1")],
            vec![level("101", "5")],
            ts(0),
        ))
        .expect("book accepted");
    // Both bids sit behind the one unit already at their level.
    venue
        .submit(
            limit("c-m1", OrderSide::Buy, "2", "100"),
            order_id(110),
            ts(0),
        )
        .expect("first limit accepted");
    venue
        .submit(
            limit("c-m2", OrderSide::Buy, "2", "99"),
            order_id(111),
            ts(0),
        )
        .expect("second limit accepted");
    venue.advance(ts(50)).expect("advance");
    let _ = venue.drain();

    // A print through both limits has three units to allocate: the 100 bid is
    // first in price priority and takes two, the 99 bid takes the third.
    venue
        .on_trade(&print("98", "3", ts(60)))
        .expect("print applied");
    assert_eq!(
        venue.drain(),
        vec![
            fill(
                order_id(110),
                "2",
                "100",
                "0.02",
                1,
                Liquidity::Maker,
                ts(60)
            ),
            fill(
                order_id(111),
                "1",
                "99",
                "0.0099",
                1,
                Liquidity::Maker,
                ts(60)
            ),
        ]
    );
    let open = venue.open_orders();
    assert_eq!(open.len(), 1, "the 100 bid filled completely");
    assert_eq!(open[0].order_id, order_id(111));
    assert_eq!(open[0].remaining, qty("1"));
}
