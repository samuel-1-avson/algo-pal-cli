//! The Phase 4 in-process [`ApiClient`].
//!
//! Until the daemon exists, the TUI answers its own API calls: this client
//! reads the local Parquet history store through `ap_data::HistoryStore` and
//! calls the pure `ap_backtest` simulator directly.
//!
//! It performs **no network I/O** and holds **no credentials**. Every call is
//! synchronous and finishes on the calling thread; the future `IpcClient`
//! implements the same trait over JSON-RPC.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ap_api::{
    ApiClient, ApiError, BacktestRunRequest, CandlesQuery, CandlesResponse, HealthResponse,
    ParameterKind, SqlQueryRequest, SqlQueryResponse, StrategyDetail, StrategyParameter,
    StrategySummary,
};
use ap_backtest::{
    Annualization, BacktestRequest, BacktestResult, CpcvConfig, CpcvResult, MonteCarloResult,
    StudyRequest, WalkForwardResult, run_block_bootstrap_monte_carlo, run_cpcv_validation_with,
    run_historical_backtest_with, run_walk_forward_validation_with,
};
use ap_core::enums::{OperationalMode, ProviderId, Timeframe};
use ap_core::instruments::InstrumentRegistry;
use ap_core::types::Candle;
use ap_data::{Bar, DEFAULT_SQL_MAX_ROWS, HistoryQuery, HistoryStore, SessionCalendar};
use ap_strategy::{ParamSpec, StrategyDefinition, StrategyId, StrategyRegistry};

/// Maximum number of candles one backtest may load.
///
/// The history read asks for one row beyond this cap, so an oversized window
/// is rejected instead of being silently truncated to the first N bars.
pub const MAX_BACKTEST_CANDLES: usize = 250_000;

/// An [`ApiClient`] that serves requests from the local process.
#[derive(Debug, Clone)]
pub struct InProcessClient {
    history: HistoryStore,
}

impl InProcessClient {
    /// Creates a client over the history store rooted at `root`.
    ///
    /// The root is not touched until a request reads it; a missing directory
    /// simply means there is no stored history yet.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            history: HistoryStore::new(root),
        }
    }

    /// Creates a client over an existing store handle.
    #[must_use]
    pub fn with_store(history: HistoryStore) -> Self {
        Self { history }
    }

    /// The underlying history store.
    #[must_use]
    pub const fn history(&self) -> &HistoryStore {
        &self.history
    }

    /// Loads, validates, and selects the closed candles of one backtest window.
    fn backtest_window(
        &self,
        request: &BacktestRunRequest,
    ) -> Result<(Vec<Candle>, ProviderId, Annualization), ApiError> {
        let spec = &request.request;
        validate_window(&spec.symbol, request.start, request.end)?;

        let mut query = HistoryQuery::new(&spec.symbol, spec.timeframe, request.start, request.end)
            .with_limit(MAX_BACKTEST_CANDLES.saturating_add(1));
        if let Some(venue) = request.venue {
            query = query.with_venue(venue);
        }

        let bars = self
            .history
            .query(&query)
            .map_err(|error| ApiError::history(error.to_string()))?;
        if bars.len() > MAX_BACKTEST_CANDLES {
            return Err(ApiError::too_many_candles(MAX_BACKTEST_CANDLES));
        }
        let Some((provider, bars)) = select_venue(bars, request.end) else {
            return Err(ApiError::no_data(&spec.symbol, spec.timeframe));
        };
        let candles: Vec<Candle> = bars.iter().map(bar_to_candle).collect();
        let annualization = annualization_of(&spec.symbol, spec.timeframe, provider);
        Ok((candles, provider, annualization))
    }
}

/// The offline study request shared by all research studies: same instrument,
/// strategy, capital, fees, and slippage as the backtest that was just run.
fn study_request(spec: &BacktestRequest) -> StudyRequest {
    StudyRequest {
        symbol: spec.symbol.clone(),
        timeframe: spec.timeframe,
        strategy_id: spec.strategy_id,
        initial_capital: spec.initial_capital,
        fee_bps: spec.fee_bps,
        slippage_bps: spec.slippage_bps,
    }
}

impl ApiClient for InProcessClient {
    fn health(&self) -> Result<HealthResponse, ApiError> {
        Ok(HealthResponse::ready("algopal", OperationalMode::Paper))
    }

    fn candles(&self, request: &CandlesQuery) -> Result<CandlesResponse, ApiError> {
        validate_window(&request.symbol, request.start, request.end)?;

        let mut query = HistoryQuery::new(
            &request.symbol,
            request.timeframe,
            request.start,
            request.end,
        )
        // A chart would rather show a sampled minute than a hole. A backtest
        // would not, and `run_backtest` does not ask for them (AP-010).
        .with_ticker_built();
        if let Some(venue) = request.venue {
            query = query.with_venue(venue);
        }
        if let Some(limit) = request.limit {
            query = query.with_limit(limit);
        }

        let bars = self
            .history
            .query(&query)
            .map_err(|error| ApiError::history(error.to_string()))?;
        let Some((venue, bars)) = select_venue(bars, request.end) else {
            return Err(ApiError::no_data(&request.symbol, request.timeframe));
        };

        Ok(CandlesResponse {
            symbol: request.symbol.clone(),
            timeframe: request.timeframe,
            venue: Some(venue),
            candles: bars.iter().map(bar_to_candle).collect(),
        })
    }

    fn strategies(&self) -> Result<Vec<StrategySummary>, ApiError> {
        Ok(StrategyRegistry::definitions()
            .iter()
            .map(summary_from)
            .collect())
    }

    fn strategy(&self, id: StrategyId) -> Result<StrategyDetail, ApiError> {
        Ok(detail_from(StrategyRegistry::definition(id)))
    }

    fn run_backtest(&self, request: &BacktestRunRequest) -> Result<BacktestResult, ApiError> {
        Ok(self.run_backtest_with_bars(request)?.0)
    }

    fn run_backtest_with_bars(
        &self,
        request: &BacktestRunRequest,
    ) -> Result<(BacktestResult, Vec<Candle>), ApiError> {
        let (candles, provider, annualization) = self.backtest_window(request)?;
        let result = run_historical_backtest_with(
            &request.request,
            &candles,
            provider,
            request.generated_at,
            &annualization,
        )
        .map_err(|error| ApiError::backtest(error.to_string()))?;
        Ok((result, candles))
    }

    fn walk_forward(&self, request: &BacktestRunRequest) -> Result<WalkForwardResult, ApiError> {
        let (candles, provider, annualization) = self.backtest_window(request)?;
        let study = study_request(&request.request);
        run_walk_forward_validation_with(
            &study,
            &candles,
            provider,
            request.generated_at,
            &annualization,
        )
        .map_err(|error| ApiError::backtest(error.to_string()))
    }

    fn cpcv(&self, request: &BacktestRunRequest) -> Result<CpcvResult, ApiError> {
        let (candles, provider, annualization) = self.backtest_window(request)?;
        let study = study_request(&request.request);
        run_cpcv_validation_with(
            &study,
            &candles,
            provider,
            request.generated_at,
            &CpcvConfig::default(),
            &annualization,
        )
        .map_err(|error| ApiError::invalid_request("cpcv", error.to_string()))
    }

    fn monte_carlo(
        &self,
        request: &BacktestRunRequest,
        iterations: usize,
        block_size: usize,
    ) -> Result<MonteCarloResult, ApiError> {
        let (candles, provider, annualization) = self.backtest_window(request)?;
        let backtest = run_historical_backtest_with(
            &request.request,
            &candles,
            provider,
            request.generated_at,
            &annualization,
        )
        .map_err(|error| ApiError::backtest(error.to_string()))?;
        run_block_bootstrap_monte_carlo(&backtest, iterations, block_size)
            .map_err(|error| ApiError::invalid_request("monte_carlo", error.to_string()))
    }

    fn sql_query(&self, request: &SqlQueryRequest) -> Result<SqlQueryResponse, ApiError> {
        let max_rows = request.max_rows.unwrap_or(DEFAULT_SQL_MAX_ROWS);
        let table =
            self.history
                .query_sql(&request.sql, max_rows)
                .map_err(|error| match error {
                    ap_data::HistoryError::InvalidQuery { field, reason } => {
                        ApiError::invalid_request(field, reason)
                    }
                    other => ApiError::history(other.to_string()),
                })?;
        Ok(SqlQueryResponse {
            columns: table.columns,
            rows: table.rows,
            truncated: table.truncated,
            elapsed_ms: table.elapsed_ms,
        })
    }
}

/// How many bars of `timeframe` a year of `symbol` has at `venue`, from the
/// session calendars (AP-020).
///
/// A symbol without a calendar falls back to the reference's rule that every
/// market is always open, which holds for the crypto venues all of them come from.
/// The report names the basis either way.
#[must_use]
pub fn annualization_of(symbol: &str, timeframe: Timeframe, venue: ProviderId) -> Annualization {
    let label = InstrumentRegistry::load().ok().and_then(|registry| {
        registry
            .get(symbol)
            .and_then(|instrument| instrument.session_calendar.clone())
    });
    let calendar = SessionCalendar::of_series(label.as_deref().unwrap_or_default(), venue);
    calendar.map_or_else(
        |_| Annualization::reference(timeframe),
        |calendar| {
            Annualization::bars_per_year(
                calendar.bars_per_year(timeframe),
                timeframe,
                (!calendar.is_continuous()).then(|| calendar.id().as_str()),
            )
        },
    )
}

/// Rejects a request the history store cannot answer.
fn validate_window(
    symbol: &str,
    start: jiff::Timestamp,
    end: jiff::Timestamp,
) -> Result<(), ApiError> {
    if symbol.trim().is_empty() {
        return Err(ApiError::invalid_request("symbol", "must not be empty"));
    }
    if start >= end {
        return Err(ApiError::invalid_request(
            "range",
            "start must be before end",
        ));
    }
    Ok(())
}

/// Picks one venue's closed bars, the same rule `algopal backtest` uses.
///
/// A symbol can be stored from several venues. Interleaving them would put
/// unrelated prices into one series, so exactly one venue is kept: Coinbase
/// when present (D-016 makes it the history seeder), otherwise the first
/// venue in `ProviderId` order. A request that names a venue has already been
/// filtered to it by the store. Rows sharing an open time collapse to the one
/// received last, and a bar that has not closed by `end` is dropped, so a
/// forming row never reaches the chart or a strategy.
///
/// Returns `None` when no closed bar remains.
fn select_venue(bars: Vec<Bar>, end: jiff::Timestamp) -> Option<(ProviderId, Vec<Bar>)> {
    let mut by_venue: BTreeMap<ProviderId, Vec<Bar>> = BTreeMap::new();
    for bar in bars {
        by_venue.entry(bar.venue).or_default().push(bar);
    }

    let venue = if by_venue.contains_key(&ProviderId::Coinbase) {
        ProviderId::Coinbase
    } else {
        by_venue.keys().next().copied()?
    };
    let mut bars = by_venue.remove(&venue).unwrap_or_default();
    bars.sort_by(|left, right| {
        left.open_time
            .cmp(&right.open_time)
            .then_with(|| right.received_at.cmp(&left.received_at))
    });
    bars.dedup_by(|later, earlier| later.open_time == earlier.open_time);
    bars.retain(|bar| bar.is_closed(end));
    if bars.is_empty() {
        None
    } else {
        Some((venue, bars))
    }
}

/// Converts a stored bar into the domain candle the simulator consumes.
fn bar_to_candle(bar: &Bar) -> Candle {
    Candle {
        time: bar.open_time,
        open: bar.open,
        high: bar.high,
        low: bar.low,
        close: bar.close,
        volume: bar.volume,
        trades: bar.trades,
    }
}

/// The listing row of one strategy definition.
fn summary_from(definition: &StrategyDefinition) -> StrategySummary {
    StrategySummary {
        id: definition.id,
        name: definition.name.to_owned(),
        category: definition.category.as_str().to_owned(),
        description: definition.description.to_owned(),
    }
}

/// The full document of one strategy definition.
fn detail_from(definition: &StrategyDefinition) -> StrategyDetail {
    StrategyDetail {
        summary: summary_from(definition),
        entry_rules: definition
            .rules
            .entry
            .iter()
            .map(|rule| (*rule).to_owned())
            .collect(),
        exit_rules: definition
            .rules
            .exit
            .iter()
            .map(|rule| (*rule).to_owned())
            .collect(),
        assumptions: definition
            .assumptions
            .iter()
            .map(|assumption| (*assumption).to_owned())
            .collect(),
        parameters: definition.params.iter().map(parameter_from).collect(),
    }
}

/// One declared parameter of a strategy definition.
fn parameter_from(spec: &ParamSpec) -> StrategyParameter {
    StrategyParameter {
        name: spec.name.to_owned(),
        default: spec.default,
        min: spec.min,
        max: spec.max,
        kind: ParameterKind::from(spec.kind),
        summary: spec.summary.to_owned(),
    }
}
