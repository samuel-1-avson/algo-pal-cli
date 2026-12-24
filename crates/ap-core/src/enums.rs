//! Domain enums shared by instruments, orders, bots, alerts, and agents.
//!
//! Every enum mirrors a string union in the TypeScript reference (`lib/types.ts`)
//! and keeps its exact JSON spelling, so payloads written by the reference
//! deserialize here and payloads written here deserialize in the reference.
//!
//! Enums are `#[non_exhaustive]`: a later phase may add variants without a
//! breaking change, so downstream crates must include a wildcard arm when they
//! match. [`Actor`] is the exception to the plain string-union mapping; see its
//! documentation for the `KIND:<ulid>` wire form.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    error::CoreError,
    ids::{AgentId, BotId, ClientId, PluginId},
};

/// Asset class of a tradable instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum AssetClass {
    /// Crypto assets, including perpetuals.
    Crypto,
    /// Foreign-exchange currency pairs.
    Forex,
    /// Commodities such as gold.
    Commodities,
    /// Single-name equities.
    Stocks,
    /// Equity indices.
    Indices,
}

/// Contract type of an instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum InstrumentType {
    /// Perpetual futures contract.
    Perpetual,
    /// Spot pair.
    Spot,
    /// Foreign-exchange pair.
    FxPair,
    /// Dated futures contract.
    Futures,
    /// Single-name equity.
    Equity,
    /// Exchange-traded fund.
    Etf,
    /// Cash index.
    Index,
}

/// Health and freshness of a market-data feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum FeedStatus {
    /// Streaming live and within its freshness budget.
    Live,
    /// Streaming but delayed by the venue.
    Delayed,
    /// Served from recorded history, not a live feed.
    Historical,
    /// Connected to a testnet venue; never a real-money feed.
    Testnet,
    /// Connected but past its freshness budget.
    Stale,
    /// Not connected; values may be out of date.
    Disconnected,
    /// No data available for this instrument.
    Unavailable,
}

/// Current trading session of an instrument's venue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum MarketSessionState {
    /// Continuous 24/7 trading, as on crypto venues.
    #[serde(rename = "OPEN_24_7")]
    Open24x7,
    /// The venue's regular session.
    Regular,
    /// Pre-market session.
    PreMarket,
    /// After-hours session.
    AfterHours,
    /// The venue is closed.
    Closed,
}

/// Market-data provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum ProviderId {
    /// Hyperliquid perpetuals.
    Hyperliquid,
    /// Kraken spot markets.
    Kraken,
    /// Yahoo Finance (unofficial; behind the `unofficial-sources` feature).
    YahooFinance,
    /// ECB reference rates via Frankfurter.
    EcbFrankfurter,
    /// open.er-api v6 reference rates.
    OpenErApi,
    /// Aggregated FX reference-rate family (Frankfurter/open.er-api).
    FxReference,
    /// Coinbase Exchange public candles, used only for history seeding.
    Coinbase,
}

/// Bar aggregation interval.
///
/// The wire form is the reference's lowercase spelling (`1m`, `5m`, `15m`, `1h`,
/// `4h`, `1d`), not `SCREAMING_SNAKE_CASE`, because the TypeScript union uses
/// those exact literals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Timeframe {
    /// One second. Built from live trades only and never backfilled: no venue
    /// in the port serves one-second history, so the series starts when the
    /// feed does (ADR-015).
    #[serde(rename = "1s")]
    S1,
    /// One minute.
    #[serde(rename = "1m")]
    M1,
    /// Five minutes.
    #[serde(rename = "5m")]
    M5,
    /// Fifteen minutes.
    #[serde(rename = "15m")]
    M15,
    /// One hour.
    #[serde(rename = "1h")]
    H1,
    /// Four hours.
    #[serde(rename = "4h")]
    H4,
    /// One day.
    #[serde(rename = "1d")]
    D1,
}

/// Operating mode of the platform or a single execution request.
///
/// There is deliberately no `Live` variant: real-money execution is a
/// compile-time feature that stays off, and [`OperationalMode::LiveLocked`] is
/// the locked placeholder the reference exposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum OperationalMode {
    /// Research and indicator work with no order flow.
    Research,
    /// Historical simulation.
    Backtest,
    /// Simulated paper trading with virtual funds.
    Paper,
    /// Testnet execution against a venue's sandbox.
    Testnet,
    /// Real-money execution is locked; no such code path exists.
    LiveLocked,
}

/// Side of an order or fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum OrderSide {
    /// Buy, increasing a long or reducing a short.
    Buy,
    /// Sell, increasing a short or reducing a long.
    Sell,
}

/// Execution instruction for an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum OrderType {
    /// Execute immediately at the best available price.
    Market,
    /// Rest at a limit price or better.
    Limit,
    /// Become a market order when the stop price trades through.
    StopLoss,
    /// Become a limit order when the stop price trades through.
    StopLimit,
    /// Entry plus linked stop-loss and take-profit legs.
    Bracket,
    /// Time-weighted average price execution over slices.
    Twap,
}

/// How long an order remains executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum TimeInForce {
    /// Good until canceled.
    Gtc,
    /// Immediate or cancel; any remainder is canceled.
    Ioc,
    /// Fill or kill; the whole quantity must fill immediately.
    Fok,
    /// Post only; the order must rest as a maker.
    PostOnly,
    /// Good until a date; rests until `expires_at`, then expires.
    Gtd,
}

/// Lifecycle state of an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum OrderStatus {
    /// Constructed locally but not validated.
    Created,
    /// Passed local validation.
    Validated,
    /// Passed the pre-trade risk evaluation.
    RiskApproved,
    /// Sent to the venue and awaiting acknowledgement.
    Submitted,
    /// Acknowledged by the venue.
    Acknowledged,
    /// Some quantity has filled.
    PartiallyFilled,
    /// The full quantity has filled.
    Filled,
    /// Canceled before completion.
    Canceled,
    /// Rejected by risk or the venue.
    Rejected,
    /// Expired because its time in force elapsed.
    Expired,
    /// State cannot be determined; requires reconciliation.
    Unknown,
}

/// Lifecycle state of a trading bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum BotLifecycleStatus {
    /// Authored but not validated.
    Draft,
    /// Configuration validated.
    Validated,
    /// Backtested at least once.
    Backtested,
    /// Running against paper venues.
    PaperTrading,
    /// Temporarily paused; state is retained.
    Paused,
    /// Stopped; no further evaluation.
    Stopped,
    /// Failed and requires operator attention.
    Error,
}

/// Directional signal emitted by a strategy or bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum TradeSignal {
    /// Open or add to a long.
    Buy,
    /// Open or add to a short.
    Sell,
    /// No action.
    Hold,
}

/// Severity of a bot log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum BotLogLevel {
    /// Informational lifecycle message.
    Info,
    /// A strategy signal was produced.
    Signal,
    /// An order was submitted or updated.
    Order,
    /// A risk check ran or blocked an action.
    Risk,
    /// The bot encountered an error.
    Error,
}

/// Confirmation state of an order intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum IntentStatus {
    /// Awaiting the operator's confirmation within its TTL.
    PendingConfirmation,
    /// Proposed by an agent, MCP client or plugin, and awaiting an operator's
    /// approval within its TTL before it can be confirmed (D-056).
    PendingApproval,
    /// Confirmed; eligible to become an order after a fresh risk check.
    Confirmed,
    /// Rejected by risk or the operator.
    Rejected,
    /// The confirmation TTL elapsed.
    Expired,
}

/// Condition an alert rule watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum AlertConditionType {
    /// Price rose above the threshold.
    PriceAbove,
    /// Price fell below the threshold.
    PriceBelow,
    /// RSI rose above the threshold.
    RsiAbove,
    /// RSI fell below the threshold.
    RsiBelow,
    /// Account drawdown exceeded the threshold.
    DrawdownAbove,
}

/// Severity of an alert or alert rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum AlertSeverity {
    /// Informational.
    Info,
    /// Degraded but not critical.
    Warn,
    /// Requires immediate attention.
    Critical,
}

/// Country or region an economic event belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum EconomicCountry {
    /// United States.
    Us,
    /// European Union.
    Eu,
    /// United Kingdom.
    Uk,
    /// Japan.
    Jp,
    /// Multi-region or global event.
    Global,
}

/// Market impact of an economic event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum EventImpact {
    /// Expected to move markets materially.
    High,
    /// Expected to move markets modestly.
    Medium,
}

/// Who caused a state change.
///
/// The wire form is a single string, matching the reference's actor strings:
///
/// | Variant | Wire form |
/// | --- | --- |
/// | [`Actor::Operator`] | `USER` |
/// | [`Actor::System`] | `SYSTEM` |
/// | [`Actor::Bot`] | `BOT:<ulid>` |
/// | [`Actor::Agent`] | `AGENT:<ulid>` |
/// | [`Actor::Mcp`] | `MCP:<ulid>` |
/// | [`Actor::Plugin`] | `PLUGIN:<ulid>` |
///
/// Parsing is strict: prefixes are uppercase and the payload must be a valid
/// ULID. Bare `BOT`, legacy reference ids such as `BOT-AB12`, and empty payloads
/// are rejected so a malformed audit trail cannot be silently accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Actor {
    /// The human operator at the terminal (`USER`).
    Operator,
    /// A system subsystem, such as the scheduler or risk engine (`SYSTEM`).
    System,
    /// A trading bot.
    Bot(BotId),
    /// An AI agent.
    Agent(AgentId),
    /// An MCP or API client.
    Mcp(ClientId),
    /// A WASM plugin.
    Plugin(PluginId),
}

impl Actor {
    /// Every label that [`Self::kind`] gives, in the order of the variants.
    pub const KINDS: [&'static str; 6] = ["USER", "SYSTEM", "BOT", "AGENT", "MCP", "PLUGIN"];

    /// Short kind label used in logs and metrics, without the identifier.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Operator => "USER",
            Self::System => "SYSTEM",
            Self::Bot(_) => "BOT",
            Self::Agent(_) => "AGENT",
            Self::Mcp(_) => "MCP",
            Self::Plugin(_) => "PLUGIN",
        }
    }
}

/// Builds the error returned for an actor string that cannot be parsed.
fn invalid_actor(raw: &str) -> CoreError {
    CoreError::InvalidId {
        kind: "actor",
        value: raw.to_owned(),
        reason: "expected USER, SYSTEM, or BOT/AGENT/MCP/PLUGIN followed by a ULID",
    }
}

impl fmt::Display for Actor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Operator => f.write_str("USER"),
            Self::System => f.write_str("SYSTEM"),
            Self::Bot(id) => write!(f, "BOT:{id}"),
            Self::Agent(id) => write!(f, "AGENT:{id}"),
            Self::Mcp(id) => write!(f, "MCP:{id}"),
            Self::Plugin(id) => write!(f, "PLUGIN:{id}"),
        }
    }
}

impl FromStr for Actor {
    type Err = CoreError;

    /// Parses the wire form described on [`Actor`].
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::InvalidId`] when the string is not `USER`,
    /// `SYSTEM`, or a known `KIND:<ulid>` form.
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "USER" => Ok(Self::Operator),
            "SYSTEM" => Ok(Self::System),
            _ => {
                let (kind, payload) = raw.split_once(':').ok_or_else(|| invalid_actor(raw))?;
                match kind {
                    "BOT" => payload
                        .parse()
                        .map(Self::Bot)
                        .map_err(|_| invalid_actor(raw)),
                    "AGENT" => payload
                        .parse()
                        .map(Self::Agent)
                        .map_err(|_| invalid_actor(raw)),
                    "MCP" => payload
                        .parse()
                        .map(Self::Mcp)
                        .map_err(|_| invalid_actor(raw)),
                    "PLUGIN" => payload
                        .parse()
                        .map(Self::Plugin)
                        .map_err(|_| invalid_actor(raw)),
                    _ => Err(invalid_actor(raw)),
                }
            }
        }
    }
}

impl Serialize for Actor {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Actor {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use serde::de::DeserializeOwned;

    use super::*;

    const BOT_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

    /// Asserts the JSON spelling of `value` and that it deserializes back.
    #[allow(clippy::needless_pass_by_value)] // enum fixtures read better by value
    fn assert_wire<T>(value: T, wire: &str)
    where
        T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(&value).expect("enum serializes");
        assert_eq!(json, format!("\"{wire}\""));
        let back: T = serde_json::from_str(&json).expect("enum deserializes");
        assert_eq!(back, value);
    }

    #[test]
    fn instrument_enums_use_reference_wire_names() {
        assert_wire(AssetClass::Crypto, "CRYPTO");
        assert_wire(AssetClass::Forex, "FOREX");
        assert_wire(AssetClass::Commodities, "COMMODITIES");
        assert_wire(AssetClass::Stocks, "STOCKS");
        assert_wire(AssetClass::Indices, "INDICES");

        assert_wire(InstrumentType::Perpetual, "PERPETUAL");
        assert_wire(InstrumentType::Spot, "SPOT");
        assert_wire(InstrumentType::FxPair, "FX_PAIR");
        assert_wire(InstrumentType::Futures, "FUTURES");
        assert_wire(InstrumentType::Equity, "EQUITY");
        assert_wire(InstrumentType::Etf, "ETF");
        assert_wire(InstrumentType::Index, "INDEX");

        assert_wire(FeedStatus::Live, "LIVE");
        assert_wire(FeedStatus::Delayed, "DELAYED");
        assert_wire(FeedStatus::Historical, "HISTORICAL");
        assert_wire(FeedStatus::Testnet, "TESTNET");
        assert_wire(FeedStatus::Stale, "STALE");
        assert_wire(FeedStatus::Disconnected, "DISCONNECTED");
        assert_wire(FeedStatus::Unavailable, "UNAVAILABLE");

        assert_wire(MarketSessionState::Open24x7, "OPEN_24_7");
        assert_wire(MarketSessionState::Regular, "REGULAR");
        assert_wire(MarketSessionState::PreMarket, "PRE_MARKET");
        assert_wire(MarketSessionState::AfterHours, "AFTER_HOURS");
        assert_wire(MarketSessionState::Closed, "CLOSED");

        assert_wire(ProviderId::Hyperliquid, "HYPERLIQUID");
        assert_wire(ProviderId::Kraken, "KRAKEN");
        assert_wire(ProviderId::YahooFinance, "YAHOO_FINANCE");
        assert_wire(ProviderId::EcbFrankfurter, "ECB_FRANKFURTER");
        assert_wire(ProviderId::OpenErApi, "OPEN_ER_API");
        assert_wire(ProviderId::FxReference, "FX_REFERENCE");
        assert_wire(ProviderId::Coinbase, "COINBASE");

        assert_wire(OperationalMode::Research, "RESEARCH");
        assert_wire(OperationalMode::Backtest, "BACKTEST");
        assert_wire(OperationalMode::Paper, "PAPER");
        assert_wire(OperationalMode::Testnet, "TESTNET");
        assert_wire(OperationalMode::LiveLocked, "LIVE_LOCKED");
    }

    #[test]
    fn one_second_is_the_smallest_timeframe() {
        assert!(
            Timeframe::S1 < Timeframe::M1,
            "S1 sorts below every bar frame"
        );
        let wire = serde_json::to_string(&Timeframe::S1).expect("serializes");
        assert_eq!(wire, "\"1s\"");
        let parsed: Timeframe = serde_json::from_str("\"1s\"").expect("parses");
        assert_eq!(parsed, Timeframe::S1);
    }

    #[test]
    fn timeframe_uses_reference_wire_names() {
        assert_wire(Timeframe::S1, "1s");
        assert_wire(Timeframe::M1, "1m");
        assert_wire(Timeframe::M5, "5m");
        assert_wire(Timeframe::M15, "15m");
        assert_wire(Timeframe::H1, "1h");
        assert_wire(Timeframe::H4, "4h");
        assert_wire(Timeframe::D1, "1d");
    }

    #[test]
    fn order_enums_use_reference_wire_names() {
        assert_wire(OrderSide::Buy, "BUY");
        assert_wire(OrderSide::Sell, "SELL");

        assert_wire(OrderType::Market, "MARKET");
        assert_wire(OrderType::Limit, "LIMIT");
        assert_wire(OrderType::StopLoss, "STOP_LOSS");
        assert_wire(OrderType::StopLimit, "STOP_LIMIT");
        assert_wire(OrderType::Bracket, "BRACKET");
        assert_wire(OrderType::Twap, "TWAP");

        assert_wire(TimeInForce::Gtc, "GTC");
        assert_wire(TimeInForce::Ioc, "IOC");
        assert_wire(TimeInForce::Fok, "FOK");
        assert_wire(TimeInForce::PostOnly, "POST_ONLY");
        assert_wire(TimeInForce::Gtd, "GTD");

        assert_wire(OrderStatus::Created, "CREATED");
        assert_wire(OrderStatus::Validated, "VALIDATED");
        assert_wire(OrderStatus::RiskApproved, "RISK_APPROVED");
        assert_wire(OrderStatus::Submitted, "SUBMITTED");
        assert_wire(OrderStatus::Acknowledged, "ACKNOWLEDGED");
        assert_wire(OrderStatus::PartiallyFilled, "PARTIALLY_FILLED");
        assert_wire(OrderStatus::Filled, "FILLED");
        assert_wire(OrderStatus::Canceled, "CANCELED");
        assert_wire(OrderStatus::Rejected, "REJECTED");
        assert_wire(OrderStatus::Expired, "EXPIRED");
        assert_wire(OrderStatus::Unknown, "UNKNOWN");

        assert_wire(IntentStatus::PendingConfirmation, "PENDING_CONFIRMATION");
        assert_wire(IntentStatus::PendingApproval, "PENDING_APPROVAL");
        assert_wire(IntentStatus::Confirmed, "CONFIRMED");
        assert_wire(IntentStatus::Rejected, "REJECTED");
        assert_wire(IntentStatus::Expired, "EXPIRED");
    }

    #[test]
    fn bot_alert_and_event_enums_use_reference_wire_names() {
        assert_wire(BotLifecycleStatus::Draft, "DRAFT");
        assert_wire(BotLifecycleStatus::Validated, "VALIDATED");
        assert_wire(BotLifecycleStatus::Backtested, "BACKTESTED");
        assert_wire(BotLifecycleStatus::PaperTrading, "PAPER_TRADING");
        assert_wire(BotLifecycleStatus::Paused, "PAUSED");
        assert_wire(BotLifecycleStatus::Stopped, "STOPPED");
        assert_wire(BotLifecycleStatus::Error, "ERROR");

        assert_wire(TradeSignal::Buy, "BUY");
        assert_wire(TradeSignal::Sell, "SELL");
        assert_wire(TradeSignal::Hold, "HOLD");

        assert_wire(BotLogLevel::Info, "INFO");
        assert_wire(BotLogLevel::Signal, "SIGNAL");
        assert_wire(BotLogLevel::Order, "ORDER");
        assert_wire(BotLogLevel::Risk, "RISK");
        assert_wire(BotLogLevel::Error, "ERROR");

        assert_wire(AlertConditionType::PriceAbove, "PRICE_ABOVE");
        assert_wire(AlertConditionType::PriceBelow, "PRICE_BELOW");
        assert_wire(AlertConditionType::RsiAbove, "RSI_ABOVE");
        assert_wire(AlertConditionType::RsiBelow, "RSI_BELOW");
        assert_wire(AlertConditionType::DrawdownAbove, "DRAWDOWN_ABOVE");

        assert_wire(AlertSeverity::Info, "INFO");
        assert_wire(AlertSeverity::Warn, "WARN");
        assert_wire(AlertSeverity::Critical, "CRITICAL");

        assert_wire(EconomicCountry::Us, "US");
        assert_wire(EconomicCountry::Eu, "EU");
        assert_wire(EconomicCountry::Uk, "UK");
        assert_wire(EconomicCountry::Jp, "JP");
        assert_wire(EconomicCountry::Global, "GLOBAL");

        assert_wire(EventImpact::High, "HIGH");
        assert_wire(EventImpact::Medium, "MEDIUM");
    }

    #[test]
    fn actor_round_trips_every_supported_string_form() {
        let bot = BOT_ULID.parse::<BotId>().expect("valid ULID");
        let cases = [
            (Actor::Operator, "USER"),
            (Actor::System, "SYSTEM"),
            (Actor::Bot(bot), "BOT:01ARZ3NDEKTSV4RRFFQ69G5FAV"),
            (
                Actor::Agent(BOT_ULID.parse().expect("valid ULID")),
                "AGENT:01ARZ3NDEKTSV4RRFFQ69G5FAV",
            ),
            (
                Actor::Mcp(BOT_ULID.parse().expect("valid ULID")),
                "MCP:01ARZ3NDEKTSV4RRFFQ69G5FAV",
            ),
            (
                Actor::Plugin(BOT_ULID.parse().expect("valid ULID")),
                "PLUGIN:01ARZ3NDEKTSV4RRFFQ69G5FAV",
            ),
        ];

        for (actor, wire) in cases {
            let json = serde_json::to_string(&actor).expect("actor serializes");
            assert_eq!(json, format!("\"{wire}\""));
            let parsed: Actor = serde_json::from_str(&json).expect("actor deserializes");
            assert_eq!(parsed, actor);
            assert_eq!(parsed.to_string(), wire);
        }
        let kinds: Vec<&str> = cases.iter().map(|(actor, _)| actor.kind()).collect();
        assert_eq!(kinds, Actor::KINDS);
    }

    #[test]
    fn actor_parsing_is_strict() {
        for raw in [
            "",
            "user",
            "BOT",
            "BOT-AB12",
            "BOT:",
            "BOT:not-a-ulid",
            "ROOT:01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "BOT:01ARZ3NDEKTSV4RRFFQ69G5FAV:extra",
        ] {
            let result = raw.parse::<Actor>();
            match result {
                Err(CoreError::InvalidId { kind, value, .. }) => {
                    assert_eq!(kind, "actor");
                    assert_eq!(value, raw);
                }
                other => panic!("expected InvalidId for {raw:?}, got {other:?}"),
            }
            assert!(
                serde_json::from_str::<Actor>(&format!("\"{raw}\"")).is_err(),
                "{raw:?} must not deserialize as an actor"
            );
        }
    }

    #[test]
    fn actor_kind_matches_the_wire_prefix() {
        assert_eq!(Actor::Operator.kind(), "USER");
        assert_eq!(Actor::System.kind(), "SYSTEM");
        assert_eq!(
            Actor::Bot(BOT_ULID.parse().expect("valid ULID")).kind(),
            "BOT"
        );
    }
}
