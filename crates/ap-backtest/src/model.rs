//! The request, result, and report records of the reference backtester.
//!
//! Field names are the reference's `camelCase` JSON, so a golden fixture
//! deserializes directly into these types and a serialized result is
//! wire-compatible with the web app. Times are Unix milliseconds through
//! `jiff`'s serde adapter, the same convention as `ap_core::types`.
//!
//! Every numeric field is `f64`. That is deliberate: this is a research
//! simulator whose output is a report, not an execution path. The TypeScript
//! reference computes in IEEE-754 doubles and the parity contract compares
//! those values, so mirroring them here is the only way to reproduce the
//! fixtures. Nothing in this module can reach the OMS or a venue.

use ap_core::enums::{ProviderId, Timeframe};
use ap_strategy::StrategyId;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// Inputs of one historical backtest run.
///
/// Mirrors `BacktestRequest` in `lib/types.ts`. The clamps from
/// `runHistoricalBacktest` are applied inside the simulator, not here, so the
/// reported assumptions carry the caller's raw values exactly like the
/// reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestRequest {
    /// Instrument symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Bar interval of the candle series.
    pub timeframe: Timeframe,
    /// Strategy to replay.
    pub strategy_id: StrategyId,
    /// Starting cash of the simulated account.
    pub initial_capital: f64,
    /// Taker fee in basis points; negative values are clamped to zero.
    pub fee_bps: f64,
    /// Slippage in basis points; negative values are clamped to zero.
    pub slippage_bps: f64,
    /// Risk budget per trade in percent of cash, clamped to `0.1..=5`.
    pub risk_per_trade_pct: f64,
    /// ATR stop multiple, clamped to at least `0.5`.
    pub stop_loss_atr_mult: f64,
}

/// Cost and method assumptions recorded on the result.
///
/// The three prose fields are the reference's fixed strings; the two numeric
/// fields echo the request, including any negative value that the simulator
/// clamped for arithmetic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestAssumptions {
    /// Taker fee in basis points, as requested.
    pub fee_bps: f64,
    /// Slippage in basis points, as requested.
    pub slippage_bps: f64,
    /// One-sentence description of the execution model.
    pub execution_model: String,
    /// Annualization basis, for example `8760 periods/yr (1h)`.
    pub annualization_basis: String,
    /// Standing disclaimer shown with every result.
    pub disclaimer: String,
}

/// Performance statistics of one run.
///
/// Mirrors `BacktestResult['metrics']`. Percentages are percentage points, not
/// fractions, exactly like the reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestMetrics {
    /// Total return over the sample, in percent.
    pub total_return_pct: f64,
    /// Realized profit and loss in quote currency.
    pub net_pnl: f64,
    /// Compound annual growth rate, clamped to `-100..=9999`.
    pub cagr_pct: f64,
    /// Buy-and-hold return of the same instrument over the same bars.
    pub benchmark_buy_hold_pct: f64,
    /// `total_return_pct - benchmark_buy_hold_pct`.
    pub excess_return_pct: f64,
    /// Annualized Sharpe ratio of per-bar returns, risk-free rate zero.
    pub sharpe_ratio: f64,
    /// Annualized Sortino ratio, downside deviation over all bars.
    pub sortino_ratio: f64,
    /// `cagr_pct` (unclamped) divided by maximum drawdown.
    pub calmar_ratio: f64,
    /// Deepest peak-to-trough decline of mark-to-market equity, in percent.
    pub max_drawdown_pct: f64,
    /// Mean drawdown across the equity curve, in percent.
    pub avg_drawdown_pct: f64,
    /// Gross winning profit divided by gross losing loss, `99` when capped.
    pub profit_factor: f64,
    /// Share of trades with a positive net profit, in percent.
    pub win_rate_pct: f64,
    /// Number of closed trades.
    pub total_trades: usize,
    /// Mean net profit of the winning trades.
    pub avg_win: f64,
    /// Mean net loss of the losing trades (negative).
    pub avg_loss: f64,
    /// Overall net profit divided by the trade count.
    pub expectancy: f64,
    /// Share of bars with an open position, in percent.
    pub exposure_pct: f64,
    /// Historical 95% Value at Risk of per-bar returns, in percent.
    pub var95_pct: f64,
    /// Historical 95% expected shortfall of per-bar returns, in percent.
    pub expected_shortfall95_pct: f64,
}

/// One point of the mark-to-market equity curve.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EquityPoint {
    /// Bar open time in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub time: Timestamp,
    /// Cash plus open position marked at the bar close.
    pub equity: f64,
    /// Decline from the running peak equity, in percent.
    pub drawdown_pct: f64,
    /// Value of the same starting capital held in the instrument.
    pub benchmark: f64,
}

/// Direction of a closed trade.
///
/// The spot simulator is long only; the opt-in perpetual mode in
/// [`crate::margin`] also produces [`TradeSide::Short`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum TradeSide {
    /// Bought first, sold later.
    Long,
    /// Sold first, bought back later.
    Short,
}

/// Why a position was closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum ExitReason {
    /// The strategy emitted the opposite signal and the next bar opened.
    Signal,
    /// The conservative intra-bar stop was touched.
    StopLoss,
    /// The sample ended with the position still open.
    EndOfData,
    /// Maintenance margin was breached at a bar close and the forced close
    /// filled at the next bar's open (margin mode only).
    Liquidation,
}

/// One realized round trip.
///
/// `fees` is the sum of the entry and exit taker fees. `slippage_cost` is the
/// cash value of the adverse fill versus the raw bar price on both legs.
/// `net_pnl` is `gross_pnl - fees`; slippage is already inside the fill
/// prices, so it is not subtracted twice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestTrade {
    /// `BT-<n>`, numbered from one in close order.
    pub id: String,
    /// Entry bar open time in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub entry_time: Timestamp,
    /// Exit bar open time in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub exit_time: Timestamp,
    /// Trade direction.
    pub side: TradeSide,
    /// Fill price of the entry, slippage included.
    pub entry_price: f64,
    /// Fill price of the exit, slippage included.
    pub exit_price: f64,
    /// Filled quantity in base units.
    pub qty: f64,
    /// `(exit_price - entry_price) * qty`.
    pub gross_pnl: f64,
    /// Entry plus exit taker fees.
    pub fees: f64,
    /// Cash value of both slippage legs.
    pub slippage_cost: f64,
    /// `gross_pnl - fees`.
    pub net_pnl: f64,
    /// Price return of the trade, in percent.
    pub return_pct: f64,
    /// Why the position was closed.
    pub exit_reason: ExitReason,
}

/// The complete report of one historical backtest.
///
/// Field-for-field the reference's `BacktestResult`, including the frozen
/// `id`/`generatedAt` pair. `id` is `BT-` plus the uppercase base-36 spelling
/// of the generation instant, which reproduces the exporter's
/// `Date.now().toString(36).toUpperCase()` under its frozen clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestResult {
    /// Deterministic run identifier, `BT-<base36 generation millis>`.
    pub id: String,
    /// Instrument symbol.
    pub symbol: String,
    /// Bar interval of the sample.
    pub timeframe: Timeframe,
    /// Strategy that produced the signals.
    pub strategy_id: StrategyId,
    /// Display name of the strategy.
    pub strategy_name: String,
    /// Provider that served the candles.
    pub provider: ProviderId,
    /// Number of bars in the sample.
    pub candle_count: usize,
    /// Open time of the first bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub start_time: Timestamp,
    /// Open time of the last bar, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub end_time: Timestamp,
    /// Starting cash of the simulated account.
    pub initial_capital: f64,
    /// Cash after every position was closed.
    pub final_equity: f64,
    /// Cost and method assumptions of the run.
    pub assumptions: BacktestAssumptions,
    /// Performance statistics.
    pub metrics: BacktestMetrics,
    /// One point per bar, in bar order.
    pub equity_curve: Vec<EquityPoint>,
    /// Realized trades, in close order.
    pub trades: Vec<BacktestTrade>,
    /// Generation instant in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub generated_at: Timestamp,
}
