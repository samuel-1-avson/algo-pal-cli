//! Prices and stored bars: what a host can ask for, and what of an answer it sees.

use ap_api::{
    METHOD_MARKET_CANDLES, METHOD_MARKET_QUOTE, MarketCandlesParams, MarketCandlesResponse,
    MarketQuoteParams, MarketQuoteResponse,
};
use ap_core::enums::{ProviderId, Timeframe};
use jiff::Timestamp;
use rmcp::model::JsonObject;
use serde_json::{Value, json};

use crate::arguments;
use crate::failure::Failure;
use crate::page::Page;

/// The lengths of a bar that the plan names (§9.2).
const TIMEFRAMES: [Timeframe; 6] = [
    Timeframe::M1,
    Timeframe::M5,
    Timeframe::M15,
    Timeframe::H1,
    Timeframe::H4,
    Timeframe::D1,
];

/// The venues that a bar can come from.
///
/// A cursor has the place of a venue in this list, so a new venue goes to its end. A
/// cursor has four bits for it.
const VENUES: [ProviderId; 7] = [
    ProviderId::Hyperliquid,
    ProviderId::Kraken,
    ProviderId::YahooFinance,
    ProviderId::EcbFrankfurter,
    ProviderId::OpenErApi,
    ProviderId::FxReference,
    ProviderId::Coinbase,
];

/// More milliseconds than there are from the earliest time to 1970, so that no time in a
/// cursor is below zero.
const BEFORE_1970: i64 = 1 << 49;

/// The title and the description of `market_quote`.
pub const QUOTE_WORDS: (&str, &str) = (
    "Price of a symbol",
    "The latest price that the daemon recorded for a symbol, when that was \
     (`priceAt`) and how old it is (`ageMs`). It can come from the feed of a venue, \
     from the owner by hand, or from before a restart, so look at its age. \
     `daemon_health` says whether the daemon listens to a venue (`feed`) and which \
     symbols have a price (`books`). `price` is null when there is none. `bid` and \
     `ask` are the best prices that a venue published at `bookAt`, and null when \
     there are none: the paper broker then assumes a spread of its own. Prices are \
     exact decimal texts in the quote currency of the symbol, and times are Unix \
     milliseconds. This tool reads and changes nothing.",
);

/// The title and the description of `market_bars`.
pub const BARS_WORDS: (&str, &str) = (
    "Stored price bars",
    "Closed price bars of a symbol that are stored on this computer, oldest first. \
     With `start` you get the bars from there on, page by page: go on until \
     `next_cursor` is null. Without `start` you get the newest `limit` bars before \
     `end`, and there is no next page. All bars of an answer come from the one \
     venue that it names; ask with `venue` for those of another. When `venue` is \
     null, nothing is stored that fits, and the owner can load prices with \
     `algopal data backfill`. The bar that goes on now is not in the answer, and a \
     bar can be missing, so compare the times: `time` is when a bar opened. Prices \
     are exact decimal texts in the quote currency, `volume` is in units of the \
     base currency, `trades` is null when the venue does not count them, and times \
     in the answer are Unix milliseconds. This tool reads and changes nothing.",
);

/// The schema of a symbol.
pub fn symbol() -> Value {
    json!({
        "type": "string",
        "pattern": arguments::SYMBOL,
        "examples": ["BTC/USD"],
        "description": "The market, as base and quote currency. `BTC` stands for `BTC/USD`.",
    })
}

/// The schema of the arguments for bars, without the symbol and those of a page.
pub fn properties() -> [(&'static str, Value); 4] {
    let time = |description: &str| {
        json!({
            "type": "string",
            "format": arguments::TIME,
            "examples": [arguments::A_TIME],
            "description": description,
        })
    };
    [
        (
            "timeframe",
            json!({
                "type": "string", "enum": TIMEFRAMES, "description": "The length of a bar.",
            }),
        ),
        (
            "venue",
            json!({
                "type": "string",
                "enum": VENUES,
                "description": "Only bars that this venue reported. Without it, the program \
                                takes one venue and names it.",
            }),
        ),
        (
            "start",
            time(
                "The first time at which a bar may open. Without it, you get the newest bars \
                 before `end`.",
            ),
        ),
        (
            "end",
            time("The time by which a bar has to be over. Without it, now."),
        ),
    ]
}

/// What the daemon is asked for the price of a symbol.
pub fn quote_question(arguments: &JsonObject) -> Result<MarketQuoteParams, Failure> {
    let symbol = named(arguments, "symbol")?;
    Ok(MarketQuoteParams { symbol })
}

/// What a host gets of the daemon's `answer` about a price.
pub fn quote(answer: JsonObject) -> Result<Value, Failure> {
    let quote: MarketQuoteResponse = serde_json::from_value(Value::Object(answer))
        .map_err(|error| Failure::strange(format!("{METHOD_MARKET_QUOTE}: {error}")))?;
    Ok(json!({
        "symbol": quote.symbol,
        "price": quote.price,
        "priceAt": quote.price_at.map(Timestamp::as_millisecond),
        "ageMs": quote.age_ms,
        "bid": quote.bid,
        "ask": quote.ask,
        "bookAt": quote.book_at.map(Timestamp::as_millisecond),
    }))
}

/// What the daemon is asked for `page` and the checked `arguments`.
///
/// The first page decides which venue the bars come from. The cursor has it, so that the
/// next pages stay with it, whatever is stored meanwhile.
pub fn bars_question(page: &Page, arguments: &JsonObject) -> Result<MarketCandlesParams, Failure> {
    let time = |name: &str| {
        let text = arguments.get(name).and_then(Value::as_str);
        text.and_then(|text| text.parse::<Timestamp>().ok())
    };
    let word = |name: &str| arguments.get(name).cloned();
    let (mut start, end) = (time("start"), time("end"));
    if let (Some(start), Some(end)) = (start, end)
        && end <= start
    {
        return Err(Failure::invalid("`end` has to be after `start`"));
    }
    let mut venue: Option<ProviderId> =
        word("venue").and_then(|venue| serde_json::from_value(venue).ok());
    if arguments.contains_key("cursor") {
        let (at, of) = place(page.first).ok_or_else(Page::unknown)?;
        let fits = start.is_some_and(|start| start <= at)
            && end.is_none_or(|end| at < end)
            && venue.is_none_or(|venue| venue == of);
        if !fits {
            return Err(Page::unknown());
        }
        (start, venue) = (Some(at), Some(of));
    }
    Ok(MarketCandlesParams {
        symbol: named(arguments, "symbol")?,
        timeframe: word("timeframe")
            .and_then(|timeframe| serde_json::from_value(timeframe).ok())
            .ok_or_else(|| Failure::invalid("`timeframe` is missing"))?,
        venue,
        start,
        end,
        limit: usize::try_from(page.rows).ok(),
    })
}

/// What a host gets of the daemon's `answer` about bars.
pub fn bars(page: &Page, answer: JsonObject) -> Result<Value, Failure> {
    let strange = |why: String| Failure::strange(format!("{METHOD_MARKET_CANDLES}: {why}"));
    let answer: MarketCandlesResponse = serde_json::from_value(Value::Object(answer))
        .map_err(|error| strange(error.to_string()))?;
    let next = answer.next_start.map(|at| {
        let next = answer.venue.and_then(|venue| position(at, venue));
        next.ok_or_else(|| strange(format!("no next page at {at} of {:?}", answer.venue)))
    });
    let bars: Vec<Value> = answer
        .candles
        .iter()
        .map(|bar| {
            json!({
                "time": bar.time.as_millisecond(),
                "open": bar.open,
                "high": bar.high,
                "low": bar.low,
                "close": bar.close,
                "volume": bar.volume,
                "trades": bar.trades,
            })
        })
        .collect();
    Ok(json!({
        "symbol": answer.symbol,
        "timeframe": answer.timeframe,
        "venue": answer.venue,
        "bars": bars,
        "asOf": answer.as_of.as_millisecond(),
        "next_cursor": next.transpose()?.map(|next| page.cursor(next)),
    }))
}

/// The text of the required argument `name`.
fn named(arguments: &JsonObject, name: &str) -> Result<String, Failure> {
    let text = arguments.get(name).and_then(Value::as_str);
    text.map(str::to_owned)
        .ok_or_else(|| Failure::invalid(format!("`{name}` is missing")))
}

/// The position of a page that begins with the bar that opens `at`, from `venue`.
fn position(at: Timestamp, venue: ProviderId) -> Option<u64> {
    let place = VENUES.iter().position(|it| *it == venue)?;
    let time = u64::try_from(at.as_millisecond() + BEFORE_1970).ok()?;
    Some((time << 4) | u64::try_from(place).ok()?)
}

/// What [`position`] was made of.
fn place(position: u64) -> Option<(Timestamp, ProviderId)> {
    let venue = VENUES.get(usize::try_from(position & 0xf).ok()?)?;
    let time = i64::try_from(position >> 4).ok()? - BEFORE_1970;
    Some((Timestamp::from_millisecond(time).ok()?, *venue))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use ap_core::enums::ProviderId;
    use jiff::Timestamp;
    use serde_json::json;

    use super::{VENUES, place, position};

    /// A venue that is missing here would make the bars of that venue a failure. The
    /// error for a wrong name has all the right ones, each in a pair of backticks.
    #[test]
    fn every_venue_has_a_place_in_a_cursor() {
        let wrong = serde_json::from_value::<ProviderId>(json!("?")).unwrap_err();
        let wrong = wrong.to_string();
        let known: Vec<&str> = wrong.split('`').skip(3).step_by(2).collect();
        assert_eq!(json!(VENUES), json!(known), "{wrong}");
        assert!(VENUES.len() <= 16);
    }

    /// A cursor that a host kept has to work in the next build too.
    #[test]
    fn a_position_is_the_same_in_every_build() {
        let at = Timestamp::from_millisecond(1_767_225_600_000).unwrap();
        assert_eq!(
            position(at, ProviderId::Coinbase),
            Some(0x20_19b7_6daa_8006)
        );
        let first = Timestamp::from_second(Timestamp::MIN.as_second()).unwrap();
        let last = Timestamp::from_second(Timestamp::MAX.as_second()).unwrap();
        for at in [first, at, last] {
            for venue in VENUES {
                let position = position(at, venue).unwrap();
                assert_eq!(place(position), Some((at, venue)));
            }
        }
        assert_eq!(place(7), None, "there is no such venue");
        assert_eq!(place(u64::MAX - 0xf), None, "there is no such time");
    }
}
