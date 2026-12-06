//! The Phase 4 in-process [`ApiClient`].
//!
//! Until the daemon exists, the TUI answers its own API calls: this client
//! reads the local Parquet history store through `ap_data::HistoryStore` and
//! calls the pure `ap_backtest` simulator directly.
//!
//! It performs **no network I/O** and holds **no credentials**. Every call is
//! synchronous and finishes on the calling thread; the future `IpcClient`
//! implements the same trait over JSON-RPC.

use std::path::PathBuf;

use ap_api::{
    ApiClient, ApiError, BacktestRunRequest, CandlesQuery, CandlesResponse, HealthResponse,
    ParameterKind, StrategyDetail, StrategyParameter, StrategySummary,
};
use ap_backtest::{BacktestResult, run_historical_backtest};
use ap_core::enums::{OperationalMode, ProviderId};
use ap_core::types::Candle;
use ap_data::{Bar, HistoryQuery, HistoryStore};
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
        );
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
        if bars.is_empty() {
            return Err(ApiError::no_data(&request.symbol, request.timeframe));
        }

        let venue = request.venue.or_else(|| single_venue(&bars));
        Ok(CandlesResponse {
            symbol: request.symbol.clone(),
            timeframe: request.timeframe,
            venue,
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
        if bars.is_empty() {
            return Err(ApiError::no_data(&spec.symbol, spec.timeframe));
        }

        let provider = match request.venue {
            Some(venue) => venue,
            None => single_venue(&bars).ok_or_else(|| {
                ApiError::invalid_request(
                    "venue",
                    "stored candles span multiple venues; pass venue explicitly",
                )
            })?,
        };
        let candles: Vec<Candle> = bars.iter().map(bar_to_candle).collect();

        run_historical_backtest(spec, &candles, provider, request.generated_at)
            .map_err(|error| ApiError::backtest(error.to_string()))
    }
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

/// The venue shared by every bar, or `None` when they differ.
fn single_venue(bars: &[Bar]) -> Option<ProviderId> {
    let first = bars.first()?;
    if bars.iter().all(|bar| bar.venue == first.venue) {
        Some(first.venue)
    } else {
        None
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
