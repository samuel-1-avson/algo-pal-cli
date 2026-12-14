//! The paper venue's view of the market: the latest [`L2Book`] per instrument.
//!
//! The store is a pure, deterministic map. It validates every book before it
//! accepts it, keeps the newest snapshot per symbol, and answers the three
//! questions the matcher asks: what is the best bid, what is the best ask, and
//! how much quantity sits at a given price level. It never consumes trades
//! itself; [`PaperVenue`](super::PaperVenue) hands each
//! [`TradePrint`](crate::venue::TradePrint) to the matcher.
//!
//! # Depth is consumed
//!
//! What one paper order takes from a level is gone for the next one, until the
//! market publishes a later snapshot (AP-016). A paper order leaves no trace in
//! the real market, so a later snapshot shows everything that is there again. The
//! assumption is that the liquidity an order takes is replaced by the time the
//! next snapshot arrives, which flatters an account that trades a large part of
//! the visible depth many times a second.

use std::collections::BTreeMap;

use ap_core::enums::OrderSide;
use ap_core::money::{Price, Qty};
use jiff::Timestamp;

use crate::venue::{L2Book, Level, VenueError};

use super::matcher::qty_sub;

/// One stored snapshot and when the venue received it.
#[derive(Debug, Clone)]
struct StoredBook {
    /// The snapshot as the market published it.
    shown: L2Book,
    /// What the venue's own orders left of it.
    left: L2Book,
    received_at: Timestamp,
}

/// The latest book per instrument, with staleness rejection.
///
/// A book is accepted only when it is well formed and stamped no earlier than
/// the stored one. A stale or malformed book leaves the stored snapshot
/// untouched, so the matcher never runs against an old or impossible market.
#[derive(Debug, Clone, Default)]
pub struct BookStore {
    books: BTreeMap<String, StoredBook>,
}

impl BookStore {
    /// An empty store with no books.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates `book` and, when it is the newest, stores it.
    ///
    /// `received_at` is the venue's arrival stamp. It is retained for freshness
    /// queries ([`received_at`](Self::received_at)) and does not take part in
    /// matching; the staleness rule compares the books' own [`L2Book::at`]
    /// stamps.
    ///
    /// Delivering the stored snapshot again changes nothing: the depth that
    /// orders already took from it stays taken. A different snapshot with the
    /// same stamp replaces it.
    ///
    /// # Errors
    ///
    /// [`VenueError::MalformedBook`] when a level is not positive, the bids are
    /// not strictly decreasing, the asks are not strictly increasing, or the
    /// book is crossed (best bid at or above best ask). [`VenueError::StaleBook`]
    /// when the incoming book is older than the stored one.
    pub fn apply_book(&mut self, book: L2Book, received_at: Timestamp) -> Result<(), VenueError> {
        validate(&book)?;
        if let Some(stored) = self.books.get_mut(&book.symbol) {
            if book.at < stored.shown.at {
                return Err(VenueError::StaleBook {
                    symbol: book.symbol,
                    incoming_at: book.at,
                    latest_at: stored.shown.at,
                });
            }
            if book == stored.shown {
                stored.received_at = received_at;
                return Ok(());
            }
        }
        self.books.insert(
            book.symbol.clone(),
            StoredBook {
                left: book.clone(),
                shown: book,
                received_at,
            },
        );
        Ok(())
    }

    /// Removes what a `side` order took at `price` from the side it traded
    /// against. A price that is not on the book leaves it unchanged.
    ///
    /// # Errors
    ///
    /// [`VenueError::Overflow`] when the arithmetic leaves the exact range.
    pub(super) fn take(
        &mut self,
        symbol: &str,
        side: OrderSide,
        price: Price,
        qty: Qty,
    ) -> Result<(), VenueError> {
        let Some(stored) = self.books.get_mut(symbol) else {
            return Ok(());
        };
        let levels = match side {
            OrderSide::Buy => &mut stored.left.asks,
            _ => &mut stored.left.bids,
        };
        if let Some(level) = levels.iter_mut().find(|level| level.price == price) {
            level.qty = qty_sub(level.qty, qty, "book depth")?;
        }
        levels.retain(|level| level.qty.is_positive());
        Ok(())
    }

    /// The stored book for `symbol`, less what orders have taken from it.
    #[must_use]
    pub fn latest(&self, symbol: &str) -> Option<&L2Book> {
        self.books.get(symbol).map(|stored| &stored.left)
    }

    /// When the store last accepted a book for `symbol`.
    #[must_use]
    pub fn received_at(&self, symbol: &str) -> Option<Timestamp> {
        self.books.get(symbol).map(|stored| stored.received_at)
    }

    /// The best (highest) bid for `symbol`.
    #[must_use]
    pub fn best_bid(&self, symbol: &str) -> Option<Level> {
        self.latest(symbol)
            .and_then(|book| book.bids.first())
            .copied()
    }

    /// The best (lowest) ask for `symbol`.
    #[must_use]
    pub fn best_ask(&self, symbol: &str) -> Option<Level> {
        self.latest(symbol)
            .and_then(|book| book.asks.first())
            .copied()
    }

    /// The quantity resting at `price` on the side a resting `side` order
    /// belongs to: the bid side for a buy, the ask side otherwise.
    ///
    /// A price that is not on the book has zero quantity at it.
    #[must_use]
    pub fn level_qty(&self, symbol: &str, side: OrderSide, price: Price) -> Qty {
        let Some(book) = self.latest(symbol) else {
            return Qty::ZERO;
        };
        let levels = match side {
            OrderSide::Buy => &book.bids,
            // `OrderSide` is non-exhaustive. T10 knows buy and sell; a future
            // side is treated as sell-like (the ask side) rather than silently
            // reading the bid side.
            _ => &book.asks,
        };
        levels
            .iter()
            .find(|level| level.price == price)
            .map_or(Qty::ZERO, |level| level.qty)
    }
}

/// Validates a whole book.
fn validate(book: &L2Book) -> Result<(), VenueError> {
    validate_levels(
        &book.symbol,
        &book.bids,
        true,
        "bids must be ordered best first with strictly decreasing prices",
    )?;
    validate_levels(
        &book.symbol,
        &book.asks,
        false,
        "asks must be ordered best first with strictly increasing prices",
    )?;
    if let (Some(bid), Some(ask)) = (book.bids.first(), book.asks.first())
        && bid.price >= ask.price
    {
        return Err(VenueError::MalformedBook {
            symbol: book.symbol.clone(),
            reason: "the book is crossed: the best bid is at or above the best ask",
        });
    }
    Ok(())
}

/// Validates one side: positive levels in the required order.
fn validate_levels(
    symbol: &str,
    levels: &[Level],
    descending: bool,
    order_reason: &'static str,
) -> Result<(), VenueError> {
    for level in levels {
        if !level.price.is_positive() {
            return Err(VenueError::MalformedBook {
                symbol: symbol.to_owned(),
                reason: "every level price must be strictly positive",
            });
        }
        if !level.qty.is_positive() {
            return Err(VenueError::MalformedBook {
                symbol: symbol.to_owned(),
                reason: "every level quantity must be strictly positive",
            });
        }
    }
    let ordered = levels.windows(2).all(|pair| match pair {
        [left, right] => {
            if descending {
                left.price > right.price
            } else {
                left.price < right.price
            }
        }
        _ => true,
    });
    if !ordered {
        return Err(VenueError::MalformedBook {
            symbol: symbol.to_owned(),
            reason: order_reason,
        });
    }
    Ok(())
}
