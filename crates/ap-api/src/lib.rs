//! Client-facing request and response types plus the [`ApiClient`] trait.
//!
//! This crate is the boundary between the TUI (or any other client) and
//! whatever serves the data. It deliberately contains no I/O: it defines the
//! wire documents, the typed errors, and the trait, while the implementations
//! live with their transport.
//!
//! - Phase 4 has no daemon. `ap_tui::InProcessClient` implements [`ApiClient`]
//!   by reading the local history store and calling the pure backtester in the
//!   same process.
//! - Phase 5 adds an `IpcClient` that speaks JSON-RPC over a Unix socket or a
//!   named pipe (`TARGET_ARCHITECTURE` §10.1). It implements the same trait, so
//!   the TUI state tree and reducer do not change.
//!
//! # Invariants
//!
//! - Every document is `serde` with `camelCase` fields and Unix-millisecond
//!   timestamps, matching the rest of the workspace.
//! - Money and quantities are `ap_core::{Price, Qty}` or exact decimals, never
//!   `f64`. The only `f64` values are ratios in percent and the research metrics
//!   in [`ap_backtest::BacktestResult`], which is a report rather than an
//!   accounting ledger.
//! - No credentials and no secret material.
//! - [`ApiClient`] reads market history and runs a research backtest, nothing
//!   else. [`Monitor`] reads a running daemon and has no method that changes one.
//!   [`halt_trading`] is the app's one request that changes a daemon, and it
//!   can only stop trading.
//! - The trait is synchronous on purpose; [`ApiClient`] documents the async
//!   seam.

#![warn(missing_docs)]

pub mod access;
pub mod client;
pub mod control;
pub mod error;
pub mod ipc;
pub mod limit;
pub mod monitor;
pub mod types;

pub use access::{
    Access, Client, DAEMON_METHODS, InvalidMcpName, McpClient, McpName, Tier, method_access,
};
pub use client::ApiClient;
pub use control::{
    KillAnswer, TicketAnswer, cancel_order, confirm_order, halt_trading, preview_order,
};
pub use error::ApiError;
pub use monitor::{DaemonHealth, DaemonSnapshot, Monitor, Part, daemon_health, risk_status};
pub use types::{
    API_VERSION, AccountListParams, AlertView, ApiCapabilities, AuditEvent, AuditQueryParams,
    AuditQueryResponse, BacktestRunRequest, BacktestRunResponse, BookResult, BotControlParams,
    BotCreateParams, BotInfoParams, BotResponse, BotView, BotsListResponse, CandlesQuery,
    CandlesResponse, DaemonStopResponse, EngineControlParams, EngineControlResponse,
    EngineStatusResponse, FillView, HealthResponse, HealthStatus, KillSetParams, KillStatusParams,
    METHOD_ACCOUNT_FILLS, METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS, METHOD_AUDIT_QUERY,
    METHOD_BOTS_CONTROL, METHOD_BOTS_CREATE, METHOD_BOTS_INFO, METHOD_BOTS_LIST,
    METHOD_DAEMON_STOP, METHOD_ENGINE_CONTROL, METHOD_ENGINE_STATUS, METHOD_KILL_SET,
    METHOD_KILL_STATUS, METHOD_MARK_SET, METHOD_MARKET_CANDLES, METHOD_MARKET_QUOTE,
    METHOD_ORDER_CANCEL, METHOD_ORDER_CONFIRM, METHOD_ORDER_PREVIEW, METHOD_RESEARCH_BACKTEST,
    METHOD_RESEARCH_CPCV, METHOD_RESEARCH_REALITY_CHECK, METHOD_RESEARCH_WALK_FORWARD,
    METHOD_RISK_STATUS, METHOD_SYSTEM_HEALTH, MarketCandlesParams, MarketCandlesResponse,
    MarketQuoteParams, MarketQuoteResponse, OrderCancelParams, OrderView, ParameterKind,
    PositionView, ResearchBacktestAssumptions, ResearchBacktestParams, ResearchBacktestResponse,
    ResearchCpcvParams, ResearchCpcvResponse, ResearchRealityCheckParams,
    ResearchRealityCheckResponse, ResearchStudyAssumptions, ResearchWalkForwardParams,
    ResearchWalkForwardResponse, RiskDay, RiskStatusResponse, SeriesView, SqlQueryRequest,
    SqlQueryResponse, StrategyDetail, StrategyParameter, StrategySummary,
};
