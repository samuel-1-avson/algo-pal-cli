//! Market data and the macro calendar, as the OMS service sees them.
//!
//! The service never fetches a quote itself. [`QuoteSource`] is the one door to
//! prices and books, so a paper run reads the live feed, a replay reads a
//! recorded one, and a test reads a script (D-049 (2)). [`BlackoutSource`] is
//! the same idea for the economic calendar the risk evaluator consults.
//!
//! Both traits are `Send + Sync + Debug`: the engine shares one implementation
//! with the market-data actor, and the service derives `Debug` so an operator
//! can inspect it. Implementations must be deterministic for a given call
//! sequence; a source that answers differently for the same instant makes a
//! replay unreproducible.

use ap_core::types::{EconomicEvent, MarketQuote};
use jiff::Timestamp;

use crate::venue::L2Book;

/// Why a [`QuoteSource`] could not answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum QuoteError {
    /// The feed is disconnected, stale beyond use, or refused the request.
    #[error("the {symbol} feed is unavailable: {reason}")]
    Unavailable {
        /// The instrument whose quote was requested.
        symbol: String,
        /// A short, non-secret explanation.
        reason: String,
    },
}

/// Prices, level-2 books and trade-independent market data for the service.
///
/// A missing quote is `Ok(None)`, not an error: the service turns that into
/// [`OmsError::NoQuote`](crate::service::error::OmsError::NoQuote). An error means the
/// source itself failed and must not be mistaken for an empty market.
pub trait QuoteSource: std::fmt::Debug + Send + Sync {
    /// The latest quote for `symbol`, or `None` when the source has none.
    ///
    /// # Errors
    ///
    /// [`QuoteError`] when the feed failed rather than simply having no quote.
    fn quote(&self, symbol: &str) -> Result<Option<MarketQuote>, QuoteError>;

    /// The latest level-2 book for `symbol`, or `None` when it has none.
    ///
    /// # Errors
    ///
    /// [`QuoteError`] when the feed failed rather than simply having no book.
    fn book(&self, symbol: &str) -> Result<Option<L2Book>, QuoteError>;
}

/// Why a [`BlackoutSource`] could not answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BlackoutError {
    /// The calendar is unavailable.
    #[error("the economic calendar is unavailable: {reason}")]
    Unavailable {
        /// A short, non-secret explanation.
        reason: String,
    },
}

/// The economic calendar the risk evaluator consults for a blackout window.
///
/// The default is [`NoCalendar`], which never answers: the window cannot be
/// switched on, and a ledger where it is on refuses new risk, because nothing
/// can show that the window is clear. A caller that has a calendar sets one, and
/// [`NoBlackout`] reports a clear one.
///
/// A source that knows its events to be out of date must fail, and say how old
/// they are, rather than return them: an old list looks like a clear one.
pub trait BlackoutSource: std::fmt::Debug + Send + Sync {
    /// The events the caller holds at `now`.
    ///
    /// The reference calendar drops events more than two hours in the past and
    /// keeps at most fourteen; a source owns that filtering, because the
    /// evaluator applies neither rule itself.
    ///
    /// # Errors
    ///
    /// [`BlackoutError`] when the calendar cannot be read.
    fn events(&self, now: Timestamp) -> Result<Vec<EconomicEvent>, BlackoutError>;
}

/// A [`BlackoutSource`] with no events, so no window is ever active. It is for
/// callers that know the calendar to be clear; it is not the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoBlackout;

impl BlackoutSource for NoBlackout {
    fn events(&self, _now: Timestamp) -> Result<Vec<EconomicEvent>, BlackoutError> {
        Ok(Vec::new())
    }
}

/// The default [`BlackoutSource`] of a service: no economic calendar is
/// configured. It is never consulted while the policy's blackout window is off.
/// While the window is on it refuses every order that adds risk, because an
/// unknown calendar cannot show that the window is clear (B-58 (b), D-057). An
/// order that only closes a position passes (D-180).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoCalendar;

impl BlackoutSource for NoCalendar {
    fn events(&self, _now: Timestamp) -> Result<Vec<EconomicEvent>, BlackoutError> {
        Err(BlackoutError::Unavailable {
            reason: "no economic calendar is configured".to_owned(),
        })
    }
}
