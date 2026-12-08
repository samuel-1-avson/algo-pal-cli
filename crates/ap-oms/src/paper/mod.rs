//! The paper venue: an event-driven L2 matcher with deterministic latency.
//!
//! [`PaperVenue`] implements [`ExecutionVenue`] against a level-2 book and a
//! trade tape. It is the v2 replacement for the reference's single-price fill
//! with a flat four-basis-point fee (D-041):
//!
//! - a marketable order walks the opposite side of the book, one fill per level,
//!   at that level's price (the `matcher::walk` rule);
//! - a resting limit order joins its price level with a `queue_ahead` estimate
//!   and fills **only from trades**: a print through the limit fills it, a print
//!   at the limit first consumes the queue ahead of it (D-041 (3));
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
//!    by order id. Acceptance emits [`VenueEvent::Accepted`] *before* any fill.
//! 3. A market order matches immediately and its unfilled remainder becomes
//!    [`VenueEvent::Expired`]; a limit order that crosses takes the book's
//!    prices and rests its remainder at its limit; a limit order that does not
//!    cross rests behind the quantity already at its price.
//! 4. A resting order fills only through [`on_trade`](PaperVenue::on_trade).
//! 5. [`cancel`](ExecutionVenue::cancel) takes effect after the cancel latency;
//!    a cancel that is due before a pending order's acceptance removes it and
//!    emits [`VenueEvent::Canceled`] (never `Accepted`), so the order can never
//!    fill.
//!
//! # What the venue does not do
//!
//! It holds no positions or balances (D-041 (2)); the ledger owns them. It emits
//! [`FillDraft`]s, not ledger fills, so it cannot mint identifiers (D-041 (6)).
//! It never reads a clock: every method takes the instant it happens at.
//!
//! # Determinism
//!
//! All state is [`BTreeMap`]-based, every arithmetic step is checked, and the
//! event buffer is a plain vector, so equal call sequences produce equal event
//! vectors. There is no wall clock, no `HashMap` iteration and no saturating
//! arithmetic.

mod book;
mod fees;
mod latency;
mod matcher;

pub use book::BookStore;
pub use fees::{FEE_SCALE, FeeSchedule, SETTLEMENT_CURRENCY};
pub use latency::LatencyModel;

use std::collections::BTreeMap;

use ap_core::OrderId;
use ap_core::enums::{OrderSide, OrderType, TimeInForce};
use ap_core::money::{Money, Price, Qty};
use jiff::Timestamp;

use crate::venue::{
    Ack, ExecutionVenue, FeeDraft, FillDraft, L2Book, Level, Liquidity, OpenOrder, SubmitRequest,
    TradePrint, VenueError, VenueEvent,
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
    /// When a requested cancel becomes effective, if any.
    cancel_at: Option<Timestamp>,
    /// A replacement waiting for its effective instant, if any.
    amend: Option<Amendment>,
}

/// The kinds of queued action, in the order applied when their instants tie.
///
/// Acceptance comes first (an order must exist before it can be amended or
/// canceled), then an amendment, then a cancel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ActionKind {
    Accept,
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

    /// Applies one trade print to the resting orders of its instrument.
    ///
    /// Only accepted, resting limit orders on the same symbol react, and only
    /// when the order was already accepted at the print's instant: a print
    /// stamped before an order existed cannot fill it. Each eligible order
    /// fills at its own limit as a maker; the print's quantity is allocated
    /// across them in price priority (the most aggressive limit first, then
    /// order id), so one print never over-fills the tape.
    ///
    /// # Errors
    ///
    /// [`VenueError::InvalidQuantity`] when the print's quantity is not
    /// positive, [`VenueError::InvalidPrice`] when its price is not positive,
    /// and [`VenueError::Overflow`] when the resulting arithmetic leaves the
    /// exact range.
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
            let Some(order) = self.open.get_mut(&order_id) else {
                continue;
            };
            let Some(limit) = order.request.limit_price else {
                continue;
            };
            let outcome = matcher::fill_from_trade(
                order.request.side,
                limit,
                print.price,
                available,
                &mut order.queue_ahead,
                &mut order.remaining,
                &mut order.filled_qty,
            )?;
            let finished = order.remaining.is_zero();
            available = matcher::qty_sub(available, outcome.consumed, "trade quantity")?;
            if outcome.filled.is_positive() {
                self.push_fill(order_id, outcome.filled, limit, Liquidity::Maker, print.at)?;
            }
            if finished {
                self.open.remove(&order_id);
            }
        }
        Ok(())
    }

    /// Applies every queued action whose effective instant is at or before
    /// `now`, in effective order.
    ///
    /// Ties are broken by order id and then by action kind (accept, amend,
    /// cancel), so the order is total and deterministic. Events carry the
    /// instant the action became effective, not `now`: an action that was due
    /// earlier is stamped with its own instant even when a later `advance`
    /// applies it.
    ///
    /// This is the only way pending actions become visible. Calling it with an
    /// instant earlier than a queued action's leaves that action queued.
    ///
    /// # Errors
    ///
    /// [`VenueError::Overflow`] when an exact quantity or money computation
    /// inside an action leaves the representable range, or when a fill's fee
    /// cannot be represented. Actions applied before the failure stay applied,
    /// so a caller that sees an error must reconcile.
    pub fn advance(&mut self, now: Timestamp) -> Result<(), VenueError> {
        while let Some((due_at, order_id, kind)) = self.next_action(now) {
            match kind {
                ActionKind::Accept => self.apply_accept(order_id, due_at)?,
                ActionKind::Amend => self.apply_amend(order_id, due_at)?,
                ActionKind::Cancel => self.apply_cancel(order_id, due_at),
            }
        }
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
        }
        for (order_id, order) in &self.open {
            if let Some(cancel_at) = order.cancel_at {
                consider(cancel_at, *order_id, ActionKind::Cancel);
            }
            if let Some(amend) = &order.amend {
                consider(amend.at, *order_id, ActionKind::Amend);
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

    /// Matches a freshly accepted or amended order and rests what is left.
    fn activate(&mut self, order: &mut RestingOrder, at: Timestamp) -> Result<(), VenueError> {
        let symbol = order.request.symbol.clone();
        let Some(book) = self.book.latest(&symbol).cloned() else {
            return Err(VenueError::NoBook {
                symbol: symbol.clone(),
            });
        };
        let side = order.request.side;
        let limit = order.request.limit_price;
        let market = matches!(order.request.order_type, OrderType::Market);
        let levels: &[Level] = match side {
            OrderSide::Buy => &book.asks,
            _ => &book.bids,
        };
        let crosses = limit.is_some_and(|price| {
            levels.first().is_some_and(|best| match side {
                OrderSide::Buy => best.price <= price,
                _ => best.price >= price,
            })
        });
        if market || crosses {
            let fills = matcher::walk(levels, side, limit, order.remaining)?;
            for fill in fills {
                order.remaining = matcher::qty_sub(order.remaining, fill.qty, "order remaining")?;
                order.filled_qty = matcher::qty_add(order.filled_qty, fill.qty, "order filled")?;
                self.push_fill(order.order_id, fill.qty, fill.price, Liquidity::Taker, at)?;
            }
            if order.remaining.is_zero() {
                return Ok(());
            }
            if market || matches!(order.request.time_in_force, TimeInForce::Ioc) {
                self.events.push(VenueEvent::Expired {
                    order_id: order.order_id,
                    at,
                });
                return Ok(());
            }
            // The walk consumed every level at or through the limit, so the
            // remainder sits at the front of a level the book no longer shows.
            order.queue_ahead = Qty::ZERO;
            self.open.insert(order.order_id, order.clone());
            return Ok(());
        }
        if matches!(order.request.time_in_force, TimeInForce::Ioc) {
            self.events.push(VenueEvent::Expired {
                order_id: order.order_id,
                at,
            });
            return Ok(());
        }
        let Some(price) = limit else {
            return Err(VenueError::InvalidPrice {
                what: "limit order",
                price: None,
            });
        };
        order.queue_ahead = self.book.level_qty(&symbol, side, price);
        self.open.insert(order.order_id, order.clone());
        Ok(())
    }

    /// Appends one fill event with its exact fee.
    fn push_fill(
        &mut self,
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
        validate_request(&request)?;
        if self.pending.contains_key(&order_id) || self.open.contains_key(&order_id) {
            return Err(VenueError::DuplicateOrderId { order_id });
        }
        let duplicate = self
            .pending
            .values()
            .any(|pending| pending.request.client_order_id == request.client_order_id)
            || self
                .open
                .values()
                .any(|order| order.request.client_order_id == request.client_order_id);
        if duplicate {
            return Err(VenueError::DuplicateClientOrderId {
                client_order_id: request.client_order_id,
            });
        }
        if self.book.latest(&request.symbol).is_none() {
            return Err(VenueError::NoBook {
                symbol: request.symbol,
            });
        }
        let accepts_at = self.latency.accepts_at(at)?;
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
        validate_request(&request)?;
        let accepts_at = self.latency.accepts_at(at)?;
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
                qty: order.request.qty,
                filled_qty: order.filled_qty,
                remaining: order.remaining,
                limit_price: order.request.limit_price,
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

/// Validates the request shape a venue can execute in T10.
fn validate_request(request: &SubmitRequest) -> Result<(), VenueError> {
    if !request.qty.is_positive() {
        return Err(VenueError::InvalidQuantity {
            what: "order",
            qty: request.qty,
        });
    }
    match request.order_type {
        OrderType::Market => {}
        OrderType::Limit => {
            if !request.limit_price.is_some_and(|price| price.is_positive()) {
                return Err(VenueError::InvalidPrice {
                    what: "limit order",
                    price: request.limit_price,
                });
            }
        }
        other => {
            return Err(VenueError::UnsupportedOrderType { order_type: other });
        }
    }
    match request.time_in_force {
        TimeInForce::Gtc | TimeInForce::Ioc => {}
        other => {
            return Err(VenueError::UnsupportedTimeInForce {
                time_in_force: other,
            });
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
