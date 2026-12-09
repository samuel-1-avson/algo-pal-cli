//! Behaviour tests for per-bot and per-agent budgets (P5-T06).
//!
//! Each of the four `BUDGET_*` rules is pinned at its boundary and one unit
//! past it; the risk-reducing exemption, the stale-snapshot failure and the
//! currency guard are exercised directly. The last two tests drive the rules
//! through [`ap_risk::evaluate_corrected_with_budget`] and pin where the rows
//! land in the corrected sequence and that they block the order.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_core::enums::OrderSide;
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{Budget, BudgetSubject};
use ap_core::money::{Currency, Money, Price, Qty};
use ap_core::types::{Instrument, MarketQuote, PortfolioState, RiskPolicy};
use ap_risk::{
    BlackoutStatus, BudgetContext, BudgetOutcome, BudgetUsage, EvalContext, PreTradeRequest,
    RequestedMode, RiskRule, evaluate_budget, evaluate_corrected, evaluate_corrected_with_budget,
};
use jiff::Timestamp;
use jiff::civil::Date;
use rust_decimal::Decimal;
use serde_json::json;

/// 2026-01-01T00:00:00Z, the exporter's frozen clock.
const FROZEN_NOW_MS: i64 = 1_767_225_600_000;

/// A valid ULID for the budget subject.
const BOT_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn usd(text: &str) -> Money {
    Money::new(dec(text), Currency::Usd).unwrap()
}

fn at(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).unwrap()
}

fn now() -> Timestamp {
    at(FROZEN_NOW_MS)
}

/// The first day of the frozen fixture year; the tests roll to the next.
fn day(day_of_month: i8) -> Date {
    Date::constant(2026, 1, day_of_month)
}

fn subject() -> BudgetSubject {
    BudgetSubject::Bot(BOT_ULID.parse().unwrap())
}

fn budget(
    max_notional: &str,
    max_orders: u32,
    max_loss: &str,
    expires_at: Option<Timestamp>,
) -> Budget {
    Budget {
        max_order_notional: usd(max_notional),
        max_orders_per_day: max_orders,
        max_loss_per_day: usd(max_loss),
        expires_at,
    }
}

fn usage(trading_day: Date, orders_today: u32, loss_today: &str) -> BudgetUsage {
    BudgetUsage {
        trading_day,
        orders_today,
        loss_today: usd(loss_today),
    }
}

fn outcome(outcomes: &[BudgetOutcome], rule: RiskRule) -> &BudgetOutcome {
    outcomes
        .iter()
        .find(|outcome| outcome.rule == rule)
        .unwrap_or_else(|| panic!("{rule} missing from {outcomes:#?}"))
}

fn contains(outcomes: &[BudgetOutcome], rule: RiskRule) -> bool {
    outcomes.iter().any(|outcome| outcome.rule == rule)
}

#[test]
fn single_order_budget_passes_at_the_limit_and_blocks_one_cent_over() {
    let limits = budget("10000", 10, "500", None);
    let counters = usage(day(2), 0, "0");

    let at_limit = evaluate_budget(
        &subject(),
        &limits,
        &counters,
        day(2),
        now(),
        usd("10000"),
        false,
    );
    let item = outcome(&at_limit, RiskRule::BudgetNotional);
    assert!(item.passed, "{item:#?}");
    assert!(item.detail.contains("within"), "{}", item.detail);

    let over = evaluate_budget(
        &subject(),
        &limits,
        &counters,
        day(2),
        now(),
        usd("10000.01"),
        false,
    );
    let item = outcome(&over, RiskRule::BudgetNotional);
    assert!(!item.passed, "{item:#?}");
    assert!(item.detail.contains("exceeds"), "{}", item.detail);
}

#[test]
fn order_count_budget_passes_on_the_last_permitted_order_and_blocks_the_next() {
    let limits = budget("10000", 3, "500", None);

    // Two orders already used: this one is the third and last permitted.
    let last_permitted = usage(day(2), 2, "0");
    let outcomes = evaluate_budget(
        &subject(),
        &limits,
        &last_permitted,
        day(2),
        now(),
        usd("100"),
        false,
    );
    let item = outcome(&outcomes, RiskRule::BudgetOrdersPerDay);
    assert!(item.passed, "{item:#?}");
    assert!(item.detail.contains("order 3 of 3"), "{}", item.detail);

    // Three already used: the allowance is exhausted.
    let exhausted = usage(day(2), 3, "0");
    let outcomes = evaluate_budget(
        &subject(),
        &limits,
        &exhausted,
        day(2),
        now(),
        usd("100"),
        false,
    );
    let item = outcome(&outcomes, RiskRule::BudgetOrdersPerDay);
    assert!(!item.passed, "{item:#?}");
    assert!(item.detail.contains("exhausted"), "{}", item.detail);
}

#[test]
fn loss_budget_blocks_at_the_limit_not_past_it() {
    let limits = budget("10000", 10, "500", None);

    let below = usage(day(2), 0, "499.99");
    let outcomes = evaluate_budget(
        &subject(),
        &limits,
        &below,
        day(2),
        now(),
        usd("100"),
        false,
    );
    assert!(outcome(&outcomes, RiskRule::BudgetLossPerDay).passed);

    // A loss exactly at the limit has exhausted the budget: strict blocks.
    let at_limit = usage(day(2), 0, "500");
    let outcomes = evaluate_budget(
        &subject(),
        &limits,
        &at_limit,
        day(2),
        now(),
        usd("100"),
        false,
    );
    let item = outcome(&outcomes, RiskRule::BudgetLossPerDay);
    assert!(!item.passed, "{item:#?}");
    assert!(item.detail.contains("has reached"), "{}", item.detail);

    // A zero loss budget admits no loss at all, not even zero.
    let no_loss = budget("10000", 10, "0", None);
    let zero = usage(day(2), 0, "0");
    let outcomes = evaluate_budget(
        &subject(),
        &no_loss,
        &zero,
        day(2),
        now(),
        usd("100"),
        false,
    );
    assert!(!outcome(&outcomes, RiskRule::BudgetLossPerDay).passed);
}

#[test]
fn expiry_blocks_at_the_exact_instant_and_is_absent_without_one() {
    let expires = at(FROZEN_NOW_MS + 60_000);
    let limited = budget("10000", 10, "500", Some(expires));
    let counters = usage(day(2), 0, "0");

    let just_before = evaluate_budget(
        &subject(),
        &limited,
        &counters,
        day(2),
        at(FROZEN_NOW_MS + 59_999),
        usd("100"),
        false,
    );
    let item = outcome(&just_before, RiskRule::BudgetExpired);
    assert!(item.passed, "{item:#?}");
    assert!(item.detail.contains("valid until"), "{}", item.detail);

    // Expiry is exclusive of the instant itself: at `expires_at` it is gone.
    let at_expiry = evaluate_budget(
        &subject(),
        &limited,
        &counters,
        day(2),
        expires,
        usd("100"),
        false,
    );
    let item = outcome(&at_expiry, RiskRule::BudgetExpired);
    assert!(!item.passed, "{item:#?}");
    assert!(item.detail.contains("expired at"), "{}", item.detail);

    let open_ended = budget("10000", 10, "500", None);
    let outcomes = evaluate_budget(
        &subject(),
        &open_ended,
        &counters,
        day(2),
        expires,
        usd("100"),
        false,
    );
    assert!(
        !contains(&outcomes, RiskRule::BudgetExpired),
        "no expiry means no BUDGET_EXPIRED row"
    );
}

#[test]
fn a_risk_reducing_order_is_exempt_from_notional_and_order_count() {
    // Deliberately impossible limits: a close must still be admitted.
    let limits = budget("1", 0, "500", None);
    let counters = usage(day(2), 9, "0");
    let outcomes = evaluate_budget(
        &subject(),
        &limits,
        &counters,
        day(2),
        now(),
        usd("99999"),
        true,
    );

    assert!(
        !contains(&outcomes, RiskRule::BudgetNotional),
        "a close is exempt from the single-order budget: {outcomes:#?}"
    );
    assert!(
        !contains(&outcomes, RiskRule::BudgetOrdersPerDay),
        "a close is exempt from the order allowance: {outcomes:#?}"
    );
    assert!(outcome(&outcomes, RiskRule::BudgetLossPerDay).passed);
}

#[test]
fn a_risk_reducing_order_still_obeys_loss_and_expiry() {
    let limits = budget("10000", 10, "500", Some(at(FROZEN_NOW_MS + 1)));
    let exhausted = usage(day(2), 0, "500");
    let outcomes = evaluate_budget(
        &subject(),
        &limits,
        &exhausted,
        day(2),
        now(),
        usd("100"),
        true,
    );
    let item = outcome(&outcomes, RiskRule::BudgetLossPerDay);
    assert!(
        !item.passed,
        "a loss-exhausted bot must not trade: {item:#?}"
    );

    let expiring = budget("10000", 10, "500", Some(now()));
    let fresh = usage(day(2), 0, "0");
    let outcomes = evaluate_budget(
        &subject(),
        &expiring,
        &fresh,
        day(2),
        now(),
        usd("100"),
        true,
    );
    let item = outcome(&outcomes, RiskRule::BudgetExpired);
    assert!(!item.passed, "an expired bot must not trade: {item:#?}");
}

#[test]
fn a_stale_usage_day_fails_closed() {
    let limits = budget("10000", 10, "500", None);
    let yesterday = usage(day(1), 0, "0");
    let outcomes = evaluate_budget(
        &subject(),
        &limits,
        &yesterday,
        day(2),
        now(),
        usd("100"),
        false,
    );

    let orders = outcome(&outcomes, RiskRule::BudgetOrdersPerDay);
    assert!(!orders.passed, "stale counters must block: {orders:#?}");
    assert!(orders.detail.contains("stale"), "{}", orders.detail);
    assert!(
        orders.detail.contains("2026-01-01") && orders.detail.contains("2026-01-02"),
        "the detail must name both days: {}",
        orders.detail
    );

    let loss = outcome(&outcomes, RiskRule::BudgetLossPerDay);
    assert!(!loss.passed, "stale counters must block: {loss:#?}");
    assert!(loss.detail.contains("stale"), "{}", loss.detail);

    // The notional rule is not a counter, so it still evaluates normally.
    assert!(outcome(&outcomes, RiskRule::BudgetNotional).passed);

    // A risk-reducing order cannot sidestep the stale failure either: the
    // engine's roll is a precondition for every order that day.
    let reducing = evaluate_budget(
        &subject(),
        &limits,
        &yesterday,
        day(2),
        now(),
        usd("100"),
        true,
    );
    assert!(!outcome(&reducing, RiskRule::BudgetOrdersPerDay).passed);
    assert!(!outcome(&reducing, RiskRule::BudgetLossPerDay).passed);
}

#[test]
fn a_currency_mismatch_blocks_the_money_rules() {
    let limits = budget("10000", 10, "500", None);
    let counters = usage(day(2), 0, "0");
    let euros = Money::new(dec("100"), Currency::Eur).unwrap();

    let outcomes = evaluate_budget(&subject(), &limits, &counters, day(2), now(), euros, false);
    let item = outcome(&outcomes, RiskRule::BudgetNotional);
    assert!(!item.passed, "{item:#?}");
    assert!(
        item.detail.contains("EUR") && item.detail.contains("USD"),
        "{}",
        item.detail
    );

    let eur_usage = BudgetUsage {
        loss_today: euros,
        ..counters
    };
    let outcomes = evaluate_budget(
        &subject(),
        &limits,
        &eur_usage,
        day(2),
        now(),
        usd("100"),
        false,
    );
    assert!(!outcome(&outcomes, RiskRule::BudgetLossPerDay).passed);
}

#[test]
fn an_agent_budget_names_the_agent_in_every_detail() {
    let agent = BudgetSubject::Agent(BOT_ULID.parse().unwrap());
    let limits = budget("10000", 5, "500", Some(at(FROZEN_NOW_MS + 60_000)));
    let counters = usage(day(2), 0, "0");
    let outcomes = evaluate_budget(&agent, &limits, &counters, day(2), now(), usd("100"), false);
    assert_eq!(outcomes.len(), 4);
    for outcome in &outcomes {
        assert!(
            outcome.detail.starts_with("AGENT:"),
            "agent budget detail does not name the agent: {}",
            outcome.detail
        );
    }
}

/// One order plus everything it is evaluated against; a 0.1 BTC paper buy at
/// 60 000 against a flat $100k account.
struct Scenario {
    instrument: Instrument,
    quote: MarketQuote,
    portfolio: PortfolioState,
    policy: RiskPolicy,
}

impl Scenario {
    fn btc_buy() -> Self {
        Self {
            instrument: InstrumentRegistry::load()
                .unwrap()
                .get("BTC/USD")
                .unwrap()
                .clone(),
            quote: serde_json::from_value(json!({
                "ask": 60_001, "assetClass": "CRYPTO", "bid": 59_999, "change24h": 0,
                "changePct24h": 0.0, "dataQualityScore": 99, "exchange": "Hyperliquid",
                "fundingRate": 0.0001, "high24h": 60_000, "instrumentType": "PERPETUAL",
                "latencyMs": 10, "low24h": 60_000, "name": "BTC/USD", "openInterest": 500_000,
                "prevClose": 60_000, "price": 60_000, "provider": "HYPERLIQUID",
                "receivedAt": FROZEN_NOW_MS, "sessionState": "OPEN_24_7", "status": "LIVE",
                "symbol": "BTC/USD", "timestamp": FROZEN_NOW_MS, "tradableInPaper": true,
                "volume24h": 1_000_000_000_u64
            }))
            .unwrap(),
            portfolio: serde_json::from_value(json!({
                "attribution": [], "cashBalanceUsd": 100_000, "dailyPnlPct": 0,
                "dailyStartEquityUsd": 100_000, "drawdownPct": 0, "equityHistory": [],
                "equityUsd": 100_000, "filledOrdersCount": 0, "leverage": 0,
                "lockedMarginUsd": 0, "mode": "PAPER", "netDepositsUsd": 100_000,
                "openOrdersCount": 0, "peakEquityUsd": 100_000, "positions": [],
                "realizedPnlUsd": 0, "startingCapitalUsd": 100_000, "totalFeesUsd": 0,
                "unrealizedPnlUsd": 0, "updatedAt": FROZEN_NOW_MS
            }))
            .unwrap(),
            policy: RiskPolicy::default(),
        }
    }

    fn request(&self) -> PreTradeRequest<'_> {
        PreTradeRequest {
            instrument: &self.instrument,
            quote: &self.quote,
            portfolio: &self.portfolio,
            // The fixtures hold no positions, so the book is flat (P0-2).
            book_position_qty: Qty::ZERO,
            policy: &self.policy,
            side: OrderSide::Buy,
            qty: Qty::try_from("0.1").unwrap(),
            order_price: Price::try_from("60000").unwrap(),
            spread_bps: Some(1.5),
            reduce_only: false,
            requested_mode: RequestedMode::Paper,
        }
    }

    fn context(&self) -> EvalContext {
        EvalContext::new(now(), BlackoutStatus::for_policy(&self.policy, now(), &[]))
    }
}

#[test]
fn a_budget_context_appends_rows_after_the_kill_switch_and_before_the_blackout() {
    let scenario = Scenario {
        policy: RiskPolicy {
            blackout_window_enabled: true,
            ..RiskPolicy::default()
        },
        ..Scenario::btc_buy()
    };
    let limits = budget("10000", 5, "500", Some(at(FROZEN_NOW_MS + 86_400_000)));
    let counters = usage(day(1), 0, "0");
    let subject = subject();
    let budget_context = BudgetContext {
        subject: &subject,
        budget: &limits,
        usage: &counters,
        today: day(1),
    };

    let request = scenario.request();
    let evaluation = evaluate_corrected_with_budget(&request, &scenario.context(), &budget_context);
    assert!(evaluation.approved, "{evaluation:#?}");

    let rules: Vec<&str> = evaluation
        .checks
        .iter()
        .map(|item| item.rule.as_str())
        .collect();
    let kill = rules
        .iter()
        .position(|rule| *rule == "GLOBAL_KILL_SWITCH")
        .unwrap();
    let blackout = rules
        .iter()
        .position(|rule| *rule == "ECONOMIC_BLACKOUT_WINDOW")
        .unwrap();
    assert_eq!(
        rules[kill + 1..kill + 5],
        [
            "BUDGET_NOTIONAL",
            "BUDGET_ORDERS_PER_DAY",
            "BUDGET_LOSS_PER_DAY",
            "BUDGET_EXPIRED",
        ],
        "{rules:?}"
    );
    assert!(
        kill + 4 < blackout,
        "budget rows must precede the blackout rule: {rules:?}"
    );
    assert_eq!(
        rules
            .iter()
            .filter(|rule| **rule == "GLOBAL_KILL_SWITCH")
            .count(),
        1
    );

    // Without a budget context the sequence is unchanged: no BUDGET_* rows.
    let plain = evaluate_corrected(&request, &scenario.context());
    assert!(
        plain
            .checks
            .iter()
            .all(|item| !item.rule.starts_with("BUDGET_")),
        "{:#?}",
        plain.checks
    );
}

#[test]
fn a_blocking_budget_row_rejects_the_order() {
    let scenario = Scenario::btc_buy();
    // The order is $6 000; the single-order budget is $1 000.
    let limits = budget("1000", 5, "500", None);
    let counters = usage(day(1), 0, "0");
    let subject = subject();
    let budget_context = BudgetContext {
        subject: &subject,
        budget: &limits,
        usage: &counters,
        today: day(1),
    };

    let request = scenario.request();
    let evaluation = evaluate_corrected_with_budget(&request, &scenario.context(), &budget_context);
    assert!(!evaluation.approved, "{evaluation:#?}");
    let reason = evaluation
        .blocked_reasons
        .iter()
        .find(|reason| reason.starts_with("BUDGET_NOTIONAL:"))
        .unwrap_or_else(|| {
            panic!(
                "no BUDGET_NOTIONAL block in {:?}",
                evaluation.blocked_reasons
            )
        });
    assert!(reason.contains("exceeds"), "{reason}");
    let item = evaluation
        .checks
        .iter()
        .find(|item| item.rule == "BUDGET_NOTIONAL")
        .unwrap();
    assert!(!item.passed);
}
