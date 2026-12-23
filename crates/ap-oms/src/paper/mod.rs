//! The paper venue: an event-driven L2 matcher with deterministic latency.
//!
//! [`PaperVenue`] implements [`ExecutionVenue`] against a level-2 book and a
//! trade tape. It is the v2 replacement for the reference's single-price fill
//! with a flat four-basis-point fee (D-041):
//!
//! - a marketable order walks the opposite side of the book, one fill per level,
//!   at that level's price (the `matcher::walk` rule), and what it takes is gone
//!   for the next order until a later book arrives (AP-016);
//! - a resting limit order joins its price level with a `queue_ahead` estimate
//!   and fills **only from trades**: a print through the limit fills it, a print
//!   at the limit first consumes the queue ahead of it (D-041 (3));
//! - a `STOP` or `STOP_LIMIT` order is armed instead of matched, and is
//!   evaluated inside [`on_trade`](PaperVenue::on_trade) — the price path, never
//!   a poll or a book update (audit H1, D-042 (1)); a trailing stop keeps its
//!   extreme in the resting order;
//! - `IOC`, `FOK`, `POST_ONLY` and `GTD` are enforced at acceptance; a `GTD`
//!   order is the only one that can expire on [`advance`](PaperVenue::advance)
//!   (D-042 (2));
//! - every fill carries its own maker or taker [`FeeDraft`], computed exactly
//!   ([`FeeSchedule`]);
//! - submissions, replacements and cancels become visible only after the
//!   configured [`LatencyModel`] delay (D-041 (5)).
//!
//! # The lifecycle of one order
//!
//! 1. [`submit`](ExecutionVenue::submit) validates, assigns a venue id and
//!    queues the order. Until it is accepted the order is invisible to
//!    [`open_orders`](ExecutionVenue::open_orders) and cannot fill.
//! 2. [`advance`](PaperVenue::advance) applies every queued action whose
//!    effective instant is at or before `now`, in effective order, ties broken
//!    by order id and then by action kind (accept, expire, amend, cancel).
//!    Acceptance emits [`VenueEvent::Accepted`] *before* any fill.
//! 3. A market order matches immediately and its unfilled remainder becomes
//!    [`VenueEvent::Expired`]; a limit order that crosses takes the book's
//!    prices and rests its remainder at its limit; a limit order that does not
//!    cross rests behind the quantity already at its price. A stop is armed.
//! 4. A resting order fills only through [`on_trade`](PaperVenue::on_trade).
//!    The print is first allocated to the T10 resting limits and then offered
//!    to the armed stops, so a stop-limit that triggers cannot be filled by the
//!    print that triggered it.
//! 5. [`cancel`](ExecutionVenue::cancel) takes effect after the cancel latency;
//!    a cancel that is due before a pending order's acceptance removes it and
//!    emits [`VenueEvent::Canceled`] (never `Accepted`), so the order can never
//!    fill. A `GTD` order expires on the first `advance` at or after its
//!    `expires_at`.
//!
//! # What the venue does not do
//!
//! It owns no positions or balances (D-041 (2)); the ledger does. The caller
//! tells it what each book holds ([`PaperVenue::sync_positions`]), only so that a
//! reduce-only order can stop at flat. It emits
//! [`FillDraft`]s, not ledger fills, so it cannot mint identifiers (D-041 (6)).
//! It never reads a clock: every method takes the instant it happens at.
//!
//! # Determinism
//!
//! All state is [`BTreeMap`]-based, every arithmetic step is checked, and the
//! event buffer is a plain vector, so equal call sequences produce equal event
//! vectors. There is no wall clock, no `HashMap` iteration and no saturating
//! arithmetic.

mod assumed;
mod book;
mod fees;
mod latency;
mod matcher;
mod stops;
mod tif;

pub use assumed::{ASSUMED_DEPTH, ASSUMED_SLIPPAGE_BPS, assumed_book};
pub use book::BookStore;
pub use fees::{FEE_SCALE, FeeSchedule, SETTLEMENT_CURRENCY};
pub use latency::LatencyModel;

use std::collections::BTreeMap;

use ap_core::OrderId;
use ap_core::enums::{OrderSide, OrderType, TimeInForce};
use ap_core::ledger::{BookId, OrderProgress};
use ap_core::money::{Money, Price, Qty};
use jiff::Timestamp;

use crate::venue::{
    Ack, ExecutionVenue, ExpiryReason, FeeDraft, FillDraft, L2Book, Level, Liquidity, OpenOrder,
    REASON_FOK_UNFILLABLE, REASON_NO_BOOK, REASON_WOULD_TAKE_LIQUIDITY, SubmitRequest, TradePrint,
    VenueError, VenueEvent,
};

/// A submitted order that has not been accepted yet.
#[derive(Debug, Clone)]
struct PendingOrder {
    /// The venue's identifier, assigned at submission.
    venue_order_id: String,
    /// The terms the order will be accepted with.
    request: SubmitRequest,
    /// When the order becomes visible.
    accepts_at: Timestamp,
    /// When a requested cancel becomes effective, if any.
    cancel_at: Option<Timestamp>,
    /// A replacement waiting for its effective instant, if any.
    amend: Option<Amendment>,
}

/// A replacement waiting for its effective instant.
#[derive(Debug, Clone)]
struct Amendment {
    /// The replacement terms.
    request: SubmitRequest,
    /// When the replacement becomes effective.
    at: Timestamp,
}

/// An accepted order resting at the venue.
#[derive(Debug, Clone)]
struct RestingOrder {
    /// The order the caller submitted.
    order_id: OrderId,
    /// The venue's identifier.
    venue_order_id: String,
    /// The order's live terms.
    request: SubmitRequest,
    /// When the venue accepted the order.
    accepted_at: Timestamp,
    /// Quantity filled so far.
    filled_qty: Qty,
    /// Quantity still working.
    remaining: Qty,
    /// The estimated quantity ahead of the order at its price level.
    queue_ahead: Qty,
    /// The trigger and trailing extreme of an armed stop; `None` for every
    /// other order and after the stop triggers.
    stop: Option<stops::StopState>,
    /// Whether this was a stop-limit order until its stop triggered.
    stop_triggered: bool,
    /// When a requested cancel becomes effective, if any.
    cancel_at: Option<Timestamp>,
    /// A replacement waiting for its effective instant, if any.
    amend: Option<Amendment>,
}

/// The kinds of queued action, in the order applied when their instants tie.
///
/// Acceptance comes first (an order must exist before it can be amended,
/// expired or canceled), then expiry, then an amendment, then a cancel. An
/// order whose `GTD` expiry and cancel share an instant therefore expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ActionKind {
    Accept,
    Expire,
    Amend,
    Cancel,
}

/// A deterministic paper venue over a level-2 book and a trade tape.
///
/// Construct one with [`new`](Self::new) (or [`Default`] for the default fee
/// schedule and latency), feed it books with [`on_book`](Self::on_book) and
/// prints with [`on_trade`](Self::on_trade), drive time with
/// [`advance`](Self::advance), and consume the resulting events with
/// [`drain`](ExecutionVenue::drain).
#[derive(Debug)]
pub struct PaperVenue {
    /// The latest book per instrument.
    book: BookStore,
    /// The maker and taker rates.
    fees: FeeSchedule,
    /// The accept and cancel delays.
    latency: LatencyModel,
    /// Submitted orders waiting for acceptance (or for a queued cancel).
    pending: BTreeMap<OrderId, PendingOrder>,
    /// Accepted orders resting at the venue.
    open: BTreeMap<OrderId, RestingOrder>,
    /// What each book holds: the caller's figures plus the fills since.
    positions: BTreeMap<(BookId, String), Qty>,
    /// Events produced since the last drain.
    events: Vec<VenueEvent>,
    /// The next venue order number.
    next_venue_id: u64,
}

impl PaperVenue {
    /// A venue with no books and no orders.
    #[must_use]
    pub fn new(fees: FeeSchedule, latency: LatencyModel) -> Self {
        Self {
            book: BookStore::new(),
            fees,
            latency,
            pending: BTreeMap::new(),
            open: BTreeMap::new(),
            positions: BTreeMap::new(),
            events: Vec::new(),
            next_venue_id: 1,
        }
    }

    /// Applies a book snapshot.
    ///
    /// The snapshot is validated and rejected when it is malformed or older
    /// than the stored one; the venue then matches against the stored book.
    /// The book's own [`L2Book::at`] stamp is recorded as its arrival time,
    /// because the trait takes no separate arrival instant.
    ///
    /// # Errors
    ///
    /// [`VenueError::MalformedBook`] and [`VenueError::StaleBook`] from
    /// [`BookStore::apply_book`].
    pub fn on_book(&mut self, book: L2Book) -> Result<(), VenueError> {
        let received_at = book.at;
        self.book.apply_book(book, received_at)
    }

    /// Drops a live order from the venue without telling the ledger.
    ///
    /// Test support for recovery paths where a venue loses an order after
    /// startup reconciliation. Returns whether the order was live.
    #[doc(hidden)]
    #[must_use]
    pub fn forget_live_order(&mut self, order_id: OrderId) -> bool {
        let pending = self.pending.remove(&order_id).is_some();
        let open = self.open.remove(&order_id).is_some();
        pending || open
    }

    /// Whether the venue still has the order: waiting for acceptance, or resting.
    #[must_use]
    pub fn holds(&self, order_id: OrderId) -> bool {
        self.pending.contains_key(&order_id) || self.open.contains_key(&order_id)
    }

    /// Replaces what the venue believes each book holds, by book and symbol.
    ///
    /// Only reduce-only orders read it: they fill up to the position and no
    /// further. The venue adds its own fills to these figures as they happen,
    /// and it ignores a call while it has events that were not
    /// [drained](ExecutionVenue::drain), because the caller cannot have counted
    /// the fills among them.
    pub fn sync_positions(&mut self, positions: BTreeMap<(BookId, String), Qty>) {
        if self.events.is_empty() {
            self.positions = positions;
        }
    }

    /// How much of `order` may still execute: all that remains of it, or for a
    /// reduce-only order no more than the position it closes.
    fn workable(&self, order: &RestingOrder) -> Result<Qty, VenueError> {
        let request = &order.request;
        if !request.reduce_only {
            return Ok(order.remaining);
        }
        let held = self
            .positions
            .get(&(request.book, request.symbol.clone()))
            .copied()
            .unwrap_or(Qty::ZERO);
        let closes = match request.side {
            OrderSide::Buy => held.is_negative(),
            _ => held.is_positive(),
        };
        if !closes {
            return Ok(Qty::ZERO);
        }
        let size = held.checked_abs().map_err(|_| VenueError::Overflow {
            what: "position size",
        })?;
        Ok(matcher::min_qty(order.remaining, size))
    }

    /// Ends an order that has nothing left to close.
    fn expire_unneeded(&mut self, order_id: OrderId, at: Timestamp) {
        self.open.remove(&order_id);
        self.events.push(VenueEvent::Expired {
            order_id,
            at,
            reason: ExpiryReason::NothingToReduce,
        });
    }

    /// Ends every resting reduce-only order whose position is gone. Left alone,
    /// yesterday's target would close part of tomorrow's position.
    fn expire_all_unneeded(&mut self, at: Timestamp) {
        let unneeded: Vec<OrderId> = self
            .open
            .values()
            .filter(|order| self.workable(order).is_ok_and(|qty| qty.is_zero()))
            .map(|order| order.order_id)
            .collect();
        for order_id in unneeded {
            self.expire_unneeded(order_id, at);
        }
    }

    /// Puts back an order that a venue had accepted before the process ended.
    ///
    /// The order rests at its limit, or is armed if it is a stop, as of `at`. It
    /// is not acknowledged again and not matched against the book: it was
    /// already resting, so it trades as a maker when a print reaches it, as it
    /// would have if nothing had restarted (AP-009). `request.qty` is the
    /// quantity still unfilled.
    ///
    /// `progress` is how far the order had come (F13): whether its stop had
    /// triggered, its trailing price and its place in the queue. Without a known
    /// place the order goes behind what the book shows at its limit now. A `GTD`
    /// order that ran out in the meantime is taken back as well, and ends on the
    /// next [`advance`](Self::advance), at `at`.
    ///
    /// # Errors
    ///
    /// The validation errors of [`submit`](ExecutionVenue::submit);
    /// [`VenueError::InvalidOrder`] for an order that cannot rest; and
    /// [`VenueError::DuplicateOrderId`] or
    /// [`VenueError::DuplicateClientOrderId`].
    pub fn restore(
        &mut self,
        mut request: SubmitRequest,
        order_id: OrderId,
        progress: OrderProgress,
        at: Timestamp,
    ) -> Result<(), VenueError> {
        validate_request(&request, request.expires_at.map_or(at, |end| end.min(at)))?;
        self.refuse_duplicate(&request, order_id)?;
        let stop_triggered = progress.stop_triggered && request.order_type == OrderType::StopLimit;
        if stop_triggered {
            request.order_type = OrderType::Limit;
            request.stop_price = None;
        }
        let stop = if stops::is_stop(request.order_type) {
            Some(stops::resume(&request, progress.trailing_extreme)?)
        } else {
            None
        };
        let queue_ahead = match request.limit_price {
            Some(price) if stop.is_none() => progress
                .queue_ahead
                .unwrap_or_else(|| self.book.level_qty(&request.symbol, request.side, price)),
            None if stop.is_none() => {
                return Err(VenueError::InvalidOrder {
                    reason: "an order without a limit or a trigger cannot rest",
                });
            }
            _ => Qty::ZERO,
        };
        let venue_order_id = self.next_venue_id()?;
        self.open.insert(
            order_id,
            RestingOrder {
                order_id,
                venue_order_id,
                remaining: request.qty,
                request,
                accepted_at: at,
                filled_qty: Qty::ZERO,
                queue_ahead,
                stop,
                stop_triggered,
                cancel_at: None,
                amend: None,
            },
        );
        Ok(())
    }

    /// Refuses an order id or a client order id that is already live.
    fn refuse_duplicate(
        &self,
        request: &SubmitRequest,
        order_id: OrderId,
    ) -> Result<(), VenueError> {
        if self.pending.contains_key(&order_id) || self.open.contains_key(&order_id) {
            return Err(VenueError::DuplicateOrderId { order_id });
        }
        let duplicate = self
            .pending
            .values()
            .map(|pending| &pending.request)
            .chain(self.open.values().map(|order| &order.request))
            .any(|live| live.client_order_id == request.client_order_id);
        if duplicate {
            return Err(VenueError::DuplicateClientOrderId {
                client_order_id: request.client_order_id.clone(),
            });
        }
        Ok(())
    }

    /// Applies one trade print to the resting orders of its instrument.
    ///
    /// Only accepted orders on the same symbol react, and only when the order
    /// was already accepted at the print's instant: a print stamped before an
    /// order existed cannot fill or move it. The print is offered to the T10
    /// resting limits first (maker fills, price priority, queue ahead) and then
    /// to every armed stop in order id order. A sell stop triggers at or below
    /// its trigger, a buy stop at or above it; a triggered `STOP` walks the
    /// opposite book as a taker market order and a triggered `STOP_LIMIT`
    /// either takes liquidity or rests at its limit. Nothing reacts to a book
    /// update or a poll (audit H1).
    ///
    /// # Errors
    ///
    /// [`VenueError::InvalidQuantity`] when the print's quantity is not
    /// positive, and [`VenueError::InvalidPrice`] when its price is not positive.
    /// An order whose own arithmetic leaves the exact range is ended with
    /// [`VenueEvent::Rejected`]; the print still reaches every other order.
    pub fn on_trade(&mut self, print: &TradePrint) -> Result<(), VenueError> {
        if !print.qty.is_positive() {
            return Err(VenueError::InvalidQuantity {
                what: "trade print",
                qty: print.qty,
            });
        }
        if !print.price.is_positive() {
            return Err(VenueError::InvalidPrice {
                what: "trade print",
                price: Some(print.price),
            });
        }
        let mut buys: Vec<(Price, OrderId)> = Vec::new();
        let mut sells: Vec<(Price, OrderId)> = Vec::new();
        for order in self.open.values() {
            if order.request.symbol != print.symbol || order.accepted_at > print.at {
                continue;
            }
            if order.stop.is_some() {
                // An armed stop has no resting limit; the stop phase below
                // owns it.
                continue;
            }
            let Some(price) = order.request.limit_price else {
                continue;
            };
            if matches!(order.request.side, OrderSide::Buy) {
                buys.push((price, order.order_id));
            } else {
                sells.push((price, order.order_id));
            }
        }
        buys.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));
        sells.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));
        let mut available = print.qty;
        for (_, order_id) in buys.into_iter().chain(sells) {
            if available.is_zero() {
                break;
            }
            match self.fill_resting(order_id, print, available) {
                Ok(left) => available = left,
                Err(error) => self.reject_failed(order_id, &error, print.at),
            }
        }

        // Stops are evaluated **after** the T10 resting limits, so a print
        // fills the makers it already touched before it can trigger a stop,
        // and a stop-limit that triggers here cannot be filled by the same
        // print. The extremes move on every print at or after acceptance, in
        // order id order, which is the `BTreeMap` order.
        let mut triggered: Vec<OrderId> = Vec::new();
        let mut failed: Vec<(OrderId, VenueError)> = Vec::new();
        for order in self.open.values_mut() {
            if order.request.symbol != print.symbol || order.accepted_at > print.at {
                continue;
            }
            let RestingOrder {
                order_id,
                request,
                stop,
                ..
            } = order;
            let Some(state) = stop.as_mut() else {
                continue;
            };
            match stops::observe(state, request, print.price) {
                Ok(true) => triggered.push(*order_id),
                Ok(false) => {}
                Err(error) => failed.push((*order_id, error)),
            }
        }
        for order_id in triggered {
            if let Err(error) = self.execute_stop(order_id, print.at) {
                failed.push((order_id, error));
            }
        }
        for (order_id, error) in failed {
            self.reject_failed(order_id, &error, print.at);
        }
        self.expire_all_unneeded(print.at);
        Ok(())
    }

    /// Offers `available` of a print to one resting order and returns what is
    /// left of it.
    fn fill_resting(
        &mut self,
        order_id: OrderId,
        print: &TradePrint,
        available: Qty,
    ) -> Result<Qty, VenueError> {
        let Some(order) = self.open.get(&order_id) else {
            return Ok(available);
        };
        // The order may be allowed less than it has left. The print is not cut
        // to that: the queue ahead of the order still takes its share.
        let mut workable = self.workable(order)?;
        let Some(order) = self.open.get_mut(&order_id) else {
            return Ok(available);
        };
        let Some(limit) = order.request.limit_price else {
            return Ok(available);
        };
        let outcome = matcher::fill_from_trade(
            order.request.side,
            limit,
            print.price,
            available,
            &mut order.queue_ahead,
            &mut workable,
            &mut order.filled_qty,
        )?;
        order.remaining = matcher::qty_sub(order.remaining, outcome.filled, "order remaining")?;
        let finished = order.remaining.is_zero();
        let left = matcher::qty_sub(available, outcome.consumed, "trade quantity")?;
        if outcome.filled.is_positive() {
            let request = order.request.clone();
            self.push_fill(
                &request,
                order_id,
                outcome.filled,
                limit,
                Liquidity::Maker,
                print.at,
            )?;
        }
        if finished {
            self.open.remove(&order_id);
        }
        Ok(left)
    }

    /// Ends an order the venue took and then could not execute.
    ///
    /// The ledger calls an order open until the venue says otherwise, so an
    /// execution error is reported as the end of that one order. It never makes
    /// the order disappear, and it never holds back another one (AP-006).
    fn reject_failed(&mut self, order_id: OrderId, error: &VenueError, at: Timestamp) {
        self.pending.remove(&order_id);
        self.open.remove(&order_id);
        self.events.push(VenueEvent::Rejected {
            order_id,
            reason: error.to_string(),
            at,
        });
    }

    /// Applies every queued action whose effective instant is at or before
    /// `now`, in effective order.
    ///
    /// Ties are broken by order id and then by action kind (accept, expire,
    /// amend, cancel), so the order is total and deterministic. Events carry
    /// the instant the action became effective, not `now`: an action that was
    /// due earlier is stamped with its own instant even when a later `advance`
    /// applies it. A `GTD` order expires here on the first call with
    /// `now >= expires_at`; nothing expires by a poll.
    ///
    /// This is the only way pending actions become visible. Calling it with an
    /// instant earlier than a queued action's leaves that action queued.
    ///
    /// # Errors
    ///
    /// None today. An order that cannot be executed, for example because its
    /// notional or fee leaves the exact range, is ended with
    /// [`VenueEvent::Rejected`] and the remaining actions are still applied.
    pub fn advance(&mut self, now: Timestamp) -> Result<(), VenueError> {
        while let Some((due_at, order_id, kind)) = self.next_action(now) {
            let applied = match kind {
                ActionKind::Accept => self.apply_accept(order_id, due_at),
                ActionKind::Amend => self.apply_amend(order_id, due_at),
                ActionKind::Expire => {
                    self.apply_expire(order_id, due_at);
                    Ok(())
                }
                ActionKind::Cancel => {
                    self.apply_cancel(order_id, due_at);
                    Ok(())
                }
            };
            if let Err(error) = applied {
                self.reject_failed(order_id, &error, due_at);
            }
        }
        self.expire_all_unneeded(now);
        Ok(())
    }

    /// The earliest due action at or before `now`.
    fn next_action(&self, now: Timestamp) -> Option<(Timestamp, OrderId, ActionKind)> {
        let mut best: Option<(Timestamp, OrderId, ActionKind)> = None;
        let mut consider = |due_at: Timestamp, order_id: OrderId, kind: ActionKind| {
            if due_at > now {
                return;
            }
            let candidate = (due_at, order_id, kind);
            if best.as_ref().is_none_or(|current| candidate < *current) {
                best = Some(candidate);
            }
        };
        for (order_id, pending) in &self.pending {
            consider(pending.accepts_at, *order_id, ActionKind::Accept);
            if let Some(cancel_at) = pending.cancel_at {
                consider(cancel_at, *order_id, ActionKind::Cancel);
            }
            if let Some(amend) = &pending.amend {
                consider(amend.at, *order_id, ActionKind::Amend);
            }
            if tif::gtd_due(pending.request.expires_at, now)
                && let Some(expires_at) = pending.request.expires_at
            {
                consider(expires_at, *order_id, ActionKind::Expire);
            }
        }
        for (order_id, order) in &self.open {
            if let Some(cancel_at) = order.cancel_at {
                consider(cancel_at, *order_id, ActionKind::Cancel);
            }
            if let Some(amend) = &order.amend {
                consider(amend.at, *order_id, ActionKind::Amend);
            }
            if tif::gtd_due(order.request.expires_at, now)
                && let Some(expires_at) = order.request.expires_at
            {
                // An order taken back after a restart may have run out before it.
                // It ends when the venue has it again, not earlier (AP-009).
                let due_at = expires_at.max(order.accepted_at);
                consider(due_at, *order_id, ActionKind::Expire);
            }
        }
        best
    }

    /// Accepts a pending order and matches it against the current book.
    fn apply_accept(&mut self, order_id: OrderId, at: Timestamp) -> Result<(), VenueError> {
        let Some(pending) = self.pending.remove(&order_id) else {
            return Ok(());
        };
        self.events.push(VenueEvent::Accepted {
            order_id,
            venue_order_id: pending.venue_order_id.clone(),
            at,
        });
        let mut order = RestingOrder {
            remaining: pending.request.qty,
            order_id,
            venue_order_id: pending.venue_order_id,
            request: pending.request,
            accepted_at: at,
            filled_qty: Qty::ZERO,
            queue_ahead: Qty::ZERO,
            stop: None,
            stop_triggered: false,
            cancel_at: pending.cancel_at,
            amend: pending.amend,
        };
        self.activate(&mut order, at)
    }

    /// Applies a due replacement.
    fn apply_amend(&mut self, order_id: OrderId, at: Timestamp) -> Result<(), VenueError> {
        if let Some(pending) = self.pending.get_mut(&order_id) {
            if let Some(amend) = pending.amend.take() {
                pending.request = amend.request;
            }
            return Ok(());
        }
        let Some(mut order) = self.open.remove(&order_id) else {
            return Ok(());
        };
        let Some(amend) = order.amend.take() else {
            self.open.insert(order_id, order);
            return Ok(());
        };
        let remaining = match amend.request.qty.checked_sub(order.filled_qty) {
            Ok(remaining) if remaining.is_positive() => remaining,
            _ => {
                // The order traded past the replacement quantity while the
                // amendment waited. Leave the order untouched.
                self.open.insert(order_id, order);
                return Ok(());
            }
        };
        order.request = amend.request;
        order.remaining = remaining;
        order.queue_ahead = Qty::ZERO;
        order.stop = None;
        order.stop_triggered = false;
        self.activate(&mut order, at)
    }

    /// Applies a due cancel. An order that is already gone emits nothing.
    fn apply_cancel(&mut self, order_id: OrderId, at: Timestamp) {
        let was_pending = self.pending.remove(&order_id).is_some();
        let was_open = self.open.remove(&order_id).is_some();
        if was_pending || was_open {
            self.events.push(VenueEvent::Canceled { order_id, at });
        }
    }

    /// Applies a due `GTD` expiry. An order that is already gone emits nothing.
    fn apply_expire(&mut self, order_id: OrderId, at: Timestamp) {
        let was_pending = self.pending.remove(&order_id).is_some();
        let was_open = self.open.remove(&order_id).is_some();
        if was_pending || was_open {
            self.events.push(VenueEvent::Expired {
                order_id,
                at,
                reason: ExpiryReason::GtdElapsed,
            });
        }
    }

    /// Activates a freshly accepted or amended order.
    ///
    /// A stop is armed here and never matched: it waits for a print. Every
    /// other order follows its [`tif::Plan`]. The book is cloned once so that
    /// the matching helpers can borrow `self` mutably while they walk it.
    fn activate(&mut self, order: &mut RestingOrder, at: Timestamp) -> Result<(), VenueError> {
        let symbol = order.request.symbol.clone();
        let Some(book) = self.book.latest(&symbol).cloned() else {
            return Err(VenueError::NoBook {
                symbol: symbol.clone(),
            });
        };
        if stops::is_stop(order.request.order_type) {
            order.stop = Some(stops::arm(&order.request)?);
            self.open.insert(order.order_id, order.clone());
            return Ok(());
        }
        let workable = self.workable(order)?;
        if workable.is_zero() {
            self.expire_unneeded(order.order_id, at);
            return Ok(());
        }
        let side = order.request.side;
        let limit = order.request.limit_price;
        let levels: &[Level] = match side {
            OrderSide::Buy => &book.asks,
            _ => &book.bids,
        };
        match tif::plan(order.request.order_type, order.request.time_in_force)? {
            tif::Plan::Rest => {
                // Only a stop reaches `Rest`, and stops were armed above. A
                // non-stop that claims to rest without a limit is malformed.
                self.rest(order, &symbol, side)?;
            }
            tif::Plan::PostOnly => {
                let Some(price) = limit else {
                    return Err(VenueError::InvalidPrice {
                        what: "post-only order",
                        price: None,
                    });
                };
                if levels
                    .first()
                    .is_some_and(|best| tif::crosses(side, price, *best))
                {
                    self.events.push(VenueEvent::Rejected {
                        order_id: order.order_id,
                        reason: REASON_WOULD_TAKE_LIQUIDITY.to_owned(),
                        at,
                    });
                    return Ok(());
                }
                self.rest(order, &symbol, side)?;
            }
            tif::Plan::AllOrNone => {
                let fills = matcher::walk(levels, side, limit, order.remaining)?;
                let mut available = Qty::ZERO;
                for fill in &fills {
                    available = matcher::qty_add(available, fill.qty, "FOK quantity")?;
                }
                if available < order.remaining || workable < order.remaining {
                    self.events.push(VenueEvent::Rejected {
                        order_id: order.order_id,
                        reason: REASON_FOK_UNFILLABLE.to_owned(),
                        at,
                    });
                    return Ok(());
                }
                self.apply_walk(order, &fills, at)?;
            }
            tif::Plan::Walk { expire_remainder } => {
                self.take_or_rest(order, levels, workable, expire_remainder, at)?;
            }
        }
        Ok(())
    }

    /// Takes what `levels` offer within the order's limit, up to `workable`, and
    /// rests or expires the remainder.
    fn take_or_rest(
        &mut self,
        order: &mut RestingOrder,
        levels: &[Level],
        workable: Qty,
        expire_remainder: bool,
        at: Timestamp,
    ) -> Result<(), VenueError> {
        let side = order.request.side;
        let limit = order.request.limit_price;
        let market = matches!(order.request.order_type, OrderType::Market);
        let crosses = limit.is_some_and(|price| {
            levels
                .first()
                .is_some_and(|best| tif::crosses(side, price, *best))
        });
        if market || crosses {
            let fills = matcher::walk(levels, side, limit, workable)?;
            self.apply_walk(order, &fills, at)?;
            if order.remaining.is_zero() {
                return Ok(());
            }
            if self.workable(order)?.is_zero() {
                self.expire_unneeded(order.order_id, at);
                return Ok(());
            }
            if market || expire_remainder {
                let reason = if market {
                    ExpiryReason::NoLiquidity
                } else {
                    ExpiryReason::IocRemainder
                };
                self.events.push(VenueEvent::Expired {
                    order_id: order.order_id,
                    at,
                    reason,
                });
                return Ok(());
            }
            // The walk consumed every level at or through the limit,
            // so the remainder sits at the front of a level the book
            // no longer shows.
            order.queue_ahead = Qty::ZERO;
            self.open.insert(order.order_id, order.clone());
            return Ok(());
        }
        if expire_remainder {
            self.events.push(VenueEvent::Expired {
                order_id: order.order_id,
                at,
                reason: ExpiryReason::IocRemainder,
            });
            return Ok(());
        }
        let symbol = order.request.symbol.clone();
        self.rest(order, &symbol, side)
    }

    /// Applies the taker fills of one book walk to `order`, and takes them out of
    /// the book.
    fn apply_walk(
        &mut self,
        order: &mut RestingOrder,
        fills: &[matcher::TakerFill],
        at: Timestamp,
    ) -> Result<(), VenueError> {
        for fill in fills {
            order.remaining = matcher::qty_sub(order.remaining, fill.qty, "order remaining")?;
            order.filled_qty = matcher::qty_add(order.filled_qty, fill.qty, "order filled")?;
            let request = &order.request;
            self.book
                .take(&request.symbol, request.side, fill.price, fill.qty)?;
            self.push_fill(
                &order.request,
                order.order_id,
                fill.qty,
                fill.price,
                Liquidity::Taker,
                at,
            )?;
        }
        Ok(())
    }

    /// Rests `order` at its limit with the queue ahead of it.
    fn rest(
        &mut self,
        order: &mut RestingOrder,
        symbol: &str,
        side: OrderSide,
    ) -> Result<(), VenueError> {
        let Some(price) = order.request.limit_price else {
            return Err(VenueError::InvalidPrice {
                what: "limit order",
                price: None,
            });
        };
        order.queue_ahead = self.book.level_qty(symbol, side, price);
        self.open.insert(order.order_id, order.clone());
        Ok(())
    }

    /// Executes one stop whose trigger the last print satisfied.
    ///
    /// A `StopLoss` becomes a market order and walks the opposite book now; a
    /// `StopLimit` becomes a limit order at its own price and either takes
    /// liquidity or rests its remainder. Either way the fills are taker fills
    /// at book prices with the usual fee schedule. A market stop that finds an
    /// empty opposite side is rejected with [`REASON_NO_BOOK`] and leaves
    /// nothing resting.
    fn execute_stop(&mut self, order_id: OrderId, at: Timestamp) -> Result<(), VenueError> {
        let Some(mut order) = self.open.remove(&order_id) else {
            return Ok(());
        };
        let was_stop_limit = matches!(order.request.order_type, OrderType::StopLimit);
        order.stop = None;
        order.request.stop_price = None;
        order.request.trailing = None;
        let symbol = order.request.symbol.clone();
        let Some(book) = self.book.latest(&symbol).cloned() else {
            self.events.push(VenueEvent::Rejected {
                order_id,
                reason: REASON_NO_BOOK.to_owned(),
                at,
            });
            return Ok(());
        };
        let workable = self.workable(&order)?;
        if workable.is_zero() {
            self.expire_unneeded(order_id, at);
            return Ok(());
        }
        let side = order.request.side;
        let levels: &[Level] = match side {
            OrderSide::Buy => &book.asks,
            _ => &book.bids,
        };
        if was_stop_limit {
            order.stop_triggered = true;
            order.request.order_type = OrderType::Limit;
            let Some(limit) = order.request.limit_price else {
                return Err(VenueError::InvalidOrder {
                    reason: "a stop-limit order lost its limit price",
                });
            };
            let crosses = levels
                .first()
                .is_some_and(|best| tif::crosses(side, limit, *best));
            if crosses {
                let fills = matcher::walk(levels, side, Some(limit), workable)?;
                self.apply_walk(&mut order, &fills, at)?;
                if order.remaining.is_zero() {
                    return Ok(());
                }
                order.queue_ahead = Qty::ZERO;
                self.open.insert(order_id, order);
                return Ok(());
            }
            order.queue_ahead = self.book.level_qty(&symbol, side, limit);
            self.open.insert(order_id, order);
            return Ok(());
        }

        order.request.order_type = OrderType::Market;
        if levels.is_empty() {
            self.events.push(VenueEvent::Rejected {
                order_id,
                reason: REASON_NO_BOOK.to_owned(),
                at,
            });
            return Ok(());
        }
        let fills = matcher::walk(levels, side, None, workable)?;
        self.apply_walk(&mut order, &fills, at)?;
        if order.remaining.is_positive() {
            let reason = if self.workable(&order)?.is_zero() {
                ExpiryReason::NothingToReduce
            } else {
                ExpiryReason::NoLiquidity
            };
            self.events.push(VenueEvent::Expired {
                order_id,
                at,
                reason,
            });
        }
        Ok(())
    }

    /// Appends one fill event with its exact fee, and carries the book's
    /// position forward.
    fn push_fill(
        &mut self,
        request: &SubmitRequest,
        order_id: OrderId,
        qty: Qty,
        price: Price,
        liquidity: Liquidity,
        at: Timestamp,
    ) -> Result<(), VenueError> {
        let notional =
            Money::notional(price, qty, SETTLEMENT_CURRENCY).map_err(|_| VenueError::Overflow {
                what: "fill notional",
            })?;
        let fee = self.fees.fee(notional, liquidity)?;
        let held = self
            .positions
            .entry((request.book, request.symbol.clone()))
            .or_insert(Qty::ZERO);
        *held = match request.side {
            OrderSide::Buy => matcher::qty_add(*held, qty, "position size")?,
            _ => matcher::qty_sub(*held, qty, "position size")?,
        };
        self.events.push(VenueEvent::Fill(FillDraft {
            order_id,
            qty,
            price,
            fee: FeeDraft {
                amount: fee,
                bps: self.fees.bps(liquidity),
                liquidity,
            },
            liquidity,
            at,
        }));
        Ok(())
    }

    /// Allocates the next venue order id.
    fn next_venue_id(&mut self) -> Result<String, VenueError> {
        let id = self.next_venue_id;
        self.next_venue_id = id.checked_add(1).ok_or(VenueError::Overflow {
            what: "venue order id",
        })?;
        Ok(format!("PAPER-{id:012}"))
    }
}

impl Default for PaperVenue {
    fn default() -> Self {
        Self::new(FeeSchedule::DEFAULT, LatencyModel::DEFAULT)
    }
}

impl ExecutionVenue for PaperVenue {
    fn submit(
        &mut self,
        request: SubmitRequest,
        order_id: OrderId,
        at: Timestamp,
    ) -> Result<Ack, VenueError> {
        let accepts_at = self.latency.accepts_at(at)?;
        validate_request(&request, accepts_at)?;
        self.refuse_duplicate(&request, order_id)?;
        if self.book.latest(&request.symbol).is_none() {
            return Err(VenueError::NoBook {
                symbol: request.symbol,
            });
        }
        let venue_order_id = self.next_venue_id()?;
        self.pending.insert(
            order_id,
            PendingOrder {
                venue_order_id,
                request,
                accepts_at,
                cancel_at: None,
                amend: None,
            },
        );
        Ok(Ack {
            order_id,
            accepts_at,
        })
    }

    fn cancel(&mut self, order_id: OrderId, at: Timestamp) -> Result<(), VenueError> {
        let cancels_at = self.latency.cancels_at(at)?;
        if let Some(pending) = self.pending.get_mut(&order_id) {
            pending.cancel_at = Some(earliest(pending.cancel_at, cancels_at));
            return Ok(());
        }
        if let Some(order) = self.open.get_mut(&order_id) {
            order.cancel_at = Some(earliest(order.cancel_at, cancels_at));
            return Ok(());
        }
        Err(VenueError::UnknownOrder { order_id })
    }

    fn replace(
        &mut self,
        order_id: OrderId,
        request: SubmitRequest,
        at: Timestamp,
    ) -> Result<Ack, VenueError> {
        let accepts_at = self.latency.accepts_at(at)?;
        validate_request(&request, accepts_at)?;
        if let Some(pending) = self.pending.get_mut(&order_id) {
            check_identity(&pending.request, &request, order_id)?;
            pending.amend = Some(Amendment {
                request,
                at: accepts_at,
            });
            return Ok(Ack {
                order_id,
                accepts_at,
            });
        }
        if let Some(order) = self.open.get_mut(&order_id) {
            check_identity(&order.request, &request, order_id)?;
            if request.qty < order.filled_qty {
                return Err(VenueError::InvalidQuantity {
                    what: "replacement",
                    qty: request.qty,
                });
            }
            order.amend = Some(Amendment {
                request,
                at: accepts_at,
            });
            return Ok(Ack {
                order_id,
                accepts_at,
            });
        }
        Err(VenueError::UnknownOrder { order_id })
    }

    fn open_orders(&self) -> Vec<OpenOrder> {
        self.open
            .values()
            .map(|order| OpenOrder {
                order_id: order.order_id,
                venue_order_id: order.venue_order_id.clone(),
                client_order_id: order.request.client_order_id.clone(),
                book: order.request.book,
                symbol: order.request.symbol.clone(),
                side: order.request.side,
                order_type: order.request.order_type,
                stop_triggered: order.stop_triggered,
                qty: order.request.qty,
                filled_qty: order.filled_qty,
                remaining: order.remaining,
                limit_price: order.request.limit_price,
                stop_price: order.stop.and_then(|stop| stop.trigger),
                trailing_extreme: order.stop.and_then(|stop| stop.extreme),
                trailing_distance_bps: order.request.trailing.map(|stop| stop.distance_bps),
                expires_at: order.request.expires_at,
                time_in_force: order.request.time_in_force,
                accepted_at: order.accepted_at,
                queue_ahead: order.queue_ahead,
            })
            .collect()
    }

    fn drain(&mut self) -> Vec<VenueEvent> {
        std::mem::take(&mut self.events)
    }
}

/// Validates the request shape the paper venue can execute.
///
/// `accepts_at` is the instant the order becomes visible; a `GTD` expiry may
/// equal it (the order is accepted and then expires) but never precede it.
fn validate_request(request: &SubmitRequest, accepts_at: Timestamp) -> Result<(), VenueError> {
    if !request.qty.is_positive() {
        return Err(VenueError::InvalidQuantity {
            what: "order",
            qty: request.qty,
        });
    }
    // Rejects unsupported order types and contradictory type × TIF pairs.
    let _plan = tif::plan(request.order_type, request.time_in_force)?;
    match request.order_type {
        OrderType::Market => {
            if request.stop_price.is_some() || request.trailing.is_some() {
                return Err(VenueError::InvalidOrder {
                    reason: "a market order cannot carry a stop",
                });
            }
        }
        OrderType::Limit => {
            if !request.limit_price.is_some_and(|price| price.is_positive()) {
                return Err(VenueError::InvalidPrice {
                    what: "limit order",
                    price: request.limit_price,
                });
            }
            if request.stop_price.is_some() || request.trailing.is_some() {
                return Err(VenueError::InvalidOrder {
                    reason: "a limit order cannot carry a stop; use a stop order",
                });
            }
        }
        OrderType::StopLoss => {
            if request.limit_price.is_some() {
                return Err(VenueError::InvalidOrder {
                    reason: "a stop-loss order has no limit price; use a stop-limit",
                });
            }
            match (request.stop_price, request.trailing) {
                (Some(price), None) if price.is_positive() => {}
                (None, Some(trailing)) if (1..10_000).contains(&trailing.distance_bps) => {}
                _ => {
                    return Err(VenueError::InvalidOrder {
                        reason: "a stop-loss order needs one positive stop price or one trailing distance",
                    });
                }
            }
        }
        OrderType::StopLimit => {
            if !request.stop_price.is_some_and(|price| price.is_positive()) {
                return Err(VenueError::InvalidOrder {
                    reason: "a stop-limit order needs a positive stop price",
                });
            }
            if !request.limit_price.is_some_and(|price| price.is_positive()) {
                return Err(VenueError::InvalidPrice {
                    what: "stop-limit order",
                    price: request.limit_price,
                });
            }
            if request.trailing.is_some() {
                return Err(VenueError::InvalidOrder {
                    reason: "a stop-limit order cannot trail",
                });
            }
        }
        other => {
            return Err(VenueError::UnsupportedOrderType { order_type: other });
        }
    }
    match request.time_in_force {
        TimeInForce::Gtd => {
            let Some(expires_at) = request.expires_at else {
                return Err(VenueError::InvalidOrder {
                    reason: "a GTD order needs an expires_at instant",
                });
            };
            if expires_at < accepts_at {
                return Err(VenueError::InvalidOrder {
                    reason: "a GTD expiry cannot precede acceptance",
                });
            }
        }
        _ => {
            if request.expires_at.is_some() {
                return Err(VenueError::InvalidOrder {
                    reason: "expires_at belongs to a GTD order only",
                });
            }
        }
    }
    Ok(())
}

/// Checks that a replacement keeps the fields that identify the order.
fn check_identity(
    current: &SubmitRequest,
    replacement: &SubmitRequest,
    order_id: OrderId,
) -> Result<(), VenueError> {
    let field = if replacement.symbol != current.symbol {
        "symbol"
    } else if replacement.book != current.book {
        "book"
    } else if replacement.side != current.side {
        "side"
    } else if replacement.client_order_id != current.client_order_id {
        "client order id"
    } else {
        return Ok(());
    };
    Err(VenueError::ReplaceConflict { order_id, field })
}

/// The earlier of two effective instants.
fn earliest(existing: Option<Timestamp>, candidate: Timestamp) -> Timestamp {
    existing.map_or(candidate, |current| current.min(candidate))
}
