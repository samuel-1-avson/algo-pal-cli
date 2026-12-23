//! The order book kept from Hyperliquid's `l2` channel (B-85).
//!
//! The channel sends one full image and then, about twice a second, only what
//! changed. A change names the levels it removes by their position in the book
//! before it, so each one makes sense only on top of the one before.
//!
//! Nothing in a change says that an earlier one is missing: there is no sequence
//! number and no checksum. The `l2Book` channel makes up for that. Every 18
//! seconds it sends the full book of one block, and that is exactly the book the
//! changes up to that block lead to (308 of 308 compared on 2026-12-23).
//!
//! # Invariants
//!
//! - A change that does not fit the book, or a book that is not the venue's full
//!   book of the same block, gives the book up: nothing more is published from
//!   it until the venue sends a new image.
//! - A new image is asked for at most once per full book, so a channel that
//!   changes its meaning cannot make the adapter flood the venue.

use std::collections::BTreeMap;

use ap_core::Price;
use jiff::Timestamp;

use crate::types::{BookLevel, BookSnapshot};

/// What one `l2` message changes, bids first.
#[derive(Debug)]
pub(super) struct BookChange {
    /// Venue time of the block that the changed book belongs to.
    pub(super) time: Timestamp,
    /// Positions, in the book before this change, of the levels that are gone.
    pub(super) removed: [Vec<usize>; 2],
    /// Levels that are new or have another quantity.
    pub(super) set: [Vec<BookLevel>; 2],
}

/// The books of one connection, by symbol.
#[derive(Debug, Default)]
pub(super) struct KeptBooks {
    by_symbol: BTreeMap<String, Kept>,
}

/// One symbol's book.
#[derive(Debug)]
struct Kept {
    /// The book, or `None` from when it was given up until the next image.
    book: Option<BookSnapshot>,
    /// A full book of a later block that differs from `book`. The change that
    /// leads to it should come next.
    ahead: Option<BookSnapshot>,
    /// Whether the venue should be asked for a new image.
    wanted: bool,
    /// Whether a full book has come since a new image was last asked for.
    may_ask: bool,
}

impl Kept {
    fn give_up(&mut self) {
        self.wanted |= self.book.is_some();
        self.book = None;
        self.ahead = None;
    }

    /// Gives up a book that differs from the venue's full one.
    fn give_up_wrong(&mut self, symbol: &str) {
        tracing::warn!(
            symbol,
            "the hyperliquid book kept from l2 changes is not the venue's full book; \
             waiting for a new image"
        );
        self.give_up();
    }
}

impl KeptBooks {
    /// Starts to keep the book of a full `l2` image.
    pub(super) fn start(&mut self, image: BookSnapshot) {
        let may_ask = self
            .by_symbol
            .get(&image.symbol)
            .is_none_or(|kept| kept.may_ask);
        self.by_symbol.insert(
            image.symbol.clone(),
            Kept {
                book: Some(image),
                ahead: None,
                wanted: false,
                may_ask,
            },
        );
    }

    /// Applies a change and returns the book it leads to.
    ///
    /// `None` means that there is nothing to publish: the symbol waits for an
    /// image, a full book of a later block was published already, or the venue's
    /// full book of this block shows that an earlier change is missing.
    ///
    /// # Errors
    ///
    /// Says why the change does not fit the book, which is then given up.
    pub(super) fn change(
        &mut self,
        symbol: &str,
        change: BookChange,
        received_at: Timestamp,
    ) -> Result<Option<BookSnapshot>, &'static str> {
        let Some(kept) = self.by_symbol.get_mut(symbol) else {
            return Ok(None);
        };
        let Some(book) = kept.book.as_mut() else {
            return Ok(None);
        };
        if let Err(reason) = apply(book, change) {
            kept.give_up();
            return Err(reason);
        }
        book.received_at = received_at;
        if let Some(full) = kept
            .ahead
            .take_if(|full| full.venue_time <= book.venue_time)
        {
            if full.venue_time == book.venue_time && !same_levels(&full, book) {
                kept.give_up_wrong(symbol);
            }
        } else if kept.ahead.is_some() {
            return Ok(None);
        }
        Ok(kept.book.clone())
    }

    /// Compares the kept book with a full one from the `l2Book` channel, and
    /// returns whether the full one is news.
    pub(super) fn check(&mut self, full: &BookSnapshot) -> bool {
        let Some(kept) = self.by_symbol.get_mut(&full.symbol) else {
            return true;
        };
        kept.may_ask = true;
        let Some(book) = kept.book.as_ref() else {
            // The image that was asked for has not come.
            kept.wanted = true;
            return true;
        };
        if full.venue_time < book.venue_time {
            return false;
        }
        if same_levels(full, book) {
            kept.ahead = None;
        } else if full.venue_time == book.venue_time || kept.ahead.is_some() {
            // The same block, or no change since the last full book differed.
            kept.give_up_wrong(&full.symbol);
        } else {
            kept.ahead = Some(full.clone());
        }
        true
    }

    /// Gives every book up, after a message that could have been about any.
    pub(super) fn give_up_all(&mut self) {
        self.by_symbol.values_mut().for_each(Kept::give_up);
    }

    /// The symbols to ask the venue for a new image of. The caller asks at once.
    pub(super) fn take_wanted(&mut self) -> Vec<String> {
        self.by_symbol
            .iter_mut()
            .filter(|(_, kept)| kept.wanted && kept.may_ask)
            .map(|(symbol, kept)| {
                kept.wanted = false;
                kept.may_ask = false;
                symbol.clone()
            })
            .collect()
    }
}

/// Whether both books have the same prices and quantities. A change carries no
/// order counts, so those say nothing.
fn same_levels(one: &BookSnapshot, other: &BookSnapshot) -> bool {
    let same = |one: &[BookLevel], other: &[BookLevel]| {
        one.len() == other.len()
            && one
                .iter()
                .zip(other)
                .all(|(one, other)| one.price == other.price && one.qty == other.qty)
    };
    same(&one.bids, &other.bids) && same(&one.asks, &other.asks)
}

/// Applies `change` to `book`, or says why it does not fit.
fn apply(book: &mut BookSnapshot, change: BookChange) -> Result<(), &'static str> {
    if book.venue_time.is_some_and(|time| change.time < time) {
        return Err("an l2 change is older than the book it changes");
    }
    let [no_bids, no_asks] = change.removed;
    let [bids, asks] = change.set;
    apply_side(&mut book.bids, &no_bids, bids, |one, other| one > other)?;
    apply_side(&mut book.asks, &no_asks, asks, |one, other| one < other)?;
    book.venue_time = Some(change.time);
    Ok(())
}

/// Applies one side of a change. `better` orders the side, best price first.
fn apply_side(
    levels: &mut Vec<BookLevel>,
    removed: &[usize],
    set: Vec<BookLevel>,
    better: fn(Price, Price) -> bool,
) -> Result<(), &'static str> {
    let mut stays = vec![true; levels.len()];
    for position in removed {
        *stays
            .get_mut(*position)
            .ok_or("an l2 change removes a level that the book does not have")? = false;
    }
    let mut stays = stays.into_iter();
    levels.retain(|_| stays.next().unwrap_or(true));
    for level in set {
        let place = levels.partition_point(|kept| better(kept.price, level.price));
        match levels.get_mut(place) {
            Some(kept) if kept.price == level.price => *kept = level,
            _ => levels.insert(place, level),
        }
    }
    Ok(())
}
