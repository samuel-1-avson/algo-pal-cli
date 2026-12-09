//! Per-bot and per-agent budgets (P5-T06).
//!
//! A [`Budget`] limits one [`BudgetSubject`] — a trading bot or an AI agent.
//! The engine owns the counters: it derives a [`BudgetUsage`] snapshot from the
//! ledger, rolls it when a [`crate::day_roll::DayRoll`] says the trading day
//! advanced, persists the roll as `LedgerEvent::DayRolled`, and passes the
//! snapshot here. This module is pure (D-031): it never reads a clock, never
//! resets a counter and never touches the portfolio.
//!
//! [`evaluate_budget`] returns one [`BudgetOutcome`] per rule that applies:
//!
//! | Rule | Pass condition | Applies to a risk-reducing order |
//! | --- | --- | --- |
//! | `BUDGET_NOTIONAL` | `order_notional <= max_order_notional` | no (exempt) |
//! | `BUDGET_ORDERS_PER_DAY` | `orders_today < max_orders_per_day` | no (exempt) |
//! | `BUDGET_LOSS_PER_DAY` | `loss_today < max_loss_per_day` | yes |
//! | `BUDGET_EXPIRED` | `now < expires_at`, when an expiry exists | yes |
//!
//! # Boundaries and strictness
//!
//! - `BUDGET_NOTIONAL` compares exact [`Money`] amounts. Equality passes.
//! - `BUDGET_ORDERS_PER_DAY` counts the order being evaluated: the order that
//!   takes the day's usage to the limit passes, and the next one blocks. The
//!   comparison is strict (`usage.orders_today < max_orders_per_day`) because
//!   `orders_today` counts orders already submitted, so a usage equal to the
//!   limit is already exhausted.
//! - `BUDGET_LOSS_PER_DAY` is strict too: a loss exactly equal to the limit
//!   blocks. A budget that has reached its maximum is exhausted, not still
//!   available, and erring strict fails closed.
//! - `BUDGET_EXPIRED` is **exclusive of the instant itself**: a budget whose
//!   `expires_at` equals `now` is already expired, so `now < expires_at` is the
//!   pass test. This matches an order TTL, which cannot be confirmed at its
//!   expiry instant either. The rule is absent when `expires_at` is `None`.
//!
//! # Risk-reducing exemption
//!
//! A risk-reducing order is exempt from `BUDGET_NOTIONAL` and
//! `BUDGET_ORDERS_PER_DAY`: those rows are absent, not passing, exactly as the
//! exposure rules are absent in [`crate::evaluate_corrected`]. Blocking a close
//! because the bot has used its order allowance would trap the position. The
//! verdict comes from `OrderFacts` and is book-scoped (P0-2): the caller passes
//! the submitting book's own reducing verdict, so a book with no position of
//! its own never spends another book's exemption. It is
//! **not** exempt from `BUDGET_LOSS_PER_DAY` or `BUDGET_EXPIRED`: a bot whose
//! daily loss is exhausted, or whose budget has expired, must not trade at all,
//! including adding to or rearranging a losing book. Closing the whole book is
//! the engine's `FLATTEN` action, not an order this evaluator admits.
//!
//! # Stale snapshots
//!
//! `usage.trading_day != today` means the engine failed to roll the counters.
//! This module never resets them (that is [`crate::day_roll`]'s job); instead
//! `BUDGET_ORDERS_PER_DAY` and `BUDGET_LOSS_PER_DAY` report **blocked** with a
//! detail saying the snapshot predates today, so a stale snapshot fails closed
//! rather than silently granting a fresh day of budget. The stale block applies
//! even to a risk-reducing order: it is a data-integrity failure, not a limit
//! exemption, and the loss rule blocks the order anyway.
//!
//! # Currency
//!
//! `Money` comparisons are only meaningful inside one currency. A mismatch
//! between the order, the usage and the budget blocks the money rule with a
//! detail naming both currencies, rather than comparing bare amounts; the
//! engine's books are USD throughout, so this is a fail-closed guard against a
//! caller bug.

use ap_core::ledger::{Budget, BudgetSubject};
use ap_core::money::Money;
use jiff::Timestamp;
use jiff::civil::Date;

use crate::compat_fmt::decimal_to_fixed;
use crate::rules::RiskRule;

/// The counters a budget reads, as a snapshot the engine derives from the
/// ledger.
///
/// `trading_day` is the day the counters belong to. `orders_today` counts
/// orders already submitted today, so the order under evaluation is
/// `orders_today + 1`. `loss_today` is the day's realized loss as a positive
/// amount; a profitable day is zero or negative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetUsage {
    /// Trading day the counters cover.
    pub trading_day: Date,
    /// Orders already submitted on `trading_day`.
    pub orders_today: u32,
    /// Realized loss so far on `trading_day`, as a positive amount.
    pub loss_today: Money,
}

/// Everything one budget evaluation needs, borrowed for the call.
///
/// A request is usually checked against two budgets — its bot's and its
/// agent's — by evaluating each context separately. `today` is the trading day
/// the caller derived from [`crate::day_roll::trading_day`] for `now`; it is
/// explicit so this module stays clock-free and so a stale `usage` can be
/// detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetContext<'a> {
    /// Whose budget this is; named in every detail.
    pub subject: &'a BudgetSubject,
    /// The limits in force.
    pub budget: &'a Budget,
    /// Ledger-derived counters to compare against.
    pub usage: &'a BudgetUsage,
    /// Current trading day in the account's time zone.
    pub today: Date,
}

/// The pass flag and detail text of one budget rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetOutcome {
    /// Stable rule identifier, one of the four `BUDGET_*` variants.
    pub rule: RiskRule,
    /// Whether the budget permits the order.
    pub passed: bool,
    /// Human-readable explanation naming the subject and the numbers.
    pub detail: String,
}

impl BudgetOutcome {
    /// Builds one row.
    fn new(rule: RiskRule, passed: bool, detail: impl Into<String>) -> Self {
        Self {
            rule,
            passed,
            detail: detail.into(),
        }
    }
}

/// Evaluates one subject's budget against one order.
///
/// `order_notional` must be the order's absolute notional; `is_risk_reducing`
/// is the [`crate::OrderFacts::new`] verdict for the same order. `now` is used
/// only for the expiry comparison; `today` only for the stale check.
///
/// The outcomes are returned in rule order: `BUDGET_NOTIONAL` and
/// `BUDGET_ORDERS_PER_DAY` (subject to the exemption below),
/// `BUDGET_LOSS_PER_DAY`, then `BUDGET_EXPIRED` when an expiry exists.
#[must_use]
pub fn evaluate_budget(
    subject: &BudgetSubject,
    budget: &Budget,
    usage: &BudgetUsage,
    today: Date,
    now: Timestamp,
    order_notional: Money,
    is_risk_reducing: bool,
) -> Vec<BudgetOutcome> {
    let stale = usage.trading_day != today;
    let mut outcomes = Vec::with_capacity(4);

    if !is_risk_reducing {
        outcomes.push(notional_outcome(subject, budget, order_notional));
    }
    // A reducing order is exempt from the order allowance, but a stale
    // snapshot is an integrity failure: report the counter rule blocked so the
    // stale state can never be read as a fresh day of budget.
    if !is_risk_reducing || stale {
        outcomes.push(order_count_outcome(subject, budget, usage, today, stale));
    }
    outcomes.push(loss_outcome(subject, budget, usage, today, stale));
    if let Some(expires_at) = budget.expires_at {
        outcomes.push(expiry_outcome(subject, expires_at, now));
    }
    outcomes
}

/// `BUDGET_NOTIONAL`: the single-order notional limit.
fn notional_outcome(
    subject: &BudgetSubject,
    budget: &Budget,
    order_notional: Money,
) -> BudgetOutcome {
    let limit = budget.max_order_notional;
    if order_notional.currency() != limit.currency() {
        return BudgetOutcome::new(
            RiskRule::BudgetNotional,
            false,
            format!(
                "{subject} order notional is in {} but the single-order budget is in {}; \
                 the two cannot be compared.",
                order_notional.currency(),
                limit.currency()
            ),
        );
    }
    let actual = order_notional.amount();
    let max = limit.amount();
    let passed = actual <= max;
    let detail = if passed {
        format!(
            "{subject} order notional ${} is within the ${} single-order budget",
            decimal_to_fixed(actual, 2),
            decimal_to_fixed(max, 2)
        )
    } else {
        format!(
            "{subject} order notional ${} exceeds the ${} single-order budget",
            decimal_to_fixed(actual, 2),
            decimal_to_fixed(max, 2)
        )
    };
    BudgetOutcome::new(RiskRule::BudgetNotional, passed, detail)
}

/// `BUDGET_ORDERS_PER_DAY`: the daily order-count limit, counting this order.
fn order_count_outcome(
    subject: &BudgetSubject,
    budget: &Budget,
    usage: &BudgetUsage,
    today: Date,
    stale: bool,
) -> BudgetOutcome {
    if stale {
        return BudgetOutcome::new(
            RiskRule::BudgetOrdersPerDay,
            false,
            format!(
                "{subject} order counter is stale: the usage snapshot covers {}, which predates \
                 today {today}; the engine must roll the trading day before evaluating an order.",
                usage.trading_day
            ),
        );
    }
    let used = usage.orders_today;
    let max = budget.max_orders_per_day;
    let passed = used < max;
    let detail = if passed {
        format!(
            "{subject} order {} of {max} today is within the daily order budget",
            used.saturating_add(1)
        )
    } else {
        format!("{subject} daily order budget exhausted: {used} of {max} orders already used")
    };
    BudgetOutcome::new(RiskRule::BudgetOrdersPerDay, passed, detail)
}

/// `BUDGET_LOSS_PER_DAY`: the daily loss limit, strict at the boundary.
fn loss_outcome(
    subject: &BudgetSubject,
    budget: &Budget,
    usage: &BudgetUsage,
    today: Date,
    stale: bool,
) -> BudgetOutcome {
    if stale {
        return BudgetOutcome::new(
            RiskRule::BudgetLossPerDay,
            false,
            format!(
                "{subject} loss counter is stale: the usage snapshot covers {}, which predates \
                 today {today}; the engine must roll the trading day before evaluating an order.",
                usage.trading_day
            ),
        );
    }
    let loss = usage.loss_today;
    let limit = budget.max_loss_per_day;
    if loss.currency() != limit.currency() {
        return BudgetOutcome::new(
            RiskRule::BudgetLossPerDay,
            false,
            format!(
                "{subject} daily loss is in {} but the loss budget is in {}; the two cannot \
                 be compared.",
                loss.currency(),
                limit.currency()
            ),
        );
    }
    let actual = loss.amount();
    let max = limit.amount();
    // Strict: a loss equal to the limit has exhausted the budget.
    let passed = actual < max;
    let detail = if passed {
        format!(
            "{subject} loss today ${} is below the ${} daily loss budget",
            decimal_to_fixed(actual, 2),
            decimal_to_fixed(max, 2)
        )
    } else {
        format!(
            "{subject} loss today ${} has reached the ${} daily loss budget",
            decimal_to_fixed(actual, 2),
            decimal_to_fixed(max, 2)
        )
    };
    BudgetOutcome::new(RiskRule::BudgetLossPerDay, passed, detail)
}

/// `BUDGET_EXPIRED`: the expiry instant is exclusive.
fn expiry_outcome(subject: &BudgetSubject, expires_at: Timestamp, now: Timestamp) -> BudgetOutcome {
    let passed = now < expires_at;
    let detail = if passed {
        format!("{subject} budget is valid until {expires_at}")
    } else {
        format!("{subject} budget expired at {expires_at}")
    };
    BudgetOutcome::new(RiskRule::BudgetExpired, passed, detail)
}
