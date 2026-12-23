//! The execution venue boundary: requests, acknowledgements, fills and errors.
//!
//! A venue turns an [`SubmitRequest`] into zero or more [`VenueEvent`]s. It is
//! deliberately small and synchronous (D-041 (1)): the caller supplies the
//! [`OrderId`] (the ledger owns identifiers), every call carries the instant it
//! happens at, and the venue never reads a clock. `ap-oms` has no async runtime
//! and no venue implementation spawns one.
//!
//! # The venue is not the book of record
//!
//! Positions, cash and balances live in the ledger (D-038; `AGENTS.md` rule 6,
//! one writer). The trait therefore has no `positions` or `balances` methods, a
//! documented deviation from the `ExecutionVenue` sketch in
//! `TARGET_ARCHITECTURE.md` §6.7 (D-041 (2)). A venue owns exactly four things:
//! open orders, acknowledgements, cancels and fills. Network venues in P8
//! reconcile their account state against the ledger instead of becoming a
//! second writer.
//!
//! # Drafts, not ledger identifiers
//!
//! A fill is a [`FillDraft`], never a ledger [`Fill`](ap_core::types::Fill).
//! The venue cannot mint a [`FillId`](ap_core::FillId) that could collide with
//! the event log; T13 assigns identifiers and appends the events (D-041 (6)).
//!
//! # Determinism
//!
//! Every type here is plain data compared by value, and every implementation
//! must be deterministic: the same sequence of calls produces the same events,
//! in the same order, with no wall-clock or hash-order input.

use ap_core::OrderId;
use ap_core::enums::{OrderSide, OrderType, TimeInForce};
use ap_core::ledger::BookId;
use ap_core::money::{Money, Price, Qty};
use jiff::Timestamp;

/// One price level of an [`L2Book`].
///
/// Both the price and the quantity must be strictly positive; a venue rejects
/// a book containing a non-positive level with [`VenueError::MalformedBook`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    /// The level's price.
    pub price: Price,
    /// The quantity resting at [`price`](Self::price).
    pub qty: Qty,
}

/// A level-2 snapshot of one instrument at one instant.
///
/// Both sides are best first: `bids` must be strictly decreasing in price and
/// `asks` strictly increasing. A venue rejects a misordered, non-positive or
/// crossed book (best bid at or above best ask) with
/// [`VenueError::MalformedBook`] rather than matching against it.
///
/// An empty side is valid but offers no liquidity, so a market order against an
/// empty book simply expires unfilled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L2Book {
    /// The instrument the book describes.
    pub symbol: String,
    /// Bids, best (highest) first.
    pub bids: Vec<Level>,
    /// Asks, best (lowest) first.
    pub asks: Vec<Level>,
    /// The instant the venue stamped the snapshot.
    pub at: Timestamp,
}

/// One trade printed by the venue: the tape a resting order reacts to.
///
/// A print is the only thing that fills a resting limit order (D-041 (3));
/// nothing fills because a poll happened (audit H1). The price and quantity
/// must be strictly positive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradePrint {
    /// The instrument that traded.
    pub symbol: String,
    /// The price the trade printed at.
    pub price: Price,
    /// The size that traded.
    pub qty: Qty,
    /// The instant the venue stamped the print.
    pub at: Timestamp,
}

/// How far a trailing stop trails the most favourable print.
///
/// The distance is a whole number of basis points of the extreme print, not an
/// absolute price offset: a distance travels unchanged across instruments and
/// price levels. `distance_bps` must be strictly between zero and `10_000`; a
/// zero distance would trigger on the print that set the extreme, and a
/// distance of `10_000` would put a sell trigger at zero.
///
/// A trailing stop is a [`OrderType::StopLoss`] with this field set and no
/// [`SubmitRequest::stop_price`]. The trigger is recomputed from the extreme
/// print only when a new extreme appears, so it moves in the favourable
/// direction only (D-042 (1)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TrailingStop {
    /// Distance from the extreme print, in basis points of that print.
    pub distance_bps: u32,
}

/// Which side of the spread a fill provided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Liquidity {
    /// The fill rested in the book before it traded; it earned the maker rate.
    Maker,
    /// The fill took liquidity from the book; it paid the taker rate.
    Taker,
}

/// The fee charged for one fill, before the ledger records it.
///
/// T13 turns this into a separate `FEE_CHARGED` entry; a fee is never netted
/// into the fill price (D-038, D-041 (4)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeeDraft {
    /// The exact fee, a non-negative amount in the venue's settlement currency.
    pub amount: Money,
    /// The rate the venue applied, in basis points of the fill notional.
    pub bps: u32,
    /// The liquidity side that set the rate.
    pub liquidity: Liquidity,
}

/// One execution against an order, as the venue saw it.
///
/// This is a draft: it carries no [`FillId`](ap_core::FillId) and no intent,
/// because the ledger owns those (D-041 (6)). A full fill produces a final
/// `Fill` event and no separate "filled" event; the ledger derives the filled
/// phase from the last fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FillDraft {
    /// The order that filled.
    pub order_id: OrderId,
    /// The quantity filled, strictly positive.
    pub qty: Qty,
    /// The price the fill happened at: a book level for a taker, the order's
    /// own limit for a maker.
    pub price: Price,
    /// The fee the venue charged for this fill.
    pub fee: FeeDraft,
    /// Whether the fill made or took liquidity.
    pub liquidity: Liquidity,
    /// The instant the fill happened.
    pub at: Timestamp,
}

/// Why a venue expired an order that still had quantity working.
///
/// The venue emits one [`VenueEvent::Expired`] per terminal expiry and the
/// reason says which rule ended the order. The ledger's own `ORDER_EXPIRED`
/// event carries no reason (D-042 (4)); this is the venue-side detail T13 may
/// log or drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ExpiryReason {
    /// A market order (or a triggered market stop) exhausted the book.
    NoLiquidity,
    /// An `IOC` order filled what the book offered and expired the remainder.
    IocRemainder,
    /// A `GTD` order reached its `expires_at` instant.
    GtdElapsed,
    /// A reduce-only order has no position left to close.
    NothingToReduce,
}

/// Something a venue did to an order.
///
/// The variants are the whole venue-side vocabulary. There is no `Filled`
/// event: the last [`Fill`](Self::Fill) of an order that reaches its quantity
/// is the fill, and the ledger derives the terminal phase from it (D-041 (6)).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VenueEvent {
    /// The venue accepted the order. Always the first event of a live order.
    Accepted {
        /// The order the caller submitted.
        order_id: OrderId,
        /// The venue's own identifier for the order.
        venue_order_id: String,
        /// The instant the acceptance became effective.
        at: Timestamp,
    },
    /// The venue refused the order after accepting it for processing.
    ///
    /// The paper venue decides the order's shape synchronously and returns a
    /// [`VenueError`] instead. It uses this variant for outcomes that need the
    /// book at acceptance: a `FOK` order whose whole quantity is unavailable
    /// ([`REASON_FOK_UNFILLABLE`]), a `POST_ONLY` order that would cross
    /// ([`REASON_WOULD_TAKE_LIQUIDITY`]), and a triggered stop that finds no
    /// book ([`REASON_NO_BOOK`]). An order whose execution fails, for example
    /// because its notional leaves the exact range, ends here too, with the
    /// error as its reason (AP-006).
    Rejected {
        /// The order the caller submitted.
        order_id: OrderId,
        /// Why the venue refused it: one of the `REASON_*` constants, or the
        /// [`VenueError`] that stopped its execution.
        reason: String,
        /// The instant of the rejection.
        at: Timestamp,
    },
    /// A cancel became effective and the order left the book.
    Canceled {
        /// The order that was canceled.
        order_id: OrderId,
        /// The instant the cancel became effective.
        at: Timestamp,
    },
    /// Some quantity executed.
    Fill(FillDraft),
    /// The order's time in force elapsed with quantity left, or a market
    /// order ran out of book. The order is terminal.
    Expired {
        /// The order that expired.
        order_id: OrderId,
        /// The instant the expiry became effective.
        at: Timestamp,
        /// Which rule ended the order.
        reason: ExpiryReason,
    },
}

/// The rejection reason for a `FOK` order whose whole quantity was not
/// available at acceptance.
pub const REASON_FOK_UNFILLABLE: &str = "FokUnfillable";

/// The rejection reason for a `POST_ONLY` order that would have taken
/// liquidity at acceptance.
pub const REASON_WOULD_TAKE_LIQUIDITY: &str = "WouldTakeLiquidity";

/// The rejection reason for a triggered stop with no book to execute against.
pub const REASON_NO_BOOK: &str = "NoBook";

/// An order that is live at the venue, as returned by
/// [`ExecutionVenue::open_orders`].
///
/// Orders that are submitted but not yet accepted are *not* listed: before
/// acceptance an order is not visible and cannot fill (D-041 (5)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenOrder {
    /// The order the caller submitted.
    pub order_id: OrderId,
    /// The venue's own identifier for the order.
    pub venue_order_id: String,
    /// The client-supplied idempotency key.
    pub client_order_id: String,
    /// The book the order belongs to.
    pub book: BookId,
    /// The instrument.
    pub symbol: String,
    /// Direction of the order.
    pub side: OrderSide,
    /// Execution instruction. A stop-limit order whose stop has triggered is a
    /// limit order; see [`stop_triggered`](Self::stop_triggered).
    pub order_type: OrderType,
    /// Whether this is a stop-limit order whose stop has triggered.
    pub stop_triggered: bool,
    /// The submitted quantity; never changes.
    pub qty: Qty,
    /// Quantity filled so far.
    pub filled_qty: Qty,
    /// Quantity still working (`qty - filled_qty`).
    pub remaining: Qty,
    /// The limit price of a resting order; `None` for a market order.
    pub limit_price: Option<Price>,
    /// The current trigger of an armed stop order, `None` otherwise.
    ///
    /// A fixed stop reports its submitted `stop_price` unchanged. A trailing
    /// stop reports the trigger derived from the extreme print seen since
    /// arming, and `None` until the first print establishes that extreme.
    pub stop_price: Option<Price>,
    /// The highest (sell) or lowest (buy) print seen since a trailing stop was
    /// armed; `None` for a fixed stop and for every non-stop order.
    pub trailing_extreme: Option<Price>,
    /// The trailing distance of a trailing stop, `None` for every other order.
    pub trailing_distance_bps: Option<u32>,
    /// When a `GTD` order expires; `None` for every other time in force.
    pub expires_at: Option<Timestamp>,
    /// The time in force the order rests under.
    pub time_in_force: TimeInForce,
    /// When the venue accepted the order.
    pub accepted_at: Timestamp,
    /// The estimated quantity ahead of the order at its price level, in the
    /// venue's queue-position approximation. Zero for an order at the front of
    /// its level. Only a trade at the limit consumes it.
    pub queue_ahead: Qty,
}

/// An order as submitted to a venue.
///
/// `qty` is the total quantity, not the remaining quantity.
///
/// The request vocabulary carries the three T11 additions (D-042):
///
/// - [`limit_price`](Self::limit_price) is required for
///   [`OrderType::Limit`] and [`OrderType::StopLimit`] and ignored for
///   [`OrderType::Market`];
/// - [`stop_price`](Self::stop_price) arms a [`OrderType::StopLoss`] or
///   [`OrderType::StopLimit`]; a trailing stop sets
///   [`trailing`](Self::trailing) instead and leaves `stop_price` empty;
/// - [`expires_at`](Self::expires_at) is required by [`TimeInForce::Gtd`] and
///   forbidden for every other time in force.
///
/// A request whose fields contradict its order type or time in force is
/// refused with [`VenueError::InvalidOrder`]. [`OrderType::Bracket`] and
/// [`OrderType::Twap`] stay [`VenueError::UnsupportedOrderType`] until T12.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitRequest {
    /// The client-supplied idempotency key.
    pub client_order_id: String,
    /// The book that owns the order.
    pub book: BookId,
    /// The instrument.
    pub symbol: String,
    /// Direction of the order.
    pub side: OrderSide,
    /// Execution instruction.
    pub order_type: OrderType,
    /// Total quantity, strictly positive.
    pub qty: Qty,
    /// The limit price for a limit or stop-limit order.
    pub limit_price: Option<Price>,
    /// The trigger price of a stop or stop-limit order.
    pub stop_price: Option<Price>,
    /// The trailing distance of a trailing stop (a `StopLoss` with no
    /// `stop_price`), `None` for every other order.
    pub trailing: Option<TrailingStop>,
    /// How long the order remains executable.
    pub time_in_force: TimeInForce,
    /// When a `GTD` order expires; `None` for every other time in force.
    pub expires_at: Option<Timestamp>,
    /// Whether the order may only close what its book holds. Such an order
    /// fills up to the position and then expires
    /// ([`ExpiryReason::NothingToReduce`]).
    pub reduce_only: bool,
}

/// The venue's answer to a submission.
///
/// The acknowledgement says when the order becomes visible, which is the
/// submission instant plus the venue's accept latency (D-041 (5)). Nothing can
/// fill before [`accepts_at`](Self::accepts_at).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ack {
    /// The order the caller submitted.
    pub order_id: OrderId,
    /// When the order becomes visible at the venue.
    pub accepts_at: Timestamp,
}

/// Why a venue refused an operation.
///
/// Every variant carries the context needed to explain the refusal: the order,
/// the symbol, the offending value. The venue state is unchanged when an
/// operation returns an error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VenueError {
    /// The venue does not execute this order type.
    ///
    /// T11 executes market, limit, stop-loss and stop-limit orders;
    /// [`OrderType::Bracket`] and [`OrderType::Twap`] wait for T12.
    #[error("the venue does not execute {order_type:?} orders yet")]
    UnsupportedOrderType {
        /// The refused order type.
        order_type: OrderType,
    },

    /// The venue does not recognise this time in force.
    ///
    /// T11 implements every known [`TimeInForce`]; this variant remains for a
    /// future variant that the paper venue cannot honour. A known time in
    /// force that contradicts the order type is [`VenueError::InvalidOrder`].
    #[error("the venue does not honour {time_in_force:?} yet")]
    UnsupportedTimeInForce {
        /// The refused time in force.
        time_in_force: TimeInForce,
    },

    /// The request's fields contradict its order type or time in force.
    ///
    /// Examples: a `StopLoss` without a trigger, a trailing stop that also
    /// carries a `stop_price`, a `GTD` order without `expires_at`, or an
    /// `expires_at` on a `GTC` order. The reason names the broken rule.
    #[error("invalid order: {reason}")]
    InvalidOrder {
        /// Which rule the request broke.
        reason: &'static str,
    },

    /// A book's levels are not positive, not ordered best first, or crossed.
    #[error("malformed {symbol} book: {reason}")]
    MalformedBook {
        /// The instrument whose book was refused.
        symbol: String,
        /// Which rule the book broke.
        reason: &'static str,
    },

    /// A book stamped earlier than the one the venue already holds.
    #[error(
        "the {symbol} book stamped {incoming_at} is older than the stored book stamped {latest_at}"
    )]
    StaleBook {
        /// The instrument whose book was refused.
        symbol: String,
        /// The stamp of the refused book.
        incoming_at: Timestamp,
        /// The stamp of the book the venue kept.
        latest_at: Timestamp,
    },

    /// No live order with that identifier.
    #[error("unknown or finished order {order_id}")]
    UnknownOrder {
        /// The order the caller named.
        order_id: OrderId,
    },

    /// The order identifier is already live at the venue.
    #[error("order {order_id} is already live at the venue")]
    DuplicateOrderId {
        /// The order the caller named.
        order_id: OrderId,
    },

    /// Another live order already uses the client order id.
    #[error("client order id {client_order_id:?} is already live at the venue")]
    DuplicateClientOrderId {
        /// The client order id that collided.
        client_order_id: String,
    },

    /// A quantity that must be strictly positive is zero or negative.
    #[error("{what} quantity {qty} is not positive")]
    InvalidQuantity {
        /// Which quantity, for example `order` or `trade print`.
        what: &'static str,
        /// The offending value.
        qty: Qty,
    },

    /// A price that must be strictly positive is absent, zero or negative.
    #[error("{what} needs a positive price, got {price:?}")]
    InvalidPrice {
        /// Which price, for example `limit order` or `trade print`.
        what: &'static str,
        /// The offending value; `None` when the price is missing altogether.
        price: Option<Price>,
    },

    /// The venue has no book for the symbol yet, so it cannot execute.
    #[error("no book for {symbol}; apply an L2 book before submitting")]
    NoBook {
        /// The instrument without a book.
        symbol: String,
    },

    /// The venue is not accepting orders (a halt or a session boundary).
    ///
    /// The T10 paper venue is always open and never returns this variant; it
    /// is reserved for the session handling T12 adds.
    #[error("the venue is not open for orders")]
    NotOpen,

    /// A replacement changes a field that identifies the order.
    #[error("order {order_id} cannot be replaced across its {field}")]
    ReplaceConflict {
        /// The order being replaced.
        order_id: OrderId,
        /// The immutable field the replacement tried to change.
        field: &'static str,
    },

    /// Checked arithmetic left its exact range.
    ///
    /// This covers decimal arithmetic outside the `rust_decimal` range (or with
    /// more than 18 fractional digits) and timestamp arithmetic outside the
    /// `jiff` range. The venue never saturates.
    #[error("{what} left the exact arithmetic range")]
    Overflow {
        /// Which computation overflowed.
        what: &'static str,
    },
}

/// A synchronous execution venue.
///
/// The caller owns time and identifiers: every method takes the [`OrderId`] the
/// ledger assigned and the [`Timestamp`] the action happens at, and the venue
/// never reads a clock. Implementations must be deterministic — the same call
/// sequence yields the same events in the same order — and must not hold
/// positions or balances (D-041 (2)).
///
/// The venue buffers the events its operations produce; [`drain`](Self::drain)
/// returns them in order and clears the buffer. Fill and cancel events are
/// *drafts*: the caller (T13) assigns ledger identifiers and appends them.
///
/// # Object safety
///
/// The trait is object safe, so the OMS can hold a `Box<dyn ExecutionVenue>`
/// and swap the paper venue for a testnet venue in P8.
pub trait ExecutionVenue {
    /// Submits one order.
    ///
    /// Validation is synchronous: an unsupported or contradictory order shape,
    /// a non-positive quantity, a missing limit or stop price, a duplicate
    /// client order id or a missing book returns an error and queues nothing.
    /// A valid request is queued for acceptance at the venue's accept latency
    /// and returned in [`Ack::accepts_at`]. A client order id is live while its
    /// order is pending or open; a finished order releases it.
    ///
    /// # Errors
    ///
    /// [`VenueError::UnsupportedOrderType`], [`VenueError::InvalidOrder`],
    /// [`VenueError::InvalidQuantity`], [`VenueError::InvalidPrice`],
    /// [`VenueError::DuplicateOrderId`],
    /// [`VenueError::DuplicateClientOrderId`], [`VenueError::NoBook`], and
    /// [`VenueError::Overflow`] when the accept instant is not representable.
    /// [`VenueError::UnsupportedTimeInForce`] remains for an unknown future
    /// time in force.
    fn submit(
        &mut self,
        request: SubmitRequest,
        order_id: OrderId,
        at: Timestamp,
    ) -> Result<Ack, VenueError>;

    /// Requests a cancel of a live order.
    ///
    /// The cancel becomes effective at the venue's cancel latency; until then
    /// the order can still fill. A second cancel for the same order keeps the
    /// earlier effective instant.
    ///
    /// # Errors
    ///
    /// [`VenueError::UnknownOrder`] when no order with that id is live (never
    /// submitted, filled, expired or already canceled), and
    /// [`VenueError::Overflow`] when the cancel instant is not representable.
    fn cancel(&mut self, order_id: OrderId, at: Timestamp) -> Result<(), VenueError>;

    /// Asks the venue to amend a live order, effective after the accept
    /// latency.
    ///
    /// The order keeps its [`OrderId`] and venue identifier; the replacement
    /// carries the new terms, and `request.qty` is the new **total** quantity,
    /// not the remaining one. A replacement cannot change the symbol, book,
    /// side or client order id of a live order
    /// ([`VenueError::ReplaceConflict`]), because those identify it.
    ///
    /// An amendment of a live order emits no `Accepted` or `Canceled` event:
    /// the order did not change phase, and T13 records the amendment itself.
    /// If the amended limit crosses the book at its effective instant, the
    /// order takes liquidity exactly like a fresh marketable limit and emits
    /// the resulting fills.
    ///
    /// # Errors
    ///
    /// The same validation as [`submit`](Self::submit), plus
    /// [`VenueError::UnknownOrder`] for a finished order,
    /// [`VenueError::ReplaceConflict`] for a change of identity, and
    /// [`VenueError::InvalidQuantity`] when the new quantity is below the
    /// already-filled quantity.
    fn replace(
        &mut self,
        order_id: OrderId,
        request: SubmitRequest,
        at: Timestamp,
    ) -> Result<Ack, VenueError>;

    /// The live orders, sorted by [`OrderId`].
    ///
    /// Submitted-but-unaccepted orders are absent; accepted and partially
    /// filled orders are present.
    #[must_use]
    fn open_orders(&self) -> Vec<OpenOrder>;

    /// Takes the buffered events in the order they happened and clears the
    /// buffer.
    #[must_use]
    fn drain(&mut self) -> Vec<VenueEvent>;
}
