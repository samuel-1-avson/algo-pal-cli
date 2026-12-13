//! Re-registering still-live orders with the venue when a service reopens
//! (REM-T04a).
//!
//! The paper venue is in memory (D-041 (2)): a restarted daemon restores its
//! projection from the log, but the venue has never seen the orders that log
//! still calls live. Without this step such an order can never fill and can
//! never be cancelled — the projection says it is working while the venue
//! holds nothing.
//!
//! Rehydration reads the terms from the `ORDER_SUBMITTED` payload (the
//! projection carries no order terms), and the book and authoritative phase
//! from the restored projection. What happens next depends on how far the order
//! had come (AP-009):
//!
//! - an order the venue had accepted and that was resting is put back as resting;
//! - any other order was still on its way, and is submitted again.
//!
//! Both happen at the resume instant: the clock the caller opened with, and never
//! before the last entry in the log. An order keeps its original submission time
//! in the ledger, but nothing it does from here on is stamped before the process
//! that did it existed.
//!
//! It writes no ledger events: the log already records every one of these
//! orders, and a failed re-registration leaves the order exactly as the log
//! recorded it. The operator reads the outcome from [`Rehydrated`].
//!
//! # What cannot be recovered
//!
//! - `trailing` is always `None`: a trailing distance is not persisted in the
//!   ledger. A stop that recorded a trigger price is restored as a fixed stop
//!   at that price — it still fires, it just does not trail further, which is
//!   the safe direction. A trailing stop that recorded no trigger (its price
//!   was derived from the tape) cannot be rebuilt and is skipped with the
//!   venue's reason.
//! - `expires_at` is always `None`: a GTD expiry is not persisted either, and
//!   guessing one could leave an order alive past the operator's intent. A
//!   still-live GTD order is therefore skipped with a clear reason instead of
//!   being silently turned into GTC.

use std::collections::BTreeMap;

use ap_core::OrderId;
use ap_core::Qty;
use ap_core::enums::{OrderType, TimeInForce};
use ap_core::ledger::{BookId, LedgerEvent};
use ap_core::types::Order;

use ap_store::projection::OrderState;

use jiff::Timestamp;

use super::OmsService;
use super::commit::truncate;
use super::error::OmsError;
use crate::venue::{ExecutionVenue, SubmitRequest};

/// How many log rows [`OmsService::rehydrate`] reads per page.
const PAGE: usize = 1024;

/// One still-live order that a reopened service could not re-register.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedOrder {
    /// The order the log still calls live.
    pub order_id: OrderId,
    /// Why the venue could not take it back.
    pub reason: String,
}

/// What [`OmsService::open`] did with the orders the log still calls live.
///
/// A restarted daemon restores its projection from the log, but the paper
/// venue is in memory: the venue has never heard of the orders the projection
/// says are working, so they could never fill and could never be cancelled
/// (REM-T04a). Opening the service therefore submits every still-live order to
/// the venue again and reports the outcome here.
///
/// Rehydration never writes to the log. A failed re-registration appends
/// nothing — the order stays exactly as the log recorded it — and opening the
/// service never fails because of one; the failure is reported in
/// [`skipped`](Self::skipped) for the operator instead.
///
/// # Limits
///
/// - A trailing stop is restored as a fixed stop only when the order recorded
///   a trigger price; the trailing distance itself is not persisted, so a stop
///   whose trigger was derived from the tape is skipped (see the module docs).
/// - A `GTD` order is always skipped: its expiry is not persisted, and guessing
///   one would keep the order alive past the operator's intent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rehydrated {
    /// The orders the venue took back, in id order.
    pub restored: Vec<OrderId>,
    /// The still-live orders the venue refused, in id order.
    pub skipped: Vec<SkippedOrder>,
}

impl OmsService {
    /// Re-registers every order the restored projection calls live with the
    /// venue.
    ///
    /// The log is the source of terms: the first `ORDER_SUBMITTED` for an order
    /// id wins, which makes a repeated submission idempotent. The projection is
    /// the source of the book and the authoritative phase, so a terminal order
    /// is never re-registered. A venue refusal becomes a [`SkippedOrder`]; only
    /// a store failure aborts the reopen.
    pub(super) fn rehydrate(&mut self) -> Result<Rehydrated, OmsError> {
        let submitted = self.submitted_orders()?;
        let mut live = Vec::new();
        {
            let account = self.account_state()?;
            for (order_id, order) in submitted {
                let Some(state) = account.ledger.orders.get(&order_id) else {
                    continue;
                };
                if state.phase.is_open() {
                    live.push((order_id, state.clone(), order));
                }
            }
        }

        let resumed_at = self.resumed_at()?;
        let mut rehydrated = Rehydrated::default();
        for (order_id, state, order) in live {
            // The venue that took the cancel is gone with its process. Handing
            // the order to a new one would undo the cancel.
            if state.cancel_requested {
                rehydrated.skipped.push(SkippedOrder {
                    order_id,
                    reason: "a cancel was already requested".to_owned(),
                });
                continue;
            }
            let request = match submit_request(state.book, &order, state.filled_qty) {
                Ok(request) => request,
                Err(reason) => {
                    rehydrated.skipped.push(SkippedOrder { order_id, reason });
                    continue;
                }
            };
            // The venue holds no book after a restart; feed the latest one the
            // quote source has, exactly as `confirm` does. A source with no
            // book for the symbol leaves the venue to refuse with `NoBook`.
            if let Err(source) = self.feed_book(&order.symbol) {
                rehydrated.skipped.push(SkippedOrder {
                    order_id,
                    reason: source.to_string(),
                });
                continue;
            }
            let returned = if was_resting(&state, &request) {
                self.venue.restore(request, order_id, resumed_at)
            } else {
                self.venue.submit(request, order_id, resumed_at).map(drop)
            };
            match returned {
                Ok(()) => rehydrated.restored.push(order_id),
                Err(source) => rehydrated.skipped.push(SkippedOrder {
                    order_id,
                    reason: source.to_string(),
                }),
            }
        }
        Ok(rehydrated)
    }

    /// The instant this process takes over: the configured one, but never before
    /// the last entry of the account.
    fn resumed_at(&self) -> Result<Timestamp, OmsError> {
        let last = self.account_state()?.last_at;
        Ok(self
            .config
            .opened_at
            .map_or(last, |opened| truncate(opened).max(last)))
    }

    /// Every order id with its first `ORDER_SUBMITTED` payload in the log.
    ///
    /// The first submission wins: a repeated id is the same order, so later
    /// entries must not overwrite the terms the projection was built from.
    fn submitted_orders(&self) -> Result<BTreeMap<OrderId, Order>, OmsError> {
        let mut orders = BTreeMap::new();
        let mut from = 1_u64;
        loop {
            let page = self.store.read_range(from, PAGE)?;
            if page.is_empty() {
                break;
            }
            let last = page.last().map_or(from, |stored| stored.seq);
            let count = page.len();
            for stored in &page {
                if let LedgerEvent::OrderSubmitted { order, .. } = &stored.entry.event {
                    orders
                        .entry(order.id)
                        .or_insert_with(|| order.as_ref().clone());
                }
            }
            from = last.checked_add(1).ok_or(OmsError::Overflow {
                what: "rehydration cursor",
            })?;
            if count < PAGE {
                break;
            }
        }
        Ok(orders)
    }
}

/// Whether the order was waiting at the venue when the last process ended.
///
/// The ledger says that the venue had accepted it. Only an order that can wait
/// was then resting: a market or an immediate order that is accepted but not
/// finished was cut off between two entries, and still has to execute.
fn was_resting(state: &OrderState, request: &SubmitRequest) -> bool {
    state.phase.accepts_fills()
        && matches!(
            request.order_type,
            OrderType::Limit | OrderType::StopLoss | OrderType::StopLimit
        )
        && !matches!(request.time_in_force, TimeInForce::Ioc | TimeInForce::Fok)
}

/// The venue request that re-registers `order` for `book`.
///
/// The quantity is what the projection has **not** filled yet, not the order's
/// total. The venue's own fill counter starts at zero, so re-submitting the
/// total would make it fill the already-filled portion a second time and push
/// the ledger past the order's quantity. `filled` is the projection's
/// `filled_qty`; the venue then fills at most the remainder, and the two add up
/// to the order's total.
///
/// # Errors
///
/// A human-readable reason when the order cannot be rebuilt safely: a GTD
/// expiry that the ledger does not persist, an already-complete remainder, and
/// nothing else.
fn submit_request(book: BookId, order: &Order, filled: Qty) -> Result<SubmitRequest, String> {
    let time_in_force = order.time_in_force.unwrap_or(TimeInForce::Gtc);
    if time_in_force == TimeInForce::Gtd {
        return Err(
            "GTD orders are not re-registered: the ledger does not persist the expiry".to_owned(),
        );
    }
    let remaining = order
        .qty
        .checked_sub(filled)
        .map_err(|_| "the projection's filled quantity is not subtractable".to_owned())?;
    if !remaining.is_positive() {
        return Err("the order has no unfilled quantity to re-register".to_owned());
    }
    Ok(SubmitRequest {
        client_order_id: order.client_order_id.clone(),
        book,
        symbol: order.symbol.clone(),
        side: order.side,
        order_type: order.order_type,
        qty: remaining,
        limit_price: match order.order_type {
            OrderType::Limit | OrderType::StopLimit => Some(order.requested_price),
            // Market and stop-loss orders carry no limit. Bracket and TWAP are
            // not executable at the paper venue; `submit` refuses them and they
            // are reported as skipped.
            _ => None,
        },
        stop_price: order.stop_price,
        trailing: None,
        time_in_force,
        expires_at: None,
        reduce_only: order.reduce_only,
    })
}
