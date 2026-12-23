//! Startup reconciliation between the in-memory venue and the ledger (T-03).
//!
//! Rehydration puts every still-live ledger order back at the venue. This step
//! then proves the two agree before the service is handed to callers: every
//! order the venue holds must match the ledger's record of it, and every order
//! the ledger calls live must be at the venue. Any disagreement is a typed
//! [`OmsError::Unreconciled`] refusal — the service does not open on drift.
//!
//! An order that was executing when the last process ended is at the venue again,
//! but on its way: the venue shows it once it is accepted.

use ap_core::Price;
use ap_core::enums::{OrderType, TimeInForce};
use ap_core::types::Order;
use ap_store::projection::OrderState;

use super::OmsService;
use super::commit::book_of;
use super::error::{Drift, OmsError};
use crate::venue::{ExecutionVenue, OpenOrder};

impl OmsService {
    /// Checks the venue's live orders against the ledger and refuses to open on
    /// any drift.
    ///
    /// # Errors
    ///
    /// [`OmsError::Unreconciled`] listing every mismatch, or
    /// [`OmsError::AccountNotOpen`].
    pub(super) fn reconcile(&self) -> Result<(), OmsError> {
        let account = self.account_state()?;
        let open = self.venue.open_orders();
        let mut drift = Vec::new();

        for venue_order in &open {
            let Some(order) = self.orders.get(&venue_order.order_id) else {
                drift.push(Drift {
                    order_id: venue_order.order_id,
                    detail: "the venue holds an order the ledger has no submission for".to_owned(),
                });
                continue;
            };
            let Some(state) = account.ledger.orders.get(&venue_order.order_id) else {
                drift.push(Drift {
                    order_id: venue_order.order_id,
                    detail: "the venue holds an order the ledger does not record".to_owned(),
                });
                continue;
            };
            let issues = compare(venue_order, order, state);
            if !issues.is_empty() {
                drift.push(Drift {
                    order_id: venue_order.order_id,
                    detail: issues.join("; "),
                });
            }
        }

        for (order_id, state) in &account.ledger.orders {
            if state.phase.accepts_fills()
                && !state.cancel_requested
                && !self.venue.holds(*order_id)
            {
                drift.push(Drift {
                    order_id: *order_id,
                    detail: "the ledger calls the order live but the venue does not hold it"
                        .to_owned(),
                });
            }
        }

        if drift.is_empty() {
            Ok(())
        } else {
            Err(OmsError::Unreconciled { drift })
        }
    }
}

/// Every way one venue order disagrees with its ledger record.
fn compare(venue_order: &OpenOrder, order: &Order, state: &OrderState) -> Vec<String> {
    let mut issues = identity_issues(venue_order, order, state);
    terms_issues(venue_order, order, state, &mut issues);
    issues
}

/// The static identity and lifecycle of an order.
fn identity_issues(venue_order: &OpenOrder, order: &Order, state: &OrderState) -> Vec<String> {
    let mut issues = Vec::new();
    if venue_order.book != book_of(order.bot_id) {
        issues.push(format!(
            "book is {} but the ledger says {}",
            venue_order.book,
            book_of(order.bot_id)
        ));
    }
    if !state.phase.is_open() {
        issues.push(format!("the ledger phase is {:?}, not live", state.phase));
    }
    if venue_order.symbol != order.symbol {
        issues.push(format!(
            "symbol is {} but the ledger says {}",
            venue_order.symbol, order.symbol
        ));
    }
    if venue_order.side != order.side {
        issues.push(format!(
            "side is {:?} but the ledger says {:?}",
            venue_order.side, order.side
        ));
    }
    let (expected_type, _) = working_terms(venue_order, order);
    if venue_order.order_type != expected_type {
        issues.push(format!(
            "order type is {:?} but the ledger says {expected_type:?}",
            venue_order.order_type
        ));
    }
    if venue_order.client_order_id != order.client_order_id {
        issues.push(format!(
            "client order id is {:?} but the ledger says {:?}",
            venue_order.client_order_id, order.client_order_id
        ));
    }
    issues
}

/// The type and the stop price the venue must show for `order`: those it was
/// submitted with, or those of a limit order once its stop has triggered.
fn working_terms(venue_order: &OpenOrder, order: &Order) -> (OrderType, Option<Price>) {
    if venue_order.stop_triggered && order.order_type == OrderType::StopLimit {
        (OrderType::Limit, None)
    } else {
        (order.order_type, order.stop_price)
    }
}

/// The execution terms and remaining quantity of an order.
fn terms_issues(
    venue_order: &OpenOrder,
    order: &Order,
    state: &OrderState,
    issues: &mut Vec<String>,
) {
    let expected_tif = order.time_in_force.unwrap_or(TimeInForce::Gtc);
    if venue_order.time_in_force != expected_tif {
        issues.push(format!(
            "time in force is {:?} but the ledger says {expected_tif:?}",
            venue_order.time_in_force
        ));
    }
    let expected_expires = if expected_tif == TimeInForce::Gtd {
        order.gtd_expires_at
    } else {
        None
    };
    if venue_order.expires_at != expected_expires {
        issues.push(format!(
            "expiry is {:?} but the ledger says {expected_expires:?}",
            venue_order.expires_at
        ));
    }
    let expected_limit = match order.order_type {
        OrderType::Limit | OrderType::StopLimit => Some(order.requested_price),
        _ => None,
    };
    if venue_order.limit_price != expected_limit {
        issues.push(format!(
            "limit price is {:?} but the ledger says {expected_limit:?}",
            venue_order.limit_price
        ));
    }
    if venue_order.trailing_distance_bps != order.trailing_distance_bps {
        issues.push(format!(
            "trailing distance is {:?} but the ledger says {:?}",
            venue_order.trailing_distance_bps, order.trailing_distance_bps
        ));
    }
    let (_, expected_stop) = working_terms(venue_order, order);
    if order.trailing_distance_bps.is_none()
        && matches!(order.order_type, OrderType::StopLoss | OrderType::StopLimit)
        && venue_order.stop_price != expected_stop
    {
        issues.push(format!(
            "stop price is {:?} but the ledger says {expected_stop:?}",
            venue_order.stop_price
        ));
    }
    // Ledger state counts fills from the whole life of the order, including
    // before a restart; the venue's `remaining` is what is still working.
    match order.qty.checked_sub(state.filled_qty) {
        Ok(expected_remaining) if venue_order.remaining != expected_remaining => {
            issues.push(format!(
                "remaining quantity is {} but the ledger says {expected_remaining}",
                venue_order.remaining
            ));
        }
        Err(_) => issues.push("the filled quantity exceeds the order quantity".to_owned()),
        _ => {}
    }
}
