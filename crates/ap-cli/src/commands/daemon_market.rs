//! `market.quote` and `market.candles`: the price that the daemon has, and the bars that
//! are stored.
//!
//! Neither needs the lock of the trading loop. A quote comes from the table beside the
//! ledger, and bars come from the files of the history, with a bound on the work.

use std::fmt::Display;
use std::path::Path;

use ap_api::ipc::RpcError;
use ap_api::{MarketCandlesParams, MarketCandlesResponse, MarketQuoteParams, MarketQuoteResponse};
use ap_data::{HistoryError, HistoryQuery, HistoryStore, PageEnd, SqlLimits};
use jiff::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::backtest::candle_from_bar;
use super::canonical_symbol;
use super::ledger::{StoreQuotes, now_ms};

/// The most bars of one answer.
const MOST: usize = 200;
/// The bars of an answer when a client does not say how many it wants.
const USUAL: usize = 50;
/// How long one look at the files may take, whatever the configuration allows: a client
/// stops waiting after [`ap_api::monitor::READ_LIMIT`].
const TIME_LIMIT_MS: u64 = 4_000;

/// The recorded price of the symbol that `params` name.
pub(super) fn quote(quotes: &StoreQuotes, params: &Value) -> Result<Value, RpcError> {
    let request: MarketQuoteParams = parsed(params)?;
    let mut response = MarketQuoteResponse {
        symbol: canonical_symbol(&request.symbol),
        price: None,
        price_at: None,
        age_ms: None,
        bid: None,
        ask: None,
        book_at: None,
    };
    if let Some((quote, published_at)) = quotes.recorded(&response.symbol) {
        let age = now_ms().as_millisecond() - quote.timestamp.as_millisecond();
        response.price = quote.price;
        response.price_at = Some(quote.timestamp);
        response.age_ms = Some(u64::try_from(age).unwrap_or(0));
        if published_at.is_some() {
            response.bid = quote.bid;
            response.ask = quote.ask;
            response.book_at = published_at;
        }
    }
    document(&response)
}

/// The page of bars that `params` ask for, out of the store at `history`.
///
/// A daemon without a history has no bars. That is an answer, as it is for a store
/// that has none of the symbol.
pub(super) fn candles(
    history: Option<&Path>,
    limits: SqlLimits,
    params: &Value,
) -> Result<Value, RpcError> {
    let request: MarketCandlesParams = parsed(params)?;
    let limit = request.limit.unwrap_or(USUAL);
    if !(1..=MOST).contains(&limit) {
        return Err(invalid(format!("`limit` has to be from 1 to {MOST}")));
    }
    if let (Some(start), Some(end)) = (request.start, request.end)
        && end <= start
    {
        return Err(invalid("`end` has to be after `start`"));
    }

    let as_of = now_ms();
    let symbol = canonical_symbol(&request.symbol);
    // A bar that is still open has no close yet.
    let end = request.end.map_or(as_of, |end| end.min(as_of));
    let start = request.start.unwrap_or(Timestamp::MIN);
    let mut found = None;
    if let Some(history) = history
        && start < end
    {
        // One bar more than asked for says where the next page begins.
        let (from, bars) = match request.start {
            Some(_) => (PageEnd::Oldest, limit + 1),
            None => (PageEnd::Newest, limit),
        };
        let mut query = HistoryQuery::new(&symbol, request.timeframe, start, end).with_limit(bars);
        query.venue = request.venue;
        let limits = SqlLimits {
            timeout_ms: limits.timeout_ms.min(TIME_LIMIT_MS),
            ..limits
        };
        let store = HistoryStore::new(history).with_sql_limits(limits);
        found = store.page(&query, from).map_err(|error| match error {
            HistoryError::InvalidQuery { .. } => invalid(error),
            error => RpcError::domain(error.to_string()),
        })?;
    }
    let (venue, bars) = found.map_or((None, Vec::new()), |series| {
        (Some(series.venue), series.bars)
    });
    document(&MarketCandlesResponse {
        symbol,
        timeframe: request.timeframe,
        venue,
        next_start: bars.get(limit).map(|bar| bar.open_time),
        candles: bars.iter().take(limit).map(candle_from_bar).collect(),
        as_of,
    })
}

fn parsed<T: DeserializeOwned>(params: &Value) -> Result<T, RpcError> {
    serde_json::from_value(params.clone()).map_err(invalid)
}

fn document(response: &impl Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(response).map_err(|error| RpcError::internal(error.to_string()))
}

fn invalid(what: impl Display) -> RpcError {
    RpcError::invalid_params(what.to_string())
}
