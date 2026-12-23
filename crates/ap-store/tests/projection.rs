//! Deterministic scenarios and rejection tests for the projection (P5-T07).
//!
//! Every rejection test goes through `Harness::reject*`, which also asserts
//! that the rejected event left the projection unchanged and that the error
//! carries the rejected `seq`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use ap_core::enums::{Actor, OperationalMode, OrderSide};
use ap_core::ledger::{BookId, Epoch, LedgerEvent, OrderProgress};
use ap_core::money::{Currency, Money};
use ap_store::projection::{
    IntentPhase, OrderPhase, Projection, ProjectionError, Valuation, ValuationKind,
};
use jiff::SignedDuration;
use jiff::civil::date;
use rust_decimal::Decimal;

use common::kit::{
    Harness, PERP, SPOT, actor_for, bot_book, dec, fill_id, intent_id, order_id, other_bot,
    other_bot_book, price, qty,
};
use common::{account, bot, usd};

macro_rules! assert_rejects {
    ($err:expr, $pattern:pat $(if $guard:expr)?) => {{
        let err = $err;
        assert!(
            matches!(err, $pattern $(if $guard)?),
            "unexpected rejection: {err:?}"
        );
    }};
}

/// `equity = contributions + realized + unrealized − fees + funding − borrow`.
fn assert_identity(v: &Valuation) {
    let rhs = v.contributions + v.realized_pnl + v.unrealized_pnl - v.fees + v.funding - v.borrow;
    assert_eq!(v.equity, rhs, "equity identity broken: {v:?}");
}

fn eur(amount: &str) -> Money {
    Money::parse(amount, Currency::Eur).unwrap()
}

fn day(n: i8) -> jiff::civil::Date {
    date(2026, 1, n)
}

fn day_rolled(n: i8, equity: &str) -> LedgerEvent {
    LedgerEvent::DayRolled {
        trading_day: day(n),
        timezone: "UTC".to_owned(),
        start_of_day_equity: usd(equity),
    }
}

fn deposit(book: BookId, amount: &str) -> LedgerEvent {
    LedgerEvent::CashDeposited {
        book,
        amount: usd(amount),
    }
}

fn reset(epoch: u32, cash: &str) -> LedgerEvent {
    LedgerEvent::PaperAccountReset {
        epoch: Epoch::new(epoch).unwrap(),
        starting_cash: usd(cash),
    }
}

// --- accounting scenarios ---------------------------------------------------

#[test]
fn spot_round_trip_books_exact_cash_realized_unrealized_and_fees() {
    let mut h = Harness::opened("100000");
    let buy = h.trade(BookId::Manual, SPOT, OrderSide::Buy, "2", "50000", "20");
    h.trade(BookId::Manual, SPOT, OrderSide::Sell, "1", "55000", "11");
    h.mark(SPOT, "60000");

    let total = h.valuation().total;
    assert_eq!(total.cash, dec("54969"));
    assert_eq!(total.contributions, dec("100000"));
    assert_eq!(total.realized_pnl, dec("5000"));
    assert_eq!(total.unrealized_pnl, dec("10000"));
    assert_eq!(total.fees, dec("31"));
    assert_eq!(total.equity, dec("114969"));
    assert_eq!(total.gross_exposure, dec("60000"));
    assert_eq!(total.net_exposure, dec("60000"));
    assert_eq!(total.locked_margin, Decimal::ZERO);
    assert_eq!(total.free_margin, dec("114969"));
    assert_identity(&total);

    let [line] = total.positions.as_slice() else {
        panic!("one open position expected: {:?}", total.positions);
    };
    assert_eq!(line.qty, qty("1"));
    assert_eq!(line.cost_basis, dec("50000"));
    assert_eq!(line.avg_entry, dec("50000"));
    assert_eq!(line.market_value, dec("60000"));
    assert_eq!(line.realized_pnl, dec("5000"));
    assert_eq!(line.fees_paid, dec("31"));
    assert_eq!(line.kind, ValuationKind::CashSettled);

    let order = &h.state().ledger.orders[&buy.order_id];
    assert_eq!(order.phase, OrderPhase::Filled);
    assert_eq!(order.filled_qty, qty("2"));
    assert_eq!(order.avg_fill_price, Some(price("50000")));
}

#[test]
fn a_sell_from_flat_opens_a_short_and_credits_cash() {
    let mut h = Harness::opened("100000");
    h.mark(SPOT, "50000");
    h.trade(BookId::Manual, SPOT, OrderSide::Sell, "1", "50000", "0");

    let book = &h.state().ledger.books[&BookId::Manual];
    let position = &book.positions[SPOT];
    assert_eq!(position.qty, qty("-1"));
    assert_eq!(position.cost_basis, dec("-50000"));
    assert_eq!(book.cash, dec("150000"));

    let total = h.valuation().total;
    assert_eq!(total.equity, dec("100000"));
    assert_eq!(total.unrealized_pnl, Decimal::ZERO);
    assert_eq!(total.gross_exposure, dec("50000"));
    assert_eq!(total.net_exposure, dec("-50000"));
    assert_identity(&total);
}

#[test]
fn flips_through_zero_close_fully_then_open_the_rest() {
    let mut h = Harness::opened("100000");
    h.trade(BookId::Manual, SPOT, OrderSide::Buy, "2", "100", "0");
    h.trade(BookId::Manual, SPOT, OrderSide::Sell, "5", "110", "0");
    let book = &h.state().ledger.books[&BookId::Manual];
    assert_eq!(book.realized_pnl, dec("20"));
    let short = &book.positions[SPOT];
    assert_eq!(short.qty, qty("-3"));
    assert_eq!(short.cost_basis, dec("-330"));
    assert_eq!(
        short.realized_pnl,
        Decimal::ZERO,
        "a flip starts a new position"
    );

    h.trade(BookId::Manual, SPOT, OrderSide::Buy, "4", "100", "0");
    let book = &h.state().ledger.books[&BookId::Manual];
    assert_eq!(book.realized_pnl, dec("50"));
    let long = &book.positions[SPOT];
    assert_eq!(long.qty, qty("1"));
    assert_eq!(long.cost_basis, dec("100"));
    assert_eq!(book.cash, dec("99950"));

    h.mark(SPOT, "100");
    let total = h.valuation().total;
    assert_eq!(total.equity, dec("100050"));
    assert_identity(&total);
}

#[test]
fn a_perp_flip_books_realized_into_collateral_only() {
    let mut h = Harness::opened("100000");
    h.trade(BookId::Manual, PERP, OrderSide::Buy, "2", "100", "0");
    h.trade(BookId::Manual, PERP, OrderSide::Sell, "3", "90", "0");
    let book = &h.state().ledger.books[&BookId::Manual];
    assert_eq!(book.realized_pnl, dec("-20"));
    assert_eq!(book.cash, dec("99980"));
    assert_eq!(book.positions[PERP].qty, qty("-1"));
    assert_eq!(book.positions[PERP].cost_basis, dec("-90"));
    h.mark(PERP, "90");
    let total = h.valuation().total;
    assert_eq!(total.equity, dec("99980"));
    assert_identity(&total);
}

#[test]
fn a_perp_values_unrealized_pnl_only_and_locks_margin_at_max_leverage() {
    let mut h = Harness::opened("100000");
    h.trade(BookId::Manual, PERP, OrderSide::Buy, "1", "60000", "0");
    h.mark(PERP, "60000");
    let total = h.valuation().total;
    assert_eq!(total.cash, dec("100000"), "opening a perp moves no cash");
    assert_eq!(total.equity, dec("100000"));
    assert_eq!(total.locked_margin, dec("6000"));
    assert_eq!(total.free_margin, dec("94000"));
    assert_eq!(total.gross_exposure, dec("60000"));
    assert_eq!(total.positions[0].kind, ValuationKind::Margined);
    assert_eq!(total.positions[0].market_value, dec("60000"));

    h.mark(PERP, "66000");
    let total = h.valuation().total;
    assert_eq!(total.equity, dec("106000"));
    assert_eq!(total.unrealized_pnl, dec("6000"));
    assert_eq!(total.locked_margin, dec("6600"));
    assert_eq!(total.free_margin, dec("99400"));
    assert_identity(&total);

    h.trade(BookId::Manual, PERP, OrderSide::Sell, "1", "66000", "0");
    let total = h.valuation().total;
    assert_eq!(total.realized_pnl, dec("6000"));
    assert_eq!(total.cash, dec("106000"));
    assert_eq!(total.equity, dec("106000"));
    assert_eq!(total.locked_margin, Decimal::ZERO);
    assert!(total.positions.is_empty());
    assert!(h.state().ledger.books[&BookId::Manual].positions.is_empty());

    h.ok(LedgerEvent::FundingAccrued {
        book: BookId::Manual,
        symbol: PERP.to_owned(),
        cash_delta: usd("10"),
    });
    h.ok(LedgerEvent::FundingAccrued {
        book: BookId::Manual,
        symbol: PERP.to_owned(),
        cash_delta: usd("-4"),
    });
    let total = h.valuation().total;
    assert_eq!(total.funding, dec("6"));
    assert_eq!(total.cash, dec("106006"));
    assert_identity(&total);
}

#[test]
fn locked_margin_rounds_up_to_eight_decimal_places() {
    let mut h = Harness::opened("100000");
    h.trade(BookId::Manual, PERP, OrderSide::Sell, "1", "100", "0");
    h.mark(PERP, "0.000000001");
    // |−1 × 0.000000001| / 10 = 0.0000000001, rounded up to 0.00000001.
    assert_eq!(h.valuation().total.locked_margin, dec("0.00000001"));
}

fn non_terminating(symbol: &str) -> Valuation {
    let mut h = Harness::opened("100000");
    h.trade(BookId::Manual, symbol, OrderSide::Buy, "1", "33", "0");
    h.trade(BookId::Manual, symbol, OrderSide::Buy, "1", "33", "0");
    h.trade(BookId::Manual, symbol, OrderSide::Buy, "1", "34", "0");
    h.trade(BookId::Manual, symbol, OrderSide::Sell, "1", "40", "0");
    h.mark(symbol, "40");
    let position = &h.state().ledger.books[&BookId::Manual].positions[symbol];
    assert_eq!(position.qty, qty("2"));
    assert_eq!(position.cost_basis, dec("66.666666666666666667"));
    h.valuation().total
}

#[test]
fn a_non_terminating_partial_close_keeps_the_equity_identity_exact() {
    let spot = non_terminating(SPOT);
    assert_eq!(spot.realized_pnl, dec("6.666666666666666667"));
    assert_eq!(spot.unrealized_pnl, dec("13.333333333333333333"));
    assert_eq!(spot.realized_pnl + spot.unrealized_pnl, dec("20"));
    assert_eq!(spot.cash, dec("99940"));
    assert_eq!(spot.equity, dec("100020"));
    assert_identity(&spot);

    let perp = non_terminating(PERP);
    assert_eq!(perp.realized_pnl, dec("6.666666666666666667"));
    assert_eq!(perp.cash, dec("100006.666666666666666667"));
    assert_eq!(perp.equity, dec("100020"));
    assert_identity(&perp);
}

#[test]
fn bot_books_sum_to_the_account_and_bots_stay_in_their_own_book() {
    let mut h = Harness::opened("100000");
    h.deposit(bot_book(), "10000");
    h.deposit(other_bot_book(), "5000");
    h.trade(BookId::Manual, SPOT, OrderSide::Buy, "1", "100", "1");
    h.trade(bot_book(), PERP, OrderSide::Buy, "2", "50", "0.5");
    h.trade(other_bot_book(), SPOT, OrderSide::Sell, "3", "100", "0.3");
    h.mark(SPOT, "120");
    h.mark(PERP, "60");

    let valuation = h.valuation();
    let manual = &valuation.books[&BookId::Manual];
    let mine = &valuation.books[&bot_book()];
    let theirs = &valuation.books[&other_bot_book()];
    assert_eq!(manual.equity, dec("100019"));
    assert_eq!(mine.cash, dec("9999.5"));
    assert_eq!(mine.equity, dec("10019.5"));
    assert_eq!(mine.locked_margin, dec("12"));
    assert_eq!(theirs.cash, dec("5299.7"));
    assert_eq!(theirs.equity, dec("4939.7"));

    let total = &valuation.total;
    assert_eq!(total.equity, dec("114978.2"));
    assert_eq!(total.positions.len(), 3);
    assert_identity(total);
    let sum =
        |field: fn(&Valuation) -> Decimal| -> Decimal { valuation.books.values().map(field).sum() };
    assert_eq!(total.cash, sum(|v| v.cash));
    assert_eq!(total.contributions, sum(|v| v.contributions));
    assert_eq!(total.realized_pnl, sum(|v| v.realized_pnl));
    assert_eq!(total.unrealized_pnl, sum(|v| v.unrealized_pnl));
    assert_eq!(total.fees, sum(|v| v.fees));
    assert_eq!(total.equity, sum(|v| v.equity));
    assert_eq!(total.gross_exposure, sum(|v| v.gross_exposure));
    assert_eq!(total.net_exposure, sum(|v| v.net_exposure));
    assert_eq!(total.locked_margin, sum(|v| v.locked_margin));
    assert_eq!(
        h.projection.book_valuation(&account(), bot_book()).unwrap(),
        *mine
    );
    for v in valuation.books.values() {
        assert_identity(v);
    }
}

#[test]
fn an_untouched_book_values_at_zero_and_a_position_without_a_mark_has_no_valuation() {
    let mut h = Harness::opened("100");
    let empty = h.projection.book_valuation(&account(), bot_book()).unwrap();
    assert_eq!(empty, Valuation::empty(Currency::Usd));
    h.trade(BookId::Manual, SPOT, OrderSide::Buy, "1", "10", "0");
    assert_rejects!(
        h.projection.valuation(&account()).unwrap_err(),
        ProjectionError::MissingMark { .. }
    );
    assert_rejects!(
        h.projection
            .valuation(&common::kit::second_account())
            .unwrap_err(),
        ProjectionError::UnknownAccount { .. }
    );
}

#[test]
fn several_accounts_fold_independently() {
    let mut h = Harness::opened("1000");
    let second = common::kit::second_account();
    let mut open = h.entry(
        Actor::Operator,
        LedgerEvent::AccountOpened {
            currency: Currency::Usd,
            starting_cash: usd("50"),
            timezone: "Europe/London".to_owned(),
        },
    );
    open.account = second;
    h.try_entry(open).unwrap();
    let mut dep = h.entry(Actor::Operator, deposit(BookId::Manual, "5"));
    dep.account = second;
    h.try_entry(dep).unwrap();
    h.deposit(BookId::Manual, "1");

    assert_eq!(h.projection.accounts().len(), 2);
    assert_eq!(h.valuation().total.equity, dec("1001"));
    let other = h.projection.valuation(&second).unwrap();
    assert_eq!(other.total.equity, dec("55"));
    assert_eq!(
        h.projection.account(&second).unwrap().timezone,
        "Europe/London"
    );
    assert_eq!(h.projection.last_seq(), 4);
}

// --- requirement 2: seq order and atomicity ---------------------------------

#[test]
fn r2_a_gap_in_seq_is_rejected() {
    let mut h = Harness::opened("100");
    let entry = h.entry(Actor::Operator, deposit(BookId::Manual, "1"));
    let seq = h.next_seq() + 1;
    assert_rejects!(
        h.reject_at(seq, &entry),
        ProjectionError::OutOfOrder { expected: 2, .. }
    );
}

#[test]
fn r2_a_repeated_seq_is_rejected() {
    let mut h = Harness::opened("100");
    let entry = h.entry(Actor::Operator, deposit(BookId::Manual, "1"));
    assert_rejects!(h.reject_at(1, &entry), ProjectionError::OutOfOrder { .. });
}

#[test]
fn r2_the_first_event_must_be_seq_1() {
    let mut h = Harness::new(common::kit::specs());
    let entry = h.entry(
        Actor::Operator,
        LedgerEvent::AccountOpened {
            currency: Currency::Usd,
            starting_cash: usd("1"),
            timezone: "UTC".to_owned(),
        },
    );
    assert_rejects!(
        h.reject_at(0, &entry),
        ProjectionError::OutOfOrder { expected: 1, .. }
    );
    assert_rejects!(h.reject_at(2, &entry), ProjectionError::OutOfOrder { .. });
    assert_eq!(h.projection.last_seq(), 0);
}

// --- requirement 4: accounts, currency and epochs ---------------------------

#[test]
fn r4_a_second_account_opened_is_rejected() {
    let mut h = Harness::opened("100");
    let event = LedgerEvent::AccountOpened {
        currency: Currency::Usd,
        starting_cash: usd("5"),
        timezone: "UTC".to_owned(),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::AccountAlreadyOpen { .. }
    );
}

#[test]
fn r4_events_for_an_unopened_account_are_rejected() {
    let mut h = Harness::new(common::kit::specs());
    assert_rejects!(
        h.reject(Actor::Operator, deposit(BookId::Manual, "1")),
        ProjectionError::UnknownAccount { .. }
    );
}

#[test]
fn r4_account_opened_must_be_in_the_first_epoch() {
    let mut h = Harness::new(common::kit::specs());
    h.epoch = Epoch::new(2).unwrap();
    let event = LedgerEvent::AccountOpened {
        currency: Currency::Usd,
        starting_cash: usd("1"),
        timezone: "UTC".to_owned(),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::WrongEpoch { .. }
    );
}

#[test]
fn r4_starting_cash_in_another_currency_is_rejected() {
    let mut h = Harness::new(common::kit::specs());
    let event = LedgerEvent::AccountOpened {
        currency: Currency::Usd,
        starting_cash: eur("1"),
        timezone: "UTC".to_owned(),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::CurrencyMismatch { .. }
    );
}

#[test]
fn r4_money_in_another_currency_is_rejected() {
    let mut h = Harness::opened("100");
    let event = LedgerEvent::CashDeposited {
        book: BookId::Manual,
        amount: eur("1"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::CurrencyMismatch { .. }
    );
    let euro_roll = LedgerEvent::DayRolled {
        trading_day: day(2),
        timezone: "UTC".to_owned(),
        start_of_day_equity: eur("100"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, euro_roll),
        ProjectionError::CurrencyMismatch { .. }
    );
}

#[test]
fn r4_an_event_from_another_epoch_is_rejected() {
    let mut h = Harness::opened("100");
    let mut future = h.entry(Actor::Operator, deposit(BookId::Manual, "1"));
    future.epoch = Epoch::new(2).unwrap();
    assert_rejects!(h.reject_entry(&future), ProjectionError::WrongEpoch { .. });

    h.epoch = Epoch::new(2).unwrap();
    h.ok(reset(2, "100"));
    let mut stale = h.entry(Actor::Operator, deposit(BookId::Manual, "1"));
    stale.epoch = Epoch::FIRST;
    assert_rejects!(h.reject_entry(&stale), ProjectionError::WrongEpoch { .. });
}

#[test]
fn r4_a_reset_must_start_exactly_the_next_epoch() {
    let mut h = Harness::opened("100");
    h.epoch = Epoch::new(2).unwrap();
    assert_rejects!(
        h.reject(Actor::Operator, reset(3, "100")),
        ProjectionError::WrongEpoch { .. }
    );
    h.epoch = Epoch::FIRST;
    assert_rejects!(
        h.reject(Actor::Operator, reset(2, "100")),
        ProjectionError::WrongEpoch { .. }
    );
    assert_rejects!(
        h.reject(Actor::Operator, reset(1, "100")),
        ProjectionError::WrongEpoch { .. }
    );
}

#[test]
fn r4_a_reset_with_an_open_order_is_rejected() {
    let mut h = Harness::opened("100");
    let submitted = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.submit(&submitted);
    h.epoch = Epoch::new(2).unwrap();
    assert_rejects!(
        h.reject(Actor::Operator, reset(2, "100")),
        ProjectionError::OpenOrdersAtReset { open: 1, .. }
    );

    h.epoch = Epoch::FIRST;
    h.ok(LedgerEvent::OrderCanceled {
        order_id: submitted.order_id,
    });
    let working = h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.ok(LedgerEvent::OrderCancelRequested {
        order_id: working.order_id,
        reason: "operator".to_owned(),
    });
    h.epoch = Epoch::new(2).unwrap();
    assert_rejects!(
        h.reject(Actor::Operator, reset(2, "100")),
        ProjectionError::OpenOrdersAtReset { .. }
    );
}

#[test]
fn r3_a_policy_with_an_unenforceable_limit_is_rejected_and_not_applied() {
    // B-58 (a): a stored policy that the evaluator cannot enforce would disable
    // its breaker on every replay, so the fold refuses it and the head stays put.
    let mut h = Harness::opened("100000");
    let policy = ap_core::types::RiskPolicy {
        max_daily_loss_pct: 150.0,
        ..ap_core::types::RiskPolicy::default()
    };
    assert_rejects!(
        h.reject(
            Actor::Operator,
            LedgerEvent::RiskPolicySet {
                policy: Box::new(policy),
            },
        ),
        ProjectionError::InvalidPolicy { .. }
    );
    assert_eq!(
        h.state().risk_policy,
        None,
        "a rejected policy must not be applied"
    );
}

#[test]
fn r4_a_reset_clears_the_epoch_and_keeps_marks_policy_kill_switch_and_budgets() {
    let mut h = Harness::opened("100000");
    h.ok(LedgerEvent::RiskPolicySet {
        policy: Box::default(),
    });
    h.ok(LedgerEvent::KillSwitchSet {
        level: Some(ap_core::KillSwitchLevel::HaltNew),
        reason: "drill".to_owned(),
    });
    h.ok(LedgerEvent::BudgetSet {
        subject: ap_core::BudgetSubject::Bot(bot()),
        budget: Some(ap_core::Budget {
            max_order_notional: usd("500"),
            max_orders_per_day: 3,
            max_loss_per_day: usd("50"),
            expires_at: None,
        }),
    });
    h.deposit(bot_book(), "100");
    h.trade(bot_book(), SPOT, OrderSide::Buy, "1", "10", "0.1");
    h.mark(SPOT, "11");
    h.ok(day_rolled(2, "100100.9"));

    h.epoch = Epoch::new(2).unwrap();
    h.ok(reset(2, "2500"));
    let state = h.state();
    assert_eq!(state.epoch, Epoch::new(2).unwrap());
    assert_eq!(state.ledger.starting_cash, dec("2500"));
    assert_eq!(state.ledger.books.len(), 1);
    assert_eq!(state.ledger.books[&BookId::Manual].cash, dec("2500"));
    assert!(state.ledger.intents.is_empty());
    assert!(state.ledger.orders.is_empty());
    assert!(state.ledger.fills.is_empty());
    assert!(state.ledger.day.is_none());
    assert_eq!(state.ledger.peak_equity, Some(dec("2500")));
    assert_eq!(state.marks[SPOT].price, price("11"));
    assert!(state.risk_policy.is_some());
    assert_eq!(state.kill_switch, Some(ap_core::KillSwitchLevel::HaltNew));
    assert_eq!(state.budgets.len(), 1);
    assert_eq!(h.valuation().total.equity, dec("2500"));
    // A new epoch may roll any trading day again.
    h.ok(day_rolled(2, "2500"));

    h.ok(LedgerEvent::KillSwitchSet {
        level: None,
        reason: "clear".to_owned(),
    });
    h.ok(LedgerEvent::BudgetSet {
        subject: ap_core::BudgetSubject::Bot(bot()),
        budget: None,
    });
    assert_eq!(h.state().kill_switch, None);
    assert!(h.state().budgets.is_empty());
}

// --- requirement 5: actors ---------------------------------------------------

/// An agent, the first proposer id used in the OMS tests.
fn agent() -> Actor {
    Actor::Agent("00000000000000000000000001".parse().expect("agent id"))
}

#[test]
fn b47_a_proposer_may_not_move_cash_or_change_the_account() {
    // B-47 (D-059): an agent, an MCP client or a plugin cannot deposit, withdraw,
    // clear the kill switch, or approve. It may propose, and nothing more.
    let mut h = Harness::opened("100");
    let mcp = Actor::Mcp("00000000000000000000000002".parse().expect("client id"));
    let plugin = Actor::Plugin("00000000000000000000000003".parse().expect("plugin id"));
    assert_rejects!(
        h.reject(agent(), deposit(BookId::Manual, "1")),
        ProjectionError::ActorNotAllowed { .. }
    );
    let withdraw = LedgerEvent::CashWithdrawn {
        book: BookId::Manual,
        amount: usd("1"),
    };
    assert_rejects!(
        h.reject(mcp, withdraw),
        ProjectionError::ActorNotAllowed { .. }
    );
    let kill = LedgerEvent::KillSwitchSet {
        level: Some(ap_core::KillSwitchLevel::HaltNew),
        reason: "agent".to_owned(),
    };
    assert_rejects!(
        h.reject(plugin, kill),
        ProjectionError::ActorNotAllowed { .. }
    );
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let approve = LedgerEvent::IntentApproved {
        intent_id: ticket.intent().id,
    };
    assert_rejects!(
        h.reject(agent(), approve),
        ProjectionError::ActorNotAllowed { .. }
    );
}

#[test]
fn b47_a_proposer_writes_its_own_proposal_and_no_order() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.apply(
        agent(),
        LedgerEvent::IntentCreated {
            book: BookId::Manual,
            intent: Box::new(ticket.intent()),
        },
    );
    // An order is the operator's or the system's to create, cancel or fill.
    let placed = h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let cancel = LedgerEvent::OrderCancelRequested {
        order_id: placed.order_id,
        reason: "agent".to_owned(),
    };
    assert_rejects!(
        h.reject(agent(), cancel),
        ProjectionError::ActorNotAllowed { .. }
    );
}

#[test]
fn b47_a_bot_may_not_deposit_into_its_own_book() {
    // The operator funds a bot's book; the bot may not fund itself.
    let mut h = Harness::opened("100");
    assert_rejects!(
        h.reject(Actor::Bot(bot()), deposit(BookId::Bot(bot()), "1")),
        ProjectionError::ActorNotAllowed { book: Some(_), .. }
    );
    h.deposit(BookId::Bot(bot()), "1");
}

#[test]
fn r5_a_bot_may_not_touch_the_manual_book() {
    let mut h = Harness::opened("100");
    assert_rejects!(
        h.reject(Actor::Bot(bot()), deposit(BookId::Manual, "1")),
        ProjectionError::ActorNotAllowed {
            book: Some(BookId::Manual),
            ..
        }
    );
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let event = LedgerEvent::IntentCreated {
        book: BookId::Manual,
        intent: Box::new(ticket.intent()),
    };
    assert_rejects!(
        h.reject(Actor::Bot(bot()), event),
        ProjectionError::ActorNotAllowed { .. }
    );
}

#[test]
fn r5_a_bot_may_not_touch_another_bots_book() {
    let mut h = Harness::opened("100");
    assert_rejects!(
        h.reject(Actor::Bot(bot()), deposit(other_bot_book(), "1")),
        ProjectionError::ActorNotAllowed { .. }
    );
    let theirs = h.place(other_bot_book(), SPOT, OrderSide::Buy, "2");
    let cancel = LedgerEvent::OrderCancelRequested {
        order_id: theirs.order_id,
        reason: "not mine".to_owned(),
    };
    assert_rejects!(
        h.reject(Actor::Bot(bot()), cancel),
        ProjectionError::ActorNotAllowed { .. }
    );
    let fill = h.fill(&theirs, "1", "10", "0.1");
    let fee = LedgerEvent::FeeCharged {
        book: other_bot_book(),
        order_id: theirs.order_id,
        fill_id: fill,
        amount: usd("0"),
    };
    assert_rejects!(
        h.reject(Actor::Bot(bot()), fee),
        ProjectionError::ActorNotAllowed { .. }
    );
    let record = theirs.fill(fill_id(900), qty("1"), price("10"), Decimal::ZERO);
    let event = LedgerEvent::OrderFilled {
        book: other_bot_book(),
        fill: Box::new(record),
    };
    assert_rejects!(
        h.reject(Actor::Bot(bot()), event),
        ProjectionError::ActorNotAllowed { .. }
    );
}

#[test]
fn r5_a_bot_may_not_emit_account_level_events() {
    let mut h = Harness::opened("100");
    let observed_at = h.now();
    let events = [
        LedgerEvent::MarkUpdated {
            symbol: SPOT.to_owned(),
            mark: price("1"),
            observed_at,
        },
        LedgerEvent::KillSwitchSet {
            level: None,
            reason: "bot".to_owned(),
        },
        LedgerEvent::RiskPolicySet {
            policy: Box::default(),
        },
        LedgerEvent::BudgetSet {
            subject: ap_core::BudgetSubject::Bot(bot()),
            budget: None,
        },
        day_rolled(2, "100"),
        reset(2, "1"),
    ];
    for event in events {
        assert_rejects!(
            h.reject(Actor::Bot(bot()), event),
            ProjectionError::ActorNotAllowed { book: None, .. }
        );
    }
    // Other actors are unrestricted here. A bot may not fund its own book either:
    // cash moves are the operator's or the system's (B-47, D-059).
    h.apply(Actor::System, deposit(bot_book(), "1"));
    assert_rejects!(
        h.reject(Actor::Bot(bot()), deposit(bot_book(), "1")),
        ProjectionError::ActorNotAllowed { .. }
    );
}

// --- requirement 6: intents ------------------------------------------------------

#[test]
fn r6_a_duplicate_intent_is_rejected() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&ticket);
    let event = LedgerEvent::IntentCreated {
        book: BookId::Manual,
        intent: Box::new(ticket.intent()),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::DuplicateIntent { .. }
    );
}

#[test]
fn r6_an_intent_bot_id_must_match_its_book() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(bot_book(), SPOT, OrderSide::Buy, "1");
    let mut intent = ticket.intent();
    intent.bot_id = None;
    let event = LedgerEvent::IntentCreated {
        book: bot_book(),
        intent: Box::new(intent),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::BotIdMismatch { .. }
    );
    let manual = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let mut intent = manual.intent();
    intent.bot_id = Some(other_bot());
    let event = LedgerEvent::IntentCreated {
        book: BookId::Manual,
        intent: Box::new(intent),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::BotIdMismatch { .. }
    );
}

#[test]
fn r6_an_intent_qty_must_be_positive() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "0");
    let event = LedgerEvent::IntentCreated {
        book: BookId::Manual,
        intent: Box::new(ticket.intent()),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::NonPositiveQty { .. }
    );
}

#[test]
fn r6_an_intent_symbol_needs_a_spec() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, "ETH/USD", OrderSide::Buy, "1");
    let event = LedgerEvent::IntentCreated {
        book: BookId::Manual,
        intent: Box::new(ticket.intent()),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::UnknownInstrument { .. }
    );
}

#[test]
fn r6_an_unknown_intent_is_rejected() {
    let mut h = Harness::opened("100");
    let event = LedgerEvent::IntentConfirmed {
        intent_id: intent_id(77),
        order_id: order_id(77),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::UnknownIntent { .. }
    );
}

#[test]
fn r6_intents_follow_their_state_machine() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&ticket);
    let id = ticket.intent_id;
    assert_rejects!(
        h.reject(
            Actor::Operator,
            LedgerEvent::IntentApproved { intent_id: id }
        ),
        ProjectionError::InvalidIntentTransition {
            from: IntentPhase::Pending,
            ..
        }
    );
    h.ok(LedgerEvent::IntentApprovalRequested { intent_id: id });
    assert_rejects!(
        h.reject(
            Actor::Operator,
            LedgerEvent::IntentConfirmed {
                intent_id: id,
                order_id: ticket.order_id,
            }
        ),
        ProjectionError::InvalidIntentTransition { .. }
    );
    h.ok(LedgerEvent::IntentApproved { intent_id: id });
    h.confirm(&ticket);
    assert_eq!(h.state().ledger.intents[&id].phase, IntentPhase::Confirmed);
    assert_eq!(
        h.state().ledger.intents[&id].order_id,
        Some(ticket.order_id)
    );
    // D-039 checks the TTL before the phase table, so an expiry asked for
    // before the TTL elapsed is IntentNotExpired even on a confirmed intent.
    assert_rejects!(
        h.reject(
            Actor::Operator,
            LedgerEvent::IntentExpired { intent_id: id }
        ),
        ProjectionError::IntentNotExpired { .. }
    );
    for event in [
        LedgerEvent::IntentRejected {
            intent_id: id,
            reason: "late".to_owned(),
        },
        LedgerEvent::IntentApprovalRequested { intent_id: id },
    ] {
        assert_rejects!(
            h.reject(Actor::Operator, event),
            ProjectionError::InvalidIntentTransition {
                from: IntentPhase::Confirmed,
                ..
            }
        );
    }

    let expired = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&expired);
    let expires_at = h.state().ledger.intents[&expired.intent_id].expires_at;
    h.next_entry_at(expires_at.as_millisecond() - common::OPEN_MS);
    h.ok(LedgerEvent::IntentExpired {
        intent_id: expired.intent_id,
    });
    assert_eq!(
        h.state().ledger.intents[&expired.intent_id].phase,
        IntentPhase::Expired
    );
    assert_rejects!(
        h.reject(
            Actor::Operator,
            LedgerEvent::IntentConfirmed {
                intent_id: expired.intent_id,
                order_id: expired.order_id,
            }
        ),
        ProjectionError::IntentTtlElapsed { .. }
    );
    let rejected = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&rejected);
    h.ok(LedgerEvent::IntentRejected {
        intent_id: rejected.intent_id,
        reason: "risk".to_owned(),
    });
    assert_eq!(
        h.state().ledger.intents[&rejected.intent_id].phase,
        IntentPhase::Rejected
    );
}

// --- D-039: the intent TTL is exact and exclusive ------------------------------

#[test]
fn r6_a_confirmation_is_accepted_one_millisecond_before_expiry_and_rejected_at_it() {
    assert_eq!(ap_core::ledger::INTENT_TTL_MS, 120_000);
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    // Created at ts(2_000), so the intent's TTL is ts(2_000)..ts(122_000).
    h.create(&ticket);
    assert_eq!(
        h.state().ledger.intents[&ticket.intent_id].expires_at,
        common::ts(122_000)
    );

    h.next_entry_at(121_999);
    let entry = h.entry(
        Actor::Operator,
        LedgerEvent::IntentConfirmed {
            intent_id: ticket.intent_id,
            order_id: ticket.order_id,
        },
    );
    h.try_entry(entry).unwrap();
    let confirmed = &h.state().ledger.intents[&ticket.intent_id];
    assert_eq!(confirmed.phase, IntentPhase::Confirmed);
    assert_eq!(confirmed.order_id, Some(ticket.order_id));

    let mut late = Harness::opened("100");
    let ticket = late.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    late.create(&ticket);
    late.next_entry_at(122_000);
    let seq = late.next_seq();
    let entry = late.entry(
        Actor::Operator,
        LedgerEvent::IntentConfirmed {
            intent_id: ticket.intent_id,
            order_id: ticket.order_id,
        },
    );
    match late.reject_entry(&entry) {
        ProjectionError::IntentTtlElapsed {
            seq: rejected,
            intent_id,
            expires_at,
            at,
        } => {
            assert_eq!(rejected, seq);
            assert_eq!(intent_id, ticket.intent_id);
            assert_eq!(expires_at, common::ts(122_000));
            assert_eq!(at, common::ts(122_000));
        }
        other => panic!("expected IntentTtlElapsed, got {other:?}"),
    }
}

#[test]
fn r6_approval_and_approve_are_rejected_at_the_expiry_instant() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&ticket);
    h.next_entry_at(122_000);
    let seq = h.next_seq();
    let entry = h.entry(
        Actor::Operator,
        LedgerEvent::IntentApprovalRequested {
            intent_id: ticket.intent_id,
        },
    );
    match h.reject_entry(&entry) {
        ProjectionError::IntentTtlElapsed {
            seq: rejected,
            expires_at,
            at,
            ..
        } => {
            assert_eq!(rejected, seq);
            assert_eq!(expires_at, common::ts(122_000));
            assert_eq!(at, common::ts(122_000));
        }
        other => panic!("expected IntentTtlElapsed, got {other:?}"),
    }

    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&ticket);
    h.ok(LedgerEvent::IntentApprovalRequested {
        intent_id: ticket.intent_id,
    });
    h.next_entry_at(122_000);
    let seq = h.next_seq();
    let entry = h.entry(
        Actor::Operator,
        LedgerEvent::IntentApproved {
            intent_id: ticket.intent_id,
        },
    );
    match h.reject_entry(&entry) {
        ProjectionError::IntentTtlElapsed {
            seq: rejected,
            expires_at,
            at,
            ..
        } => {
            assert_eq!(rejected, seq);
            assert_eq!(expires_at, common::ts(122_000));
            assert_eq!(at, common::ts(122_000));
        }
        other => panic!("expected IntentTtlElapsed, got {other:?}"),
    }
}

#[test]
fn r6_an_expiry_is_accepted_at_the_expiry_instant_and_rejected_before_it() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&ticket);

    h.next_entry_at(121_999);
    let seq = h.next_seq();
    let entry = h.entry(
        Actor::Operator,
        LedgerEvent::IntentExpired {
            intent_id: ticket.intent_id,
        },
    );
    match h.reject_entry(&entry) {
        ProjectionError::IntentNotExpired {
            seq: rejected,
            intent_id,
            expires_at,
            at,
        } => {
            assert_eq!(rejected, seq);
            assert_eq!(intent_id, ticket.intent_id);
            assert_eq!(expires_at, common::ts(122_000));
            assert_eq!(at, common::ts(121_999));
        }
        other => panic!("expected IntentNotExpired, got {other:?}"),
    }
    assert_eq!(
        h.state().ledger.intents[&ticket.intent_id].phase,
        IntentPhase::Pending
    );

    h.next_entry_at(122_000);
    h.ok(LedgerEvent::IntentExpired {
        intent_id: ticket.intent_id,
    });
    assert_eq!(
        h.state().ledger.intents[&ticket.intent_id].phase,
        IntentPhase::Expired
    );
}

#[test]
fn r6_a_ttl_other_than_120_seconds_is_rejected() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    for expires in [119_999, 120_001] {
        let seq = h.next_seq();
        let mut intent = ticket.intent();
        intent.expires_at = common::ts(expires);
        match h.reject(
            Actor::Operator,
            LedgerEvent::IntentCreated {
                book: BookId::Manual,
                intent: Box::new(intent),
            },
        ) {
            ProjectionError::InvalidIntentTtl {
                seq: rejected,
                created_at,
                expires_at,
            } => {
                assert_eq!(rejected, seq);
                assert_eq!(created_at, common::ts(0));
                assert_eq!(expires_at, common::ts(expires));
            }
            other => panic!("expected InvalidIntentTtl, got {other:?}"),
        }
    }
    assert!(h.state().ledger.intents.is_empty());
}

#[test]
fn r6_a_late_appended_intent_keeps_the_ttl_its_creator_declared() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    // The intent was created at T = ts(5_000) and expires exactly 120 s
    // later. It reaches the writer five seconds after its creation.
    let mut intent = ticket.intent();
    intent.created_at = common::ts(5_000);
    intent.expires_at = common::ts(125_000);
    h.next_entry_at(10_000);
    h.ok(LedgerEvent::IntentCreated {
        book: BookId::Manual,
        intent: Box::new(intent),
    });

    let stored = &h.state().ledger.intents[&ticket.intent_id];
    assert_eq!(stored.created_at, common::ts(5_000));
    assert_eq!(stored.expires_at, common::ts(125_000));
    assert_eq!(stored.updated_at, common::ts(10_000));

    // A confirmation at T + 121 s is past the declared TTL; an
    // entry-anchored state would still have accepted it 5 s before the
    // wrong expiry.
    h.next_entry_at(126_000);
    let seq = h.next_seq();
    let entry = h.entry(
        Actor::Operator,
        LedgerEvent::IntentConfirmed {
            intent_id: ticket.intent_id,
            order_id: ticket.order_id,
        },
    );
    match h.reject_entry(&entry) {
        ProjectionError::IntentTtlElapsed {
            seq: rejected,
            intent_id,
            expires_at,
            at,
        } => {
            assert_eq!(rejected, seq);
            assert_eq!(intent_id, ticket.intent_id);
            assert_eq!(expires_at, common::ts(125_000));
            assert_eq!(at, common::ts(126_000));
        }
        other => panic!("expected IntentTtlElapsed, got {other:?}"),
    }
    assert_eq!(
        h.state().ledger.intents[&ticket.intent_id].phase,
        IntentPhase::Pending
    );
}

// --- requirement 7: orders -------------------------------------------------------

fn submitted(ticket: &common::kit::Ticket) -> LedgerEvent {
    LedgerEvent::OrderSubmitted {
        book: ticket.book,
        order: Box::new(ticket.order()),
    }
}

#[test]
fn r7_an_order_needs_a_confirmed_intent() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    assert_rejects!(
        h.reject(Actor::Operator, submitted(&ticket)),
        ProjectionError::UnknownIntent { .. }
    );
    h.create(&ticket);
    assert_rejects!(
        h.reject(Actor::Operator, submitted(&ticket)),
        ProjectionError::IntentNotConfirmed {
            phase: IntentPhase::Pending,
            ..
        }
    );
}

#[test]
fn r7_an_order_must_carry_the_confirmed_order_id() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&ticket);
    h.confirm(&ticket);
    let mut other = ticket.clone();
    other.order_id = order_id(500);
    assert_rejects!(
        h.reject(Actor::Operator, submitted(&other)),
        ProjectionError::IntentNotConfirmed { .. }
    );
}

#[test]
fn r7_an_intent_yields_one_order_only() {
    let mut h = Harness::opened("100");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let mut second = ticket.clone();
    second.order_id = order_id(501);
    assert_rejects!(
        h.reject(Actor::Operator, submitted(&second)),
        ProjectionError::IntentNotConfirmed { .. }
    );
    assert_rejects!(
        h.reject(Actor::Operator, submitted(&ticket)),
        ProjectionError::DuplicateOrder { .. }
    );
    let fresh = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&fresh);
    let reuse = LedgerEvent::IntentConfirmed {
        intent_id: fresh.intent_id,
        order_id: ticket.order_id,
    };
    assert_rejects!(
        h.reject(Actor::Operator, reuse),
        ProjectionError::DuplicateOrder { .. }
    );
}

#[test]
fn r7_an_order_must_match_its_intent() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&ticket);
    h.confirm(&ticket);
    let mut cases = Vec::new();
    let mut changed = ticket.clone();
    changed.qty = qty("2");
    cases.push((changed, "qty"));
    let mut changed = ticket.clone();
    changed.side = OrderSide::Sell;
    cases.push((changed, "side"));
    let mut changed = ticket.clone();
    changed.symbol = PERP.to_owned();
    cases.push((changed, "symbol"));
    let mut changed = ticket.clone();
    changed.book = bot_book();
    cases.push((changed, "book"));
    for (changed, expected) in cases {
        let err = h.reject(Actor::Operator, submitted(&changed));
        assert_rejects!(
            &err,
            ProjectionError::OrderIntentMismatch { field, .. } if *field == expected
        );
    }
}

#[test]
fn r7_an_order_bot_id_must_match_its_book() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&ticket);
    h.confirm(&ticket);
    let mut order = ticket.order();
    order.bot_id = Some(bot());
    let event = LedgerEvent::OrderSubmitted {
        book: BookId::Manual,
        order: Box::new(order),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::BotIdMismatch { .. }
    );
}

#[test]
fn r7_an_unknown_order_is_rejected() {
    let mut h = Harness::opened("100");
    let event = LedgerEvent::OrderAccepted {
        order_id: order_id(404),
        venue_order_id: None,
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::UnknownOrder { .. }
    );
}

#[test]
fn r7_orders_follow_their_state_machine() {
    let mut h = Harness::opened("1000");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.submit(&ticket);
    let id = ticket.order_id;
    assert_rejects!(
        h.reject(Actor::Operator, LedgerEvent::OrderExpired { order_id: id }),
        ProjectionError::InvalidOrderTransition {
            from: OrderPhase::Submitted,
            ..
        }
    );
    h.accept(&ticket);
    let accept = LedgerEvent::OrderAccepted {
        order_id: id,
        venue_order_id: Some("v-1".to_owned()),
    };
    assert_rejects!(
        h.reject(Actor::Operator, accept),
        ProjectionError::InvalidOrderTransition { .. }
    );
    h.fill(&ticket, "1", "10", "0");
    for event in [
        LedgerEvent::OrderCanceled { order_id: id },
        LedgerEvent::OrderExpired { order_id: id },
        LedgerEvent::OrderCancelRequested {
            order_id: id,
            reason: "late".to_owned(),
        },
    ] {
        assert_rejects!(
            h.reject(Actor::Operator, event),
            ProjectionError::InvalidOrderTransition {
                from: OrderPhase::Filled,
                ..
            }
        );
    }

    let refused = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.submit(&refused);
    h.ok(LedgerEvent::OrderRejected {
        order_id: refused.order_id,
        reason: "venue".to_owned(),
    });
    let accept = LedgerEvent::OrderAccepted {
        order_id: refused.order_id,
        venue_order_id: None,
    };
    assert_rejects!(
        h.reject(Actor::Operator, accept),
        ProjectionError::InvalidOrderTransition {
            from: OrderPhase::Rejected,
            ..
        }
    );
}

#[test]
fn r7_b_a_venue_refusal_after_acceptance_is_recorded_as_a_rejection() {
    // B-55 (a): a venue refusal after acceptance (FOK, post-only, a triggered stop
    // with no book) is ORDER_REJECTED, so the record says why the order ended.
    let mut h = Harness::opened("1000");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.submit(&ticket);
    h.accept(&ticket);
    h.ok(LedgerEvent::OrderRejected {
        order_id: ticket.order_id,
        reason: "fill-or-kill could not fill".to_owned(),
    });
    let order = h
        .state()
        .ledger
        .orders
        .get(&ticket.order_id)
        .expect("the order is in the projection");
    assert_eq!(order.phase, OrderPhase::Rejected);
}

#[test]
fn r7_a_cancel_request_keeps_the_order_fillable_until_canceled() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "2");
    h.ok(LedgerEvent::OrderCancelRequested {
        order_id: ticket.order_id,
        reason: "operator".to_owned(),
    });
    let order = &h.state().ledger.orders[&ticket.order_id];
    assert!(order.cancel_requested);
    assert_eq!(order.phase, OrderPhase::Accepted);
    h.fill(&ticket, "1", "10", "0");
    h.ok(LedgerEvent::OrderCanceled {
        order_id: ticket.order_id,
    });
    let order = &h.state().ledger.orders[&ticket.order_id];
    assert_eq!(order.phase, OrderPhase::Canceled);
    assert_eq!(order.filled_qty, qty("1"));
}

/// `ORDER_PROGRESSED` for `ticket`.
fn progressed(ticket: &common::kit::Ticket, progress: OrderProgress) -> LedgerEvent {
    LedgerEvent::OrderProgressed {
        order_id: ticket.order_id,
        progress,
    }
}

fn best_price(at: &str) -> OrderProgress {
    OrderProgress {
        trailing_extreme: Some(price(at)),
        ..OrderProgress::default()
    }
}

#[test]
fn r7_progress_belongs_to_a_resting_order() {
    let mut h = Harness::opened("1000");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "2");
    h.submit(&ticket);
    assert_rejects!(
        h.reject(Actor::System, progressed(&ticket, best_price("10"))),
        ProjectionError::InvalidOrderTransition {
            from: OrderPhase::Submitted,
            ..
        }
    );
    h.accept(&ticket);
    assert_eq!(h.state().ledger.orders[&ticket.order_id].progress, None);
    h.ok(progressed(&ticket, best_price("10")));
    h.fill(&ticket, "1", "10", "0");
    let order = &h.state().ledger.orders[&ticket.order_id];
    assert_eq!(order.progress, Some(best_price("10")));
    assert_eq!(order.phase, OrderPhase::PartiallyFilled);
    h.ok(progressed(&ticket, best_price("9")));
    h.fill(&ticket, "1", "10", "0");
    assert_rejects!(
        h.reject(Actor::System, progressed(&ticket, best_price("8"))),
        ProjectionError::InvalidOrderTransition {
            from: OrderPhase::Filled,
            ..
        }
    );
}

#[test]
fn r7_progress_never_goes_back() {
    for (side, first, better, worse) in [
        (OrderSide::Buy, "10", "9", "9.5"),
        (OrderSide::Sell, "10", "11", "10.5"),
    ] {
        let mut h = Harness::opened("1000");
        let ticket = h.place(BookId::Manual, SPOT, side, "1");
        h.ok(progressed(&ticket, best_price(first)));
        h.ok(progressed(&ticket, best_price(better)));
        for back in [best_price(worse), OrderProgress::default()] {
            assert_rejects!(
                h.reject(Actor::System, progressed(&ticket, back)),
                ProjectionError::InvalidOrderTransition { .. }
            );
        }
        let order = &h.state().ledger.orders[&ticket.order_id];
        assert_eq!(order.progress, Some(best_price(better)), "{side:?}");
    }

    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let queued = |stop_triggered, ahead: &str| OrderProgress {
        stop_triggered,
        queue_ahead: Some(qty(ahead)),
        ..OrderProgress::default()
    };
    h.ok(progressed(&ticket, queued(true, "3")));
    h.ok(progressed(&ticket, queued(true, "0")));
    assert_rejects!(
        h.reject(Actor::System, progressed(&ticket, queued(false, "0"))),
        ProjectionError::InvalidOrderTransition { .. }
    );
}

#[test]
fn r7_progress_needs_amounts_that_can_exist() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    assert_rejects!(
        h.reject(Actor::System, progressed(&ticket, best_price("0"))),
        ProjectionError::NonPositivePrice { .. }
    );
    let behind = OrderProgress {
        queue_ahead: Some(qty("-1")),
        ..OrderProgress::default()
    };
    assert_rejects!(
        h.reject(Actor::System, progressed(&ticket, behind)),
        ProjectionError::NegativeAmount { .. }
    );
}

// --- requirement 8: fills ------------------------------------------------------

fn filled(ticket: &common::kit::Ticket, id: u128, size: &str, at: &str) -> LedgerEvent {
    LedgerEvent::OrderFilled {
        book: ticket.book,
        fill: Box::new(ticket.fill(fill_id(id), qty(size), price(at), Decimal::ZERO)),
    }
}

#[test]
fn r8_a_duplicate_fill_is_rejected() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "2");
    h.ok(filled(&ticket, 600, "1", "10"));
    assert_rejects!(
        h.reject(Actor::Operator, filled(&ticket, 600, "1", "10")),
        ProjectionError::DuplicateFill { .. }
    );
}

#[test]
fn r8_a_fill_for_an_unknown_order_is_rejected() {
    let mut h = Harness::opened("1000");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "2");
    assert_rejects!(
        h.reject(Actor::Operator, filled(&ticket, 601, "1", "10")),
        ProjectionError::UnknownOrder { .. }
    );
}

#[test]
fn r8_a_fill_before_acceptance_is_rejected() {
    let mut h = Harness::opened("1000");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "2");
    h.submit(&ticket);
    assert_rejects!(
        h.reject(Actor::Operator, filled(&ticket, 602, "1", "10")),
        ProjectionError::FillNotAccepted {
            phase: OrderPhase::Submitted,
            ..
        }
    );
}

#[test]
fn r8_a_fill_on_a_terminal_order_is_rejected() {
    let mut h = Harness::opened("1000");
    let done = h.trade(BookId::Manual, SPOT, OrderSide::Buy, "1", "10", "0");
    assert_rejects!(
        h.reject(Actor::Operator, filled(&done, 603, "1", "10")),
        ProjectionError::FillNotAccepted {
            phase: OrderPhase::Filled,
            ..
        }
    );
    let canceled = h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.ok(LedgerEvent::OrderCanceled {
        order_id: canceled.order_id,
    });
    assert_rejects!(
        h.reject(Actor::Operator, filled(&canceled, 604, "1", "10")),
        ProjectionError::FillNotAccepted {
            phase: OrderPhase::Canceled,
            ..
        }
    );
    let expired = h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.ok(LedgerEvent::OrderExpired {
        order_id: expired.order_id,
    });
    assert_rejects!(
        h.reject(Actor::Operator, filled(&expired, 605, "1", "10")),
        ProjectionError::FillNotAccepted {
            phase: OrderPhase::Expired,
            ..
        }
    );
}

#[test]
fn r8_a_fill_in_another_book_is_rejected() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "2");
    let record = ticket.fill(fill_id(606), qty("1"), price("10"), Decimal::ZERO);
    let event = LedgerEvent::OrderFilled {
        book: bot_book(),
        fill: Box::new(record),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::BookMismatch { .. }
    );
}

#[test]
fn r8_a_fill_must_match_its_order_symbol_and_side() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "2");
    let mut changed = ticket.clone();
    changed.side = OrderSide::Sell;
    assert_rejects!(
        h.reject(Actor::Operator, filled(&changed, 607, "1", "10")),
        ProjectionError::FillOrderMismatch { field: "side", .. }
    );
    let mut changed = ticket.clone();
    changed.symbol = PERP.to_owned();
    assert_rejects!(
        h.reject(Actor::Operator, filled(&changed, 608, "1", "10")),
        ProjectionError::FillOrderMismatch {
            field: "symbol",
            ..
        }
    );
    let mut changed = ticket.clone();
    changed.intent_id = intent_id(999);
    assert_rejects!(
        h.reject(Actor::Operator, filled(&changed, 609, "1", "10")),
        ProjectionError::FillOrderMismatch {
            field: "intent_id",
            ..
        }
    );
}

#[test]
fn r8_a_fill_qty_and_price_must_be_positive() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "2");
    assert_rejects!(
        h.reject(Actor::Operator, filled(&ticket, 610, "0", "10")),
        ProjectionError::NonPositiveQty { .. }
    );
    assert_rejects!(
        h.reject(Actor::Operator, filled(&ticket, 611, "1", "0")),
        ProjectionError::NonPositivePrice { .. }
    );
    assert_rejects!(
        h.reject(Actor::Operator, filled(&ticket, 612, "1", "-5")),
        ProjectionError::NonPositivePrice { .. }
    );
}

#[test]
fn r8_an_overfill_is_rejected() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "2");
    h.ok(filled(&ticket, 613, "1.5", "10"));
    assert_rejects!(
        h.reject(Actor::Operator, filled(&ticket, 614, "0.5000001", "10")),
        ProjectionError::Overfill { .. }
    );
    h.ok(filled(&ticket, 615, "0.5", "10"));
    assert_eq!(
        h.state().ledger.orders[&ticket.order_id].phase,
        OrderPhase::Filled
    );
}

#[test]
fn r8_a_fill_bot_id_must_match_its_book() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(bot_book(), SPOT, OrderSide::Buy, "2");
    let mut record = ticket.fill(fill_id(616), qty("1"), price("10"), Decimal::ZERO);
    record.bot_id = Some(other_bot());
    let event = LedgerEvent::OrderFilled {
        book: bot_book(),
        fill: Box::new(record),
    };
    assert_rejects!(
        h.reject(Actor::Bot(bot()), event),
        ProjectionError::BotIdMismatch { .. }
    );
}

#[test]
fn r8_a_negative_fill_fee_is_rejected() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "2");
    let record = ticket.fill(fill_id(617), qty("1"), price("10"), dec("-0.01"));
    let event = LedgerEvent::OrderFilled {
        book: BookId::Manual,
        fill: Box::new(record),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::NegativeAmount { .. }
    );
}

#[test]
fn r8_partial_fills_track_vwap_and_complete_the_order() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "3");
    h.fill(&ticket, "1", "100", "0");
    let order = &h.state().ledger.orders[&ticket.order_id];
    assert_eq!(order.phase, OrderPhase::PartiallyFilled);
    h.fill(&ticket, "2", "103", "0");
    let order = &h.state().ledger.orders[&ticket.order_id];
    assert_eq!(order.phase, OrderPhase::Filled);
    assert_eq!(order.filled_qty, qty("3"));
    assert_eq!(order.avg_fill_price, Some(price("102")));
    assert_eq!(h.state().ledger.fills.len(), 2);
}

// --- requirement 9: fees, funding, borrow, cash, marks ---------------------------

fn fee(ticket: &common::kit::Ticket, fill: u128, amount: &str) -> LedgerEvent {
    LedgerEvent::FeeCharged {
        book: ticket.book,
        order_id: ticket.order_id,
        fill_id: fill_id(fill),
        amount: usd(amount),
    }
}

fn filled_with_fee(h: &mut Harness, id: u128, fee_usd: &str) -> common::kit::Ticket {
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let record = ticket.fill(fill_id(id), qty("1"), price("10"), dec(fee_usd));
    h.ok(LedgerEvent::OrderFilled {
        book: BookId::Manual,
        fill: Box::new(record),
    });
    ticket
}

#[test]
fn r9_a_fee_for_an_unknown_fill_is_rejected() {
    let mut h = Harness::opened("1000");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    assert_rejects!(
        h.reject(Actor::Operator, fee(&ticket, 700, "1")),
        ProjectionError::UnknownFill { .. }
    );
}

#[test]
fn r9_a_fee_must_name_the_fills_order_and_book() {
    let mut h = Harness::opened("1000");
    let ticket = filled_with_fee(&mut h, 701, "1");
    let mut other = ticket.clone();
    other.order_id = order_id(702);
    assert_rejects!(
        h.reject(Actor::Operator, fee(&other, 701, "1")),
        ProjectionError::FeeFillMismatch {
            field: "order_id",
            ..
        }
    );
    let mut other = ticket.clone();
    other.book = bot_book();
    assert_rejects!(
        h.reject(Actor::Operator, fee(&other, 701, "1")),
        ProjectionError::FeeFillMismatch { field: "book", .. }
    );
}

#[test]
fn r9_fees_above_the_fill_fee_are_rejected() {
    let mut h = Harness::opened("1000");
    let ticket = filled_with_fee(&mut h, 703, "1");
    h.ok(fee(&ticket, 703, "0.6"));
    assert_rejects!(
        h.reject(Actor::Operator, fee(&ticket, 703, "0.5")),
        ProjectionError::FeeExceedsFill { .. }
    );
    h.ok(fee(&ticket, 703, "0.4"));
    let book = &h.state().ledger.books[&BookId::Manual];
    assert_eq!(book.fees, dec("1"));
    assert_eq!(book.cash, dec("989"));
    assert_eq!(book.positions[SPOT].fees_paid, dec("1"));
    assert_eq!(h.state().ledger.fills[&fill_id(703)].fees_charged, dec("1"));
}

#[test]
fn r9_a_negative_fee_is_rejected() {
    let mut h = Harness::opened("1000");
    let ticket = filled_with_fee(&mut h, 704, "1");
    assert_rejects!(
        h.reject(Actor::Operator, fee(&ticket, 704, "-0.1")),
        ProjectionError::NegativeAmount { .. }
    );
}

#[test]
fn r9_funding_needs_a_margined_symbol_with_a_spec() {
    let mut h = Harness::opened("1000");
    let spot = LedgerEvent::FundingAccrued {
        book: BookId::Manual,
        symbol: SPOT.to_owned(),
        cash_delta: usd("1"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, spot),
        ProjectionError::NotMargined { .. }
    );
    let unknown = LedgerEvent::FundingAccrued {
        book: BookId::Manual,
        symbol: "ETH-PERP".to_owned(),
        cash_delta: usd("1"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, unknown),
        ProjectionError::UnknownInstrument { .. }
    );
}

#[test]
fn r9_borrow_must_not_be_negative() {
    let mut h = Harness::opened("1000");
    let event = LedgerEvent::BorrowCharged {
        book: BookId::Manual,
        symbol: SPOT.to_owned(),
        amount: usd("-1"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::NegativeAmount { .. }
    );
    let unknown = LedgerEvent::BorrowCharged {
        book: BookId::Manual,
        symbol: "ETH/USD".to_owned(),
        amount: usd("1"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, unknown),
        ProjectionError::UnknownInstrument { .. }
    );
    h.ok(LedgerEvent::BorrowCharged {
        book: BookId::Manual,
        symbol: SPOT.to_owned(),
        amount: usd("2.5"),
    });
    let total = h.valuation().total;
    assert_eq!(total.borrow, dec("2.5"));
    assert_eq!(total.cash, dec("997.5"));
    assert_identity(&total);
}

#[test]
fn r9_deposits_and_withdrawals_must_be_positive_but_may_overdraw() {
    let mut h = Harness::opened("10");
    assert_rejects!(
        h.reject(Actor::Operator, deposit(BookId::Manual, "0")),
        ProjectionError::NonPositiveAmount { .. }
    );
    let negative = LedgerEvent::CashWithdrawn {
        book: BookId::Manual,
        amount: usd("-1"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, negative),
        ProjectionError::NonPositiveAmount { .. }
    );
    h.ok(LedgerEvent::CashWithdrawn {
        book: BookId::Manual,
        amount: usd("15"),
    });
    let total = h.valuation().total;
    assert_eq!(total.cash, dec("-5"));
    assert_eq!(total.contributions, dec("-5"));
    assert_eq!(h.state().ledger.withdrawals, dec("15"));
}

#[test]
fn r9_marks_need_a_spec_a_positive_price_and_never_go_back() {
    let mut h = Harness::opened("10");
    let observed_at = h.now();
    let unknown = LedgerEvent::MarkUpdated {
        symbol: "ETH/USD".to_owned(),
        mark: price("1"),
        observed_at,
    };
    assert_rejects!(
        h.reject(Actor::Operator, unknown),
        ProjectionError::UnknownInstrument { .. }
    );
    let zero = LedgerEvent::MarkUpdated {
        symbol: SPOT.to_owned(),
        mark: price("0"),
        observed_at,
    };
    assert_rejects!(
        h.reject(Actor::Operator, zero),
        ProjectionError::NonPositivePrice { .. }
    );
    h.mark(SPOT, "5");
    let stale = LedgerEvent::MarkUpdated {
        symbol: SPOT.to_owned(),
        mark: price("6"),
        observed_at: common::ts(-1),
    };
    assert_rejects!(
        h.reject(Actor::Operator, stale),
        ProjectionError::StaleMark { .. }
    );
}

// --- requirement 11: day roll and peaks -----------------------------------------

#[test]
fn r11_a_day_roll_must_advance() {
    let mut h = Harness::opened("100");
    h.ok(day_rolled(1, "100"));
    assert_rejects!(
        h.reject(Actor::Operator, day_rolled(1, "100")),
        ProjectionError::DayNotAdvancing { .. }
    );
    let earlier = LedgerEvent::DayRolled {
        trading_day: date(2025, 12, 31),
        timezone: "UTC".to_owned(),
        start_of_day_equity: usd("100"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, earlier),
        ProjectionError::DayNotAdvancing { .. }
    );
    h.ok(day_rolled(2, "100"));
    assert_eq!(h.state().ledger.day.as_ref().unwrap().trading_day, day(2));
}

#[test]
fn r11_a_day_roll_must_snapshot_the_account_equity() {
    let mut h = Harness::opened("100");
    assert_rejects!(
        h.reject(Actor::Operator, day_rolled(2, "100.01")),
        ProjectionError::DayStartEquityMismatch { .. }
    );
}

#[test]
fn r11_a_day_roll_needs_every_open_position_marked() {
    let mut h = Harness::opened("100");
    h.trade(BookId::Manual, SPOT, OrderSide::Buy, "1", "10", "0");
    assert_rejects!(
        h.reject(Actor::Operator, day_rolled(2, "100")),
        ProjectionError::MissingMark { .. }
    );
    h.mark(SPOT, "10");
    h.ok(day_rolled(2, "100"));
}

#[test]
fn r11_peaks_follow_equity_up_and_hold_on_the_way_down() {
    let mut h = Harness::opened("100");
    h.trade(BookId::Manual, SPOT, OrderSide::Buy, "1", "10", "0");
    h.mark(SPOT, "30");
    h.mark(SPOT, "5");
    let state = h.state();
    assert_eq!(state.ledger.peak_equity, Some(dec("120")));
    assert_eq!(
        state.ledger.books[&BookId::Manual].peak_equity,
        Some(dec("120"))
    );
    assert_eq!(h.valuation().total.equity, dec("95"));
}

// --- replay and determinism --------------------------------------------------------

/// A scenario that touches every event kind, two epochs, three books and more
/// than one replay page.
fn busy_harness(marks: usize) -> Harness {
    let mut h = Harness::opened("100000");
    h.deposit(bot_book(), "1000");
    h.deposit(other_bot_book(), "1000");
    h.ok(LedgerEvent::RiskPolicySet {
        policy: Box::default(),
    });
    h.trade(BookId::Manual, SPOT, OrderSide::Buy, "2", "100", "0.2");
    h.trade(bot_book(), PERP, OrderSide::Sell, "3", "50", "0.15");
    let partial = h.place(other_bot_book(), SPOT, OrderSide::Sell, "4");
    h.fill(&partial, "1", "101", "0.1");
    h.apply(
        Actor::Bot(other_bot()),
        LedgerEvent::OrderCancelRequested {
            order_id: partial.order_id,
            reason: "bot".to_owned(),
        },
    );
    h.apply(
        Actor::Bot(other_bot()),
        LedgerEvent::OrderCanceled {
            order_id: partial.order_id,
        },
    );
    let approval = h.ticket(bot_book(), PERP, OrderSide::Buy, "1");
    h.create(&approval);
    h.apply(
        actor_for(bot_book()),
        LedgerEvent::IntentApprovalRequested {
            intent_id: approval.intent_id,
        },
    );
    h.ok(LedgerEvent::IntentRejected {
        intent_id: approval.intent_id,
        reason: "denied".to_owned(),
    });
    h.apply(
        actor_for(bot_book()),
        LedgerEvent::FundingAccrued {
            book: bot_book(),
            symbol: PERP.to_owned(),
            cash_delta: usd("-1.25"),
        },
    );
    h.ok(LedgerEvent::BorrowCharged {
        book: other_bot_book(),
        symbol: SPOT.to_owned(),
        amount: usd("0.5"),
    });
    for n in 0..marks {
        let mark = if n % 2 == 0 { "100" } else { "101.5" };
        h.mark(SPOT, mark);
    }
    h.mark(PERP, "49");
    let equity = h.valuation().total.equity.to_string();
    h.ok(day_rolled(2, &equity));
    h.epoch = Epoch::new(2).unwrap();
    h.ok(reset(2, "5000"));
    h.trade(BookId::Manual, PERP, OrderSide::Buy, "1", "48", "0");
    h
}

#[test]
fn replay_from_an_event_store_equals_the_in_memory_fold() {
    let h = busy_harness(Projection::REPLAY_PAGE);
    assert!(h.applied.len() > Projection::REPLAY_PAGE + 20);
    let dir = common::TempDir::new("projection-replay");
    let mut store = ap_store::EventStore::open(dir.db()).unwrap();
    store.append_batch(&h.applied).unwrap();

    let replayed = Projection::replay(common::kit::specs(), &store).unwrap();
    assert_eq!(replayed, h.projection);
    let again = Projection::replay(common::kit::specs(), &store).unwrap();
    let bytes = serde_json::to_vec(&replayed).unwrap();
    assert_eq!(bytes, serde_json::to_vec(&again).unwrap());
    assert_eq!(bytes, serde_json::to_vec(&h.projection).unwrap());
    let decoded: Projection = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, replayed);
    assert_eq!(serde_json::to_vec(&decoded).unwrap(), bytes);
}

#[test]
fn catch_up_applies_only_new_events() {
    let h = busy_harness(10);
    let (head, rest) = h.applied.split_at(h.applied.len() / 2);
    let dir = common::TempDir::new("projection-catch-up");
    let mut store = ap_store::EventStore::open(dir.db()).unwrap();
    store.append_batch(head).unwrap();
    let mut projection = Projection::new(common::kit::specs()).unwrap();
    let first = projection.catch_up(&store).unwrap();
    assert_eq!(first, u64::try_from(head.len()).unwrap());
    assert_eq!(projection.catch_up(&store).unwrap(), 0);
    store.append_batch(rest).unwrap();
    let second = projection.catch_up(&store).unwrap();
    assert_eq!(second, u64::try_from(rest.len()).unwrap());
    assert_eq!(projection, h.projection);
}

#[test]
fn replay_fails_closed_on_an_impossible_event() {
    let mut h = Harness::opened("100");
    h.deposit(BookId::Manual, "5");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let corrupt = h.entry(Actor::Operator, fee(&ticket, 800, "1"));
    let mut entries = h.applied.clone();
    entries.push(corrupt);
    let dir = common::TempDir::new("projection-corrupt");
    let mut store = ap_store::EventStore::open(dir.db()).unwrap();
    store.append_batch(&entries).unwrap();
    let err = Projection::replay(common::kit::specs(), &store).unwrap_err();
    assert_rejects!(&err, ProjectionError::UnknownFill { seq: 3, .. });
    assert_eq!(err.seq(), 3);

    let bad_spec = ap_store::InstrumentSpec {
        symbol: SPOT.to_owned(),
        kind: ValuationKind::CashSettled,
        multiplier: Decimal::ZERO,
        max_leverage: Decimal::ONE,
    };
    assert_rejects!(
        Projection::replay([bad_spec], &store).unwrap_err(),
        ProjectionError::InvalidSpec { seq: 0, .. }
    );
}

// --- portfolio state ------------------------------------------------------------------

fn close_to(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= 1e-9 * expected.abs().max(1.0)
}

#[test]
fn portfolio_state_needs_a_trading_day_in_the_epoch() {
    let mut h = Harness::opened("100");
    assert_rejects!(
        h.projection.to_portfolio_state(&account()).unwrap_err(),
        ProjectionError::NoTradingDay { .. }
    );
    h.ok(day_rolled(2, "100"));
    assert!(h.projection.to_portfolio_state(&account()).is_ok());
    h.epoch = Epoch::new(2).unwrap();
    h.ok(reset(2, "100"));
    assert_rejects!(
        h.projection.to_portfolio_state(&account()).unwrap_err(),
        ProjectionError::NoTradingDay { .. }
    );
}

#[test]
fn portfolio_state_with_zero_equity_has_no_ratios() {
    let mut h = Harness::opened("0");
    h.ok(day_rolled(2, "0"));
    assert_rejects!(
        h.projection.to_portfolio_state(&account()).unwrap_err(),
        ProjectionError::UndefinedRatio { .. }
    );
}

#[test]
fn portfolio_state_reports_the_valuation() {
    let mut h = Harness::opened("100000");
    h.deposit(bot_book(), "10000");
    h.trade(BookId::Manual, SPOT, OrderSide::Buy, "1", "100", "1");
    h.trade(bot_book(), PERP, OrderSide::Buy, "2", "50", "0");
    h.place(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.mark(SPOT, "100");
    h.mark(PERP, "50");
    h.ok(day_rolled(2, "109999"));
    h.mark(SPOT, "110");
    h.mark(PERP, "40");

    let state = h.projection.to_portfolio_state(&account()).unwrap();
    assert_eq!(state.mode, ap_core::enums::OperationalMode::Paper);
    assert_eq!(state.starting_capital_usd, dec("100000"));
    assert_eq!(state.net_deposits_usd, dec("10000"));
    assert_eq!(state.cash_balance_usd, dec("109899"));
    assert_eq!(state.locked_margin_usd, dec("8"));
    assert_eq!(state.equity_usd, dec("109989"));
    assert_eq!(state.realized_pnl_usd, Decimal::ZERO);
    assert_eq!(state.unrealized_pnl_usd, dec("-10"));
    assert_eq!(state.total_fees_usd, dec("1"));
    assert_eq!(state.peak_equity_usd, dec("110009"));
    assert_eq!(state.daily_start_equity_usd, dec("109999"));
    assert!(close_to(state.drawdown_pct, 20.0 / 110_009.0 * 100.0));
    assert!(close_to(state.daily_pnl_pct, -10.0 / 109_999.0 * 100.0));
    assert!(close_to(state.leverage, 190.0 / 109_989.0));
    assert_eq!(state.open_orders_count, 1);
    assert_eq!(state.filled_orders_count, 2);
    assert!(state.equity_history.is_empty());
    assert!(state.attribution.is_empty());
    assert_eq!(state.updated_at, h.applied.last().unwrap().at);

    let [manual, perp] = state.positions.as_slice() else {
        panic!("two positions expected: {:?}", state.positions);
    };
    assert_eq!(manual.symbol, SPOT);
    assert_eq!(manual.bot_id, None);
    assert_eq!(manual.market_value_usd, dec("110"));
    assert_eq!(manual.avg_entry_price, price("100"));
    assert!(close_to(manual.unrealized_pnl_pct, 10.0));
    assert_eq!(perp.symbol, PERP);
    assert_eq!(perp.bot_id, Some(bot()));
    assert_eq!(perp.market_value_usd, dec("80"), "exposure, not equity");
    assert_eq!(perp.unrealized_pnl_usd, dec("-20"));
    assert!(close_to(perp.unrealized_pnl_pct, -20.0));
}

// --- instrument specs --------------------------------------------------------------------

fn instrument(
    kind: ap_core::enums::InstrumentType,
    multiplier: f64,
    leverage: f64,
) -> ap_core::types::Instrument {
    ap_core::types::Instrument {
        symbol: "X/USD".to_owned(),
        name: "X".to_owned(),
        provider: ap_core::enums::ProviderId::Hyperliquid,
        provider_symbol: "X".to_owned(),
        instrument_type: kind,
        exchange: "HL".to_owned(),
        asset_class: ap_core::enums::AssetClass::Crypto,
        base_currency: "X".to_owned(),
        quote_currency: "USD".to_owned(),
        tick_size: price("0.1"),
        lot_size: qty("0.001"),
        contract_multiplier: multiplier,
        trading_hours: "24/7".to_owned(),
        session_calendar: None,
        max_leverage: leverage,
        price_precision: 1,
        qty_precision: 3,
        settlement_currency: "USD".to_owned(),
        tradable_in_paper: true,
        tradable_note: None,
        has_order_book: true,
    }
}

#[test]
fn specs_from_the_registry_map_kinds_and_convert_exactly() {
    use ap_core::enums::InstrumentType as T;
    use ap_store::projection::InstrumentSpec;
    for (kind, expected) in [
        (T::Perpetual, ValuationKind::Margined),
        (T::Futures, ValuationKind::Margined),
        (T::Spot, ValuationKind::CashSettled),
        (T::FxPair, ValuationKind::CashSettled),
        (T::Equity, ValuationKind::CashSettled),
        (T::Etf, ValuationKind::CashSettled),
        (T::Index, ValuationKind::CashSettled),
    ] {
        let spec = InstrumentSpec::from_instrument(&instrument(kind, 0.1, 20.0)).unwrap();
        assert_eq!(spec.kind, expected, "{kind:?}");
        assert_eq!(spec.multiplier, dec("0.1"));
        assert_eq!(spec.max_leverage, dec("20"));
        assert_eq!(spec.symbol, "X/USD");
    }
}

#[test]
fn invalid_specs_are_refused() {
    use ap_core::enums::InstrumentType as T;
    use ap_store::projection::{InstrumentSpec, SpecError};
    let cases = [
        (f64::NAN, 1.0),
        (f64::INFINITY, 1.0),
        (1.0, f64::NEG_INFINITY),
    ];
    for (multiplier, leverage) in cases {
        let err = InstrumentSpec::from_instrument(&instrument(T::Spot, multiplier, leverage));
        assert!(matches!(err, Err(SpecError::NonFinite { .. })), "{err:?}");
    }
    for (multiplier, leverage) in [(0.0, 1.0), (1.0, 0.0), (-1.0, 1.0)] {
        let err = InstrumentSpec::from_instrument(&instrument(T::Spot, multiplier, leverage));
        assert!(matches!(err, Err(SpecError::NotPositive { .. })), "{err:?}");
    }
    let err = InstrumentSpec::from_instrument(&instrument(T::Spot, 1e300, 1.0));
    assert!(
        matches!(err, Err(SpecError::NotRepresentable { .. })),
        "{err:?}"
    );
    let err = InstrumentSpec::new("", ValuationKind::Margined, Decimal::ONE, Decimal::ONE);
    assert!(matches!(err, Err(SpecError::EmptySymbol)), "{err:?}");

    let spot = common::kit::spot_spec();
    let err = Projection::new([spot.clone(), spot.clone()]);
    assert!(matches!(err, Err(SpecError::Duplicate { .. })), "{err:?}");
    let mut broken = spot;
    broken.max_leverage = Decimal::ZERO;
    let err = Projection::new([broken]);
    assert!(matches!(err, Err(SpecError::NotPositive { .. })), "{err:?}");
}

#[test]
fn an_event_on_a_symbol_without_a_spec_is_rejected() {
    let mut h = Harness::new(vec![common::kit::spot_spec()]);
    h.open("100");
    let ticket = h.ticket(BookId::Manual, PERP, OrderSide::Buy, "1");
    let event = LedgerEvent::IntentCreated {
        book: BookId::Manual,
        intent: Box::new(ticket.intent()),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::UnknownInstrument { .. }
    );
}

// --- review fixes ----------------------------------------------------------------------

/// One day in milliseconds.
const DAY_MS: i64 = 86_400_000;

fn mark_at(h: &mut Harness, ahead_ms: i64) -> ap_core::LedgerEntry {
    let mut entry = h.entry(Actor::Operator, deposit(BookId::Manual, "1"));
    entry.event = LedgerEvent::MarkUpdated {
        symbol: SPOT.to_owned(),
        mark: price("10"),
        observed_at: entry
            .at
            .checked_add(SignedDuration::from_millis(ahead_ms))
            .unwrap(),
    };
    entry
}

#[test]
fn a_mark_up_to_a_minute_ahead_of_its_entry_is_accepted_and_later_is_rejected() {
    assert_eq!(ap_store::MARK_MAX_FUTURE_MS, 60_000);
    let mut h = Harness::opened("100");
    let late = mark_at(&mut h, 60_001);
    assert_rejects!(
        h.reject_entry(&late),
        ProjectionError::MarkFromFuture { .. }
    );
    let edge = mark_at(&mut h, 60_000);
    h.try_entry(edge).unwrap();
    assert_eq!(h.state().marks[SPOT].price, price("10"));
}

#[test]
fn a_day_roll_may_not_pass_the_utc_date_plus_one() {
    let mut h = Harness::opened("100");
    // Any entry on 2026-01-01 UTC may roll 2026-01-02 ...
    h.ok(day_rolled(2, "100"));
    // ... but not 2026-01-03, even in its last millisecond.
    h.next_entry_at(DAY_MS - 1);
    assert_rejects!(
        h.reject(Actor::Operator, day_rolled(3, "100")),
        ProjectionError::DayFromFuture { .. }
    );
    // From midnight UTC on 2026-01-02, 2026-01-03 is allowed.
    h.next_entry_at(DAY_MS);
    h.ok(day_rolled(3, "100"));
    assert_eq!(h.state().ledger.day.as_ref().unwrap().trading_day, day(3));
}

#[test]
fn a_day_roll_must_use_the_account_timezone() {
    let mut h = Harness::opened("100");
    let london = LedgerEvent::DayRolled {
        trading_day: day(2),
        timezone: "Europe/London".to_owned(),
        start_of_day_equity: usd("100"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, london),
        ProjectionError::TimezoneMismatch { .. }
    );
    h.ok(day_rolled(2, "100"));
}

#[test]
fn a_fill_needing_more_than_28_digits_is_rejected_not_rounded() {
    let mut h = Harness::opened("100");
    let ticket = h.place(BookId::Manual, SPOT, OrderSide::Buy, "0.000000000001");
    let record = ticket.fill(
        fill_id(900),
        qty("0.000000000001"),
        price("0.000000000000000001"),
        Decimal::ZERO,
    );
    let event = LedgerEvent::OrderFilled {
        book: BookId::Manual,
        fill: Box::new(record),
    };
    // 0.000000000001 × 0.000000000000000001 needs 30 decimal places; rounding
    // would move no cash for a position that exists.
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::PrecisionLoss { .. }
    );
}

#[test]
fn an_order_id_held_by_another_intent_cannot_be_confirmed_again() {
    let mut h = Harness::opened("100");
    let first = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let second = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&first);
    h.create(&second);
    h.confirm(&first);
    let reuse = LedgerEvent::IntentConfirmed {
        intent_id: second.intent_id,
        order_id: first.order_id,
    };
    let err = h.reject(Actor::Operator, reuse);
    assert_rejects!(
        &err,
        ProjectionError::OrderIdInUse { intent_id, .. } if *intent_id == first.intent_id
    );
}

#[test]
fn an_order_must_copy_its_intents_execution_terms() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    h.create(&ticket);
    h.confirm(&ticket);
    let mut cases = Vec::new();
    let mut order = ticket.order();
    order.order_type = ap_core::enums::OrderType::Limit;
    cases.push((order, "order_type"));
    let mut order = ticket.order();
    order.time_in_force = Some(ap_core::enums::TimeInForce::Ioc);
    cases.push((order, "time_in_force"));
    let mut order = ticket.order();
    order.stop_price = Some(price("9"));
    cases.push((order, "stop_price"));
    let mut order = ticket.order();
    order.take_profit_price = Some(price("12"));
    cases.push((order, "take_profit_price"));
    let mut order = ticket.order();
    order.stop_loss_price = Some(price("8"));
    cases.push((order, "stop_loss_price"));
    let mut order = ticket.order();
    order.twap_slices = Some(4);
    cases.push((order, "twap_slices"));
    for (order, expected) in cases {
        let event = LedgerEvent::OrderSubmitted {
            book: BookId::Manual,
            order: Box::new(order),
        };
        let err = h.reject(Actor::Operator, event);
        assert_rejects!(
            &err,
            ProjectionError::OrderIntentMismatch { field, .. } if *field == expected
        );
    }
    // Prices the OMS refines are not compared here (T13), and an order may be
    // stricter than its intent about opening a position (AP-003).
    let mut order = ticket.order();
    order.requested_price = price("123");
    order.reduce_only = true;
    h.ok(LedgerEvent::OrderSubmitted {
        book: BookId::Manual,
        order: Box::new(order),
    });
}

#[test]
fn an_order_cannot_drop_its_intents_reduce_only_flag() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Sell, "1");
    let mut intent = ticket.intent();
    intent.reduce_only = true;
    h.ok(LedgerEvent::IntentCreated {
        book: BookId::Manual,
        intent: Box::new(intent),
    });
    h.confirm(&ticket);
    let err = h.reject(
        Actor::Operator,
        LedgerEvent::OrderSubmitted {
            book: BookId::Manual,
            order: Box::new(ticket.order()),
        },
    );
    assert_rejects!(
        &err,
        ProjectionError::OrderIntentMismatch { field, .. } if *field == "reduce_only"
    );
}

#[test]
fn testnet_intents_and_orders_are_rejected() {
    let mut h = Harness::opened("100");
    let ticket = h.ticket(BookId::Manual, SPOT, OrderSide::Buy, "1");
    let mut intent = ticket.intent();
    intent.mode = OperationalMode::Testnet;
    let event = LedgerEvent::IntentCreated {
        book: BookId::Manual,
        intent: Box::new(intent),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::ModeNotAllowed {
            mode: OperationalMode::Testnet,
            ..
        }
    );
    h.create(&ticket);
    h.confirm(&ticket);
    let mut order = ticket.order();
    order.mode = OperationalMode::Testnet;
    let event = LedgerEvent::OrderSubmitted {
        book: BookId::Manual,
        order: Box::new(order),
    };
    assert_rejects!(
        h.reject(Actor::Operator, event),
        ProjectionError::ModeNotAllowed { .. }
    );
}

#[test]
fn negative_starting_cash_is_rejected_on_open_and_reset() {
    let mut fresh = Harness::new(common::kit::specs());
    let open = LedgerEvent::AccountOpened {
        currency: Currency::Usd,
        starting_cash: usd("-1"),
        timezone: "UTC".to_owned(),
    };
    assert_rejects!(
        fresh.reject(Actor::Operator, open),
        ProjectionError::NegativeAmount { .. }
    );
    let mut h = Harness::opened("100");
    h.epoch = Epoch::new(2).unwrap();
    assert_rejects!(
        h.reject(Actor::Operator, reset(2, "-1")),
        ProjectionError::NegativeAmount { .. }
    );
}

#[test]
fn money_in_another_currency_is_rejected_on_every_money_event() {
    let mut h = Harness::opened("100");
    let ticket = filled_with_fee(&mut h, 901, "1");
    let events = [
        LedgerEvent::FeeCharged {
            book: BookId::Manual,
            order_id: ticket.order_id,
            fill_id: fill_id(901),
            amount: eur("0.5"),
        },
        LedgerEvent::FundingAccrued {
            book: BookId::Manual,
            symbol: PERP.to_owned(),
            cash_delta: eur("1"),
        },
        LedgerEvent::BorrowCharged {
            book: BookId::Manual,
            symbol: SPOT.to_owned(),
            amount: eur("1"),
        },
        LedgerEvent::BudgetSet {
            subject: ap_core::BudgetSubject::Bot(bot()),
            budget: Some(ap_core::Budget {
                max_order_notional: eur("500"),
                max_orders_per_day: 3,
                max_loss_per_day: usd("50"),
                expires_at: None,
            }),
        },
        LedgerEvent::BudgetSet {
            subject: ap_core::BudgetSubject::Bot(bot()),
            budget: Some(ap_core::Budget {
                max_order_notional: usd("500"),
                max_orders_per_day: 3,
                max_loss_per_day: eur("50"),
                expires_at: None,
            }),
        },
    ];
    for event in events {
        assert_rejects!(
            h.reject(Actor::Operator, event),
            ProjectionError::CurrencyMismatch { .. }
        );
    }
    h.epoch = Epoch::new(2).unwrap();
    let reset_in_euro = LedgerEvent::PaperAccountReset {
        epoch: Epoch::new(2).unwrap(),
        starting_cash: eur("100"),
    };
    assert_rejects!(
        h.reject(Actor::Operator, reset_in_euro),
        ProjectionError::CurrencyMismatch { .. }
    );
}

#[test]
fn a_bot_may_not_step_submit_fund_or_borrow_in_another_bots_book() {
    let mut h = Harness::opened("100");
    let theirs = h.ticket(other_bot_book(), PERP, OrderSide::Buy, "1");
    h.create(&theirs);
    let confirm = LedgerEvent::IntentConfirmed {
        intent_id: theirs.intent_id,
        order_id: theirs.order_id,
    };
    let reject = LedgerEvent::IntentRejected {
        intent_id: theirs.intent_id,
        reason: "not mine".to_owned(),
    };
    for event in [confirm, reject] {
        assert_rejects!(
            h.reject(Actor::Bot(bot()), event),
            ProjectionError::ActorNotAllowed { .. }
        );
    }
    h.confirm(&theirs);
    let events = [
        LedgerEvent::OrderSubmitted {
            book: other_bot_book(),
            order: Box::new(theirs.order()),
        },
        LedgerEvent::FundingAccrued {
            book: other_bot_book(),
            symbol: PERP.to_owned(),
            cash_delta: usd("1"),
        },
        LedgerEvent::BorrowCharged {
            book: other_bot_book(),
            symbol: SPOT.to_owned(),
            amount: usd("1"),
        },
    ];
    for event in events {
        assert_rejects!(
            h.reject(Actor::Bot(bot()), event),
            ProjectionError::ActorNotAllowed { book: Some(_), .. }
        );
    }
}

#[test]
fn a_bot_may_not_open_an_account() {
    let mut h = Harness::new(common::kit::specs());
    let open = LedgerEvent::AccountOpened {
        currency: Currency::Usd,
        starting_cash: usd("1"),
        timezone: "UTC".to_owned(),
    };
    assert_rejects!(
        h.reject(Actor::Bot(bot()), open),
        ProjectionError::ActorNotAllowed { book: None, .. }
    );
}

#[test]
fn a_negative_or_zero_mark_is_rejected() {
    let mut h = Harness::opened("100");
    for mark in ["-1", "0"] {
        let observed_at = h.now();
        let event = LedgerEvent::MarkUpdated {
            symbol: SPOT.to_owned(),
            mark: price(mark),
            observed_at,
        };
        assert_rejects!(
            h.reject(Actor::Operator, event),
            ProjectionError::NonPositivePrice { .. }
        );
    }
}

#[test]
fn book_day_pnl_splits_realized_and_unrealized_and_ignores_cash_flows() {
    let mut h = Harness::opened("100000");
    h.ok(day_rolled(1, "100000"));

    // Open before the close: the fee is realized cost today, and the position
    // starts the day with zero unrealized PnL.
    h.mark(SPOT, "50000");
    h.trade(BookId::Manual, SPOT, OrderSide::Buy, "2", "50000", "20");
    let flat = h
        .projection
        .book_day_pnl(&h.account, BookId::Manual)
        .expect("the roll wrote a baseline");
    assert_eq!(flat.trading_day, day(1));
    assert_eq!(flat.start_equity, dec("100000"));
    assert_eq!(flat.realized_pnl, dec("-20"));
    assert_eq!(flat.unrealized_pnl, dec("0"));
    assert_eq!(flat.total_pnl, dec("-20"));

    // A mark, a deposit and a withdrawal move equity; only the mark is PnL.
    h.mark(SPOT, "55000");
    h.deposit(BookId::Manual, "5000");
    h.ok(LedgerEvent::CashWithdrawn {
        book: BookId::Manual,
        amount: usd("3000"),
    });
    let marked = h
        .projection
        .book_day_pnl(&h.account, BookId::Manual)
        .expect("the baseline survives flows");
    assert_eq!(marked.realized_pnl, dec("-20"));
    assert_eq!(marked.unrealized_pnl, dec("10000"));
    assert_eq!(marked.total_pnl, dec("9980"));

    // Close half: realize the gain less its fee, and re-mark the remainder.
    h.mark(SPOT, "56000");
    h.trade(BookId::Manual, SPOT, OrderSide::Sell, "1", "56000", "5");
    h.mark(SPOT, "60000");
    let closed = h
        .projection
        .book_day_pnl(&h.account, BookId::Manual)
        .expect("the baseline still applies");
    assert_eq!(closed.realized_pnl, dec("5975"));
    assert_eq!(closed.unrealized_pnl, dec("10000"));
    assert_eq!(closed.total_pnl, dec("15975"));
}

fn strip_book_baselines(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.remove("dayStart");
            for child in map.values_mut() {
                strip_book_baselines(child);
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                strip_book_baselines(child);
            }
        }
        _ => {}
    }
}

#[test]
fn book_day_pnl_fails_closed_without_a_baseline() {
    let mut h = Harness::opened("100000");
    h.ok(day_rolled(1, "100000"));

    // A snapshot written before per-book baselines existed has no dayStart.
    let mut json = serde_json::to_value(&h.projection).expect("projection serializes");
    strip_book_baselines(&mut json);
    let legacy: Projection = serde_json::from_value(json).expect("legacy snapshot loads");
    let error = legacy
        .book_day_pnl(&h.account, BookId::Manual)
        .expect_err("a missing baseline must not read as zero loss");
    assert_rejects!(
        error,
        ProjectionError::MissingDayBaseline {
            book: BookId::Manual,
            ..
        }
    );
}
