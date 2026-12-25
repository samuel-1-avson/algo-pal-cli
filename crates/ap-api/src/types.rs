//! The wire documents of the Phase 4 API.
//!
//! Every struct serializes with `camelCase` field names. Instants travel as
//! Unix milliseconds through `jiff`'s serde adapter, the same convention as
//! `ap_core::types` and `ap_backtest::model`.
//!
//! These types are intentionally transport-neutral: the same documents are
//! returned by the in-process client today and by the JSON-RPC client in
//! Phase 5.

use ap_backtest::{
    BacktestMetrics, BacktestRequest, BacktestResult, BacktestTrade, CostStressResult, CpcvConfig,
    CpcvFold, EquityPoint, RealityCheckAction, RealityCheckCheck, RealityCheckVerdict,
    WalkForwardVerdict, WalkForwardWindow,
};
use ap_core::Price;
use ap_core::enums::{OperationalMode, ProviderId, Timeframe};
use ap_core::ledger::{BookId, LedgerEntry};
use ap_core::types::{Candle, RiskPolicy};
use ap_strategy::{ParamKind, ParamSpec, StrategyDefinition, StrategyId};
use jiff::Timestamp;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Version of the request/response schema.
///
/// A client compares this with [`HealthResponse::api_version`] on connect. It
/// is independent of the crate version so the protocol can evolve on its own
/// schedule (`TARGET_ARCHITECTURE` §10.1).
pub const API_VERSION: &str = "0.1.0";

/// The daemon's health and counters: no parameters → the `system.health` document.
pub const METHOD_SYSTEM_HEALTH: &str = "system.health";
/// Set the mark price of one symbol.
pub const METHOD_MARK_SET: &str = "mark.set";
/// Check an order against the risk limits and record it as an intent.
pub const METHOD_ORDER_PREVIEW: &str = "order.preview";
/// Submit a previewed intent.
pub const METHOD_ORDER_CONFIRM: &str = "order.confirm";

/// RPC method that reads or changes the daemon's kill switch.
///
/// The parameter document is [`KillSetParams`]: a `level` of `None` reads the
/// current state, and `Some` sets it. Accepted levels are `"halt"` (stop
/// opening new positions), `"flatten"` (halt and close open positions), and
/// `"off"` (clear the switch).
pub const METHOD_KILL_SET: &str = "kill.set";

/// RPC method that reads the kill-switch state without changing it.
///
/// The parameter document is [`KillStatusParams`].
pub const METHOD_KILL_STATUS: &str = "kill.status";

/// RPC method that asks the daemon to stop.
///
/// The result document is [`DaemonStopResponse`].
pub const METHOD_DAEMON_STOP: &str = "daemon.stop";

/// Open positions: [`AccountListParams`] → the rows `algopal positions` prints.
pub const METHOD_ACCOUNT_POSITIONS: &str = "account.positions";
/// Orders: [`AccountListParams`] → the rows `algopal orders` prints.
pub const METHOD_ACCOUNT_ORDERS: &str = "account.orders";
/// Fills: [`AccountListParams`] → the rows `algopal fills` prints.
pub const METHOD_ACCOUNT_FILLS: &str = "account.fills";
/// Cancel one working order: [`OrderCancelParams`] → the order as it stands.
pub const METHOD_ORDER_CANCEL: &str = "order.cancel";
/// What the account is worth and what limits it, read only: no parameters →
/// [`RiskStatusResponse`].
pub const METHOD_RISK_STATUS: &str = "risk.status";
/// One page of the ledger's history, read only: [`AuditQueryParams`] →
/// [`AuditQueryResponse`].
pub const METHOD_AUDIT_QUERY: &str = "audit.query";
/// The price that the daemon has for one symbol, read only: [`MarketQuoteParams`] →
/// [`MarketQuoteResponse`].
pub const METHOD_MARKET_QUOTE: &str = "market.quote";
/// Stored closed bars of one symbol, read only: [`MarketCandlesParams`] →
/// [`MarketCandlesResponse`].
pub const METHOD_MARKET_CANDLES: &str = "market.candles";
/// In-memory historical backtest over stored closed bars, read only:
/// [`ResearchBacktestParams`] → [`ResearchBacktestResponse`].
pub const METHOD_RESEARCH_BACKTEST: &str = "research.backtest";
/// In-memory walk-forward validation over stored closed bars, read only:
/// [`ResearchWalkForwardParams`] → [`ResearchWalkForwardResponse`].
pub const METHOD_RESEARCH_WALK_FORWARD: &str = "research.walk_forward";
/// In-memory combinatorial purged cross-validation over stored closed bars, read only:
/// [`ResearchCpcvParams`] → [`ResearchCpcvResponse`].
pub const METHOD_RESEARCH_CPCV: &str = "research.cpcv";
/// In-memory eight-check reality check (CPCV + PBO + DSR + cost stress) over stored
/// closed bars, read only:
/// [`ResearchRealityCheckParams`] → [`ResearchRealityCheckResponse`].
pub const METHOD_RESEARCH_REALITY_CHECK: &str = "research.reality_check";

/// Create a bot: [`BotCreateParams`] → [`BotResponse`].
pub const METHOD_BOTS_CREATE: &str = "bots.create";
/// List every bot: no parameters → [`BotsListResponse`].
pub const METHOD_BOTS_LIST: &str = "bots.list";
/// One bot: [`BotInfoParams`] → [`BotResponse`].
pub const METHOD_BOTS_INFO: &str = "bots.info";
/// Apply one control: [`BotControlParams`] → [`BotResponse`].
pub const METHOD_BOTS_CONTROL: &str = "bots.control";
/// Counts and series: no parameters → [`EngineStatusResponse`].
pub const METHOD_ENGINE_STATUS: &str = "engine.status";
/// Pause or resume every bot: [`EngineControlParams`] → [`EngineControlResponse`].
pub const METHOD_ENGINE_CONTROL: &str = "engine.control";

/// Overall health reported by an API endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum HealthStatus {
    /// Every declared capability is available.
    Ok,
    /// The endpoint answers but at least one capability is unavailable.
    Degraded,
    /// The endpoint cannot serve data at all.
    Unavailable,
}

/// Capabilities an endpoint advertises.
///
/// A `false` flag means the corresponding method returns [`crate::ApiError`]
/// rather than a synthetic or empty substitute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiCapabilities {
    /// Whether historical candles can be read.
    pub history: bool,
    /// Whether the strategy registry can be listed.
    pub strategies: bool,
    /// Whether historical backtests can be run.
    pub backtests: bool,
}

impl ApiCapabilities {
    /// All three Phase 4 capabilities enabled.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            history: true,
            strategies: true,
            backtests: true,
        }
    }
}

/// Health, version, and mode of an API endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    /// Schema version the endpoint speaks, see [`API_VERSION`].
    pub api_version: String,
    /// Service name, always `algopal` for this project.
    pub service: String,
    /// Overall status.
    pub status: HealthStatus,
    /// Operating mode. Live trading has no variant and is never reported.
    pub mode: OperationalMode,
    /// What the endpoint can do.
    pub capabilities: ApiCapabilities,
    /// Optional human-readable context. Never contains secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl HealthResponse {
    /// A healthy endpoint speaking [`API_VERSION`] with every capability on.
    #[must_use]
    pub fn ready(service: impl Into<String>, mode: OperationalMode) -> Self {
        Self {
            api_version: API_VERSION.to_owned(),
            service: service.into(),
            status: HealthStatus::Ok,
            mode,
            capabilities: ApiCapabilities::all(),
            detail: None,
        }
    }
}

/// One request for closed candles.
///
/// The range is half-open, `[start, end)`, and `limit` keeps the earliest
/// matching bars, matching `ap_data::HistoryQuery`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandlesQuery {
    /// Internal Algo Pal symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Bar interval to read.
    pub timeframe: Timeframe,
    /// Venue to read, or `None` to let the endpoint choose one. An answer never
    /// mixes venues.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub venue: Option<ProviderId>,
    /// Inclusive start of the range.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start: Timestamp,
    /// Exclusive end of the range.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end: Timestamp,
    /// Maximum number of bars to return, oldest first, or `None` for all of
    /// them. Counts the bars of the one venue that answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

impl CandlesQuery {
    /// A query over `[start, end)` with no venue filter and no limit.
    #[must_use]
    pub fn new(
        symbol: impl Into<String>,
        timeframe: Timeframe,
        start: Timestamp,
        end: Timestamp,
    ) -> Self {
        Self {
            symbol: symbol.into(),
            timeframe,
            venue: None,
            start,
            end,
            limit: None,
        }
    }

    /// Restricts the query to one venue.
    #[must_use]
    pub fn with_venue(mut self, venue: ProviderId) -> Self {
        self.venue = Some(venue);
        self
    }

    /// Caps the number of returned bars.
    #[must_use]
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }
}

/// Closed candles for one symbol and timeframe, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandlesResponse {
    /// Symbol the candles belong to.
    pub symbol: String,
    /// Bar interval of the series.
    pub timeframe: Timeframe,
    /// Venue the candles came from, or `None` when the request did not name
    /// one and the stored bars span more than one venue.
    pub venue: Option<ProviderId>,
    /// Closed bars, ordered by open time.
    pub candles: Vec<Candle>,
}

impl CandlesResponse {
    /// Number of returned bars.
    #[must_use]
    pub fn len(&self) -> usize {
        self.candles.len()
    }

    /// Returns `true` when no bars were returned.
    ///
    /// [`crate::ApiClient::candles`] never answers an empty range with an empty
    /// [`CandlesResponse`]: it reports [`crate::ApiError::NoData`] instead. A
    /// pane may still hold an empty response, because "nothing is stored for
    /// this window yet" is drawn as an empty series (a live chart fills from
    /// the feed) rather than as a failed load.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.candles.is_empty()
    }
}

/// Listing row of one built-in strategy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategySummary {
    /// Stable identifier.
    pub id: StrategyId,
    /// Display name from the reference registry.
    pub name: String,
    /// Reference category spelling: `TREND`, `MOMENTUM`, `MEAN_REVERSION`,
    /// `BREAKOUT`, `REGIME`, `FLOW`, or `ENSEMBLE`.
    pub category: String,
    /// One-paragraph description.
    pub description: String,
}

/// How a strategy parameter is validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum ParameterKind {
    /// A whole-number count; fractions are rejected.
    Whole,
    /// A continuous threshold, ratio, or multiplier.
    Continuous,
}

impl From<ParamKind> for ParameterKind {
    fn from(kind: ParamKind) -> Self {
        match kind {
            ParamKind::Whole => Self::Whole,
            ParamKind::Continuous => Self::Continuous,
        }
    }
}

/// One declared parameter of a built-in strategy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategyParameter {
    /// Reference name in the TypeScript's `camelCase` spelling.
    pub name: String,
    /// Default value from the reference registry.
    pub default: f64,
    /// Smallest accepted value, inclusive.
    pub min: f64,
    /// Largest accepted value, inclusive.
    pub max: f64,
    /// Validation kind.
    pub kind: ParameterKind,
    /// One-line explanation shown by the strategy browser.
    pub summary: String,
}

/// Full metadata of one built-in strategy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategyDetail {
    /// Listing row.
    pub summary: StrategySummary,
    /// Entry conditions, one sentence per rule.
    pub entry_rules: Vec<String>,
    /// Exit conditions, one sentence per rule.
    pub exit_rules: Vec<String>,
    /// Modeling assumptions recorded by the reference.
    pub assumptions: Vec<String>,
    /// Declared parameters with their defaults and bounds.
    pub parameters: Vec<StrategyParameter>,
}

impl From<&StrategyDefinition> for StrategySummary {
    fn from(definition: &StrategyDefinition) -> Self {
        Self {
            id: definition.id,
            name: definition.name.to_owned(),
            category: definition.category.as_str().to_owned(),
            description: definition.description.to_owned(),
        }
    }
}

impl From<&ParamSpec> for StrategyParameter {
    fn from(spec: &ParamSpec) -> Self {
        Self {
            name: spec.name.to_owned(),
            default: spec.default,
            min: spec.min,
            max: spec.max,
            kind: ParameterKind::from(spec.kind),
            summary: spec.summary.to_owned(),
        }
    }
}

impl From<&StrategyDefinition> for StrategyDetail {
    fn from(definition: &StrategyDefinition) -> Self {
        let owned = |lines: &[&str]| lines.iter().map(|line| (*line).to_owned()).collect();
        Self {
            summary: StrategySummary::from(definition),
            entry_rules: owned(definition.rules.entry),
            exit_rules: owned(definition.rules.exit),
            assumptions: owned(definition.assumptions),
            parameters: definition
                .params
                .iter()
                .map(StrategyParameter::from)
                .collect(),
        }
    }
}

/// One request to replay a strategy over stored candles.
///
/// [`BacktestRequest`] carries the symbol, timeframe, strategy, and cost model;
/// this envelope adds the history window and the generation instant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestRunRequest {
    /// Simulator inputs, identical to the CLI's backtest request.
    pub request: BacktestRequest,
    /// Venue to replay, or `None` to let the endpoint choose one of those that
    /// are stored. A backtest never mixes venues.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub venue: Option<ProviderId>,
    /// Inclusive start of the candle window.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start: Timestamp,
    /// Exclusive end of the candle window.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end: Timestamp,
    /// Generation instant recorded on the result.
    ///
    /// The simulator is pure and never reads a wall clock, so the caller
    /// supplies this value; it also seeds the deterministic `BT-<base36>` id.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

impl BacktestRunRequest {
    /// A request over `[start, end)` with venue inferred from the stored bars.
    #[must_use]
    pub fn new(
        request: BacktestRequest,
        start: Timestamp,
        end: Timestamp,
        generated_at: Timestamp,
    ) -> Self {
        Self {
            request,
            venue: None,
            start,
            end,
            generated_at,
        }
    }

    /// Restricts the history read to one venue.
    #[must_use]
    pub fn with_venue(mut self, venue: ProviderId) -> Self {
        self.venue = Some(venue);
        self
    }
}

/// The result document of [`crate::ApiClient::run_backtest`].
///
/// This alias documents that the canonical [`BacktestResult`] is the wire
/// document; it is not a re-encoding, so field names and values stay identical
/// to the golden fixtures.
pub type BacktestRunResponse = BacktestResult;

/// Request document for [`crate::ApiClient::sql_query`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlQueryRequest {
    /// Single-statement read-only `DuckDB` SQL (`SELECT` or `WITH`).
    pub sql: String,
    /// Optional row cap (`None` uses the server default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rows: Option<usize>,
}

impl SqlQueryRequest {
    /// Creates a new read-only SQL request with default row cap.
    #[must_use]
    pub fn new(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            max_rows: None,
        }
    }

    /// Sets the maximum number of rows to return.
    #[must_use]
    pub const fn with_max_rows(mut self, max_rows: usize) -> Self {
        self.max_rows = Some(max_rows);
        self
    }
}

/// Response document returned by [`crate::ApiClient::sql_query`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlQueryResponse {
    /// Column names in projection order.
    pub columns: Vec<String>,
    /// String-formatted result rows.
    pub rows: Vec<Vec<String>>,
    /// True when rows were capped at `max_rows`.
    pub truncated: bool,
    /// Query runtime in milliseconds.
    pub elapsed_ms: u64,
}

/// Parameters of [`METHOD_KILL_SET`].
///
/// `level` is `None` when the caller only wants to read the current state. A
/// set request uses one of the accepted values:
///
/// - `"halt"` stops the engine from opening new positions;
/// - `"flatten"` halts and asks the engine to close open positions;
/// - `"off"` clears the switch.
///
/// `reason` and `book` are optional context: a human-readable note and the
/// trading book the switch applies to. The daemon records both with the state
/// change; neither is interpreted by this crate.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillSetParams {
    /// `None` reads the state; a set request names `"halt"`, `"flatten"`, or
    /// `"off"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// Why the switch is being changed. Never contains secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Trading book the request applies to, or `None` for the whole daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book: Option<String>,
}

/// Parameters of [`METHOD_KILL_STATUS`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillStatusParams {
    /// Trading book to report, or `None` for every book the daemon knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book: Option<String>,
}

/// Parameters of [`METHOD_ACCOUNT_POSITIONS`], [`METHOD_ACCOUNT_ORDERS`] and
/// [`METHOD_ACCOUNT_FILLS`]. Every field is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AccountListParams {
    /// Only rows of this book (`manual` or `bot:<ulid>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book: Option<String>,
    /// Orders only: finished orders too, not just the working ones.
    pub all: bool,
    /// Keep only the newest rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// One open position, as [`METHOD_ACCOUNT_POSITIONS`] lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionView {
    /// The book that holds it (`MANUAL` or `BOT:<ulid>`).
    pub book: String,
    /// Instrument.
    pub symbol: String,
    /// `LONG` or `SHORT`.
    pub side: String,
    /// Signed quantity.
    pub qty: Decimal,
    /// Average entry price.
    pub avg_entry: Decimal,
    /// Price it is valued at.
    pub mark: Decimal,
    /// When that price was observed, Unix milliseconds.
    pub mark_at: Option<i64>,
    /// Profit or loss at the mark, before fees.
    pub unrealized_pnl: Decimal,
}

/// One order, as [`METHOD_ACCOUNT_ORDERS`] lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderView {
    /// The order's id.
    pub order_id: String,
    /// The book that owns it (`MANUAL` or `BOT:<ulid>`).
    pub book: String,
    /// Instrument.
    pub symbol: String,
    /// `BUY` or `SELL`.
    pub side: String,
    /// `MARKET`, `LIMIT`, `STOP`, ...
    #[serde(rename = "type")]
    pub kind: String,
    /// Ordered quantity.
    pub qty: Decimal,
    /// Quantity executed so far.
    pub filled_qty: Decimal,
    /// Limit price, when the order has one.
    pub limit_price: Option<Decimal>,
    /// Stop price, when the order has one.
    pub stop_price: Option<Decimal>,
    /// Average price of what was executed.
    pub avg_fill_price: Option<Decimal>,
    /// Lifecycle phase (`ACCEPTED`, `FILLED`, `CANCELED`, ...).
    pub status: String,
    /// When it was submitted, Unix milliseconds.
    pub submitted_at: i64,
}

/// One executed trade, as [`METHOD_ACCOUNT_FILLS`] lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FillView {
    /// The order it belongs to.
    pub order_id: String,
    /// Executed quantity.
    pub qty: Decimal,
    /// Profit or loss it realized, before fees.
    pub realized_pnl: Decimal,
}

/// One thing about a daemon that needs a person, in the `alerts` of
/// `system.health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertView {
    /// What it is about, for example `feed` or `bot:<ulid>`. It stays the same for
    /// as long as the alert is active.
    pub id: String,
    /// Whether trading is affected now, and not only about to be.
    pub critical: bool,
    /// A few words, for example `Bot halted`.
    pub title: String,
    /// What happened and what follows from it.
    pub message: String,
    /// When it began, Unix milliseconds.
    pub since: i64,
}

/// Result document of [`METHOD_RISK_STATUS`].
///
/// The daemon answers from the ledger it holds and the policy its order service
/// applies, so these are the limits in force, not the ones a configuration file
/// says now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskStatusResponse {
    /// What the account is worth at the latest marks, in USD.
    pub equity: Decimal,
    /// Cash, in USD.
    pub cash: Decimal,
    /// Margin locked by open positions, in USD.
    pub locked_margin: Decimal,
    /// Profit or loss of open positions at their marks, before fees.
    pub unrealized_pnl: Decimal,
    /// Sum of every position's absolute value, in USD.
    pub gross_exposure: Decimal,
    /// The trading day, once the account has one.
    pub day: Option<RiskDay>,
    /// Kill switch level: `off`, `halt`, `flatten` or `disconnect`.
    pub kill_switch: String,
    /// The limits every order is checked against.
    pub policy: RiskPolicy,
    /// Who set them: `ledger` or `config`.
    pub policy_source: String,
    /// Why the blackout window of the policy cannot be checked, when it is on
    /// and no calendar answers. Orders that add risk are refused meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blackout_problem: Option<String>,
    /// What each book has made, in book order.
    pub books: Vec<BookResult>,
}

/// The trading day of a [`RiskStatusResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskDay {
    /// The day, in [`Self::timezone`].
    pub trading_day: String,
    /// IANA time zone of the day boundary.
    pub timezone: String,
    /// Equity when the day began, in USD.
    pub start_of_day_equity: Decimal,
    /// Profit or loss since then, in percent.
    pub daily_pnl_pct: f64,
    /// Fall from the account's highest equity, in percent.
    pub drawdown_pct: f64,
}

/// What one book has made in a [`RiskStatusResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookResult {
    /// `MANUAL` or `BOT:<ulid>`.
    pub book: String,
    /// Profit or loss in USD, with open positions at their marks and every fee,
    /// funding payment and borrow charge taken off.
    pub net_pnl: Decimal,
}

/// Parameters of [`METHOD_AUDIT_QUERY`]. Every field is optional.
///
/// The daemon refuses a field that it does not know: to ignore a filter would give
/// entries that nobody asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct AuditQueryParams {
    /// The first `seq` to look at; 1 when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_seq: Option<u64>,
    /// The last `seq` to look at; the newest entry when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_seq: Option<u64>,
    /// Only entries of this kind of actor, one of `ap_core::Actor::KINDS`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// Only entries that this client wrote, for example `cli` or `mcp:hermes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// Only this kind of event, one of `ap_core::LedgerEvent::KINDS`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Only entries that name this book (`MANUAL` or `BOT:<ulid>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book: Option<String>,
    /// The most entries of the answer, 1 to 200; 50 when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// One entry of the ledger in an [`AuditQueryResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    /// Its place in the ledger, counted from 1.
    pub seq: u64,
    /// The book that it names, if it names one.
    pub book: Option<BookId>,
    /// The entry as the ledger has it.
    pub entry: LedgerEntry,
}

/// Result document of [`METHOD_AUDIT_QUERY`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditQueryResponse {
    /// The entries, oldest first. The daemon looks at a bounded part of the ledger for
    /// one answer, so there can be fewer than asked for, or none, before the end.
    pub events: Vec<AuditEvent>,
    /// The `fromSeq` of the next page, or `None` when there is none.
    pub next_seq: Option<u64>,
    /// The `seq` of the newest entry of the ledger.
    pub head_seq: u64,
}

/// Parameters of [`METHOD_MARKET_QUOTE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MarketQuoteParams {
    /// The symbol, for example `BTC/USD` or `BTC`.
    pub symbol: String,
}

/// Result document of [`METHOD_MARKET_QUOTE`].
///
/// Everything but the symbol is `None` when the daemon has no price for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketQuoteResponse {
    /// The symbol that was looked up.
    pub symbol: String,
    /// The latest recorded price. One that was typed for a single order preview is
    /// not recorded.
    pub price: Option<Price>,
    /// When the price was recorded.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::optional")]
    pub price_at: Option<Timestamp>,
    /// How old the price was when the daemon answered, in milliseconds.
    pub age_ms: Option<u64>,
    /// The best bid that a venue published, or `None` when there is none: the spread
    /// that the paper broker assumes without one is not a market price.
    pub bid: Option<Price>,
    /// The best ask that a venue published.
    pub ask: Option<Price>,
    /// When the venue published them.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::optional")]
    pub book_at: Option<Timestamp>,
}

/// Parameters of [`METHOD_MARKET_CANDLES`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MarketCandlesParams {
    /// The symbol, for example `BTC/USD` or `BTC`.
    pub symbol: String,
    /// The length of a bar.
    pub timeframe: Timeframe,
    /// Only bars of this venue. When absent, the daemon takes one venue and names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub venue: Option<ProviderId>,
    /// The first open time. When absent, the answer has the newest bars before `end`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "jiff::fmt::serde::timestamp::millisecond::optional"
    )]
    pub start: Option<Timestamp>,
    /// The time by which a bar must be over; now when absent or later than now.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "jiff::fmt::serde::timestamp::millisecond::optional"
    )]
    pub end: Option<Timestamp>,
    /// The most bars of the answer, 1 to 200; 50 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// Result document of [`METHOD_MARKET_CANDLES`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketCandlesResponse {
    /// The symbol that was looked up.
    pub symbol: String,
    /// The length of a bar.
    pub timeframe: Timeframe,
    /// The venue that every bar comes from, or `None` when no bar is stored.
    pub venue: Option<ProviderId>,
    /// The closed bars that the venue reported, oldest first.
    pub candles: Vec<Candle>,
    /// The `start` of the next page of a read that named a `start`, or `None` when
    /// there is none.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::optional")]
    pub next_start: Option<Timestamp>,
    /// When the daemon answered.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub as_of: Timestamp,
}

/// Parameters of [`METHOD_ORDER_CANCEL`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderCancelParams {
    /// The order to cancel.
    pub order_id: String,
}

/// Result document of [`METHOD_DAEMON_STOP`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonStopResponse {
    /// `true` once the daemon has accepted the stop request.
    pub stopping: bool,
    /// Process id of the daemon that will exit.
    pub pid: u32,
}

/// One bot as the wire sees it.
///
/// Numbers that carry money are strings, like every other money field on this
/// wire: a `qty` is exact decimal text, never a float.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotView {
    /// The bot's id (`01J...` ULID text).
    pub id: String,
    /// Operator-facing name.
    pub name: String,
    /// Instrument the bot trades.
    pub symbol: String,
    /// Bar size it evaluates, in wire form (`1m`, `15m`, `1h`, ...).
    pub timeframe: String,
    /// Strategy id.
    pub strategy: String,
    /// Fixed order quantity, exact decimal text. Absent for a bot sized by risk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<String>,
    /// Capital of a bot sized by risk, in USD, exact decimal text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capital_usd: Option<String>,
    /// Percent of its capital a bot sized by risk loses at its stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_pct: Option<String>,
    /// How far the protective stop sits from the entry, in ATRs.
    pub stop_atr: String,
    /// Bars kept in the bot's window.
    pub window_bars: usize,
    /// Lifecycle state: `created`, `running`, `paused`, `halted`, `stopped`.
    pub state: String,
    /// Closed bars the bot has evaluated.
    pub bars_seen: u64,
    /// Open time of the last bar it evaluated, RFC 3339, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_bar_at: Option<String>,
    /// Why it is halted, when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub halt_reason: Option<String>,
}

/// Result of [`METHOD_BOTS_LIST`]: every bot, in id order.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BotsListResponse {
    /// The bots.
    pub bots: Vec<BotView>,
}

/// Parameters of [`METHOD_BOTS_CREATE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCreateParams {
    /// Operator-facing name.
    pub name: String,
    /// Instrument to trade.
    pub symbol: String,
    /// Bar size in wire form.
    pub timeframe: String,
    /// Strategy id.
    pub strategy: String,
    /// Fixed order quantity, exact decimal text. Not used with `capitalUsd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qty: Option<String>,
    /// Size every entry by risk from this much capital, in USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capital_usd: Option<String>,
    /// Percent of the capital one trade may lose; 1 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_pct: Option<String>,
    /// How far the protective stop sits from the entry, in ATRs; 2 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_atr: Option<String>,
    /// Bars in the window; the engine default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_bars: Option<usize>,
    /// Candidates to evaluate beside this bot without submitting orders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shadow: Vec<String>,
}

/// Result of [`METHOD_BOTS_CREATE`], [`METHOD_BOTS_INFO`] and
/// [`METHOD_BOTS_CONTROL`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotResponse {
    /// The bot.
    pub bot: BotView,
    /// What the caller has to know about a stop that worked but could not be
    /// saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Parameters of [`METHOD_BOTS_INFO`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotInfoParams {
    /// The id to look up.
    pub id: String,
}

/// Parameters of [`METHOD_BOTS_CONTROL`].
///
/// `control` is one of `start`, `pause`, `resume`, `stop`, `halt`. `reason` is
/// required for `halt` and ignored otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotControlParams {
    /// The bot to act on.
    pub id: String,
    /// The control to apply.
    pub control: String,
    /// Why, for `halt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One series the engine is folding marks into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesView {
    /// Instrument.
    pub symbol: String,
    /// Bar size in wire form.
    pub timeframe: String,
    /// Bars closed since the series started being watched.
    pub bars: u64,
}

/// Result of [`METHOD_ENGINE_STATUS`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EngineStatusResponse {
    /// Every bot the registry holds.
    pub total: usize,
    /// Bots in `created`.
    pub created: usize,
    /// Bots in `running`.
    pub running: usize,
    /// Bots in `paused`.
    pub paused: usize,
    /// Bots in `halted`.
    pub halted: usize,
    /// Bots in `stopped`.
    pub stopped: usize,
    /// Series with a bar in flight.
    pub series: Vec<SeriesView>,
}

/// Parameters of [`METHOD_ENGINE_CONTROL`]: `pause` or `resume`, every bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineControlParams {
    /// `pause` or `resume`.
    pub control: String,
}

/// Result of [`METHOD_ENGINE_CONTROL`]: the bots the table accepted it for.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineControlResponse {
    /// Ids the control changed.
    pub changed: Vec<String>,
    /// What the caller has to know about a pause that worked but could not be
    /// saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Parameters of [`METHOD_RESEARCH_BACKTEST`]: an in-memory historical simulation over
/// stored closed bars.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchBacktestParams {
    /// Built-in strategy id (or later `draft:<name>` in `M-03`).
    pub strategy_ref: String,
    /// Instrument symbol, for example `BTC/USD` or `BTC`.
    pub symbol: String,
    /// Bar interval of the candle series.
    pub timeframe: Timeframe,
    /// Inclusive start of the candle window, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start: Timestamp,
    /// Exclusive end of the candle window, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end: Timestamp,
    /// Starting cash in quote currency (defaults to `100000.00`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_cash: Option<Decimal>,
    /// Taker fee in basis points, applied to entry and exit (defaults to `4.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_bps: Option<Decimal>,
    /// Adverse slippage in basis points, applied to entry and exit (defaults to `3.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slippage_bps: Option<Decimal>,
}

/// Explicit simulation assumptions returned with every [`ResearchBacktestResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchBacktestAssumptions {
    /// Bar source policy (`"closed_only"` — stored closed venue bars, never ticker-built or mixed).
    pub bars: String,
    /// Fill timing policy (`"next_bar_open"` — signals on bar `t` fill at bar `t+1`'s open).
    pub fill_timing: String,
    /// Taker fee in basis points applied on entry and exit.
    pub fee_bps: Decimal,
    /// Adverse slippage in basis points applied on entry and exit.
    pub slippage_bps: Decimal,
    /// Risk budget per trade in percent of cash (spot reference sizing).
    pub risk_per_trade_pct: f64,
    /// ATR multiple for the initial stop-loss.
    pub stop_loss_atr_mult: f64,
    /// Execution model description from `ap-backtest`.
    pub execution_model: String,
    /// Annualization basis used for Sharpe and Sortino.
    pub annualization_basis: String,
    /// Standing research disclaimer.
    pub disclaimer: String,
    /// Always `true`: the run ran in memory only, with no write to the ledger or disk.
    pub in_memory_only: bool,
}

/// Result of [`METHOD_RESEARCH_BACKTEST`]: bounded report of one in-memory backtest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchBacktestResponse {
    /// Deterministic run id (`BT-<base36>`).
    pub id: String,
    /// Built-in strategy id that ran.
    pub strategy_id: StrategyId,
    /// Display name of the strategy.
    pub strategy_name: String,
    /// Canonical instrument symbol.
    pub symbol: String,
    /// Bar interval of the replayed bars.
    pub timeframe: Timeframe,
    /// Single venue whose stored closed bars were replayed.
    pub venue: ProviderId,
    /// Number of closed bars replayed (`35..=20000`).
    pub candle_count: usize,
    /// Open time of the first replayed bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start_time: Timestamp,
    /// Open time of the last replayed bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end_time: Timestamp,
    /// Starting cash in quote currency.
    pub initial_capital: Decimal,
    /// Ending equity after the final mark and forced close (simulator report value).
    pub final_equity: f64,
    /// Stated assumptions under which the simulation ran.
    pub assumptions: ResearchBacktestAssumptions,
    /// Full-sample performance metrics computed over all `candle_count` bars.
    pub metrics: BacktestMetrics,
    /// Mark-to-market equity curve, downsampled to at most 500 points when longer.
    pub equity_curve: Vec<EquityPoint>,
    /// Total points in the full equity curve before downsampling (`== candle_count`).
    pub equity_points_total: usize,
    /// `true` when `equity_curve` was downsampled to keep the response bounded.
    pub equity_curve_downsampled: bool,
    /// Realized round-trip trades in close order, capped at 200.
    pub trades: Vec<BacktestTrade>,
    /// Total realized trades (`== metrics.total_trades`).
    pub trades_total: usize,
    /// `true` when `trades` was truncated to the first 200 trades.
    pub trades_truncated: bool,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

/// Explicit simulation assumptions returned with walk-forward, CPCV, and reality-check
/// research studies (`D-204`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchStudyAssumptions {
    /// Bar source policy (`"closed_only"` — stored closed venue bars, never ticker-built or mixed).
    pub bars: String,
    /// Fill timing policy (`"next_bar_open"` — signals on bar `t` fill at bar `t+1`'s open).
    pub fill_timing: String,
    /// Base taker fee in basis points applied on entry and exit.
    pub fee_bps: Decimal,
    /// Base adverse slippage in basis points applied on entry and exit.
    pub slippage_bps: Decimal,
    /// Annualization basis used for Sharpe and Sortino.
    pub annualization_basis: String,
    /// Standing research disclaimer.
    pub disclaimer: String,
    /// Always `true`: the study ran in memory only, with no write to the ledger or disk.
    pub in_memory_only: bool,
}

/// Parameters of [`METHOD_RESEARCH_WALK_FORWARD`]: in-memory chronological walk-forward
/// validation over stored closed bars.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchWalkForwardParams {
    /// Built-in strategy id (or later `draft:<name>` in `M-03`).
    pub strategy_ref: String,
    /// Instrument symbol, for example `BTC/USD` or `BTC`.
    pub symbol: String,
    /// Bar interval of the candle series.
    pub timeframe: Timeframe,
    /// Inclusive start of the candle window, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start: Timestamp,
    /// Exclusive end of the candle window, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end: Timestamp,
    /// Starting cash in quote currency (defaults to `100000.00`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_cash: Option<Decimal>,
    /// Taker fee in basis points (defaults to `4.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_bps: Option<Decimal>,
    /// Adverse slippage in basis points (defaults to `3.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slippage_bps: Option<Decimal>,
    /// Number of chronological walk-forward folds (`2..=12`; defaults to the reference 3-window plan).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folds: Option<usize>,
    /// Fraction of history assigned to the first training window (`0.5..=0.85`; defaults to `0.7`
    /// when `folds` is given).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub train_ratio: Option<f64>,
}

/// Result of [`METHOD_RESEARCH_WALK_FORWARD`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchWalkForwardResponse {
    /// Built-in strategy id that ran.
    pub strategy_id: StrategyId,
    /// Display name of the strategy.
    pub strategy_name: String,
    /// Canonical instrument symbol.
    pub symbol: String,
    /// Bar interval of the replayed bars.
    pub timeframe: Timeframe,
    /// Single venue whose stored closed bars were replayed.
    pub venue: ProviderId,
    /// Number of closed bars replayed.
    pub candle_count: usize,
    /// Open time of the first replayed bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start_time: Timestamp,
    /// Open time of the last replayed bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end_time: Timestamp,
    /// Starting cash in quote currency.
    pub initial_capital: Decimal,
    /// Number of walk-forward windows evaluated.
    pub folds: usize,
    /// Effective `trainRatio` when custom folding was requested (`None` for reference 3-window plan).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub train_ratio: Option<f64>,
    /// Stated assumptions under which the study ran.
    pub assumptions: ResearchStudyAssumptions,
    /// Overall walk-forward verdict (`ROBUST`, `MODERATE`, `OVERFIT_WARNING`).
    pub verdict: WalkForwardVerdict,
    /// Mean in-sample Sharpe across windows.
    pub avg_in_sample_sharpe: f64,
    /// Mean out-of-sample Sharpe across windows.
    pub avg_out_of_sample_sharpe: f64,
    /// Compounded out-of-sample return across windows, in percent.
    pub combined_oos_return_pct: f64,
    /// Out-of-sample to in-sample Sharpe ratio.
    pub degradation_ratio: f64,
    /// Number of windows with positive out-of-sample return.
    pub profitable_windows: usize,
    /// Per-window train/test metrics and frozen parameters.
    pub windows: Vec<WalkForwardWindow>,
    /// Explanation of the in-sample objective function.
    pub objective_note: String,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

/// Parameters of [`METHOD_RESEARCH_CPCV`]: in-memory combinatorial purged cross-validation
/// over stored closed bars.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchCpcvParams {
    /// Built-in strategy id (or later `draft:<name>` in `M-03`).
    pub strategy_ref: String,
    /// Instrument symbol, for example `BTC/USD` or `BTC`.
    pub symbol: String,
    /// Bar interval of the candle series.
    pub timeframe: Timeframe,
    /// Inclusive start of the candle window, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start: Timestamp,
    /// Exclusive end of the candle window, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end: Timestamp,
    /// Starting cash in quote currency (defaults to `100000.00`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_cash: Option<Decimal>,
    /// Taker fee in basis points (defaults to `4.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_bps: Option<Decimal>,
    /// Adverse slippage in basis points (defaults to `3.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slippage_bps: Option<Decimal>,
    /// Number of contiguous chronological groups (`4..=12`, default `6`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<usize>,
    /// Number of groups held out per split (`1..=4`, default `2`, `C(groups, testGroups) <= 30`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_groups: Option<usize>,
    /// Bars purged on each side of a test group (`0..=500`, default `1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_bars: Option<usize>,
    /// Additional embargo bars dropped after a test group (`0..=500`, default `1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embargo_bars: Option<usize>,
    /// Optional session-wide trial count for Deflated Sharpe (`1..=10000`; floored at internal grid size `9`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_trials: Option<usize>,
}

/// Result of [`METHOD_RESEARCH_CPCV`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchCpcvResponse {
    /// Built-in strategy id that ran.
    pub strategy_id: StrategyId,
    /// Display name of the strategy.
    pub strategy_name: String,
    /// Canonical instrument symbol.
    pub symbol: String,
    /// Bar interval of the replayed bars.
    pub timeframe: Timeframe,
    /// Single venue whose stored closed bars were replayed.
    pub venue: ProviderId,
    /// Number of closed bars replayed.
    pub candle_count: usize,
    /// Open time of the first replayed bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start_time: Timestamp,
    /// Open time of the last replayed bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end_time: Timestamp,
    /// Starting cash in quote currency.
    pub initial_capital: Decimal,
    /// Stated assumptions under which the study ran.
    pub assumptions: ResearchStudyAssumptions,
    /// Effective CPCV split configuration.
    pub config: CpcvConfig,
    /// Effective trial count used for DSR (`max(gridTrialCount, nTrials)`).
    pub trial_count: usize,
    /// Size of the internal candidate parameter grid (`9`).
    pub grid_trial_count: usize,
    /// Probability of backtest overfitting (`0..=1`).
    pub pbo: f64,
    /// Probabilistic Sharpe ratio (`0..=1`).
    pub psr: f64,
    /// Deflated Sharpe ratio adjusted for `trial_count` (`0..=1`).
    pub dsr: f64,
    /// Expected maximum Sharpe under the null hypothesis across `trial_count` trials.
    pub expected_max_sharpe: f64,
    /// Minimum track record length in bars, or `None` when Sharpe does not clear the benchmark.
    pub min_track_record_length: Option<f64>,
    /// Mean in-sample Sharpe across all CPCV folds.
    pub avg_in_sample_sharpe: f64,
    /// Mean out-of-sample Sharpe across all CPCV folds.
    pub avg_out_of_sample_sharpe: f64,
    /// Compounded out-of-sample return across the base groups, in percent.
    pub combined_oos_return_pct: f64,
    /// Folds with positive out-of-sample return.
    pub profitable_folds: usize,
    /// Total CPCV folds evaluated (`C(groups, testGroups)`).
    pub folds_total: usize,
    /// Completed CPCV fold results.
    pub folds: Vec<CpcvFold>,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

/// Parameters of [`METHOD_RESEARCH_REALITY_CHECK`]: in-memory eight-check overfitting and
/// cost-stress gate over stored closed bars (Plan §9.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchRealityCheckParams {
    /// Built-in strategy id (or later `draft:<name>` in `M-03`).
    pub strategy_ref: String,
    /// Instrument symbol, for example `BTC/USD` or `BTC`.
    pub symbol: String,
    /// Bar interval of the candle series.
    pub timeframe: Timeframe,
    /// Inclusive start of the candle window, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start: Timestamp,
    /// Exclusive end of the candle window, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end: Timestamp,
    /// Required session-wide count of strategy/parameter variations tested (`1..=10000`).
    pub n_trials: usize,
    /// Starting cash in quote currency (defaults to `100000.00`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_cash: Option<Decimal>,
    /// Base taker fee in basis points (defaults to `4.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_bps: Option<Decimal>,
    /// Base adverse slippage in basis points (defaults to `3.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slippage_bps: Option<Decimal>,
    /// Number of contiguous CPCV groups (`4..=12`, default `6`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpcv_groups: Option<usize>,
    /// Number of CPCV test groups held out per split (`1..=4`, default `2`, `C(groups, testGroups) <= 30`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpcv_test_groups: Option<usize>,
    /// Purge bars dropped on each side of a test group (`0..=500`, default `5`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_bars: Option<usize>,
    /// Embargo bars dropped after a test group (`0..=500`, default `5`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embargo_bars: Option<usize>,
    /// Cost multipliers to stress-test (`1..=5` entries, each `0.5..=10.0`, default `["1.0", "2.0", "3.0"]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_multipliers: Option<Vec<Decimal>>,
}

/// Result of [`METHOD_RESEARCH_REALITY_CHECK`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchRealityCheckResponse {
    /// Built-in strategy id that ran.
    pub strategy_id: StrategyId,
    /// Display name of the strategy.
    pub strategy_name: String,
    /// Canonical instrument symbol.
    pub symbol: String,
    /// Bar interval of the replayed bars.
    pub timeframe: Timeframe,
    /// Single venue whose stored closed bars were replayed.
    pub venue: ProviderId,
    /// Number of closed bars replayed.
    pub candle_count: usize,
    /// Open time of the first replayed bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start_time: Timestamp,
    /// Open time of the last replayed bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end_time: Timestamp,
    /// Starting cash in quote currency.
    pub initial_capital: Decimal,
    /// Stated assumptions under which the study ran.
    pub assumptions: ResearchStudyAssumptions,
    /// Structured verdict (`PASS`, `WARN`, `FAIL`).
    pub verdict: RealityCheckVerdict,
    /// Recommended next step (`PROCEED_TO_PAPER`, `REVIEW`, `REJECT`).
    pub next_action: RealityCheckAction,
    /// Deterministic one-line summary of the verdict.
    pub summary: String,
    /// Trial count reported by the caller.
    pub reported_trials: usize,
    /// Effective trial count used in DSR (`max(gridTrialCount, reportedTrials)`).
    pub effective_trial_count: usize,
    /// Size of the internal candidate parameter grid (`9`).
    pub grid_trial_count: usize,
    /// Effective CPCV configuration used for the check.
    pub cpcv_config: CpcvConfig,
    /// Total CPCV folds evaluated.
    pub cpcv_folds: usize,
    /// Probability of backtest overfitting (`0..=1`).
    pub pbo: f64,
    /// Probabilistic Sharpe ratio (`0..=1`).
    pub psr: f64,
    /// Deflated Sharpe ratio (`0..=1`).
    pub dsr: f64,
    /// Expected maximum Sharpe under the null hypothesis across `effectiveTrialCount` trials.
    pub expected_max_sharpe: f64,
    /// Minimum track record length in bars, or `None` when Sharpe does not clear the benchmark.
    pub min_track_record_length: Option<f64>,
    /// Mean in-sample Sharpe across CPCV folds.
    pub avg_in_sample_sharpe: f64,
    /// Mean out-of-sample Sharpe across CPCV folds.
    pub avg_out_of_sample_sharpe: f64,
    /// Compounded out-of-sample return at base costs, in percent.
    pub combined_oos_return_pct: f64,
    /// Out-of-sample return observations compared against minimum track record length.
    pub oos_observations: usize,
    /// All eight named criteria with measured values, thresholds, and explanations.
    pub checks: Vec<RealityCheckCheck>,
    /// Cost-stress outcomes for the exact multipliers requested by the caller.
    pub cost_stress: Vec<CostStressResult>,
    /// Canonical `[1.0, 2.0, 3.0]` cost-stress outcomes evaluated by the verdict gates.
    pub canonical_cost_stress: Vec<CostStressResult>,
    /// `true` when the caller omitted one or more of `[1.0, 2.0, 3.0]` and the engine added
    /// them so the canonical 2x/3x cost-survival gates could not be bypassed.
    pub canonical_multipliers_added: bool,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use ap_backtest::BacktestRequest;
    use ap_core::enums::{OperationalMode, Timeframe};
    use ap_strategy::StrategyId;
    use jiff::Timestamp;
    use serde_json::json;

    use super::*;

    const OPEN_MS: i64 = 1_767_225_600_000;

    fn instant(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).expect("valid instant")
    }

    #[test]
    fn bot_documents_round_trip_with_camel_case_fields() {
        let bot = BotView {
            id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
            name: "alpha".to_owned(),
            symbol: "BTC/USD".to_owned(),
            timeframe: "1m".to_owned(),
            strategy: "ema_crossover".to_owned(),
            qty: Some("0.01".to_owned()),
            capital_usd: None,
            risk_pct: None,
            stop_atr: "2".to_owned(),
            window_bars: 2_000,
            state: "running".to_owned(),
            bars_seen: 7,
            last_bar_at: Some("2026-12-10T12:34:00Z".to_owned()),
            halt_reason: None,
        };
        let warning = None;
        let value = serde_json::to_value(BotResponse { bot, warning }).expect("serializes");
        assert!(value.get("warning").is_none(), "{value}");
        assert_eq!(value["bot"]["windowBars"], json!(2_000));
        assert_eq!(value["bot"]["barsSeen"], json!(7));
        assert_eq!(value["bot"]["lastBarAt"], json!("2026-12-10T12:34:00Z"));
        assert_eq!(value["bot"]["qty"], json!("0.01"));
        assert_eq!(value["bot"]["stopAtr"], json!("2"));
        assert!(value["bot"].get("capitalUsd").is_none(), "{value}");
        assert!(
            value["bot"].get("haltReason").is_none(),
            "an absent reason is absent, not null: {value}"
        );

        let params: BotCreateParams = serde_json::from_value(json!({
            "name": "alpha",
            "symbol": "BTC/USD",
            "timeframe": "1m",
            "strategy": "ema_crossover",
        }))
        .expect("minimal create params parse");
        assert_eq!(params.window_bars, None, "the engine default applies");
        assert_eq!((params.qty, params.capital_usd), (None, None));

        let status: EngineStatusResponse =
            serde_json::from_value(json!({"total": 1, "running": 1}))
                .expect("absent counts are zero");
        assert_eq!(status.paused, 0, "a missing count defaults to zero");
        assert!(status.series.is_empty());
    }

    #[test]
    fn api_version_is_pinned() {
        assert_eq!(API_VERSION, "0.1.0");
    }

    #[test]
    fn health_response_round_trips_with_camel_case_fields() {
        let health = HealthResponse::ready("algopal", OperationalMode::Paper);
        let value = serde_json::to_value(&health).expect("serializes");

        assert_eq!(value["apiVersion"], json!("0.1.0"));
        assert_eq!(value["service"], json!("algopal"));
        assert_eq!(value["status"], json!("OK"));
        assert_eq!(value["mode"], json!("PAPER"));
        assert_eq!(value["capabilities"]["history"], json!(true));
        assert!(value.get("detail").is_none(), "no absent optional field");

        let decoded: HealthResponse = serde_json::from_value(value).expect("deserializes");
        assert_eq!(decoded, health);
    }

    #[test]
    fn candles_query_encodes_timestamps_as_unix_millis() {
        let query = CandlesQuery::new(
            "BTC/USD",
            Timeframe::H1,
            instant(OPEN_MS),
            instant(OPEN_MS + 3_600_000),
        )
        .with_venue(ProviderId::Hyperliquid)
        .with_limit(500);
        let value = serde_json::to_value(&query).expect("serializes");

        assert_eq!(value["start"], json!(OPEN_MS));
        assert_eq!(value["end"], json!(OPEN_MS + 3_600_000));
        assert_eq!(value["limit"], json!(500));
        assert_eq!(value["timeframe"], json!("1h"));
        assert_eq!(value["venue"], json!("HYPERLIQUID"));

        let decoded: CandlesQuery = serde_json::from_value(value).expect("deserializes");
        assert_eq!(decoded, query);
    }

    #[test]
    fn backtest_run_request_round_trips() {
        let request = BacktestRequest {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::H1,
            strategy_id: StrategyId::EmaCrossover,
            initial_capital: 100_000.0,
            fee_bps: 4.0,
            slippage_bps: 3.0,
            risk_per_trade_pct: 1.0,
            stop_loss_atr_mult: 2.0,
        };
        let envelope = BacktestRunRequest::new(
            request,
            instant(OPEN_MS),
            instant(OPEN_MS + 86_400_000),
            instant(OPEN_MS + 86_400_000),
        )
        .with_venue(ProviderId::Kraken);
        let value = serde_json::to_value(&envelope).expect("serializes");

        assert_eq!(value["request"]["strategyId"], json!("ema_crossover"));
        assert_eq!(value["venue"], json!("KRAKEN"));
        assert_eq!(value["generatedAt"], json!(OPEN_MS + 86_400_000));

        let decoded: BacktestRunRequest = serde_json::from_value(value).expect("deserializes");
        assert_eq!(decoded, envelope);
    }

    #[test]
    fn parameter_kind_maps_from_the_strategy_crate() {
        assert_eq!(ParameterKind::from(ParamKind::Whole), ParameterKind::Whole);
        assert_eq!(
            ParameterKind::from(ParamKind::Continuous),
            ParameterKind::Continuous
        );
    }

    #[test]
    fn rpc_method_names_are_pinned() {
        assert_eq!(METHOD_KILL_SET, "kill.set");
        assert_eq!(METHOD_KILL_STATUS, "kill.status");
        assert_eq!(METHOD_DAEMON_STOP, "daemon.stop");
        assert_eq!(METHOD_ACCOUNT_POSITIONS, "account.positions");
        assert_eq!(METHOD_ACCOUNT_ORDERS, "account.orders");
        assert_eq!(METHOD_ACCOUNT_FILLS, "account.fills");
        assert_eq!(METHOD_ORDER_CANCEL, "order.cancel");
        assert_eq!(METHOD_RESEARCH_BACKTEST, "research.backtest");
        assert_eq!(METHOD_RESEARCH_WALK_FORWARD, "research.walk_forward");
        assert_eq!(METHOD_RESEARCH_CPCV, "research.cpcv");
        assert_eq!(METHOD_RESEARCH_REALITY_CHECK, "research.reality_check");
    }

    #[test]
    fn account_list_params_may_leave_everything_out() {
        let params: AccountListParams = serde_json::from_value(json!({})).expect("deserializes");
        assert_eq!(params, AccountListParams::default());

        let params = AccountListParams {
            book: Some("manual".to_owned()),
            all: true,
            limit: Some(5),
        };
        let value = serde_json::to_value(&params).expect("serializes");
        assert_eq!(value, json!({ "book": "manual", "all": true, "limit": 5 }));
        let decoded: AccountListParams = serde_json::from_value(value).expect("deserializes");
        assert_eq!(decoded, params);
    }

    #[test]
    fn kill_set_params_round_trip() {
        let params = KillSetParams {
            level: Some("flatten".to_owned()),
            reason: Some("manual drill".to_owned()),
            book: Some("main".to_owned()),
        };
        let value = serde_json::to_value(&params).expect("serializes");
        assert_eq!(
            value,
            json!({ "level": "flatten", "reason": "manual drill", "book": "main" })
        );
        let decoded: KillSetParams = serde_json::from_value(value).expect("deserializes");
        assert_eq!(decoded, params);

        let read = KillSetParams::default();
        let value = serde_json::to_value(&read).expect("serializes");
        assert_eq!(
            value,
            json!({}),
            "a read request omits every optional field"
        );
        let decoded: KillSetParams = serde_json::from_value(value).expect("deserializes");
        assert_eq!(decoded, read);
    }

    #[test]
    fn kill_status_params_round_trip() {
        let params = KillStatusParams {
            book: Some("main".to_owned()),
        };
        let value = serde_json::to_value(&params).expect("serializes");
        assert_eq!(value, json!({ "book": "main" }));
        let decoded: KillStatusParams = serde_json::from_value(value).expect("deserializes");
        assert_eq!(decoded, params);

        let all = KillStatusParams::default();
        let value = serde_json::to_value(&all).expect("serializes");
        assert_eq!(value, json!({}));
        let decoded: KillStatusParams = serde_json::from_value(value).expect("deserializes");
        assert_eq!(decoded, all);
    }

    #[test]
    fn daemon_stop_response_round_trips() {
        let response = DaemonStopResponse {
            stopping: true,
            pid: 4_242,
        };
        let value = serde_json::to_value(response).expect("serializes");
        assert_eq!(value, json!({ "stopping": true, "pid": 4242 }));
        let decoded: DaemonStopResponse = serde_json::from_value(value).expect("deserializes");
        assert_eq!(decoded, response);
    }
}
