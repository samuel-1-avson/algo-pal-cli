//! The snapshot re-check: a `Projection` that deserializes from JSON must not
//! carry a risk policy, a budget or a ledger record the fold would have
//! rejected (B-48, P0-12).
//!
//! Each test starts from a projection the fold produced, serializes it, edits
//! one field, deserializes it again and asserts that `validate` names the
//! account (and book or subject) that is broken. A `NaN` or infinite leverage
//! cap cannot ride in on JSON, which has no such number, so that case is a
//! unit test in `projection/mod.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use ap_core::enums::OrderSide;
use ap_core::ledger::{BookId, Budget, BudgetSubject, LedgerEvent};
use ap_core::types::RiskPolicy;
use ap_store::projection::{Projection, ValidateError};
use serde_json::{Value, json};

use common::kit::{Harness, SPOT, dec, other_bot_book};
use common::{account, bot, usd};

/// A projection the fold produced: a policy, a budget, a mark, a filled trade
/// and one order that is still working.
fn healthy() -> Value {
    let mut harness = Harness::opened("200000");
    harness.ok(LedgerEvent::RiskPolicySet {
        policy: Box::new(RiskPolicy::default()),
    });
    harness.ok(LedgerEvent::BudgetSet {
        subject: BudgetSubject::Bot(bot()),
        budget: Some(Budget {
            max_order_notional: usd("5000"),
            max_orders_per_day: 20,
            max_loss_per_day: usd("250"),
            expires_at: None,
        }),
    });
    harness.mark(SPOT, "50000");
    harness.trade(BookId::Manual, SPOT, OrderSide::Buy, "2", "50000", "20");
    harness.place(BookId::Manual, SPOT, OrderSide::Sell, "1");
    serde_json::to_value(&harness.projection).expect("a projection serializes")
}

fn deserialize(value: Value) -> Projection {
    serde_json::from_value(value).expect("the edited projection deserializes")
}

/// The rejection `value` must produce.
fn rejection(value: Value) -> ValidateError {
    match deserialize(value).validate() {
        Ok(()) => panic!("the broken projection was accepted"),
        Err(error) => error,
    }
}

fn only_key(map: &Value) -> String {
    map.as_object()
        .and_then(|object| object.keys().next())
        .cloned()
        .expect("the fixture has exactly one entry")
}

fn account_state(value: &Value) -> &Value {
    &value["accounts"][only_key(&value["accounts"])]
}

fn account_state_mut(value: &mut Value) -> &mut Value {
    let key = only_key(&value["accounts"]);
    value["accounts"].get_mut(&key).expect("the account exists")
}

/// The id of the one order that is still working.
fn open_order(value: &Value) -> String {
    account_state(value)["ledger"]["orders"]
        .as_object()
        .expect("orders are an object")
        .iter()
        .find(|(_, order)| order["phase"].as_str() == Some("ACCEPTED"))
        .map(|(id, _)| id.clone())
        .expect("the fixture has one working order")
}

fn decimal_value(text: &str) -> Value {
    serde_json::to_value(dec(text)).expect("a decimal serializes")
}

#[test]
fn a_healthy_projection_validates() {
    deserialize(healthy())
        .validate()
        .expect("a projection the fold produced is valid");
}

#[test]
fn a_negative_max_daily_loss_pct_is_rejected() {
    let mut value = healthy();
    account_state_mut(&mut value)["riskPolicy"]["maxDailyLossPct"] = json!(-5.0);
    let error = rejection(value);
    let shown = error.to_string();
    match error {
        ValidateError::RiskPolicy {
            account: id, field, ..
        } => {
            assert_eq!(id, account());
            assert_eq!(field, "max_daily_loss_pct");
        }
        other => panic!("expected a risk-policy rejection, got {other}"),
    }
    assert!(shown.contains("max_daily_loss_pct"), "{shown}");
}

#[test]
fn an_unknown_timezone_is_rejected() {
    let mut value = healthy();
    account_state_mut(&mut value)["timezone"] = json!("Mars/Olympus");
    let error = rejection(value);
    match error {
        ValidateError::Timezone {
            account: id,
            field,
            name,
        } => {
            assert_eq!(id, account());
            assert_eq!(field, "timezone");
            assert_eq!(name, "Mars/Olympus");
        }
        other => panic!("expected a time-zone rejection, got {other}"),
    }
}

#[test]
fn a_negative_budget_limit_is_rejected() {
    let mut value = healthy();
    let subject = only_key(&account_state(&value)["budgets"]);
    account_state_mut(&mut value)["budgets"][&subject]["maxOrderNotional"]["amount"] =
        decimal_value("-1");
    let error = rejection(value);
    match error {
        ValidateError::Budget {
            account: id,
            subject: who,
            field,
            reason,
        } => {
            assert_eq!(id, account());
            assert_eq!(who, BudgetSubject::Bot(bot()));
            assert_eq!(field, "max_order_notional");
            assert_eq!(reason, "must not be negative");
        }
        other => panic!("expected a budget rejection, got {other}"),
    }
}

#[test]
fn a_budget_in_another_currency_is_rejected() {
    let mut value = healthy();
    let subject = only_key(&account_state(&value)["budgets"]);
    account_state_mut(&mut value)["budgets"][&subject]["maxLossPerDay"]["currency"] = json!("EUR");
    let error = rejection(value);
    match error {
        ValidateError::Budget {
            subject: who,
            field,
            reason,
            ..
        } => {
            assert_eq!(who, BudgetSubject::Bot(bot()));
            assert_eq!(field, "max_loss_per_day");
            assert_eq!(reason, "must be in the account currency");
        }
        other => panic!("expected a budget rejection, got {other}"),
    }
}

#[test]
fn an_order_filled_beyond_its_quantity_is_rejected() {
    let mut value = healthy();
    let order = open_order(&value);
    account_state_mut(&mut value)["ledger"]["orders"][&order]["filledQty"] = decimal_value("5");
    let error = rejection(value);
    let shown = error.to_string();
    match error {
        ValidateError::Ledger {
            account: id,
            book,
            what,
        } => {
            assert_eq!(id, account());
            assert_eq!(book, BookId::Manual);
            assert!(what.contains(&order), "{what}");
        }
        other => panic!("expected a ledger rejection, got {other}"),
    }
    assert!(shown.contains(&order), "{shown}");
}

#[test]
fn an_order_that_came_an_impossible_way_is_rejected() {
    for (progress, reason) in [
        (json!({"trailingExtreme": "0"}), "not positive"),
        (json!({"queueAhead": "-1"}), "ahead of it"),
    ] {
        let mut value = healthy();
        let order = open_order(&value);
        account_state_mut(&mut value)["ledger"]["orders"][&order]["progress"] = progress;
        let shown = rejection(value).to_string();
        assert!(shown.contains(&order) && shown.contains(reason), "{shown}");
    }
}

/// A snapshot from before the field existed has no `progress`, and none is written
/// for an order that has made none, so its bytes do not change either.
#[test]
fn an_order_without_progress_looks_as_it_always_did() {
    let value = healthy();
    let order = open_order(&value);
    let stored = &account_state(&value)["ledger"]["orders"][&order];
    assert!(stored.get("progress").is_none(), "{stored}");
    deserialize(value)
        .validate()
        .expect("an older snapshot stays valid");
}

#[test]
fn an_order_for_an_unknown_book_is_rejected() {
    let mut value = healthy();
    let order = open_order(&value);
    let stranger = other_bot_book();
    account_state_mut(&mut value)["ledger"]["orders"][&order]["book"] = json!(stranger.to_string());
    let error = rejection(value);
    match error {
        ValidateError::Ledger {
            account: id,
            book,
            what,
        } => {
            assert_eq!(id, account());
            assert_eq!(book, stranger);
            assert!(what.contains("not in this epoch"), "{what}");
        }
        other => panic!("expected a ledger rejection, got {other}"),
    }
}

#[test]
fn a_zero_quantity_position_is_rejected() {
    let mut value = healthy();
    let book = only_key(&account_state(&value)["ledger"]["books"]);
    let symbol = only_key(&account_state(&value)["ledger"]["books"][&book]["positions"]);
    account_state_mut(&mut value)["ledger"]["books"][&book]["positions"][&symbol]["qty"] =
        decimal_value("0");
    let error = rejection(value);
    match error {
        ValidateError::Ledger { book: id, what, .. } => {
            assert_eq!(id.to_string(), book);
            assert!(what.contains("zero quantity"), "{what}");
        }
        other => panic!("expected a ledger rejection, got {other}"),
    }
}

#[test]
fn an_invalid_instrument_spec_is_wrapped() {
    let mut value = healthy();
    value["specs"][SPOT]["multiplier"] = decimal_value("0");
    let error = rejection(value);
    assert!(
        matches!(error, ValidateError::Spec(_)),
        "expected a spec rejection, got {error}"
    );
}
