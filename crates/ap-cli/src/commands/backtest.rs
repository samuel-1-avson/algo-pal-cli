//! `algopal backtest`: replay local closed history through one built-in
//! strategy.
//!
//! The command reads only the local Parquet history store — it never opens a
//! socket, never touches an order or OMS path, and never reads a secret. The
//! history root is `ALGOPAL_HISTORY_DIR` when set, otherwise
//! `<data dir>/history` (`%LOCALAPPDATA%\algopal\history` on Windows), which is
//! exactly where `algopal data backfill` writes.
//!
//! # Venue selection
//!
//! One symbol and timeframe may be stored from several venues. The store is
//! queried across venues, then one is chosen deterministically: **Coinbase when
//! present** (D-016 makes it the history seeder), otherwise the first venue in
//! `ProviderId` order. Duplicate rows for the same open time are collapsed to
//! the most recently received one before the replay.
//!
//! # Reference defaults
//!
//! Unless the roadmap says otherwise, a CLI run uses the reference's default
//! cost and risk model: 100,000 starting capital, 4 bps taker fee, 3 bps
//! slippage, 1% risk per trade, and a 2.0 ATR stop. The Sharpe and Sortino ratios
//! are annualized by the market's session calendar (AP-020); `--compat` uses the
//! reference's rule that every market is always open. `--wf` adds the
//! chronological walk-forward study over the same bars. `--cpcv` adds a
//! combinatorial purged cross-validation study with configurable group counts,
//! purge and embargo bars; its folds, PBO, PSR, DSR and `MinTRL` are emitted
//! under `research` in `--json` mode.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ap_backtest::{
    AnalysisError, Annualization, BacktestError, BacktestRequest, BacktestResult, CpcvConfig,
    CpcvError, CpcvResult, MINIMUM_CANDLES, RealityCheckError, RealityCheckReport,
    RealityCheckSection, StudyRequest, TearsheetInput, WalkForwardResult, WalkForwardVerdict,
    run_cpcv_validation_with, run_historical_backtest_with, run_reality_check_with,
    run_walk_forward_validation_with, write_tearsheet,
};
use ap_config::AppPaths;
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_core::{Clock, WallClock};
use ap_data::{Bar, HistoryError, HistoryQuery, HistoryStore};
use ap_strategy::{StrategyId, StrategyRegistry};
use ap_tui::client::annualization_of;
use jiff::Timestamp;
use serde_json::json;
use tokio::task::spawn_blocking;

use super::{canonical_symbol, parse_date, parse_timeframe, timeframe_name};
use crate::cli::BacktestArgs;
use crate::error::{CliError, ErrorKind};
use crate::output::{Outcome, Output};

/// Environment variable that overrides the history store root.
pub use ap_config::paths::ENV_HISTORY_DIR;

/// Starting cash of a CLI backtest, matching the reference web app.
pub const REFERENCE_INITIAL_CAPITAL: f64 = 100_000.0;

/// Taker fee of a CLI backtest, in basis points.
pub const REFERENCE_FEE_BPS: f64 = 4.0;

/// Slippage of a CLI backtest, in basis points.
pub const REFERENCE_SLIPPAGE_BPS: f64 = 3.0;

/// Risk budget per trade, in percent of cash.
pub const REFERENCE_RISK_PER_TRADE_PCT: f64 = 1.0;

/// ATR stop multiple of the reference risk model.
pub const REFERENCE_STOP_LOSS_ATR_MULT: f64 = 2.0;

/// Run `algopal backtest`.
///
/// # Errors
///
/// Returns a typed [`CliError`] for an unknown strategy, symbol, timeframe, or
/// date, for `--cpcv`, for a missing or too-short history sample, and for any
/// failure of the research simulator. Every failure exits non-zero.
#[allow(clippy::too_many_lines)]
pub async fn run(args: &BacktestArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let timeframe = parse_timeframe(&args.tf)?;
    let symbol = canonical_symbol(&args.symbol);
    let start = parse_date(&args.from, "from")?;
    let strategy_id = parse_strategy_id(&args.strategy)?;

    let generated_at = WallClock.now();
    if start >= generated_at {
        return Err(CliError::validation(
            "from",
            "--from must be before the current time (the range is half-open)",
        ));
    }

    let history = load_history(&symbol, timeframe, start, generated_at).await?;
    let Some(venue) = history.venue else {
        return Err(missing_history(
            &symbol,
            timeframe,
            start,
            generated_at,
            &history,
        ));
    };
    require_minimum(&symbol, history.candles.len())?;

    let definition = StrategyRegistry::definition(strategy_id);
    let request = BacktestRequest {
        symbol: symbol.clone(),
        timeframe,
        strategy_id,
        initial_capital: REFERENCE_INITIAL_CAPITAL,
        fee_bps: REFERENCE_FEE_BPS,
        slippage_bps: REFERENCE_SLIPPAGE_BPS,
        risk_per_trade_pct: REFERENCE_RISK_PER_TRADE_PCT,
        stop_loss_atr_mult: REFERENCE_STOP_LOSS_ATR_MULT,
    };
    let annualization = if args.compat {
        Annualization::reference(timeframe)
    } else {
        annualization_of(&symbol, timeframe, venue)
    };
    let result = run_historical_backtest_with(
        &request,
        &history.candles,
        venue,
        generated_at,
        &annualization,
    )
    .map_err(|error| backtest_error(&error))?;

    let study = StudyRequest {
        symbol: symbol.clone(),
        timeframe,
        strategy_id,
        initial_capital: REFERENCE_INITIAL_CAPITAL,
        fee_bps: REFERENCE_FEE_BPS,
        slippage_bps: REFERENCE_SLIPPAGE_BPS,
    };
    let walk_forward = if args.wf {
        Some(
            run_walk_forward_validation_with(
                &study,
                &history.candles,
                venue,
                generated_at,
                &annualization,
            )
            .map_err(|error| analysis_error(&error))?,
        )
    } else {
        None
    };
    let cpcv_config = CpcvConfig {
        groups: args.cpcv_groups,
        test_groups: args.cpcv_test_groups,
        purge_bars: args.cpcv_purge,
        embargo_bars: args.cpcv_embargo,
    };
    let cpcv = if args.cpcv {
        Some(
            run_cpcv_validation_with(
                &study,
                &history.candles,
                venue,
                generated_at,
                &cpcv_config,
                &annualization,
            )
            .map_err(|error| cpcv_error(&error))?,
        )
    } else {
        None
    };
    let reality_check = if args.export_html.is_some() {
        Some(
            run_reality_check_with(
                &study,
                &history.candles,
                venue,
                generated_at,
                &cpcv_config,
                &annualization,
            )
            .map_err(|error| reality_check_error(&error))?,
        )
    } else {
        None
    };
    let tearsheet = if let Some(path) = &args.export_html {
        let Some(report) = &reality_check else {
            return Err(CliError::new(
                ErrorKind::Config,
                "tearsheet export requested without a Reality-Check report".to_owned(),
            ));
        };
        let input = TearsheetInput {
            result: &result,
            candles: &history.candles,
            reality_check: RealityCheckSection::Report(report),
        };
        let export = write_tearsheet(path, &input).map_err(|error| {
            CliError::new(
                ErrorKind::Output,
                format!("could not write tearsheet {}: {error}", path.display()),
            )
        })?;
        Some((path.as_path(), export.size_bytes))
    } else {
        None
    };

    let result_value = serde_json::to_value(&result).map_err(|error| encode_error(&error))?;
    let mut data = json!({
        "symbol": &result.symbol,
        "timeframe": timeframe_name(timeframe),
        "venue": venue_name(venue),
        "historyRoot": history.root.to_string_lossy(),
        "researchOnly": true,
        "strategy": {
            "id": strategy_id.as_str(),
            "name": definition.name,
            "category": definition.category.as_str(),
        },
        "result": result_value,
    });
    if let Some(report) = &walk_forward {
        data["walkForward"] = serde_json::to_value(report).map_err(|error| encode_error(&error))?;
    }
    if let Some(report) = &cpcv {
        data["research"] = json!({
            "cpcv_folds": &report.folds,
            "pbo": report.pbo,
            "dsr": report.dsr,
            "psr": report.psr,
            "expected_max_sharpe": report.expected_max_sharpe,
            "min_track_record_length": report.min_track_record_length,
            "avg_in_sample_sharpe": report.avg_in_sample_sharpe,
            "avg_out_of_sample_sharpe": report.avg_out_of_sample_sharpe,
            "combined_oos_return_pct": report.combined_oos_return_pct,
            "trial_count": report.trial_count,
            "config": &report.config,
            "generated_at": report.generated_at,
        });
    }
    if let Some(report) = &reality_check {
        data["realityCheck"] =
            serde_json::to_value(report).map_err(|error| encode_error(&error))?;
    }
    if let Some((path, size_bytes)) = tearsheet {
        data["tearsheet"] = json!({
            "path": path.to_string_lossy(),
            "sizeBytes": size_bytes,
        });
    }

    report(
        out,
        &result,
        venue,
        &history.root,
        ReportOptions {
            walk_forward: walk_forward.as_ref(),
            cpcv: cpcv.as_ref(),
            reality_check: reality_check.as_ref(),
            tearsheet,
        },
    )?;

    Ok(Outcome::Done { data })
}

/// Optional study reports and export details appended to the backtest summary.
#[derive(Clone, Copy)]
struct ReportOptions<'a> {
    walk_forward: Option<&'a WalkForwardResult>,
    cpcv: Option<&'a CpcvResult>,
    reality_check: Option<&'a RealityCheckReport>,
    tearsheet: Option<(&'a Path, u64)>,
}

/// Writes the human-readable summary; JSON mode ignores it.
fn report(
    out: &mut Output,
    result: &BacktestResult,
    venue: ProviderId,
    root: &Path,
    options: ReportOptions<'_>,
) -> Result<(), CliError> {
    let ReportOptions {
        walk_forward,
        cpcv,
        reality_check,
        tearsheet,
    } = options;
    let metrics = &result.metrics;
    out.text(&format!(
        "strategy: {} ({})",
        result.strategy_name, result.strategy_id
    ))?;
    out.text(&format!(
        "symbol: {}  timeframe: {}  venue: {}",
        result.symbol,
        timeframe_name(result.timeframe),
        venue_name(venue)
    ))?;
    out.text(&format!(
        "bars: {}  history: {}",
        result.candle_count,
        root.display()
    ))?;
    out.text(&format!(
        "period: {} -> {}",
        result.start_time, result.end_time
    ))?;
    out.text(&format!(
        "trades: {}  final equity: {:.2}",
        metrics.total_trades, result.final_equity
    ))?;
    out.text(&format!(
        "total return: {:.2}%  buy & hold: {:.2}%  excess: {:.2}%",
        metrics.total_return_pct, metrics.benchmark_buy_hold_pct, metrics.excess_return_pct
    ))?;
    out.text(&format!(
        "sharpe: {:.2}  sortino: {:.2}  max drawdown: {:.2}%  ({})",
        metrics.sharpe_ratio,
        metrics.sortino_ratio,
        metrics.max_drawdown_pct,
        result.assumptions.annualization_basis
    ))?;
    if let Some(report) = walk_forward {
        out.text(&format!(
            "walk-forward: {}  OOS return {:.2}%  avg OOS sharpe {:.2}",
            verdict_name(report.verdict),
            report.combined_oos_return_pct,
            report.avg_out_of_sample_sharpe
        ))?;
        for window in &report.windows {
            out.text(&format!(
                "  window {}: in-sample {:.2}% / out-of-sample {:.2}% ({:.2} ATR stop, {:.2}% risk)",
                window.window_index,
                window.in_sample_return_pct,
                window.out_of_sample_return_pct,
                window.selected_params.stop_loss_atr_mult,
                window.selected_params.risk_per_trade_pct
            ))?;
        }
    }
    if let Some(report) = cpcv {
        out.text(&format!(
            "cpcv: {} splits  PBO {:.2}  DSR {:.2}  PSR {:.2}  MinTRL {}",
            report.folds.len(),
            report.pbo,
            report.dsr,
            report.psr,
            report.min_track_record_length.map_or_else(
                || "not reached".to_owned(),
                |value| format!("{value:.0} bars")
            )
        ))?;
        for fold in &report.folds {
            out.text(&format!(
                "  split {}: test groups {:?}  OOS return {:.2}%  ({:.2} ATR stop, {:.2}% risk)",
                fold.path_index,
                fold.test_groups,
                fold.out_of_sample_return_pct,
                fold.selected_params.stop_loss_atr_mult,
                fold.selected_params.risk_per_trade_pct
            ))?;
        }
    }
    if let Some(report) = reality_check {
        out.text(&format!(
            "reality-check: {:?}  suggested action: {:?}",
            report.verdict, report.suggested_action
        ))?;
    }
    if let Some((path, size_bytes)) = tearsheet {
        out.text(&format!(
            "tearsheet: {} ({size_bytes} bytes)",
            path.display()
        ))?;
    }
    out.text("research only: simulated results, never an order path.")?;
    Ok(())
}

/// Resolves the history store root.
///
/// # Errors
///
/// Returns a typed error when the platform data directory cannot be resolved.
pub fn history_root() -> Result<PathBuf, CliError> {
    if let Some(value) = std::env::var_os(ENV_HISTORY_DIR) {
        let path = PathBuf::from(value);
        if !path.as_os_str().is_empty() {
            return Ok(path);
        }
    }
    Ok(AppPaths::discover()?.history_dir)
}

/// Closed bars plus their candle projection for one symbol and timeframe.
#[derive(Debug)]
pub(super) struct HistorySlice {
    /// Store root the bars came from.
    pub(super) root: PathBuf,
    /// Venue selected for the replay, or `None` when nothing matched.
    pub(super) venue: Option<ProviderId>,
    /// Deduplicated bars of the selected venue, oldest first.
    pub(super) bars: Vec<Bar>,
    /// The same bars as research candles.
    pub(super) candles: Vec<Candle>,
    /// How many stored bars were built from live quotes, counted only when
    /// nothing else matched. Research never uses them (AP-010).
    pub(super) quoted: usize,
}

/// Loads and selects the bars for `[start, end)`.
///
/// The blocking `DuckDB` read runs on the blocking pool so the async dispatcher
/// stays responsive; the store itself performs no network I/O. Bars that this
/// machine folded from ticker quotes are left out: they have no volume, and
/// their prices are samples.
///
/// # Errors
///
/// Returns a typed error when the store cannot be read.
pub(super) async fn load_history(
    symbol: &str,
    timeframe: Timeframe,
    start: Timestamp,
    end: Timestamp,
) -> Result<HistorySlice, CliError> {
    let root = history_root()?;
    let store = HistoryStore::new(root.clone());
    let query = HistoryQuery::new(symbol.to_owned(), timeframe, start, end);
    let (bars, quoted) = spawn_blocking(move || {
        let bars = store.query(&query)?;
        let quoted = if bars.is_empty() {
            store.count(&query.with_ticker_built())?
        } else {
            0
        };
        Ok((bars, quoted))
    })
    .await
    .map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("history reader task failed: {error}"),
        )
    })?
    .map_err(|error: HistoryError| history_error(&error))?;
    Ok(HistorySlice {
        quoted,
        ..select_venue(root, bars, end)
    })
}

/// Picks one venue, drops forming bars, and deduplicates open times.
///
/// Coinbase wins when present (it is the documented history seeder); otherwise
/// the first venue in `ProviderId` order is used. A bar that has not closed at
/// `now` is dropped, so a stray forming row can never reach a strategy. Rows
/// sharing an open time collapse to the one received last, so an append that
/// duplicated a bar can never replay it twice.
fn select_venue(root: PathBuf, bars: Vec<Bar>, now: Timestamp) -> HistorySlice {
    let mut by_venue: BTreeMap<ProviderId, Vec<Bar>> = BTreeMap::new();
    for bar in bars {
        by_venue.entry(bar.venue).or_default().push(bar);
    }

    let chosen = if by_venue.contains_key(&ProviderId::Coinbase) {
        Some(ProviderId::Coinbase)
    } else {
        by_venue.keys().next().copied()
    };
    let Some(venue) = chosen else {
        return HistorySlice {
            root,
            venue: None,
            bars: Vec::new(),
            candles: Vec::new(),
            quoted: 0,
        };
    };

    let mut venue_bars = by_venue.remove(&venue).unwrap_or_default();
    venue_bars.sort_by(|left, right| {
        left.open_time
            .cmp(&right.open_time)
            .then_with(|| right.received_at.cmp(&left.received_at))
    });
    venue_bars.dedup_by(|left, right| left.open_time == right.open_time);
    venue_bars.retain(|bar| bar.is_closed(now));
    let candles = venue_bars.iter().map(candle_from_bar).collect();

    HistorySlice {
        root,
        venue: Some(venue),
        bars: venue_bars,
        candles,
        quoted: 0,
    }
}

/// Projects one exact venue bar onto the research candle type.
pub(super) fn candle_from_bar(bar: &Bar) -> Candle {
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

/// Rejects a history sample the research simulator cannot replay.
///
/// # Errors
///
/// Returns a `validation` error naming `bars` below [`MINIMUM_CANDLES`].
pub(super) fn require_minimum(symbol: &str, received: usize) -> Result<(), CliError> {
    if received >= MINIMUM_CANDLES {
        return Ok(());
    }
    Err(CliError::validation(
        "bars",
        format!(
            "Insufficient historical candles for {symbol} ({received} received, minimum {MINIMUM_CANDLES} required); seed more with `algopal data backfill`"
        ),
    ))
}

/// Typed failure for a symbol and timeframe with no stored bars.
pub(super) fn missing_history(
    symbol: &str,
    timeframe: Timeframe,
    start: Timestamp,
    end: Timestamp,
    history: &HistorySlice,
) -> CliError {
    let tf = timeframe_name(timeframe);
    let quoted = match history.quoted {
        0 => String::new(),
        count => format!(
            " ({count} bars built from live quotes are stored; research does not use them, because they have no volume)"
        ),
    };
    CliError::validation(
        "history",
        format!(
            "no closed {tf} bars for {symbol} in {} between {start} and {end}{quoted}; seed them with `algopal data backfill {symbol} --tf {tf} --from <date>`",
            history.root.display()
        ),
    )
}

/// Parses `--strategy` as one of the 14 built-in ids.
///
/// A path that exists gets a precise message: the YAML backtester is not
/// ported yet, so silently treating the file name as an id would be a trap.
fn parse_strategy_id(text: &str) -> Result<StrategyId, CliError> {
    match text.parse::<StrategyId>() {
        Ok(id) => Ok(id),
        Err(_) if Path::new(text).is_file() => Err(CliError::validation(
            "strategy",
            format!(
                "`{text}` is a strategy file, but YAML strategy backtests are not implemented; pass one of the {} built-in ids printed by `algopal strategy list`",
                StrategyId::COUNT
            ),
        )),
        Err(error) => Err(CliError::validation(
            "strategy",
            format!(
                "{error}; run `algopal strategy list` for the {} built-in ids",
                StrategyId::COUNT
            ),
        )),
    }
}

/// Stable wire name of a venue.
pub(super) fn venue_name(venue: ProviderId) -> &'static str {
    match venue {
        ProviderId::Coinbase => "COINBASE",
        ProviderId::Kraken => "KRAKEN",
        ProviderId::Hyperliquid => "HYPERLIQUID",
        ProviderId::YahooFinance => "YAHOO_FINANCE",
        ProviderId::EcbFrankfurter => "ECB_FRANKFURTER",
        ProviderId::OpenErApi => "OPEN_ER_API",
        ProviderId::FxReference => "FX_REFERENCE",
        _ => "UNKNOWN",
    }
}

/// Stable wire name of a walk-forward verdict.
fn verdict_name(verdict: WalkForwardVerdict) -> &'static str {
    match verdict {
        WalkForwardVerdict::Robust => "ROBUST",
        WalkForwardVerdict::Moderate => "MODERATE",
        WalkForwardVerdict::OverfitWarning => "OVERFIT_WARNING",
        _ => "UNKNOWN",
    }
}

/// Maps a store failure onto the CLI error contract.
pub(super) fn history_error(error: &HistoryError) -> CliError {
    match error {
        HistoryError::InvalidQuery { field, .. } => CliError::validation(*field, error.to_string()),
        HistoryError::Io { .. } | HistoryError::InvalidPath { .. } => {
            CliError::new(ErrorKind::Paths, error.to_string())
        }
        _ => CliError::new(ErrorKind::Config, error.to_string()),
    }
}

/// Maps a simulator failure onto the CLI error contract.
fn backtest_error(error: &BacktestError) -> CliError {
    match error {
        BacktestError::InsufficientCandles { .. } => {
            CliError::validation("bars", error.to_string())
        }
        _ => CliError::new(ErrorKind::Config, error.to_string()),
    }
}

/// Maps a research-study failure onto the CLI error contract.
fn analysis_error(error: &AnalysisError) -> CliError {
    match error {
        AnalysisError::InsufficientWalkForwardCandles { .. } => {
            CliError::validation("bars", error.to_string())
        }
        AnalysisError::InvalidIterations { .. } | AnalysisError::InvalidBlockSize { .. } => {
            CliError::validation("wf", error.to_string())
        }
        AnalysisError::Backtest(source) => backtest_error(source),
        _ => CliError::new(ErrorKind::Config, error.to_string()),
    }
}

/// Maps a CPCV study failure onto the CLI error contract.
fn cpcv_error(error: &CpcvError) -> CliError {
    match error {
        CpcvError::InvalidConfig { field, .. } => {
            let cli_field = match *field {
                "groups" => "cpcv-groups",
                "testGroups" => "cpcv-test-groups",
                "purgeBars" => "cpcv-purge",
                "embargoBars" => "cpcv-embargo",
                _ => "cpcv",
            };
            CliError::validation(cli_field, error.to_string())
        }
        CpcvError::InsufficientCandles { .. } => CliError::validation("bars", error.to_string()),
        // Name the flag that took the most bars; the message gives both values.
        CpcvError::UnusableFold {
            purge_bars,
            embargo_bars,
            ..
        } => {
            let cli_field = if embargo_bars > purge_bars {
                "cpcv-embargo"
            } else {
                "cpcv-purge"
            };
            CliError::validation(cli_field, error.to_string())
        }
        CpcvError::InvalidStatisticInput { .. } => {
            CliError::new(ErrorKind::Config, error.to_string())
        }
        CpcvError::Backtest(source) => backtest_error(source),
        other => CliError::new(ErrorKind::Config, other.to_string()),
    }
}

/// Maps a Reality-Check failure onto the CLI error contract.
fn reality_check_error(error: &RealityCheckError) -> CliError {
    match error {
        RealityCheckError::InvalidInput { field, .. } => {
            CliError::validation(*field, error.to_string())
        }
        RealityCheckError::Cpcv(source) => cpcv_error(source),
        RealityCheckError::Backtest(source) => backtest_error(source),
        _ => CliError::new(ErrorKind::Config, error.to_string()),
    }
}

/// Encodes a result document that contains only finite JSON-safe values.
fn encode_error(error: &serde_json::Error) -> CliError {
    CliError::new(
        ErrorKind::Output,
        format!("could not encode the backtest result: {error}"),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use ap_core::enums::{ProviderId, Timeframe};
    use ap_core::{Price, Qty};
    use jiff::Timestamp;

    use super::{candle_from_bar, require_minimum, select_venue, venue_name};
    use ap_data::Bar;

    fn instant(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).unwrap()
    }

    fn bar(venue: ProviderId, open_ms: i64, received_ms: i64) -> Bar {
        Bar {
            symbol: "BTC/USD".to_owned(),
            venue,
            timeframe: Timeframe::H1,
            open_time: instant(open_ms),
            open: Price::try_from("60000").unwrap(),
            high: Price::try_from("60200").unwrap(),
            low: Price::try_from("59800").unwrap(),
            close: Price::try_from("60100").unwrap(),
            volume: Qty::try_from("12.5").unwrap(),
            trades: Some(7),
            received_at: instant(received_ms),
        }
    }

    #[test]
    fn coinbase_wins_when_the_store_holds_several_venues() {
        let slice = select_venue(
            std::path::PathBuf::from("history"),
            vec![
                bar(ProviderId::Hyperliquid, 1_000, 2_000),
                bar(ProviderId::Coinbase, 1_000, 3_000),
            ],
            instant(10_000_000),
        );

        assert_eq!(slice.venue, Some(ProviderId::Coinbase));
        assert_eq!(slice.bars.len(), 1);
        assert_eq!(slice.bars[0].received_at, instant(3_000));
        assert_eq!(slice.candles.len(), 1);
    }

    #[test]
    fn first_provider_order_wins_without_coinbase() {
        let slice = select_venue(
            std::path::PathBuf::from("history"),
            vec![
                bar(ProviderId::Kraken, 1_000, 2_000),
                bar(ProviderId::Hyperliquid, 1_000, 3_000),
            ],
            instant(10_000_000),
        );

        assert_eq!(slice.venue, Some(ProviderId::Hyperliquid));
    }

    #[test]
    fn duplicate_open_times_collapse_to_the_latest_receipt() {
        let slice = select_venue(
            std::path::PathBuf::from("history"),
            vec![
                bar(ProviderId::Kraken, 1_000, 9_000),
                bar(ProviderId::Kraken, 1_000, 4_000),
                bar(ProviderId::Kraken, 4_600, 5_000),
            ],
            instant(10_000_000),
        );

        assert_eq!(slice.bars.len(), 2);
        assert_eq!(slice.bars[0].received_at, instant(9_000));
        assert_eq!(slice.candles[0].time, instant(1_000));
    }

    #[test]
    fn forming_bars_are_dropped_before_the_replay() {
        // An hourly bar opened at 1_000 ms closes at 3_601_000 ms.
        let slice = select_venue(
            std::path::PathBuf::from("history"),
            vec![
                bar(ProviderId::Kraken, 1_000, 2_000),
                bar(ProviderId::Kraken, 3_601_000, 3_700_000),
            ],
            instant(3_601_000),
        );

        assert_eq!(slice.bars.len(), 1);
        assert_eq!(slice.bars[0].open_time, instant(1_000));
    }

    #[test]
    fn empty_history_has_no_venue() {
        let slice = select_venue(
            std::path::PathBuf::from("history"),
            Vec::new(),
            instant(1_000),
        );

        assert_eq!(slice.venue, None);
        assert!(slice.candles.is_empty());
    }

    #[test]
    fn candles_keep_the_exact_venue_values() {
        let candle = candle_from_bar(&bar(ProviderId::Kraken, 1_000, 2_000));

        assert_eq!(candle.time, instant(1_000));
        assert_eq!(candle.close, Price::try_from("60100").unwrap());
        assert_eq!(candle.trades, Some(7));
    }

    #[test]
    fn short_samples_are_rejected_with_the_minimum() {
        let error = require_minimum("BTC/USD", 34).unwrap_err();

        assert_eq!(error.field(), Some("bars"));
        assert!(error.to_string().contains("minimum 35 required"));
        assert!(require_minimum("BTC/USD", 35).is_ok());
    }

    #[test]
    fn venue_names_are_stable() {
        assert_eq!(venue_name(ProviderId::Coinbase), "COINBASE");
        assert_eq!(venue_name(ProviderId::Hyperliquid), "HYPERLIQUID");
        assert_eq!(venue_name(ProviderId::Kraken), "KRAKEN");
    }
}
