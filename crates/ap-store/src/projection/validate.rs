//! The snapshot re-check (B-48, P0-12).
//!
//! [`Projection::apply`](super::Projection::apply) validates every event on the
//! way in, but a [`Projection`](super::Projection) also deserializes from a
//! snapshot, and that path never passes through the fold. [`check`] re-checks
//! what the fold guarantees, so a snapshot written by another build, or edited
//! on disk, cannot carry a risk policy or budget the evaluator would fail open
//! on, or a ledger record the fold would never have produced.

use ap_core::ledger::{BookId, Budget, BudgetSubject};
use ap_core::types::RiskPolicyError;
use ap_core::{AccountId, Currency, OrderId};
use jiff::tz::TimeZone;
use rust_decimal::Decimal;

use super::Projection;
use super::error::SpecError;
use super::state::{AccountState, EpochState, OrderState};

/// Why a deserialized [`Projection`] is not a valid snapshot.
///
/// Every variant names the offending account; the ledger and budget variants
/// also name the book or budget subject and the field that breaks its rule.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ValidateError {
    /// An instrument spec passed its constructor but not its own `validate`.
    #[error("invalid instrument spec: {0}")]
    Spec(#[from] SpecError),

    /// An account's risk policy breaks a rule its `validate` enforces.
    #[error("account {account}: {source}")]
    RiskPolicy {
        /// The account whose policy is invalid.
        account: AccountId,
        /// The Rust name of the offending policy field.
        field: &'static str,
        /// What the policy breaks.
        #[source]
        source: RiskPolicyError,
    },

    /// An account's budget for one subject is invalid.
    #[error("account {account}: the budget for {subject} has an invalid {field}: {reason}")]
    Budget {
        /// The account the budget belongs to.
        account: AccountId,
        /// The bot or agent the budget limits.
        subject: BudgetSubject,
        /// The budget field that breaks its rule.
        field: &'static str,
        /// The rule it breaks.
        reason: &'static str,
    },

    /// A time zone name does not resolve as an IANA name.
    #[error("account {account}: {field} {name:?} is not a known IANA time zone")]
    Timezone {
        /// The account that configures the zone.
        account: AccountId,
        /// Which time zone, for example `timezone`.
        field: &'static str,
        /// The rejected name.
        name: String,
    },

    /// A ledger record breaks an invariant the fold maintains.
    #[error("account {account}, book {book}: {what}")]
    Ledger {
        /// The account whose epoch is invalid.
        account: AccountId,
        /// The book the record belongs to.
        book: BookId,
        /// The broken invariant, and the record that breaks it.
        what: String,
    },
}

/// Re-checks `projection`; see the [module documentation](self).
///
/// # Errors
///
/// The first [`ValidateError`] the projection breaks.
pub(super) fn check(projection: &Projection) -> Result<(), ValidateError> {
    for spec in projection.specs.values() {
        spec.validate()?;
    }
    for (account_id, account) in &projection.accounts {
        check_account(*account_id, account)?;
    }
    Ok(())
}

/// Re-checks one account: its zones, risk policy, budgets and epoch state.
fn check_account(account_id: AccountId, account: &AccountState) -> Result<(), ValidateError> {
    check_timezone(account_id, "timezone", &account.timezone)?;
    if let Some(day) = &account.ledger.day {
        check_timezone(account_id, "ledger.day.timezone", &day.timezone)?;
    }
    if let Some(policy) = &account.risk_policy {
        policy
            .validate()
            .map_err(|source| ValidateError::RiskPolicy {
                account: account_id,
                field: source.field(),
                source,
            })?;
        check_timezone(
            account_id,
            "risk_policy.trading_day_time_zone",
            &policy.trading_day_time_zone,
        )?;
    }
    for (subject, budget) in &account.budgets {
        check_budget(account_id, *subject, *budget, account.currency)?;
    }
    check_ledger(account_id, &account.ledger)
}

/// Accepts a name `jiff` resolves as an IANA time zone; `""` means UTC, as in
/// `ap_risk::day_roll`.
fn check_timezone(
    account: AccountId,
    field: &'static str,
    name: &str,
) -> Result<(), ValidateError> {
    let id = if name.is_empty() { "UTC" } else { name };
    if TimeZone::get(id).is_ok() {
        Ok(())
    } else {
        Err(ValidateError::Timezone {
            account,
            field,
            name: name.to_owned(),
        })
    }
}

/// Requires both budget amounts to be non-negative and in `currency`, the
/// currency every amount of the account is in.
fn check_budget(
    account: AccountId,
    subject: BudgetSubject,
    budget: Budget,
    currency: Currency,
) -> Result<(), ValidateError> {
    for (field, amount) in [
        ("max_order_notional", budget.max_order_notional),
        ("max_loss_per_day", budget.max_loss_per_day),
    ] {
        let reason = if amount.amount() < Decimal::ZERO {
            Some("must not be negative")
        } else if amount.currency() != currency {
            Some("must be in the account currency")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(ValidateError::Budget {
                account,
                subject,
                field,
                reason,
            });
        }
    }
    Ok(())
}

/// Re-checks the epoch's positions and orders.
fn check_ledger(account: AccountId, ledger: &EpochState) -> Result<(), ValidateError> {
    for (book_id, book) in &ledger.books {
        for (symbol, position) in &book.positions {
            if position.qty.is_zero() {
                return Err(ValidateError::Ledger {
                    account,
                    book: *book_id,
                    what: format!(
                        "position {symbol} has zero quantity; the fold removes a flat position"
                    ),
                });
            }
        }
    }
    for (order_id, order) in &ledger.orders {
        if !ledger.books.contains_key(&order.book) {
            return Err(ValidateError::Ledger {
                account,
                book: order.book,
                what: format!("order {order_id} names a book that is not in this epoch"),
            });
        }
        check_order_quantities(account, *order_id, order)?;
        check_order_progress(account, *order_id, order)?;
    }
    Ok(())
}

/// Requires `0 <= filled_qty <= qty`, so the remaining quantity stays within
/// `0..=qty`.
fn check_order_quantities(
    account: AccountId,
    order_id: OrderId,
    order: &OrderState,
) -> Result<(), ValidateError> {
    let qty = order.qty.amount();
    let filled = order.filled_qty.amount();
    let problem = if qty <= Decimal::ZERO {
        Some(format!(
            "order {order_id} has a non-positive quantity {qty}"
        ))
    } else if filled < Decimal::ZERO {
        Some(format!(
            "order {order_id} has a negative filled quantity {filled}"
        ))
    } else {
        // A subtraction that does not fit a `Decimal` is a violation, not a
        // pass: this function either proves the quantity is sane or names why
        // it is not.
        match qty.checked_sub(filled) {
            Some(remaining) if remaining >= Decimal::ZERO && remaining <= qty => None,
            Some(remaining) => Some(format!(
                "order {order_id} has a remaining quantity {remaining} outside 0..={qty}"
            )),
            None => Some(format!(
                "order {order_id} has a remaining quantity that overflows a decimal"
            )),
        }
    };
    problem.map_or(Ok(()), |what| {
        Err(ValidateError::Ledger {
            account,
            book: order.book,
            what,
        })
    })
}

/// Requires a positive trailing price and a queue that is not negative, as
/// `ORDER_PROGRESSED` does.
fn check_order_progress(
    account: AccountId,
    order_id: OrderId,
    order: &OrderState,
) -> Result<(), ValidateError> {
    let Some(progress) = order.progress else {
        return Ok(());
    };
    let what = if progress
        .trailing_extreme
        .is_some_and(|extreme| !extreme.is_positive())
    {
        format!("order {order_id} has a trailing price that is not positive")
    } else if progress.queue_ahead.is_some_and(|qty| qty.is_negative()) {
        format!("order {order_id} has a negative quantity ahead of it")
    } else {
        return Ok(());
    };
    Err(ValidateError::Ledger {
        account,
        book: order.book,
        what,
    })
}
