//! Exact tests for the execution-algorithm planners (P5-T12, D-043).
//!
//! The planners are pure: time is passed in, quantities stay exact `Qty`
//! values, and every action list is asserted value by value. There is no
//! venue, no store and no clock here.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements
)]

use ap_core::OrderId;
use ap_core::enums::{OrderSide, OrderType};
use ap_core::money::{Currency, Money, Price, Qty};
use ap_oms::{
    AlgoAction, AlgoError, BracketPlan, CancelReason, ExitLeg, ExitSpec, FeeDraft, FillDraft,
    LegKind, Liquidity, OcoGroup, TwapPlan, VenueEvent,
};
use jiff::Timestamp;

const T0: i64 = 1_700_000_000_000;

/// An exact quantity from its decimal string.
fn qty(text: &str) -> Qty {
    text.parse().expect("the test quantity is a valid decimal")
}

/// An exact price from its decimal string.
fn price(text: &str) -> Price {
    text.parse().expect("the test price is a valid decimal")
}

/// An instant `offset_ms` after the fixture start.
fn ts(offset_ms: i64) -> Timestamp {
    Timestamp::from_millisecond(T0 + offset_ms).expect("the test instant is representable")
}

/// A deterministic order id.
fn order(random: u128) -> OrderId {
    OrderId::from_parts(1_700_000_000_000, random).expect("the test order id is valid")
}

/// A fill event at the fixture instant.
fn fill(order_id: OrderId, quantity: Qty) -> VenueEvent {
    VenueEvent::Fill(FillDraft {
        order_id,
        qty: quantity,
        price: price("100"),
        fee: FeeDraft {
            amount: Money::zero(Currency::Usd),
            bps: 0,
            liquidity: Liquidity::Taker,
        },
        liquidity: Liquidity::Taker,
        at: ts(0),
    })
}

// --- TWAP ---------------------------------------------------------------------

#[test]
fn twap_boundaries_are_exact() {
    let start = ts(0);
    let end = ts(60_000);
    let plan = TwapPlan::new(qty("10"), start, end, 3).expect("valid plan");

    assert_eq!(plan.total(), qty("10"));
    assert_eq!(plan.start(), start);
    assert_eq!(plan.end(), end);
    assert_eq!(plan.slices(), 3);

    // One millisecond before the start nothing is due.
    assert!(plan.due(ts(-1), 0).expect("before the start").is_empty());

    // Exactly at the start only slice 0 is due.
    let first = plan.due(start, 0).expect("at the start");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].index, 0);
    assert_eq!(first[0].qty, qty("3"));
    assert_eq!(first[0].due_at, start);

    // Slices are due at start, start + 20 s and start + 40 s, in order.
    assert_eq!(
        plan.slice_at(0).expect("slice 0").due_at,
        ts(0),
        "slice 0 at the start"
    );
    assert_eq!(
        plan.slice_at(1).expect("slice 1").due_at,
        ts(20_000),
        "slice 1 at start + 20 s"
    );
    assert_eq!(
        plan.slice_at(2).expect("slice 2").due_at,
        ts(40_000),
        "slice 2 at start + 40 s, strictly before the end"
    );

    // At the end all three are due and their quantities sum to exactly 10.
    let all = plan.due(end, 0).expect("at the end");
    assert_eq!(all.len(), 3);
    assert_eq!(
        all.iter().map(|slice| slice.qty).collect::<Vec<_>>(),
        vec![qty("3"), qty("3"), qty("4")],
        "4 + 3 + 3 with the remainder in the last slice"
    );
    let sum = all.iter().fold(Qty::ZERO, |sum, slice| {
        sum.checked_add(slice.qty).expect("the slice sum fits")
    });
    assert_eq!(sum, qty("10"));

    // A repeated call with the same cursor is idempotent; the advanced cursor
    // never re-emits a slice.
    assert_eq!(
        plan.due(end, 0).expect("repeated"),
        all,
        "the same cursor returns the same slices"
    );
    assert!(
        plan.due(end, 3).expect("fully emitted").is_empty(),
        "nothing is due after the last slice was emitted"
    );
    let after_first = plan.due(end, 1).expect("after slice 0");
    assert_eq!(
        after_first
            .iter()
            .map(|slice| slice.index)
            .collect::<Vec<_>>(),
        vec![1, 2],
        "the advanced cursor starts at slice 1"
    );

    // next_due answers when the service should wake.
    assert_eq!(plan.next_due(0), Some(ts(0)));
    assert_eq!(plan.next_due(1), Some(ts(20_000)));
    assert_eq!(plan.next_due(2), Some(ts(40_000)));
    assert_eq!(plan.next_due(3), None);
    assert_eq!(plan.next_due(99), None);
}

#[test]
fn twap_slices_sum_exactly_to_the_total() {
    for total in ["1", "7", "10"] {
        for slices in [3_u32, 7_u32] {
            let plan = TwapPlan::new(qty(total), ts(0), ts(60_000), slices)
                .expect("the awkward plan is valid");
            let all = plan.due(ts(60_000), 0).expect("every slice is due");
            assert_eq!(
                u32::try_from(all.len()).expect("the slice count fits"),
                slices
            );
            let mut sum = Qty::ZERO;
            for (position, slice) in all.iter().enumerate() {
                assert_eq!(
                    slice.index,
                    u32::try_from(position).expect("the index fits"),
                    "slices are in index order"
                );
                assert!(
                    slice.qty.is_positive(),
                    "total {total} over {slices} slices: every slice is positive"
                );
                sum = sum
                    .checked_add(slice.qty)
                    .expect("the slice sum fits the decimal range");
            }
            assert_eq!(sum, qty(total), "total {total} over {slices} slices");
        }
    }
}

#[test]
fn twap_rejects_invalid_plans() {
    let start = ts(0);
    let end = ts(60_000);
    assert!(matches!(
        TwapPlan::new(Qty::ZERO, start, end, 3),
        Err(AlgoError::InvalidPlan { .. })
    ));
    assert!(matches!(
        TwapPlan::new(qty("-1"), start, end, 3),
        Err(AlgoError::InvalidPlan { .. })
    ));
    assert!(matches!(
        TwapPlan::new(qty("10"), start, end, 0),
        Err(AlgoError::InvalidPlan { .. })
    ));
    assert!(matches!(
        TwapPlan::new(qty("10"), start, start, 3),
        Err(AlgoError::InvalidPlan { .. })
    ));
    assert!(matches!(
        TwapPlan::new(qty("10"), end, start, 3),
        Err(AlgoError::InvalidPlan { .. })
    ));
    // A 2 ms span over 3 slices: the interval would round to zero.
    assert!(matches!(
        TwapPlan::new(qty("10"), ts(0), ts(2), 3),
        Err(AlgoError::InvalidPlan { .. })
    ));
    // A total too small to split into positive slices at 18 dp.
    assert!(matches!(
        TwapPlan::new(qty("0.000000000000000001"), start, end, 3),
        Err(AlgoError::InvalidPlan { .. })
    ));
    // The cursor cannot run past the schedule.
    let plan = TwapPlan::new(qty("10"), start, end, 3).expect("valid plan");
    assert!(matches!(
        plan.due(end, 4),
        Err(AlgoError::InvalidPlan { .. })
    ));
    assert!(matches!(
        plan.slice_at(3),
        Err(AlgoError::InvalidPlan { .. })
    ));
}

// --- OCO ----------------------------------------------------------------------

#[test]
fn oco_cancels_every_sibling_when_a_leg_finishes() {
    let entry = order(1);
    let stop = order(2);
    let take_profit = order(3);
    let group = OcoGroup::new([
        (entry, LegKind::Entry),
        (stop, LegKind::Stop),
        (take_profit, LegKind::TakeProfit),
    ])
    .expect("three distinct legs");

    assert_eq!(group.legs().len(), 3);

    // A finished take-profit fill cancels the entry and the stop, in id order.
    let actions = group
        .resolve(&fill(take_profit, qty("10")), true)
        .expect("resolved");
    assert_eq!(
        actions,
        vec![
            AlgoAction::Cancel {
                order_id: entry,
                reason: CancelReason::SiblingDone,
            },
            AlgoAction::Cancel {
                order_id: stop,
                reason: CancelReason::SiblingDone,
            },
        ]
    );

    // A cancel of one leg cancels the rest.
    let canceled = VenueEvent::Canceled {
        order_id: stop,
        at: ts(0),
    };
    assert_eq!(
        group.resolve(&canceled, false).expect("resolved"),
        vec![
            AlgoAction::Cancel {
                order_id: entry,
                reason: CancelReason::SiblingDone,
            },
            AlgoAction::Cancel {
                order_id: take_profit,
                reason: CancelReason::SiblingDone,
            },
        ]
    );

    // An expiry is terminal too.
    let expired = VenueEvent::Expired {
        order_id: entry,
        at: ts(0),
        reason: ap_oms::ExpiryReason::GtdElapsed,
    };
    assert_eq!(
        group.resolve(&expired, false).expect("resolved"),
        vec![
            AlgoAction::Cancel {
                order_id: stop,
                reason: CancelReason::SiblingDone,
            },
            AlgoAction::Cancel {
                order_id: take_profit,
                reason: CancelReason::SiblingDone,
            },
        ]
    );
}

#[test]
fn oco_ignores_non_terminal_and_foreign_events() {
    let first = order(10);
    let second = order(11);
    let group = OcoGroup::new([(first, LegKind::Stop), (second, LegKind::TakeProfit)])
        .expect("two distinct legs");

    // A fill that does not finish its order is not terminal.
    assert!(
        group
            .resolve(&fill(first, qty("1")), false)
            .expect("partial fill")
            .is_empty()
    );

    // Neither is an acceptance or a rejection.
    let accepted = VenueEvent::Accepted {
        order_id: first,
        venue_order_id: "V-1".to_owned(),
        at: ts(0),
    };
    assert!(
        group
            .resolve(&accepted, false)
            .expect("accepted")
            .is_empty()
    );
    let rejected = VenueEvent::Rejected {
        order_id: first,
        reason: "FokUnfillable".to_owned(),
        at: ts(0),
    };
    assert!(
        group
            .resolve(&rejected, false)
            .expect("rejected")
            .is_empty()
    );

    // A terminal event for an order outside the group changes nothing.
    let foreign = VenueEvent::Canceled {
        order_id: order(99),
        at: ts(0),
    };
    assert!(
        group
            .resolve(&foreign, false)
            .expect("foreign event")
            .is_empty()
    );
}

#[test]
fn oco_rejects_a_group_with_fewer_than_two_legs_or_a_duplicate() {
    assert_eq!(
        OcoGroup::new(Vec::<(OrderId, LegKind)>::new()),
        Err(AlgoError::TooFewLegs { legs: 0 })
    );
    assert_eq!(
        OcoGroup::new([(order(1), LegKind::Stop)]),
        Err(AlgoError::TooFewLegs { legs: 1 })
    );
    assert_eq!(
        OcoGroup::new([(order(1), LegKind::Stop), (order(1), LegKind::TakeProfit)]),
        Err(AlgoError::DuplicateLeg { order_id: order(1) })
    );
}

// --- bracket ------------------------------------------------------------------

/// The entry price every long bracket in these tests uses.
fn entry_price() -> Price {
    price("100")
}

/// A valid long stop-loss exit at 95: below the 100 entry.
fn stop_leg(order_id: OrderId) -> ExitSpec {
    ExitSpec::new(
        order_id,
        ExitLeg::Stop,
        OrderType::StopLoss,
        Some(price("95")),
        None,
    )
    .expect("the stop leg is valid")
}

/// A valid short stop-loss exit at 105: above the 100 entry.
fn short_stop_leg(order_id: OrderId) -> ExitSpec {
    ExitSpec::new(
        order_id,
        ExitLeg::Stop,
        OrderType::StopLoss,
        Some(price("105")),
        None,
    )
    .expect("the short stop leg is valid")
}

/// A valid long take-profit exit at 110, resting as a plain limit order: the
/// shape a profit target actually rests in.
fn take_profit_leg(order_id: OrderId) -> ExitSpec {
    ExitSpec::new(
        order_id,
        ExitLeg::TakeProfit,
        OrderType::Limit,
        None,
        Some(price("110")),
    )
    .expect("the take-profit leg is valid")
}

/// A valid long bracket at the 100 entry.
fn long_bracket(
    entry: OrderId,
    stop: ExitSpec,
    take_profit: ExitSpec,
) -> Result<BracketPlan, AlgoError> {
    BracketPlan::new(entry_price(), OrderSide::Buy, entry, stop, take_profit)
}

#[test]
fn bracket_arms_from_the_first_fill_and_amends_on_later_fills() {
    let entry = order(20);
    let stop = stop_leg(order(21));
    let take_profit = take_profit_leg(order(22));
    let mut plan = long_bracket(entry, stop, take_profit).expect("valid bracket");

    assert_eq!(plan.entry(), entry);
    assert_eq!(plan.stop(), &stop);
    assert_eq!(plan.take_profit(), &take_profit);
    assert_eq!(plan.armed_qty(), None);

    // The entry's first fill (4 of 10) arms both legs at 4.
    let armed = plan.on_entry_fill(qty("4")).expect("first fill");
    assert_eq!(
        armed,
        vec![AlgoAction::Arm {
            stop,
            take_profit,
            qty: qty("4"),
        }]
    );
    assert_eq!(plan.armed_qty(), Some(qty("4")));

    // A second, larger fill amends both legs to the new cumulative 10.
    let amended = plan.on_entry_fill(qty("10")).expect("second fill");
    assert_eq!(
        amended,
        vec![
            AlgoAction::Amend {
                order_id: stop.order_id,
                qty: qty("10"),
            },
            AlgoAction::Amend {
                order_id: take_profit.order_id,
                qty: qty("10"),
            },
        ]
    );
    assert_eq!(plan.armed_qty(), Some(qty("10")));

    // A smaller or equal cumulative fill is refused and moves nothing.
    assert_eq!(plan.on_entry_fill(qty("6")), Err(AlgoError::NotFilled));
    assert_eq!(plan.on_entry_fill(qty("10")), Err(AlgoError::NotFilled));
    assert_eq!(plan.armed_qty(), Some(qty("10")));
    let amended_again = plan.on_entry_fill(qty("12")).expect("a later fill");
    assert_eq!(
        amended_again
            .iter()
            .map(|action| match action {
                AlgoAction::Amend { qty, .. } => *qty,
                other => panic!("expected an amend, got {other:?}"),
            })
            .collect::<Vec<_>>(),
        vec![qty("12"), qty("12")]
    );
}

#[test]
fn bracket_requires_a_positive_first_fill() {
    let mut plan = long_bracket(order(30), stop_leg(order(31)), take_profit_leg(order(32)))
        .expect("valid bracket");
    assert_eq!(plan.on_entry_fill(Qty::ZERO), Err(AlgoError::NotFilled));
    assert_eq!(plan.on_entry_fill(qty("-1")), Err(AlgoError::NotFilled));
    assert_eq!(plan.armed_qty(), None);
}

#[test]
fn bracket_abandons_only_an_unfilled_terminal_entry() {
    let plan = long_bracket(order(40), stop_leg(order(41)), take_profit_leg(order(42)))
        .expect("valid bracket");

    assert_eq!(
        plan.on_entry_terminal(Qty::ZERO).expect("unfilled"),
        vec![AlgoAction::Abandon],
        "a terminal entry with no fill submits nothing"
    );
    assert!(
        plan.on_entry_terminal(qty("10"))
            .expect("filled")
            .is_empty(),
        "a terminal entry with fills leaves the armed legs alone"
    );
    assert!(matches!(
        plan.on_entry_terminal(qty("-1")),
        Err(AlgoError::InvalidPlan { .. })
    ));
}

#[test]
fn take_profit_accepts_a_limit_and_a_stop_limit_leg() {
    // A limit target is the shape a take-profit actually rests in.
    let limit = ExitSpec::new(
        order(70),
        ExitLeg::TakeProfit,
        OrderType::Limit,
        None,
        Some(price("110")),
    )
    .expect("a limit take-profit is valid");
    assert_eq!(limit.limit_price, Some(price("110")));
    assert_eq!(limit.stop_price, None);

    // A stop-limit target triggers at its stop; its limit may sit inside the
    // trigger, so the stop (110) is the price judged against the entry.
    let stop_limit = ExitSpec::new(
        order(71),
        ExitLeg::TakeProfit,
        OrderType::StopLimit,
        Some(price("110")),
        Some(price("109.5")),
    )
    .expect("a stop-limit take-profit is valid");

    let plan = long_bracket(order(72), stop_leg(order(73)), limit).expect("valid bracket");
    assert_eq!(plan.take_profit().order_type, OrderType::Limit);
    let plan = long_bracket(order(74), stop_leg(order(75)), stop_limit)
        .expect("a stop-limit take-profit is valid in a bracket");
    assert_eq!(plan.take_profit().order_type, OrderType::StopLimit);
}

#[test]
fn bracket_refuses_a_take_profit_on_the_wrong_side_of_the_entry() {
    // A long target below its entry would book a loss, not a profit.
    let low_target = ExitSpec::new(
        order(80),
        ExitLeg::TakeProfit,
        OrderType::Limit,
        None,
        Some(price("99")),
    )
    .expect("the limit fields are valid");
    assert!(matches!(
        long_bracket(order(81), stop_leg(order(82)), low_target),
        Err(AlgoError::InvalidExit { leg, .. }) if leg == "take_profit"
    ));

    // A short target above its entry is the mirror.
    let high_target = ExitSpec::new(
        order(83),
        ExitLeg::TakeProfit,
        OrderType::Limit,
        None,
        Some(price("101")),
    )
    .expect("the limit fields are valid");
    assert!(matches!(
        BracketPlan::new(
            entry_price(),
            OrderSide::Sell,
            order(84),
            short_stop_leg(order(85)),
            high_target,
        ),
        Err(AlgoError::InvalidExit { leg, .. }) if leg == "take_profit"
    ));

    // A target exactly at the entry is not a profit either.
    let flat_target = ExitSpec::new(
        order(86),
        ExitLeg::TakeProfit,
        OrderType::Limit,
        None,
        Some(price("100")),
    )
    .expect("the limit fields are valid");
    assert!(matches!(
        long_bracket(order(87), stop_leg(order(88)), flat_target),
        Err(AlgoError::InvalidExit { leg, .. }) if leg == "take_profit"
    ));

    // The mirror shapes are accepted: a short target at 90 below its entry.
    let short_target = ExitSpec::new(
        order(89),
        ExitLeg::TakeProfit,
        OrderType::Limit,
        None,
        Some(price("90")),
    )
    .expect("the limit fields are valid");
    let plan = BracketPlan::new(
        entry_price(),
        OrderSide::Sell,
        order(90),
        short_stop_leg(order(91)),
        short_target,
    )
    .expect("a short bracket is valid");
    assert_eq!(plan.stop().stop_price, Some(price("105")));
    assert_eq!(plan.take_profit().limit_price, Some(price("90")));
}

#[test]
fn bracket_refuses_a_stop_on_the_wrong_side_of_the_entry() {
    // A long's stop above its entry would fire before any loss exists.
    let high_stop = ExitSpec::new(
        order(92),
        ExitLeg::Stop,
        OrderType::StopLoss,
        Some(price("101")),
        None,
    )
    .expect("the stop fields are valid");
    assert!(matches!(
        long_bracket(order(93), high_stop, take_profit_leg(order(94))),
        Err(AlgoError::InvalidExit { leg, .. }) if leg == "stop"
    ));

    // A short's stop below its entry is the mirror.
    let low_stop = ExitSpec::new(
        order(95),
        ExitLeg::Stop,
        OrderType::StopLoss,
        Some(price("99")),
        None,
    )
    .expect("the stop fields are valid");
    let short_target = ExitSpec::new(
        order(96),
        ExitLeg::TakeProfit,
        OrderType::Limit,
        None,
        Some(price("90")),
    )
    .expect("the target fields are valid");
    assert!(matches!(
        BracketPlan::new(
            entry_price(),
            OrderSide::Sell,
            order(97),
            low_stop,
            short_target,
        ),
        Err(AlgoError::InvalidExit { leg, .. }) if leg == "stop"
    ));
}

#[test]
fn bracket_rejects_invalid_exit_specs() {
    let id = order(50);
    // A market exit has no price bound: refused on both legs.
    assert!(matches!(
        ExitSpec::new(
            id,
            ExitLeg::Stop,
            OrderType::Market,
            Some(price("95")),
            None
        ),
        Err(AlgoError::InvalidExit { .. })
    ));
    assert!(matches!(
        ExitSpec::new(
            id,
            ExitLeg::TakeProfit,
            OrderType::Market,
            None,
            Some(price("110"))
        ),
        Err(AlgoError::InvalidExit { .. })
    ));
    // A limit order is a take-profit leg, never a stop leg.
    assert!(matches!(
        ExitSpec::new(
            id,
            ExitLeg::Stop,
            OrderType::Limit,
            None,
            Some(price("100"))
        ),
        Err(AlgoError::InvalidExit { .. })
    ));
    // A limit take-profit needs one positive limit price and no stop price.
    assert!(matches!(
        ExitSpec::new(id, ExitLeg::TakeProfit, OrderType::Limit, None, None),
        Err(AlgoError::InvalidExit { .. })
    ));
    assert!(matches!(
        ExitSpec::new(
            id,
            ExitLeg::TakeProfit,
            OrderType::Limit,
            Some(price("110")),
            Some(price("110"))
        ),
        Err(AlgoError::InvalidExit { .. })
    ));
    assert!(matches!(
        ExitSpec::new(
            id,
            ExitLeg::TakeProfit,
            OrderType::Limit,
            None,
            Some(Price::ZERO)
        ),
        Err(AlgoError::InvalidExit { .. })
    ));
    // The stop and stop-limit field rules still hold.
    assert!(matches!(
        ExitSpec::new(id, ExitLeg::Stop, OrderType::StopLoss, None, None),
        Err(AlgoError::InvalidExit { .. })
    ));
    assert!(matches!(
        ExitSpec::new(
            id,
            ExitLeg::Stop,
            OrderType::StopLoss,
            Some(price("95")),
            Some(price("95"))
        ),
        Err(AlgoError::InvalidExit { .. })
    ));
    assert!(matches!(
        ExitSpec::new(
            id,
            ExitLeg::Stop,
            OrderType::StopLimit,
            Some(Price::ZERO),
            Some(price("95"))
        ),
        Err(AlgoError::InvalidExit { .. })
    ));
    assert!(matches!(
        ExitSpec::new(
            id,
            ExitLeg::Stop,
            OrderType::StopLimit,
            Some(price("95")),
            Some(Price::ZERO)
        ),
        Err(AlgoError::InvalidExit { .. })
    ));
    assert!(matches!(
        ExitSpec::new(
            id,
            ExitLeg::Stop,
            OrderType::StopLimit,
            Some(price("95")),
            None
        ),
        Err(AlgoError::InvalidExit { .. })
    ));

    // BracketPlan::new re-validates a spec built through the public fields.
    let entry = order(51);
    let invalid = ExitSpec {
        order_id: order(52),
        order_type: OrderType::StopLoss,
        stop_price: None,
        limit_price: None,
    };
    assert!(matches!(
        long_bracket(entry, invalid, take_profit_leg(order(53))),
        Err(AlgoError::InvalidExit { .. })
    ));
    // The two exit legs need distinct ids, and neither may reuse the entry id.
    assert!(matches!(
        long_bracket(entry, stop_leg(order(54)), take_profit_leg(order(54))),
        Err(AlgoError::InvalidExit { .. })
    ));
    assert!(matches!(
        long_bracket(entry, stop_leg(entry), take_profit_leg(order(55))),
        Err(AlgoError::InvalidExit { .. })
    ));
    assert!(matches!(
        BracketPlan::new(
            entry_price(),
            OrderSide::Buy,
            order(56),
            stop_leg(order(57)),
            ExitSpec {
                order_id: order(56),
                order_type: OrderType::Limit,
                stop_price: None,
                limit_price: Some(price("110")),
            }
        ),
        Err(AlgoError::InvalidExit { leg, .. }) if leg == "take_profit"
    ));
    // A non-positive entry price is not a reference at all.
    assert!(matches!(
        BracketPlan::new(
            Price::ZERO,
            OrderSide::Buy,
            order(58),
            stop_leg(order(59)),
            take_profit_leg(order(60))
        ),
        Err(AlgoError::InvalidPlan { .. })
    ));
}

// --- scripted end to end in the planner layer --------------------------------

#[test]
fn scripted_bracket_runs_from_partial_entry_to_oco_exit() {
    let entry = order(60);
    let stop = stop_leg(order(61));
    let take_profit = take_profit_leg(order(62));
    let mut bracket = long_bracket(entry, stop, take_profit).expect("valid bracket");

    // The entry fills 4 of 10: both exit legs are armed at 4.
    assert_eq!(
        bracket.on_entry_fill(qty("4")).expect("first fill"),
        vec![AlgoAction::Arm {
            stop,
            take_profit,
            qty: qty("4"),
        }]
    );

    // It fills 6 more: both legs are amended to the full 10.
    assert_eq!(
        bracket.on_entry_fill(qty("10")).expect("second fill"),
        vec![
            AlgoAction::Amend {
                order_id: stop.order_id,
                qty: qty("10"),
            },
            AlgoAction::Amend {
                order_id: take_profit.order_id,
                qty: qty("10"),
            },
        ]
    );

    // The entry is done and filled; the planner has nothing left to submit.
    assert!(
        bracket
            .on_entry_terminal(qty("10"))
            .expect("entry terminal")
            .is_empty()
    );

    // The take-profit leg fills in full; OCO cancels the stop.
    let exits = OcoGroup::new([
        (stop.order_id, LegKind::Stop),
        (take_profit.order_id, LegKind::TakeProfit),
    ])
    .expect("two exit legs");
    let resolved = exits
        .resolve(&fill(take_profit.order_id, qty("10")), true)
        .expect("resolved");
    assert_eq!(
        resolved,
        vec![AlgoAction::Cancel {
            order_id: stop.order_id,
            reason: CancelReason::SiblingDone,
        }]
    );
}
