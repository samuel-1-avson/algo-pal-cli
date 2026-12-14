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
//! - Money and quantities are `ap_core::{Price, Qty}`, never `f64`. The only
//!   `f64` values are research metrics in [`ap_backtest::BacktestResult`],
//!   which is a report rather than an accounting ledger.
//! - No credentials, no secret material, and no order, bot, or risk methods
//!   exist in this phase. The API can read market history and run a research
//!   backtest, nothing else.
//! - The trait is synchronous on purpose; [`ApiClient`] documents the async
//!   seam.

#![warn(missing_docs)]

pub mod client;
pub mod error;
pub mod ipc;
pub mod types;

pub use client::ApiClient;
pub use error::ApiError;
pub use types::{
    API_VERSION, AccountListParams, ApiCapabilities, BacktestRunRequest, BacktestRunResponse,
    BotControlParams, BotCreateParams, BotInfoParams, BotResponse, BotView, BotsListResponse,
    CandlesQuery, CandlesResponse, DaemonStopResponse, EngineControlParams, EngineControlResponse,
    EngineStatusResponse, HealthResponse, HealthStatus, KillSetParams, KillStatusParams,
    METHOD_ACCOUNT_FILLS, METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS, METHOD_BOTS_CONTROL,
    METHOD_BOTS_CREATE, METHOD_BOTS_INFO, METHOD_BOTS_LIST, METHOD_DAEMON_STOP,
    METHOD_ENGINE_CONTROL, METHOD_ENGINE_STATUS, METHOD_KILL_SET, METHOD_KILL_STATUS,
    METHOD_ORDER_CANCEL, OrderCancelParams, ParameterKind, SeriesView, SqlQueryRequest,
    SqlQueryResponse, StrategyDetail, StrategyParameter, StrategySummary,
};
