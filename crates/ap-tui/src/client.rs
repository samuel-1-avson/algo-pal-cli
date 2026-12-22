//! The Phase 4 in-process [`ApiClient`].
//!
//! Until the daemon exists, the TUI answers its own API calls: this client
//! reads the local Parquet history store through `ap_data::HistoryStore` and
//! calls the pure `ap_backtest` simulator directly.
//!
//! It performs **no network I/O** and holds **no credentials**. Every call is
//! synchronous and finishes on the calling thread; the future `IpcClient`
//! implements the same trait over JSON-RPC.

use std::fmt;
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
use ap_data::{
    Bar, DEFAULT_SQL_MAX_ROWS, HistoryQuery, HistorySeries, HistoryStore, SessionCalendar,
    timeframe_millis,
};
use ap_strategy::{ParamSpec, StrategyDefinition, StrategyId, StrategyRegistry};
use jiff::Timestamp;
use serde::Serialize;

/// Maximum number of candles one backtest may load.
///
/// The history read asks for one bar beyond this cap, so an oversized window
/// is rejected instead of being silently truncated to the first N bars. The cap
/// counts the closed bars of the venue that is replayed, not the stored rows.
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

        let HistorySeries { venue, bars } = self.series(&query)?;
        if bars.len() > MAX_BACKTEST_CANDLES {
            return Err(ApiError::too_many_candles(MAX_BACKTEST_CANDLES));
        }
        let candles: Vec<Candle> = bars.iter().map(bar_to_candle).collect();
        let annualization = annualization_of(&spec.symbol, spec.timeframe, venue);
        Ok((candles, venue, annualization))
    }

    /// The one-venue series of `query`; no closed bar at all is an error.
    fn series(&self, query: &HistoryQuery) -> Result<HistorySeries, ApiError> {
        self.history
            .series(query)
            .map_err(|error| ApiError::history(error.to_string()))?
            .ok_or_else(|| ApiError::no_data(&query.symbol, query.timeframe))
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

        let HistorySeries { venue, bars } = self.series(&query)?;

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
    calendar_of(symbol, venue).map_or_else(
        || Annualization::reference(timeframe),
        |calendar| {
            Annualization::bars_per_year(
                calendar.bars_per_year(timeframe),
                timeframe,
                (!calendar.is_continuous()).then(|| calendar.id().as_str()),
            )
        },
    )
}

/// The trading calendar of `symbol` at `venue`, when one is known.
fn calendar_of(symbol: &str, venue: ProviderId) -> Option<SessionCalendar> {
    let label = InstrumentRegistry::load().ok().and_then(|registry| {
        registry
            .get(symbol)
            .and_then(|instrument| instrument.session_calendar.clone())
    });
    SessionCalendar::of_series(label.as_deref().unwrap_or_default(), venue).ok()
}

/// How much of the window a backtest was asked for its bars really cover.
///
/// A report names the bars it used. Without the window it was asked for, a
/// history that starts late, stops early or has holes looks like a full one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryCoverage {
    /// Inclusive start of the window that was asked for.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub requested_start: Timestamp,
    /// Exclusive end of the window that was asked for.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub requested_end: Timestamp,
    /// Open time of the first bar that was used.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub first_open: Timestamp,
    /// Open time of the last bar that was used.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub last_open: Timestamp,
    /// How many bars were used.
    pub bars: usize,
    /// How many closed bars the window has, or `None` when that is not known.
    ///
    /// It is known for a market that never closes. For one with sessions the
    /// holiday tables do not reach back far enough to tell a hole from a
    /// holiday.
    pub expected_bars: Option<usize>,
}

impl HistoryCoverage {
    /// The coverage of `result`, asked for over `[start, end)`.
    #[must_use]
    pub fn of(start: Timestamp, end: Timestamp, result: &BacktestResult) -> Self {
        let never_closes = calendar_of(&result.symbol, result.provider)
            .is_some_and(|calendar| calendar.is_continuous());
        Self {
            requested_start: start,
            requested_end: end,
            first_open: result.start_time,
            last_open: result.end_time,
            bars: result.candle_count,
            expected_bars: never_closes.then(|| closed_bars(start, end, result.timeframe)),
        }
    }

    /// How many bars of the window were not there, when that is known.
    #[must_use]
    pub fn missing_bars(&self) -> Option<usize> {
        self.expected_bars
            .map(|expected| expected.saturating_sub(self.bars))
    }

    /// The coverage in words, for a page that is read away from the app.
    #[must_use]
    pub fn sentence(&self) -> String {
        let day = |time: Timestamp| time.strftime("%Y-%m-%d %H:%M UTC").to_string();
        format!(
            "{self} bars held · requested {} → {}",
            day(self.requested_start),
            day(self.requested_end)
        )
    }
}

/// `90 of 120 (30 missing)`, or only the count when nothing more is known.
impl fmt::Display for HistoryCoverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.expected_bars, self.missing_bars()) {
            (Some(expected), Some(0)) => write!(f, "{} of {expected}", self.bars),
            (Some(expected), Some(missing)) => {
                write!(f, "{} of {expected} ({missing} missing)", self.bars)
            }
            _ => write!(f, "{} (gaps not checked)", self.bars),
        }
    }
}

/// How many bars of `timeframe` open and close inside `[start, end)` in a market
/// that never closes. Bars open on whole multiples of their length since the
/// Unix epoch, as those of every crypto venue do.
fn closed_bars(start: Timestamp, end: Timestamp, timeframe: Timeframe) -> usize {
    let width = timeframe_millis(timeframe);
    let start = start.as_millisecond();
    let first = start.div_euclid(width) + i64::from(start.rem_euclid(width) > 0);
    let after_last = end.as_millisecond().div_euclid(width);
    usize::try_from(after_last.saturating_sub(first)).unwrap_or(0)
}

/// Rejects a request the history store cannot answer.
fn validate_window(symbol: &str, start: Timestamp, end: Timestamp) -> Result<(), ApiError> {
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use ap_core::{Price, Qty};

    /// `2026-01-01T00:00:00Z`, the workspace's frozen test epoch.
    const OPEN_MS: i64 = 1_767_225_600_000;
    const MINUTE_MS: i64 = 60_000;

    fn instant(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).unwrap()
    }

    /// Minute bars of one venue, received `late_ms` after they closed.
    fn minutes(venue: ProviderId, count: i64, close: &str, late_ms: i64) -> Vec<Bar> {
        let price = Price::try_from(close).unwrap();
        let volume = Qty::try_from("1").unwrap();
        (0..count)
            .map(|minute| {
                let open_ms = OPEN_MS + minute * MINUTE_MS;
                Bar {
                    symbol: "BTC/USD".to_owned(),
                    venue,
                    timeframe: Timeframe::M1,
                    open_time: instant(open_ms),
                    open: price,
                    high: price,
                    low: price,
                    close: price,
                    volume,
                    trades: Some(1),
                    received_at: instant(open_ms + MINUTE_MS + late_ms),
                }
            })
            .collect()
    }

    #[test]
    fn a_window_has_only_the_bars_that_open_and_close_inside_it() {
        const HOUR_MS: i64 = 60 * MINUTE_MS;
        for (start, end, bars) in [
            (0, 3 * HOUR_MS, 3),
            // A bar that opened before the window is not in it, nor is one that
            // is still forming when it ends.
            (1, 3 * HOUR_MS, 2),
            (0, 3 * HOUR_MS - 1, 2),
            (1, 2 * HOUR_MS - 1, 0),
            (1, HOUR_MS - 1, 0),
        ] {
            assert_eq!(
                closed_bars(
                    instant(OPEN_MS + start),
                    instant(OPEN_MS + end),
                    Timeframe::H1
                ),
                bars,
                "{start}..{end}"
            );
        }
    }

    /// F11 at its real size: one venue has one bar more than a backtest may
    /// load, another venue overlaps it, and its own first bars were corrected.
    #[test]
    fn the_backtest_limit_counts_the_closed_bars_of_one_venue() {
        let dir = std::env::temp_dir().join(format!("ap-tui-candle-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = HistoryStore::new(&dir);
        let cap = i64::try_from(MAX_BACKTEST_CANDLES).unwrap();
        for bars in [
            minutes(ProviderId::Coinbase, cap + 1, "200", 0),
            minutes(ProviderId::Coinbase, 100, "201", 60_000),
            minutes(ProviderId::Kraken, 500, "100", 0),
        ] {
            store.append(&bars).unwrap();
        }
        let client = InProcessClient::with_store(store);
        let window = |end_ms: i64| {
            let run = BacktestRunRequest::new(
                BacktestRequest {
                    symbol: "BTC/USD".to_owned(),
                    timeframe: Timeframe::M1,
                    strategy_id: StrategyId::EmaCrossover,
                    initial_capital: 100_000.0,
                    fee_bps: 4.0,
                    slippage_bps: 3.0,
                    risk_per_trade_pct: 1.0,
                    stop_loss_atr_mult: 2.0,
                },
                instant(OPEN_MS),
                instant(end_ms),
                instant(end_ms),
            );
            client.backtest_window(&run)
        };

        // The bar after the last allowed one is still forming when this ends.
        let (candles, venue, _) = window(OPEN_MS + cap * MINUTE_MS + MINUTE_MS / 2)
            .expect("the window holds exactly as many closed bars as are allowed");
        assert_eq!(venue, ProviderId::Coinbase);
        assert_eq!(candles.len(), MAX_BACKTEST_CANDLES);
        assert!(
            candles.windows(2).all(|pair| pair[0].time < pair[1].time),
            "one bar per minute, oldest first"
        );
        let corrected = Price::try_from("201").unwrap();
        assert_eq!(
            candles
                .iter()
                .filter(|candle| candle.close == corrected)
                .count(),
            100,
            "the corrected copies are the ones that count"
        );

        // Once it closes there is one too many, and none is dropped quietly.
        let refused = window(OPEN_MS + (cap + 1) * MINUTE_MS);
        assert!(
            matches!(
                refused,
                Err(ApiError::TooManyCandles {
                    limit: MAX_BACKTEST_CANDLES
                })
            ),
            "{:?}",
            refused.map(|(candles, venue, _)| (candles.len(), venue))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
