//! `algopal book`: a provider order-book snapshot as a text ladder or JSON.
//!
//! Depth is validated against the venue's own limit before any request is sent:
//! Kraken returns at most 500 levels per side and Hyperliquid `l2Book` at most
//! 20. An empty side or a crossed book is a venue protocol error, never a
//! synthetic flat quote.

use ap_data::{BookLevel, BookSnapshot};
use serde_json::{Value, json};

use super::{Provider, ProviderSet, canonical_symbol};
use crate::cli::BookArgs;
use crate::error::CliError;
use crate::output::{Outcome, Output};

/// Run `algopal book`.
///
/// # Errors
///
/// Returns a typed error for an unknown symbol, provider, or depth, and the
/// mapped venue error when the public endpoint fails.
pub async fn run(args: &BookArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let depth = usize::from(args.depth);
    if depth == 0 {
        return Err(CliError::validation("depth", "must be at least 1"));
    }

    let symbol = canonical_symbol(&args.symbol);
    let provider = ProviderSet::resolve(&symbol, args.provider)?;
    let providers = ProviderSet::from_env()?;
    let book = providers.book(provider, &symbol, depth).await?;

    out.text(&format!(
        "BOOK {} on {} at {} ({} bids / {} asks)",
        book.symbol,
        provider.as_str(),
        book.received_at,
        book.bid_depth(),
        book.ask_depth()
    ))?;
    out.text("ASKS")?;
    for level in book.asks.iter().rev() {
        out.text(&level_line(level))?;
    }
    out.text("BIDS")?;
    for level in &book.bids {
        out.text(&level_line(level))?;
    }

    Ok(Outcome::Done {
        data: book_json(&book, provider),
    })
}

/// One aligned ladder row.
fn level_line(level: &BookLevel) -> String {
    format!("  {:>14}  {:>16}", level.price, level.qty)
}

/// The machine payload: both sides in canonical best-first order.
fn book_json(book: &BookSnapshot, provider: Provider) -> Value {
    json!({
        "symbol": book.symbol,
        "venue": provider.as_str(),
        "receivedAt": book.received_at.to_string(),
        "venueTime": book.venue_time.map(|time| time.to_string()),
        "bids": levels_json(&book.bids),
        "asks": levels_json(&book.asks),
    })
}

/// Renders one side of the book.
fn levels_json(levels: &[BookLevel]) -> Vec<Value> {
    levels
        .iter()
        .map(|level| {
            json!({
                "price": level.price,
                "qty": level.qty,
                "orders": level.orders,
            })
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use ap_core::enums::ProviderId;
    use ap_core::{Price, Qty};
    use jiff::Timestamp;

    use super::{Provider, book_json};
    use ap_data::{BookLevel, BookSnapshot};

    fn level(price: &str, qty: &str) -> BookLevel {
        BookLevel::new(Price::try_from(price).unwrap(), Qty::try_from(qty).unwrap())
    }

    fn book() -> BookSnapshot {
        BookSnapshot::new(
            "BTC/USD",
            ProviderId::Kraken,
            vec![level("60000", "1"), level("59999", "2")],
            vec![level("60002", "3"), level("60001", "4")],
            None,
            Timestamp::from_millisecond(1_767_225_600_000).unwrap(),
            None,
        )
    }

    #[test]
    fn json_keeps_best_levels_first() {
        let json = book_json(&book(), Provider::Kraken);

        assert_eq!(json["symbol"], "BTC/USD");
        assert_eq!(json["venue"], "KRAKEN");
        assert_eq!(json["bids"][0]["price"], "60000");
        assert_eq!(json["asks"][0]["price"], "60001");
        assert!(json["receivedAt"].is_string());
    }
}
