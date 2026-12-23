//! The order book a venue publishes, kept for the paper venue (AP-016).
//!
//! From Hyperliquid comes a whole image each time. Kraken sends one image and then
//! only what changed. [`Depth`] turns both into the [`L2Book`] the paper venue
//! trades against.

use ap_data::{BookDelta, BookLevel, BookSnapshot};
use ap_oms::{L2Book, Level};
use jiff::{SignedDuration, Timestamp};

/// How long a published book stands for the market.
///
/// A venue sends a book that changes about twice a second, and says nothing about
/// one that does not: Hyperliquid repeats it every 18 seconds. A book older than
/// this comes from before a gap in the feed, and filling against it would trade in
/// a market that has gone.
const MAX_AGE: SignedDuration = SignedDuration::from_secs(30);

/// The latest book of one instrument.
#[derive(Debug, Clone)]
pub struct Depth {
    book: L2Book,
    /// Levels a side the venue keeps up to date. One that a change pushes
    /// further out is no longer maintained, so it is dropped.
    levels: usize,
}

impl Depth {
    /// The book in a full image.
    #[must_use]
    pub fn from_image(image: &BookSnapshot) -> Self {
        let mut depth = Self {
            book: L2Book {
                symbol: image.symbol.clone(),
                bids: Vec::with_capacity(image.bids.len()),
                asks: Vec::with_capacity(image.asks.len()),
                at: image.received_at,
            },
            levels: image.bids.len().max(image.asks.len()),
        };
        depth.change(&image.bids, &image.asks);
        depth
    }

    /// Applies what changed since the last image or change.
    pub fn apply(&mut self, change: &BookDelta) {
        self.change(&change.bids, &change.asks);
        self.book.at = change.received_at;
    }

    fn change(&mut self, bids: &[BookLevel], asks: &[BookLevel]) {
        apply_side(&mut self.book.bids, bids, true);
        apply_side(&mut self.book.asks, asks, false);
        self.book.bids.truncate(self.levels);
        self.book.asks.truncate(self.levels);
    }

    /// When the venue last said what the book is.
    #[must_use]
    pub const fn published_at(&self) -> Timestamp {
        self.book.at
    }

    /// The book, if an order at `now` can trade against it: recent, with both
    /// sides, and not crossed halfway through an update.
    #[must_use]
    pub fn tradable(&self, now: Timestamp) -> Option<&L2Book> {
        let (bid, ask) = (self.book.bids.first()?, self.book.asks.first()?);
        let recent = now.duration_since(self.book.at) <= MAX_AGE;
        (recent && bid.price < ask.price).then_some(&self.book)
    }
}

/// Applies `changes` to one side, which stays sorted best first. A zero quantity
/// removes the price.
fn apply_side(levels: &mut Vec<Level>, changes: &[BookLevel], highest_first: bool) {
    for change in changes {
        levels.retain(|level| level.price != change.price);
        if !change.qty.is_positive() || !change.price.is_positive() {
            continue;
        }
        let place = levels.partition_point(|level| {
            if highest_first {
                level.price > change.price
            } else {
                level.price < change.price
            }
        });
        levels.insert(
            place,
            Level {
                price: change.price,
                qty: change.qty,
            },
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Arc;

    use ap_core::SimClock;
    use ap_core::enums::ProviderId;
    use ap_data::MarketEvent;
    use ap_data::kraken::{WsChannels, WsMessageParser, book_checksum};

    use super::*;

    const NOW_MS: i64 = 1_796_904_000_000;

    fn instant(offset_ms: i64) -> Timestamp {
        Timestamp::from_millisecond(NOW_MS + offset_ms).unwrap()
    }

    fn level(price: &str, qty: &str) -> BookLevel {
        BookLevel::new(price.parse().unwrap(), qty.parse().unwrap())
    }

    fn image(bids: Vec<BookLevel>, asks: Vec<BookLevel>) -> BookSnapshot {
        BookSnapshot::new(
            "BTC/USD",
            ProviderId::Kraken,
            bids,
            asks,
            None,
            instant(0),
            None,
        )
    }

    fn change(bids: Vec<BookLevel>, asks: Vec<BookLevel>, at: i64) -> BookDelta {
        BookDelta {
            symbol: "BTC/USD".to_owned(),
            venue: ProviderId::Kraken,
            bids,
            asks,
            venue_time: None,
            received_at: instant(at),
            sequence: None,
        }
    }

    fn side(levels: &[Level]) -> Vec<(String, String)> {
        levels
            .iter()
            .map(|level| (level.price.to_string(), level.qty.to_string()))
            .collect()
    }

    fn rows(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(price, qty)| ((*price).to_owned(), (*qty).to_owned()))
            .collect()
    }

    #[test]
    fn changes_keep_both_sides_sorted_and_inside_the_maintained_depth() {
        let mut depth = Depth::from_image(&image(
            vec![level("99", "1"), level("98", "2")],
            vec![level("101", "1"), level("102", "2")],
        ));
        depth.apply(&change(
            vec![level("98.5", "3"), level("99", "0")],
            vec![level("100.5", "4")],
            500,
        ));
        let book = depth.tradable(instant(500)).expect("tradable");
        assert_eq!(side(&book.bids), rows(&[("98.5", "3"), ("98", "2")]));
        // 102 was pushed out of the two levels the venue maintains.
        assert_eq!(side(&book.asks), rows(&[("100.5", "4"), ("101", "1")]));
        assert_eq!(book.at, instant(500));
    }

    #[test]
    fn an_old_one_sided_or_crossed_book_is_not_tradable() {
        let mut depth = Depth::from_image(&image(vec![level("99", "1")], vec![level("101", "1")]));
        // Hyperliquid repeats the book of a quiet market every 18.6 s at most.
        assert!(depth.tradable(instant(18_600)).is_some(), "unchanged");
        assert!(depth.tradable(instant(30_000)).is_some());
        assert!(depth.tradable(instant(30_001)).is_none(), "too old");

        depth.apply(&change(vec![level("101", "1")], Vec::new(), 100));
        assert!(depth.tradable(instant(100)).is_none(), "crossed");

        let one_sided = Depth::from_image(&image(Vec::new(), vec![level("101", "1")]));
        assert!(one_sided.tradable(instant(0)).is_none(), "one side only");
    }

    /// A recorded Kraken session: one image and four updates. Each frame carries
    /// the venue's own checksum of the book it results in, so the last one says
    /// whether this copy ended up the same.
    #[test]
    fn recorded_kraken_updates_build_the_book_the_venue_describes() {
        const LAST_CHECKSUM: u32 = 76_126_554;
        let frames = [
            include_str!("../../../ap-data/tests/fixtures/kraken_ws/book_snapshot_btc.json"),
            include_str!("../../../ap-data/tests/fixtures/kraken_ws/book_update_btc_1.json"),
            include_str!("../../../ap-data/tests/fixtures/kraken_ws/book_update_btc_2.json"),
            include_str!("../../../ap-data/tests/fixtures/kraken_ws/book_update_btc_3.json"),
            include_str!("../../../ap-data/tests/fixtures/kraken_ws/book_update_btc_4.json"),
        ];
        let mut parser = WsMessageParser::new(
            &["BTC/USD".to_owned()],
            &WsChannels::defaults(),
            Arc::new(SimClock::new(instant(0))),
        )
        .unwrap();
        let mut depth = None;
        for frame in frames {
            for event in parser.parse(frame).unwrap().events {
                match event {
                    MarketEvent::BookSnapshot(image) => depth = Some(Depth::from_image(&image)),
                    MarketEvent::BookDelta(change) => {
                        depth.as_mut().expect("an image first").apply(&change);
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        let depth = depth.expect("an image");
        let book = depth.tradable(instant(0)).expect("tradable");
        // Kraken writes BTC/USD with 1 and 8 decimals, and checksums the digits.
        let digits = |levels: &[Level]| -> Vec<(String, String)> {
            levels
                .iter()
                .map(|level| {
                    (
                        format!("{:.1}", level.price.amount()),
                        format!("{:.8}", level.qty.amount()),
                    )
                })
                .collect()
        };
        let (asks, bids) = (digits(&book.asks), digits(&book.bids));
        let asks: Vec<(&str, &str)> = asks.iter().map(|(p, q)| (&**p, &**q)).collect();
        let bids: Vec<(&str, &str)> = bids.iter().map(|(p, q)| (&**p, &**q)).collect();
        assert_eq!(book_checksum(&asks, &bids).unwrap(), LAST_CHECKSUM);
    }
}
