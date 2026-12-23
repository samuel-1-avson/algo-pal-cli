//! Re-registering still-live orders with the venue when a service reopens
//! (REM-T04a).
//!
//! The paper venue is in memory (D-041 (2)): a restarted daemon restores its
//! projection from the log, but the venue has never seen the orders that log
//! still calls live. Without this step such an order can never fill and can
//! never be cancelled — the projection says it is working while the venue
//! holds nothing.
//!
//! Rehydration takes the terms from the `ORDER_SUBMITTED` payload (the
//! projection carries no order terms), which the service has indexed by then, and
//! the book and authoritative phase from the restored projection. What happens next depends on how far the order
//! had come (AP-009):
//!
//! - an order the venue had accepted and that was resting is put back as resting,
//!   where `ORDER_PROGRESSED` says it was (F13);
//! - any other order was still on its way, or was executing, and is submitted
//!   again. A stop that has filled in part has fired: the rest of it is a market
//!   order now, whatever the price has done since.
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
//! # Persisted order terms
//!
//! `ORDER_SUBMITTED` stores a trailing stop's distance and a `GTD` order's
//! expiry (T-03), so both come back with their recorded terms. A GTD order that
//! ran out while no process was there comes back too, and expires at the resume
//! instant. One from an older log written before the expiry was persisted cannot
//! be rebuilt without guessing and is skipped with a reason.
//!
//! # What is not known
//!
//! A log from before `ORDER_PROGRESSED` does not say how far a resting order had
//! come. Such a trailing stop resumes from the first print after the restart, and
//! such a limit order goes behind what the book shows at its price. The same holds
//! for the prints that a process saw after its last pump: at most a quarter of a
//! second of them at the daemon's pace.

use ap_core::OrderId;
use ap_core::Qty;
use ap_core::enums::{OrderType, TimeInForce};
use ap_core::ledger::{BookId, OrderProgress};
use ap_core::types::Order;

use ap_store::projection::OrderState;

use jiff::Timestamp;

use super::OmsService;
use super::commit::truncate;
use super::error::OmsError;
use crate::venue::{ExecutionVenue, SubmitRequest, TrailingStop};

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
/// nothing — the order stays exactly as the log recorded it — and the refusal
/// is reported in [`skipped`](Self::skipped). Opening then still reconciles the
/// venue against the ledger and refuses with `Unreconciled` on real drift.
///
/// # Persisted terms
///
/// A trailing stop's distance and a `GTD` order's expiry are persisted on
/// `ORDER_SUBMITTED` (T-03), so both restore with their recorded terms, and
/// `ORDER_PROGRESSED` says how far an order had come (F13). A `GTD` order from a
/// legacy log with no persisted expiry is still skipped rather than guessed.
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
    /// The index of submitted orders is the source of terms. An order id has one
    /// submission: the projection refuses a log with a second one. The projection
    /// is the source of the book and the authoritative phase, so a terminal order
    /// is never re-registered. A venue refusal becomes a [`SkippedOrder`]; only
    /// an account that is not open aborts the reopen.
    pub(super) fn rehydrate(&mut self) -> Result<Rehydrated, OmsError> {
        let live: Vec<_> = self
            .account_state()?
            .ledger
            .orders
            .iter()
            .filter(|(_, state)| state.phase.is_open())
            .filter_map(|(order_id, state)| {
                let order = self.orders.get(order_id)?;
                Some((*order_id, state.clone(), order.clone()))
            })
            .collect();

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
            let mut request = match submit_request(state.book, &order, state.filled_qty) {
                Ok(request) => request,
                Err(reason) => {
                    rehydrated.skipped.push(SkippedOrder { order_id, reason });
                    continue;
                }
            };
            let progress = progress_of(&state, &order);
            if progress.stop_triggered && request.order_type == OrderType::StopLoss {
                request.order_type = OrderType::Market;
                request.stop_price = None;
                request.trailing = None;
                request.time_in_force = TimeInForce::Gtc;
                request.expires_at = None;
            }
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
                self.venue.restore(request, order_id, progress, resumed_at)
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
}

/// How far the order had come when the last process ended.
///
/// Only a stop that has triggered fills. The process may have ended between that
/// fill and the entry that names the trigger, so the fill counts as well.
fn progress_of(state: &OrderState, order: &Order) -> OrderProgress {
    let mut progress = state.progress.unwrap_or_default();
    let is_stop = matches!(order.order_type, OrderType::StopLoss | OrderType::StopLimit);
    if is_stop && state.filled_qty.is_positive() {
        progress.stop_triggered = true;
    }
    progress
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
/// A human-readable reason when the order cannot be rebuilt safely: a legacy
/// GTD order with no persisted expiry, an already-complete remainder, and
/// nothing else.
fn submit_request(book: BookId, order: &Order, filled: Qty) -> Result<SubmitRequest, String> {
    let time_in_force = order.time_in_force.unwrap_or(TimeInForce::Gtc);
    let expires_at = if time_in_force == TimeInForce::Gtd {
        Some(order.gtd_expires_at.ok_or_else(|| {
            "GTD orders written before the ledger persisted their expiry cannot be re-registered"
                .to_owned()
        })?)
    } else {
        None
    };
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
        trailing: order
            .trailing_distance_bps
            .map(|distance_bps| TrailingStop { distance_bps }),
        time_in_force,
        expires_at,
        reduce_only: order.reduce_only,
    })
}
