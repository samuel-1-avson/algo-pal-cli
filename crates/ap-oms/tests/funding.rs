//! Exact funding and borrow model tests (P5-T11, D-042 (3)).
//!
//! The models are pure: a signed position and a mark in, a signed or
//! non-negative `Money` out, rounded to 8 decimal places with half-even
//! rounding. There is no clock and no venue state here.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::items_after_statements
)]

use ap_core::money::{Currency, Money, Price, Qty};
use ap_oms::{BorrowModel, FundingModel, VenueError, borrow, funding};
use jiff::SignedDuration;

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

/// A funding model with an eight-hour interval and the given rate.
fn funding_model(rate_bps: i32) -> FundingModel {
    FundingModel {
        interval: SignedDuration::from_hours(8),
        rate_bps,
    }
}

/// A borrow model with an eight-hour interval and the given rate.
fn borrow_model(rate_bps: u32) -> BorrowModel {
    BorrowModel {
        interval: SignedDuration::from_hours(8),
        rate_bps,
    }
}

// --- funding ------------------------------------------------------------------

#[test]
fn funding_charges_longs_and_pays_shorts_at_a_positive_rate() {
    let model = funding_model(10);
    assert_eq!(
        funding(qty("1"), price("100"), &model).expect("long funding"),
        usd("-0.1"),
        "notional 100 at 10 bps, paid by the long"
    );
    assert_eq!(
        funding(qty("-1"), price("100"), &model).expect("short funding"),
        usd("0.1"),
        "the same notional is received by the short"
    );
}

#[test]
fn funding_reverses_at_a_negative_rate() {
    let model = funding_model(-10);
    assert_eq!(
        funding(qty("1"), price("100"), &model).expect("long funding"),
        usd("0.1")
    );
    assert_eq!(
        funding(qty("-1"), price("100"), &model).expect("short funding"),
        usd("-0.1")
    );
}

#[test]
fn funding_is_zero_for_a_flat_position() {
    let model = funding_model(10);
    assert_eq!(
        funding(Qty::ZERO, price("100"), &model).expect("flat funding"),
        Money::zero(Currency::Usd)
    );
}

#[test]
fn funding_rounds_to_eight_decimal_places_half_even() {
    // 0.00005 × 1 × 1 / 10_000 = 0.000000005, whose ninth digit is a tie and
    // whose eighth digit is even: it rounds down to zero.
    assert_eq!(
        funding(qty("0.00005"), price("1"), &funding_model(1)).expect("tie down"),
        Money::zero(Currency::Usd)
    );
    // 0.00005 × 1 × 3 / 10_000 = 0.000000015: the eighth digit is now odd, so
    // the tie rounds up to 2, paid by a long as -0.00000002.
    assert_eq!(
        funding(qty("0.00005"), price("1"), &funding_model(3)).expect("tie up"),
        usd("-0.00000002")
    );
    assert_eq!(
        funding(qty("-0.00005"), price("1"), &funding_model(3)).expect("tie up short"),
        usd("0.00000002")
    );
}

#[test]
fn funding_rejects_a_non_positive_mark() {
    assert_eq!(
        funding(qty("1"), Price::ZERO, &funding_model(10)),
        Err(VenueError::InvalidPrice {
            what: "funding mark",
            price: Some(Price::ZERO),
        })
    );
}

// --- borrow -------------------------------------------------------------------

#[test]
fn borrow_is_zero_for_a_long_or_flat_position() {
    let model = borrow_model(5);
    assert_eq!(
        borrow(qty("2"), price("100"), &model).expect("long borrow"),
        Money::zero(Currency::Usd)
    );
    assert_eq!(
        borrow(Qty::ZERO, price("100"), &model).expect("flat borrow"),
        Money::zero(Currency::Usd)
    );
}

#[test]
fn borrow_charges_the_absolute_short_notional() {
    let model = borrow_model(5);
    assert_eq!(
        borrow(qty("-2"), price("100"), &model).expect("short borrow"),
        usd("0.1"),
        "notional 200 at 5 bps"
    );
    assert!(
        !borrow(qty("-2"), price("100"), &model)
            .expect("short borrow")
            .is_negative()
    );
}

#[test]
fn borrow_rounds_to_eight_decimal_places_half_even() {
    // 0.00005 × 1 × 3 / 10_000 = 0.000000015, which rounds up to 2.
    assert_eq!(
        borrow(qty("-0.00005"), price("1"), &borrow_model(3)).expect("short borrow"),
        usd("0.00000002")
    );
}

#[test]
fn borrow_rejects_a_non_positive_mark_on_a_short() {
    assert_eq!(
        borrow(qty("-1"), Price::ZERO, &borrow_model(5)),
        Err(VenueError::InvalidPrice {
            what: "borrow mark",
            price: Some(Price::ZERO),
        })
    );
}
