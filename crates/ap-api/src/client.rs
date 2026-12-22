//! The client-facing trait every transport implements.

use ap_backtest::{BacktestResult, CpcvResult, MonteCarloResult, WalkForwardResult};
use ap_core::types::Candle;
use ap_strategy::StrategyId;

use crate::error::ApiError;
use crate::types::{
    BacktestRunRequest, CandlesQuery, CandlesResponse, HealthResponse, SqlQueryRequest,
    SqlQueryResponse, StrategyDetail, StrategySummary,
};

/// Everything the Phase 4 TUI needs from a data endpoint.
///
/// # Sync by design, with an async seam
///
/// The Phase 4 path is in-process: `ap_tui::InProcessClient` reads the local
/// Parquet history store and calls the pure backtester, so a synchronous trait
/// keeps the reducer and the shell simple and free of a runtime.
///
/// The Phase 5 `IpcClient` performs the same calls over JSON-RPC. Its methods
/// will be asynchronous internally; the shell will run them off the render
/// path and feed the results back as `Action` values, so this trait's shape
/// (request in, response or [`ApiError`] out) is the seam that stays stable.
/// No method here may block a render call.
///
/// # Object safety
///
/// All methods take `&self` and use concrete types, so `&dyn ApiClient` and
/// `Box<dyn ApiClient>` work. The TUI accepts a trait object, which is what
/// lets the in-process and IPC clients be swapped without touching the state
/// tree.
///
/// # Scope
///
/// Phase 4 exposes health, candles, strategies, and a research backtest. There
/// are no order, bot, risk, agent, or plugin methods, and no method touches the
/// network or a credential.
pub trait ApiClient {
    /// Returns the endpoint's health, mode, and capabilities.
    ///
    /// # Errors
    ///
    /// Returns [`ApiError`] when the endpoint cannot answer. An in-process
    /// client always answers.
    fn health(&self) -> Result<HealthResponse, ApiError>;

    /// Returns closed candles for `query`, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`ApiError::NoData`] when the range holds no bars,
    /// [`ApiError::InvalidRequest`] for a reversed or malformed range, and
    /// [`ApiError::History`] when the store fails.
    fn candles(&self, query: &CandlesQuery) -> Result<CandlesResponse, ApiError>;

    /// Lists the built-in strategies in reference registry order.
    ///
    /// # Errors
    ///
    /// Returns [`ApiError`] when the strategy registry is unavailable. The
    /// built-in registry is static, so an in-process client always succeeds.
    fn strategies(&self) -> Result<Vec<StrategySummary>, ApiError>;

    /// Returns the full metadata of one built-in strategy.
    ///
    /// # Errors
    ///
    /// Returns [`ApiError`] when the strategy cannot be described.
    fn strategy(&self, id: StrategyId) -> Result<StrategyDetail, ApiError>;

    /// Replays `request` over stored candles and returns the report.
    ///
    /// # Errors
    ///
    /// Returns [`ApiError::NoData`] for an empty window,
    /// [`ApiError::TooManyCandles`] above the client cap,
    /// [`ApiError::InvalidRequest`] for a reversed window or an ambiguous
    /// venue, and [`ApiError::Backtest`] when the simulator rejects the sample
    /// (for example fewer than its minimum candle count).
    fn run_backtest(&self, request: &BacktestRunRequest) -> Result<BacktestResult, ApiError>;

    /// Runs [`Self::run_backtest`] and also returns the closed bars it
    /// replayed, oldest first.
    ///
    /// A report measures trade excursions from exactly these bars. Endpoints
    /// that keep them to themselves inherit the default, which returns none:
    /// the report then says that excursions are unavailable.
    ///
    /// # Errors
    ///
    /// The same as [`Self::run_backtest`].
    fn run_backtest_with_bars(
        &self,
        request: &BacktestRunRequest,
    ) -> Result<(BacktestResult, Vec<Candle>), ApiError> {
        Ok((self.run_backtest(request)?, Vec::new()))
    }

    /// Executes a read-only `DuckDB` SQL query over local market history.
    ///
    /// Endpoints that do not expose SQL analytics inherit the default
    /// `invalid_request` rejection.
    ///
    /// # Errors
    ///
    /// Returns [`ApiError::InvalidRequest`] for non-read-only SQL or unsupported
    /// endpoints, and [`ApiError::History`] when the underlying store fails.
    fn sql_query(&self, _request: &SqlQueryRequest) -> Result<SqlQueryResponse, ApiError> {
        Err(ApiError::invalid_request(
            "sql",
            "SQL queries are not supported by this endpoint",
        ))
    }

    /// Runs a rolling walk-forward study over the same window as a backtest.
    ///
    /// Endpoints that do not expose research studies inherit the default
    /// `invalid_request` rejection.
    ///
    /// # Errors
    ///
    /// Returns [`ApiError::InvalidRequest`] when the strategy cannot be
    /// optimized or the window is too short, [`ApiError::History`] when the
    /// store fails, and [`ApiError::Backtest`] for simulator failures.
    fn walk_forward(&self, _request: &BacktestRunRequest) -> Result<WalkForwardResult, ApiError> {
        Err(ApiError::invalid_request(
            "research.walk_forward",
            "walk-forward studies are not supported by this endpoint",
        ))
    }

    /// Runs a combinatorial purged cross-validation study over the same window
    /// as a backtest.
    ///
    /// Endpoints that do not expose research studies inherit the default
    /// `invalid_request` rejection.
    ///
    /// # Errors
    ///
    /// Returns [`ApiError::InvalidRequest`] when the strategy cannot be
    /// optimized or the window is too short, [`ApiError::History`] when the
    /// store fails, and [`ApiError::Backtest`] for simulator failures.
    fn cpcv(&self, _request: &BacktestRunRequest) -> Result<CpcvResult, ApiError> {
        Err(ApiError::invalid_request(
            "research.cpcv",
            "CPCV studies are not supported by this endpoint",
        ))
    }

    /// Runs a seeded circular block-bootstrap Monte Carlo study over one
    /// backtest's trade returns.
    ///
    /// Endpoints that do not expose research studies inherit the default
    /// `invalid_request` rejection.
    ///
    /// # Errors
    ///
    /// Returns [`ApiError::InvalidRequest`] for zero iterations or an invalid
    /// block size, [`ApiError::NoData`] when there are fewer than two trades,
    /// and the usual history/backtest errors.
    fn monte_carlo(
        &self,
        _request: &BacktestRunRequest,
        _iterations: usize,
        _block_size: usize,
    ) -> Result<MonteCarloResult, ApiError> {
        Err(ApiError::invalid_request(
            "research.monte_carlo",
            "Monte Carlo studies are not supported by this endpoint",
        ))
    }
}
