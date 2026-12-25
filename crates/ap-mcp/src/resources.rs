//! The resources of this server: what a host reads with `resources/read` (§8.1).
//!
//! A resource is a reading of the same daemon methods as the tools, under a URI of the
//! scheme `algopal://`. It decides nothing: each read asks the daemon with the key of
//! the client. The candles have the cursors of `market_bars`, so a cursor of one works
//! in the other. The tail keeps a cursor of its own: its pages go back from the newest
//! entry, and a cursor of `audit_query` counts rows forward.
//!
//! Readable are the resources in [`Resource::LISTED`] and those of the templates in
//! [`Resource::TEMPLATED`]. There is no resource for a backtest: a research run is kept
//! in memory by the daemon for the answer only, and no store of runs exists (`D-205`).

use ap_api::ipc::Endpoint;
use ap_api::{
    AuditQueryParams, METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS, METHOD_AUDIT_QUERY,
    McpClient,
};
use ap_strategy::StrategyId;
use rmcp::model::{self, JsonObject};
use serde_json::{Value, json};

use crate::arguments;
use crate::failure::{Failure, short};
use crate::history;
use crate::market;
use crate::page::{self, Page};
use crate::tools::{Daemon, ORDER_FIELDS, POSITION_FIELDS, Tool};

/// The scheme and the beginning of every URI of this server.
pub const PREFIX: &str = "algopal://";

/// What every resource holds: one JSON document.
pub const MIME: &str = "application/json";

/// The name under which the cursor of `algopal://audit/tail` is made.
const TAIL: &str = "audit_tail";

/// A resource that this server gives a host, or the template of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    /// The health of the daemon, as the tool `daemon_health` gives it.
    Health,
    /// The paper account, as the tool `portfolio_state` gives it.
    Portfolio,
    /// The open positions of the paper account.
    Positions,
    /// The orders of the paper account that are still working.
    OpenOrders,
    /// The newest entries of the ledger, page by page back in time.
    AuditTail,
    /// One built-in strategy, by its `id`.
    Strategy,
    /// The stored closed bars of a symbol and a timeframe.
    MarketCandles,
}

impl Resource {
    /// The resources that `resources/list` names, in that order.
    pub const LISTED: [Self; 5] = [
        Self::Health,
        Self::Portfolio,
        Self::Positions,
        Self::OpenOrders,
        Self::AuditTail,
    ];

    /// The resources that `resources/templates/list` names, in that order.
    pub const TEMPLATED: [Self; 2] = [Self::Strategy, Self::MarketCandles];

    /// The `name` of the resource.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Health => "daemon-health",
            Self::Portfolio => "portfolio",
            Self::Positions => "positions",
            Self::OpenOrders => "orders-open",
            Self::AuditTail => "audit-tail",
            Self::Strategy => "strategy",
            Self::MarketCandles => "market-candles",
        }
    }

    /// The `title` of the resource.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Health => "Health of the daemon",
            Self::Portfolio => "Paper account",
            Self::Positions => "Open positions",
            Self::OpenOrders => "Open orders",
            Self::AuditTail => "Newest entries of the ledger",
            Self::Strategy => "One built-in strategy",
            Self::MarketCandles => "Stored price bars",
        }
    }

    /// The URI of a listed resource, or the URI template of a templated one.
    pub const fn pattern(self) -> &'static str {
        match self {
            Self::Health => "algopal://health",
            Self::Portfolio => "algopal://portfolio",
            Self::Positions => "algopal://positions",
            Self::OpenOrders => "algopal://orders/open",
            Self::AuditTail => "algopal://audit/tail",
            Self::Strategy => "algopal://strategies/{id}",
            Self::MarketCandles => "algopal://market/{symbol}/{timeframe}/candles",
        }
    }

    /// What a host is told about the resource.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Health => {
                "How the daemon is: the same fields as the tool `daemon_health`, as JSON. \
                 It reads and changes nothing."
            }
            Self::Portfolio => {
                "The paper account with its positions, open orders and fills: the same \
                 fields as the tool `portfolio_state`, as JSON. Query: `limit` (1 to 200, \
                 default 50), the most rows of each list."
            }
            Self::Positions => {
                "The open positions of the paper account: the `positions` part of \
                 `portfolio_state`, as JSON, `{ \"total\", \"rows\" }`. Query: `limit` \
                 (1 to 200, default 50), the most rows."
            }
            Self::OpenOrders => {
                "The orders of the paper account that are still working: the `openOrders` \
                 part of `portfolio_state`, as JSON, `{ \"total\", \"rows\" }`. Query: \
                 `limit` (1 to 200, default 50), the most rows."
            }
            Self::AuditTail => {
                "The newest entries of the ledger, oldest first within a page, as the tool \
                 `audit_query` shows them. Query: `limit` (1 to 200, default 50); `actor`, \
                 `caller_client`, `event_type` and `book` as in `audit_query`, only entries \
                 that match; `cursor`, the `next_cursor` of the page before, for older \
                 entries. Without `cursor` the page is the newest; follow `next_cursor` \
                 until it is null."
            }
            Self::Strategy => {
                "One strategy of the built-in registry: the same fields as the tool \
                 `strategy_get`, as JSON. Write the `id` of the strategy in place of \
                 `{id}`."
            }
            Self::MarketCandles => {
                "The closed price bars of a symbol that are stored on this computer: the \
                 same fields and the same pages as the tool `market_bars`, as JSON. Write \
                 the symbol in place of `{symbol}`, for example `BTC%2FUSD` or `BTC/USD`, \
                 and the timeframe in place of `{timeframe}`. Query: `venue`, `start`, \
                 `end`, `limit` and `cursor` as in `market_bars`. Without `start` the page \
                 is the newest `limit` bars before `end` and `next_cursor` is null; with \
                 `start`, follow `next_cursor` until it is null."
            }
        }
    }

    /// The `uri` of a listed resource. A templated one names its [`Self::pattern`].
    pub const fn uri(self) -> &'static str {
        self.pattern()
    }

    /// What `resources/list` gives for this resource.
    pub fn definition(self) -> model::Resource {
        model::Resource::new(self.uri(), self.name())
            .with_title(self.title())
            .with_description(self.description())
            .with_mime_type(MIME)
    }

    /// What `resources/templates/list` gives for this resource.
    pub fn template(self) -> model::ResourceTemplate {
        model::ResourceTemplate::new(self.pattern(), self.name())
            .with_title(self.title())
            .with_description(self.description())
            .with_mime_type(MIME)
    }

    /// The query parameters of the URI of this resource.
    pub const fn parameters(self) -> &'static [&'static str] {
        match self {
            Self::Health | Self::Strategy => &[],
            Self::Portfolio | Self::Positions | Self::OpenOrders => &["limit"],
            Self::AuditTail => &[
                "limit",
                "cursor",
                "actor",
                "caller_client",
                "event_type",
                "book",
            ],
            Self::MarketCandles => &["limit", "cursor", "venue", "start", "end"],
        }
    }

    /// The rules that the arguments of a read are checked against.
    ///
    /// A resource takes the rules of the tool that reads the same data, with the rule of
    /// a path segment among them. A host wrote these arguments with the URI, and never
    /// sees these rules; the list of the parameters that it may write is
    /// [`Self::parameters`].
    fn schema(self) -> JsonObject {
        let mut properties = JsonObject::new();
        match self {
            Self::Health => {}
            Self::Portfolio => {
                properties.insert(
                    "limit".to_owned(),
                    page::limit("The most rows of each list: positions, open orders and fills."),
                );
            }
            Self::Positions => {
                properties.insert("limit".to_owned(), page::limit("The most positions."));
            }
            Self::OpenOrders => {
                properties.insert("limit".to_owned(), page::limit("The most open orders."));
            }
            Self::AuditTail => {
                let history = history::properties()
                    .into_iter()
                    .filter(|(name, _)| !["from_seq", "to_seq"].contains(name));
                for (name, rule) in history.chain(page::properties()) {
                    properties.insert(name.to_owned(), rule);
                }
            }
            Self::Strategy => {
                properties.insert(
                    "id".to_owned(),
                    json!({
                        "type": "string",
                        "enum": StrategyId::ALL.map(StrategyId::as_str),
                        "description": "The `id` in the list of strategies.",
                    }),
                );
            }
            Self::MarketCandles => {
                properties.insert("symbol".to_owned(), market::symbol());
                for (name, rule) in market::properties().into_iter().chain(page::properties()) {
                    properties.insert(name.to_owned(), rule);
                }
            }
        }
        let mut schema = JsonObject::new();
        schema.insert("properties".to_owned(), Value::Object(properties));
        schema
    }
}

/// Why a resource was not given to a host.
#[derive(Debug)]
pub enum Refusal {
    /// There is no such resource: the words of the protocol's `resource not found`.
    Missing(String),
    /// There is such a resource, and the read of it did not work.
    Invalid(Failure),
}

/// A resource that a host asked for, with the checked arguments of its read.
#[derive(Debug)]
pub struct Asked {
    resource: Resource,
    /// The arguments of the read: those of the address and those of the query.
    arguments: JsonObject,
}

impl Asked {
    /// The resource that `uri` names, with its checked query.
    ///
    /// # Errors
    ///
    /// [`Refusal::Missing`] when no resource has this URI, and [`Refusal::Invalid`] when
    /// the URI is not written as its resource asks.
    pub fn parse(uri: &str) -> Result<Self, Refusal> {
        let Some(rest) = uri.strip_prefix(PREFIX) else {
            return Err(Self::missing(uri));
        };
        let (path, query) = rest
            .split_once('?')
            .map_or((rest, ""), |(path, query)| (path, query));
        let identified = identify(path).map_err(Refusal::Invalid)?;
        let Some((resource, mut arguments)) = identified else {
            return Err(Self::missing(uri));
        };
        let allowed = resource.parameters();
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let Some((key, value)) = pair.split_once('=') else {
                return Err(Refusal::Invalid(Failure::invalid(format!(
                    "`{}` in the query of the URI has no value",
                    short(pair)
                ))));
            };
            let key = decode(key).map_err(Refusal::Invalid)?;
            let value = decode(value).map_err(Refusal::Invalid)?;
            if !allowed.contains(&key.as_str()) {
                let takes = if allowed.is_empty() {
                    "none".to_owned()
                } else {
                    format!("`{}`", allowed.join("`, `"))
                };
                return Err(Refusal::Invalid(Failure::invalid(format!(
                    "there is no query parameter `{}`; `{}` takes {takes}",
                    short(&key),
                    resource.name()
                ))));
            }
            if arguments.contains_key(&key) {
                return Err(Refusal::Invalid(Failure::invalid(format!(
                    "`{}` is given twice in the query",
                    short(&key)
                ))));
            }
            arguments.insert(key.clone(), typed(&key, value));
        }
        arguments::check(&resource.schema(), &arguments).map_err(Refusal::Invalid)?;
        if resource == Resource::AuditTail {
            // A book is `MANUAL` or a bot's, which no rule of the schema says.
            history::book(&arguments).map_err(Refusal::Invalid)?;
        }
        Ok(Self {
            resource,
            arguments,
        })
    }

    /// The resource that was asked for.
    pub const fn resource(&self) -> Resource {
        self.resource
    }

    /// The JSON document of the resource, read from the daemon as `client`.
    ///
    /// # Errors
    ///
    /// What the tool of the same data answers, with the words of a [`Failure`].
    pub async fn read(&self, endpoint: &Endpoint, client: McpClient) -> Result<Value, Failure> {
        match self.resource {
            Resource::Health => {
                Tool::DaemonHealth
                    .run(endpoint, client, &self.arguments)
                    .await
            }
            Resource::Portfolio => {
                Tool::PortfolioState
                    .run(endpoint, client, &self.arguments)
                    .await
            }
            Resource::Strategy => {
                Tool::StrategyGet
                    .run(endpoint, client, &self.arguments)
                    .await
            }
            Resource::MarketCandles => {
                Tool::MarketBars
                    .run(endpoint, client, &self.arguments)
                    .await
            }
            Resource::Positions => {
                let daemon = Daemon::new(endpoint, client);
                let rows = page::rows(&self.arguments);
                daemon
                    .list(
                        METHOD_ACCOUNT_POSITIONS,
                        "positions",
                        &POSITION_FIELDS,
                        rows,
                    )
                    .await
            }
            Resource::OpenOrders => {
                let daemon = Daemon::new(endpoint, client);
                let rows = page::rows(&self.arguments);
                daemon
                    .list(METHOD_ACCOUNT_ORDERS, "orders", &ORDER_FIELDS, rows)
                    .await
            }
            Resource::AuditTail => self.audit_tail(endpoint, client).await,
        }
    }

    /// The newest page of the ledger, and the pages before it.
    ///
    /// A page without a cursor covers the last `limit` numbers of the ledger, those
    /// from `head - limit + 1` to `head`. A cursor names the last number of the page
    /// before, so the pages go back in time, each one `limit` numbers wide, and every
    /// entry is on exactly one of them.
    async fn audit_tail(&self, endpoint: &Endpoint, client: McpClient) -> Result<Value, Failure> {
        let daemon = Daemon::new(endpoint, client);
        let page = Page::asked(TAIL, &self.arguments)?;
        let strange = |why: &str| Failure::strange(format!("{METHOD_AUDIT_QUERY}: {why}"));
        let head_of = |answer: &JsonObject| {
            answer
                .get("headSeq")
                .and_then(Value::as_u64)
                .ok_or_else(|| strange("no headSeq"))
        };
        // Where the ledger ends: the first page is the last one, unless a cursor says
        // which page before it was asked for.
        let first = daemon
            .ask(METHOD_AUDIT_QUERY, json!({ "fromSeq": 1, "limit": 1 }))
            .await?;
        let head = head_of(&first)?;
        let to = if self.arguments.contains_key("cursor") {
            if page.first == 0 || page.first > head {
                return Err(Page::unknown());
            }
            page.first
        } else {
            head
        };
        if to == 0 {
            return Ok(json!({ "entries": [], "headSeq": head, "next_cursor": null }));
        }
        let from = to.saturating_sub(page.rows.saturating_sub(1)).max(1);
        let question = AuditQueryParams {
            from_seq: Some(from),
            to_seq: Some(to),
            actor: text(&self.arguments, "actor").map(str::to_owned),
            client: text(&self.arguments, "caller_client").map(str::to_owned),
            kind: text(&self.arguments, "event_type").map(str::to_owned),
            book: history::book(&self.arguments)?,
            limit: usize::try_from(page.rows).ok(),
        };
        let answer = daemon.ask(METHOD_AUDIT_QUERY, json!(question)).await?;
        let head = head_of(&answer)?;
        let events = answer
            .get("events")
            .and_then(Value::as_array)
            .ok_or_else(|| strange("no events"))?;
        let entries: Vec<Value> = events.iter().map(history::entry).collect();
        let older = (from > 1).then(|| page.cursor(from - 1));
        Ok(json!({
            "entries": entries,
            "headSeq": head,
            "next_cursor": older,
        }))
    }

    /// What a host is told when no resource has this URI.
    fn missing(uri: &str) -> Refusal {
        Refusal::Missing(format!(
            "there is no resource `{}`; `resources/list` names those of this server, and \
             `resources/templates/list` those with a variable",
            short(uri)
        ))
    }
}

/// The resource that `path` names and the arguments of its address, if there is one.
fn identify(path: &str) -> Result<Option<(Resource, JsonObject)>, Failure> {
    let listed = match path {
        "health" => Some(Resource::Health),
        "portfolio" => Some(Resource::Portfolio),
        "positions" => Some(Resource::Positions),
        "orders/open" => Some(Resource::OpenOrders),
        "audit/tail" => Some(Resource::AuditTail),
        _ => None,
    };
    if let Some(resource) = listed {
        return Ok(Some((resource, JsonObject::new())));
    }
    if let Some(id) = path.strip_prefix("strategies/") {
        let mut arguments = JsonObject::new();
        arguments.insert("id".to_owned(), Value::String(decode(id)?));
        return Ok(Some((Resource::Strategy, arguments)));
    }
    if let Some(inner) = path
        .strip_prefix("market/")
        .and_then(|rest| rest.strip_suffix("/candles"))
    {
        let Some((symbol, timeframe)) = inner.rsplit_once('/') else {
            return Ok(None);
        };
        let mut arguments = JsonObject::new();
        arguments.insert("symbol".to_owned(), Value::String(decode(symbol)?));
        arguments.insert("timeframe".to_owned(), Value::String(decode(timeframe)?));
        return Ok(Some((Resource::MarketCandles, arguments)));
    }
    Ok(None)
}

/// `value` with the type that the rule of `key` asks: `limit` is a whole number when it
/// is written as one, and everything else is a text. A text that the rule does not take
/// is left so, and the check of the arguments says what is wrong with it.
fn typed(key: &str, value: String) -> Value {
    let whole =
        key == "limit" && !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    whole
        .then(|| value.parse::<u64>().ok())
        .flatten()
        .map_or(Value::String(value), Value::from)
}

/// The text of a checked argument, if it is there.
fn text<'a>(arguments: &'a JsonObject, name: &str) -> Option<&'a str> {
    arguments.get(name).and_then(Value::as_str)
}

/// `text` with its percent-escapes read, as in a URI.
fn decode(text: &str) -> Result<String, Failure> {
    let hex = |byte: u8| (byte as char).to_digit(16);
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'%' {
            decoded.push(bytes[at]);
            at += 1;
            continue;
        }
        let high = bytes.get(at + 1).copied().and_then(hex);
        let low = bytes.get(at + 2).copied().and_then(hex);
        let (Some(high), Some(low)) = (high, low) else {
            return Err(Failure::invalid(format!(
                "`{}` in the URI is not percent-encoded properly",
                short(text)
            )));
        };
        let byte = u8::try_from(high * 16 + low).map_err(|_| {
            Failure::invalid(format!(
                "`{}` in the URI is not percent-encoded properly",
                short(text)
            ))
        })?;
        decoded.push(byte);
        at += 3;
    }
    String::from_utf8(decoded).map_err(|_| {
        Failure::invalid(format!(
            "`{}` in the URI is not a text after its percent-escapes are read",
            short(text)
        ))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{Asked, Refusal, Resource, decode};

    #[test]
    fn a_percent_escape_is_read() {
        assert_eq!(decode("BTC%2FUSD").unwrap(), "BTC/USD");
        assert_eq!(decode("plain").unwrap(), "plain");
        assert!(decode("100%").is_err());
        assert!(decode("%ff").is_err());
    }

    #[test]
    fn every_listed_resource_has_a_uri_without_a_variable() {
        for resource in Resource::LISTED {
            assert!(resource.uri().starts_with("algopal://"));
            assert!(!resource.uri().contains('{'), "{resource:?}");
            let asked = Asked::parse(resource.uri()).unwrap();
            assert_eq!(asked.resource(), resource);
        }
        for template in Resource::TEMPLATED {
            assert!(template.pattern().contains('{'), "{template:?}");
        }
    }

    #[test]
    fn a_uri_of_another_scheme_is_no_resource() {
        for uri in [
            "file:///etc/passwd",
            "http://example.com/",
            "algopal:health",
        ] {
            assert!(
                matches!(Asked::parse(uri), Err(Refusal::Missing(_))),
                "{uri}"
            );
        }
    }

    #[test]
    fn the_address_has_the_segments_of_the_resource() {
        let asked = Asked::parse("algopal://market/BTC%2FUSD/1h/candles?limit=5").unwrap();
        assert_eq!(asked.resource(), Resource::MarketCandles);
        assert_eq!(asked.arguments["symbol"], "BTC/USD");
        assert_eq!(asked.arguments["timeframe"], "1h");
        assert_eq!(asked.arguments["limit"], 5);
        let asked = Asked::parse("algopal://market/BTC/USD/4h/candles").unwrap();
        assert_eq!(asked.arguments["symbol"], "BTC/USD");
        assert_eq!(asked.arguments["timeframe"], "4h");
        let asked = Asked::parse("algopal://strategies/ema_crossover").unwrap();
        assert_eq!(asked.resource(), Resource::Strategy);
        assert_eq!(asked.arguments["id"], "ema_crossover");
    }

    #[test]
    fn an_argument_of_the_address_cannot_be_written_in_the_query() {
        for (uri, complaint) in [
            (
                "algopal://health?limit=5",
                "there is no query parameter `limit`; `daemon-health` takes none",
            ),
            (
                "algopal://market/BTC/USD/1h/candles?symbol=ETH/USD",
                "there is no query parameter `symbol`",
            ),
            (
                "algopal://strategies/ema_crossover?id=other",
                "there is no query parameter `id`",
            ),
            (
                "algopal://positions?limit=5&limit=6",
                "`limit` is given twice",
            ),
            ("algopal://positions?limit=five", "`limit` has to be"),
            ("algopal://positions?limit=0", "`limit` has to be"),
            ("algopal://positions?limit=201", "`limit` has to be"),
            ("algopal://positions?limit", "has no value"),
            (
                "algopal://positions?start=now",
                "there is no query parameter `start`",
            ),
            (
                "algopal://audit/tail?from_seq=1",
                "there is no query parameter `from_seq`",
            ),
            ("algopal://audit/tail?book=NOPE", "`book` has to be MANUAL"),
        ] {
            let refused = Asked::parse(uri);
            assert!(
                matches!(refused, Err(Refusal::Invalid(_))),
                "{uri}: {refused:?}"
            );
            if let Err(Refusal::Invalid(failure)) = refused {
                assert!(failure.to_string().contains(complaint), "{uri}: {failure}");
            }
        }
    }
}
