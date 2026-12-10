//! Opt-in perpetual-margin simulation: [`AccountMode::MarginPerp`].
//!
//! The long-only spot simulator in [`crate::sim`] is the parity surface and is
//! left exactly as it was. This module adds a second, independent simulation
//! path beside it: a margined perpetual account that can be long or short,
//! pays funding on the 8-hour epoch grid, and is liquidated when maintenance
//! margin is breached. Selecting the new mode never changes the spot path's
//! arithmetic, so every backtest golden fixture keeps comparing the same
//! numbers.
//!
//! # Accounting model
//!
//! Every price, quantity, cash balance, fee, funding payment, and `PnL` value is
//! a [`rust_decimal::Decimal`]. The simulator reads bar prices from
//! [`ap_core::Price::amount`], so even the conversion from the candle series is
//! exact. `f64` appears only when a finished report value is handed to
//! [`crate::model::BacktestResult`], whose wire format is the reference's
//! double-precision JSON.
//!
//! `collateral` is the wallet balance. A position stores a **signed** quantity
//! (`qty > 0` long, `qty < 0` short) and its fill price. Every mark uses:
//!
//! ```text
//! equity(mark)      = collateral + (mark - entry_price) * qty
//! maintenance(mark) = |qty| * mark * maintenance_margin_ratio        (on NOTIONAL)
//! liquidation       when equity(bar close) <= maintenance(bar close)
//! bankruptcy_price  = entry_price - collateral / qty
//! ```
//!
//! The maintenance requirement is a fraction of **notional**, not of equity:
//! `mmr = 0.05` on a 10x position demands 50% of the collateral as maintenance.
//!
//! # Costs
//!
//! - Fees: `fee = |qty| * fill_price * fee_bps / 10_000`, charged on entry and
//!   on exit, and never netted into the price.
//! - Slippage: inside the fill price. A buy pays `raw * (1 + slippage)`, a sell
//!   receives `raw * (1 - slippage)`, so a short entry sells low and a short
//!   exit buys high.
//! - Funding: `payment = qty * settlement_price * funding_rate_8h`, subtracted
//!   from collateral once per 8-hour boundary. With a positive rate a long
//!   pays and a short receives; a negative rate reverses that. Boundaries are
//!   `floor(t / 8h)` on the Unix epoch grid, never "whenever a bar closes".
//!   `settlement_price` is the open of the first bar at or after the boundary,
//!   which is the first price observable at settlement time. Funding is
//!   charged at the top of that bar, **before** its pending order executes, so
//!   it is always levied against the position held at the boundary.
//!
//! # Order of operations on one bar
//!
//! 1. Accrue funding for every 8-hour boundary crossed by this bar's open.
//! 2. Execute a liquidation queued by the previous bar's close, at this open.
//! 3. Execute the order queued by the previous bar, at this open.
//! 4. Evaluate the strategy on this closed bar and queue the next order.
//! 5. Mark to this bar's close and check maintenance margin.
//!
//! # Signal semantics
//!
//! `Buy` is a target-long instruction and `Sell` is a target-short
//! instruction, so the mode is a two-sided directional system. A direction
//! change is a **flip**: the old leg is closed (realising `PnL` and charging the
//! closing fee) and the new leg is opened (charging the opening fee) at the
//! same bar open. The two legs are two fills and two fee charges, never one
//! netted trade.
//!
//! # Sizing and rejection
//!
//! `qty = equity * risk_per_trade_pct / 100 / stop_distance`, with
//! `stop_distance = max(ATR14 * stop_loss_atr_mult, fill * 0.005)`. The entry
//! is **refused**, not resized, when `|qty| * fill > equity * max_leverage`;
//! the refusal is recorded in [`RejectedEntry`]. This mode has no intra-bar
//! stop-loss: the maintenance-margin liquidation is the only forced exit
//! besides a signal and end-of-data.
//!
//! # Liquidation
//!
//! A breach is decided from a bar's **close** and executed at the **next
//! bar's open**, because a decision taken at the close cannot fill earlier.
//! If that open gaps past [`LiquidationEvent::bankruptcy_price`], the realised
//! loss can exceed the account's collateral. The reported trade keeps the real
//! fill price and the uncapped `net_pnl`; the liquidation event records the
//! `shortfall` the paper account could not pay; and the collateral balance is
//! floored at zero, because a paper account has no negative-cash state. The
//! `PnL` is never clamped and never reported as clean.
//!
//! # Rounding
//!
//! Quantities are rounded to 8 decimal places and money to 12, always with
//! [`RoundingStrategy::MidpointAwayFromZero`], so a run is reproducible bit for
//! bit and never silently truncates.

use ap_core::enums::ProviderId;
use ap_core::types::Candle;
use ap_indicators::CandleView;
use ap_strategy::{IndicatorSnapshot, StrategyRegistry, StrategySignal, evaluate_strategy_at_bar};
use jiff::Timestamp;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;

use crate::error::{BacktestError, MINIMUM_CANDLES};
use crate::metrics::{self, periods_per_year, timeframe_wire};
use crate::model::{
    BacktestAssumptions, BacktestRequest, BacktestResult, BacktestTrade, EquityPoint, ExitReason,
    TradeSide,
};
use crate::sim::{base36_upper, run_historical_backtest};

/// Fractional digits kept on a quantity after sizing or a fill.
const QTY_DP: u32 = 8;

/// Fractional digits kept on money after every mutation.
const MONEY_DP: u32 = 12;

/// The funding interval: eight hours in milliseconds.
const FUNDING_INTERVAL_MS: i64 = 8 * 60 * 60 * 1000;

/// The 0.5% floor of the stop distance, as an exact decimal.
const MIN_STOP_FRACTION: Decimal = Decimal::from_parts(5, 0, 0, false, 3);

/// The 1.5% ATR fallback used while the ATR window is still warming up.
const FALLBACK_ATR_FRACTION: Decimal = Decimal::from_parts(15, 0, 0, false, 3);

/// Ten thousand, the basis-point denominator.
const BPS_DENOMINATOR: Decimal = Decimal::from_parts(10_000, 0, 0, false, 0);

/// One hundred, the percent denominator.
const PERCENT_DENOMINATOR: Decimal = Decimal::from_parts(100, 0, 0, false, 0);

/// The accounting model a run uses.
///
/// [`AccountMode::Spot`] is the default and dispatches to the unchanged
/// long-only cash simulator in [`crate::sim`]. `MarginPerp` selects the
/// perpetual-margin path in this module.
///
/// # Example
///
/// ```
/// use ap_backtest::AccountMode;
/// use rust_decimal::Decimal;
///
/// let mode = AccountMode::MarginPerp {
///     max_leverage: Decimal::from(3),
///     maintenance_margin_ratio: Decimal::new(5, 2),
///     funding_rate_8h: Decimal::new(1, 4),
/// };
/// assert!(!mode.is_spot());
/// assert!(AccountMode::default().is_spot());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccountMode {
    /// Long-only cash account: the reference's behaviour, bit for bit.
    #[default]
    Spot,
    /// Margined perpetual account with shorts, funding, and liquidation.
    MarginPerp {
        /// Maximum entry notional as a multiple of account equity.
        max_leverage: Decimal,
        /// Maintenance margin as a fraction of position notional, in `[0, 1)`.
        maintenance_margin_ratio: Decimal,
        /// Funding charged per 8-hour boundary as a fraction of notional.
        funding_rate_8h: Decimal,
    },
}

impl AccountMode {
    /// Whether this is the untouched spot mode.
    #[must_use]
    pub const fn is_spot(self) -> bool {
        matches!(self, Self::Spot)
    }
}

/// Why an entry was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryRejectionReason {
    /// `|qty| * fill > equity * max_leverage`.
    LeverageExceeded,
    /// Risk sizing produced a non-positive quantity.
    ZeroQuantity,
    /// The account had no positive collateral left to margin.
    NonPositiveEquity,
}

/// One refused entry, recorded so a run explains its own gaps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedEntry {
    /// Bar open time of the bar whose open the entry would have filled at.
    pub time: Timestamp,
    /// Side the signal asked for.
    pub side: TradeSide,
    /// Why the entry was refused.
    pub reason: EntryRejectionReason,
    /// Notional the sizing wanted, before the leverage gate.
    pub requested_notional: Decimal,
    /// Largest notional the account could support: `equity * max_leverage`.
    pub max_notional: Decimal,
    /// Collateral (equity while flat) at the decision.
    pub equity: Decimal,
}

/// One funding payment settled on the 8-hour epoch grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FundingCharge {
    /// The boundary instant, an exact multiple of 8 hours from the epoch.
    pub time: Timestamp,
    /// Signed quantity held at the boundary (`> 0` long, `< 0` short).
    pub position_qty: Decimal,
    /// Settlement price: the open of the first bar at or after the boundary.
    pub settlement_price: Decimal,
    /// The rate charged per boundary.
    pub rate_8h: Decimal,
    /// Signed payment: positive means the account paid, negative means it
    /// received.
    pub amount: Decimal,
    /// Collateral after the payment.
    pub collateral_after: Decimal,
}

/// What forced a liquidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiquidationTrigger {
    /// The bar close left equity at or below maintenance margin.
    MaintenanceMargin,
    /// The sample ended while a breach was outstanding or the final close
    /// itself wiped the account out.
    EndOfData,
}

/// One forced close, with the numbers that decided it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiquidationEvent {
    /// What forced the close.
    pub trigger: LiquidationTrigger,
    /// Bar open time whose close breached maintenance margin.
    pub trigger_time: Timestamp,
    /// Bar open time the close actually filled at.
    pub executed_at: Timestamp,
    /// Side of the closed position.
    pub side: TradeSide,
    /// Closed quantity, always positive.
    pub qty: Decimal,
    /// Entry fill price of the position.
    pub entry_price: Decimal,
    /// Price at which equity would have reached exactly zero.
    pub bankruptcy_price: Decimal,
    /// Real exit fill price, slippage included.
    pub fill_price: Decimal,
    /// Mark-to-market equity at the trigger close.
    pub equity_at_trigger: Decimal,
    /// Maintenance requirement at the trigger close.
    pub maintenance_required: Decimal,
    /// Realised loss charged to collateral (`equity_before - collateral_after`).
    pub loss: Decimal,
    /// Loss beyond the collateral the account could pay; zero unless the gap
    /// ran past the bankruptcy price.
    pub shortfall: Decimal,
    /// Whether the gap exhausted the account.
    pub bankrupt: bool,
}

/// The document a mode-aware run returns.
///
/// `result` is the same `BacktestResult` the spot simulator produces, so the
/// metrics, equity curve, and trade list keep their wire shape. The three
/// event lists are the margin mode's additions; they are empty for a spot run.
#[derive(Debug, Clone, PartialEq)]
pub struct BacktestOutput {
    /// The reference-shaped report.
    pub result: BacktestResult,
    /// The accounting model that produced it.
    pub mode: AccountMode,
    /// Funding settled during the run, in boundary order.
    pub funding_charges: Vec<FundingCharge>,
    /// Forced closes, in execution order.
    pub liquidations: Vec<LiquidationEvent>,
    /// Refused entries, in decision order.
    pub rejected_entries: Vec<RejectedEntry>,
}

/// Runs `request` under `mode`.
///
/// [`AccountMode::Spot`] delegates to [`run_historical_backtest`] and returns
/// its result untouched, with no extra events. `MarginPerp` runs the exact
/// decimal perpetual simulator in this module.
///
/// # Errors
///
/// Returns [`BacktestError::InsufficientCandles`] when the series is shorter
/// than [`MINIMUM_CANDLES`], [`BacktestError::InvalidAccountMode`] when the
/// margin parameters are out of range, or
/// [`BacktestError::AccountingOverflow`] if a decimal division has no finite
/// result.
///
/// # Example
///
/// ```
/// use ap_backtest::{AccountMode, BacktestRequest, run_backtest_with_mode};
/// use ap_core::enums::{ProviderId, Timeframe};
/// use ap_strategy::StrategyId;
/// use jiff::Timestamp;
///
/// let request = BacktestRequest {
///     symbol: "BTC/USD".to_owned(),
///     timeframe: Timeframe::H1,
///     strategy_id: StrategyId::EmaCrossover,
///     initial_capital: 100_000.0,
///     fee_bps: 4.0,
///     slippage_bps: 3.0,
///     risk_per_trade_pct: 1.0,
///     stop_loss_atr_mult: 2.0,
/// };
/// let generated_at = Timestamp::from_millisecond(1_767_225_600_000).expect("valid instant");
/// let error = run_backtest_with_mode(
///     &request,
///     &[],
///     AccountMode::Spot,
///     ProviderId::Hyperliquid,
///     generated_at,
/// )
/// .expect_err("an empty series is rejected");
/// assert!(error.to_string().contains("minimum 35 required"));
/// ```
pub fn run_backtest_with_mode(
    request: &BacktestRequest,
    candles: &[Candle],
    mode: AccountMode,
    provider: ProviderId,
    generated_at: Timestamp,
) -> Result<BacktestOutput, BacktestError> {
    let AccountMode::MarginPerp {
        max_leverage,
        maintenance_margin_ratio,
        funding_rate_8h,
    } = mode
    else {
        return Ok(BacktestOutput {
            result: run_historical_backtest(request, candles, provider, generated_at)?,
            mode: AccountMode::Spot,
            funding_charges: Vec::new(),
            liquidations: Vec::new(),
            rejected_entries: Vec::new(),
        });
    };

    let terms = PerpTerms::validate(max_leverage, maintenance_margin_ratio, funding_rate_8h)?;
    if candles.len() < MINIMUM_CANDLES {
        return Err(BacktestError::InsufficientCandles {
            symbol: request.symbol.clone(),
            received: candles.len(),
            minimum: MINIMUM_CANDLES,
        });
    }
    MarginSession::new(request, candles, terms, provider, generated_at, None).run()
}

/// Validated perpetual parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PerpTerms {
    /// Maximum entry notional as a multiple of equity.
    max_leverage: Decimal,
    /// Maintenance margin as a fraction of notional.
    maintenance_margin_ratio: Decimal,
    /// Funding per 8-hour boundary as a fraction of notional.
    funding_rate_8h: Decimal,
}

impl PerpTerms {
    /// Validates the caller's parameters.
    fn validate(
        max_leverage: Decimal,
        maintenance_margin_ratio: Decimal,
        funding_rate_8h: Decimal,
    ) -> Result<Self, BacktestError> {
        if max_leverage <= Decimal::ZERO {
            return Err(BacktestError::InvalidAccountMode {
                reason: "max_leverage must be greater than zero".to_owned(),
            });
        }
        if maintenance_margin_ratio < Decimal::ZERO || maintenance_margin_ratio >= Decimal::ONE {
            return Err(BacktestError::InvalidAccountMode {
                reason: "maintenance_margin_ratio must be in [0, 1)".to_owned(),
            });
        }
        Ok(Self {
            max_leverage,
            maintenance_margin_ratio,
            funding_rate_8h,
        })
    }

    /// Rebuilds the mode for the report echo.
    const fn mode(self) -> AccountMode {
        AccountMode::MarginPerp {
            max_leverage: self.max_leverage,
            maintenance_margin_ratio: self.maintenance_margin_ratio,
            funding_rate_8h: self.funding_rate_8h,
        }
    }
}

/// Which direction a fill opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// Buy to open.
    Long,
    /// Sell to open.
    Short,
}

impl Direction {
    /// The wire side of the position this direction opens.
    const fn trade_side(self) -> TradeSide {
        match self {
            Self::Long => TradeSide::Long,
            Self::Short => TradeSide::Short,
        }
    }

    /// `+1` for a long, `-1` for a short.
    const fn sign(self) -> Decimal {
        match self {
            Self::Long => Decimal::ONE,
            Self::Short => Decimal::NEGATIVE_ONE,
        }
    }
}

/// The single position the margin account can hold.
#[derive(Debug, Clone, Copy)]
struct PerpPosition {
    /// Signed quantity: `> 0` long, `< 0` short.
    qty: Decimal,
    /// Entry fill price, slippage included.
    entry_price: Decimal,
    /// Entry bar open time.
    entry_time: Timestamp,
    /// Entry taker fee.
    entry_fee: Decimal,
    /// Cash value of the entry slippage.
    entry_slippage: Decimal,
}

/// The target a queued signal asks for at the next bar's open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// Be long: open long, or flip a short.
    Long,
    /// Be short: open short, or flip a long.
    Short,
}

/// The trigger captured at a bar close, executed at the next bar's open.
#[derive(Debug, Clone, Copy)]
struct PendingLiquidation {
    /// The close that breached maintenance margin.
    trigger_time: Timestamp,
    /// Mark-to-market equity at that close.
    equity: Decimal,
    /// Maintenance requirement at that close.
    maintenance: Decimal,
}

/// What one close actually realised.
#[derive(Debug, Clone, Copy)]
struct CloseOutcome {
    /// Exit fill price, slippage included.
    fill_price: Decimal,
    /// Collateral before the close.
    equity_before: Decimal,
    /// Collateral after the close, floored at zero.
    collateral_after: Decimal,
    /// Loss the account could not pay; zero unless bankrupt.
    shortfall: Decimal,
    /// Whether the gap exhausted the account.
    bankrupt: bool,
    /// Closed quantity, positive.
    qty: Decimal,
    /// Entry fill price.
    entry_price: Decimal,
    /// Side of the closed position.
    side: TradeSide,
}

/// All mutable state of one margin run.
#[derive(Debug)]
struct MarginSession<'a> {
    /// Inputs of the run.
    request: &'a BacktestRequest,
    /// Closed bars, in order.
    candles: &'a [Candle],
    /// Numeric view of `candles`, for the `f64` report fields only.
    views: Vec<CandleView>,
    /// Indicators built once from `candles`.
    snapshot: IndicatorSnapshot,
    /// Validated perpetual parameters.
    terms: PerpTerms,
    /// Provider recorded on the result.
    provider: ProviderId,
    /// Generation instant recorded on the result.
    generated_at: Timestamp,
    /// `max(0, feeBps) / 10_000`.
    fee_rate: Decimal,
    /// `max(0, slippageBps) / 10_000`.
    slip_rate: Decimal,
    /// `clamp(riskPerTradePct, 0.1, 5) / 100`.
    risk_pct: Decimal,
    /// `max(0.5, stopLossAtrMult)`.
    stop_mult: Decimal,
    /// Close of the first bar, the benchmark denominator.
    first_close: f64,
    /// Wallet balance.
    collateral: Decimal,
    /// Open position, if any.
    position: Option<PerpPosition>,
    /// Target queued for the next bar.
    pending: Option<Target>,
    /// Liquidation queued by the previous bar's close.
    pending_liquidation: Option<PendingLiquidation>,
    /// Last 8-hour boundary index charged for the current position.
    funding_checkpoint: i64,
    /// Bars with an open position.
    bars_in_market: usize,
    /// Realized trades.
    trades: Vec<BacktestTrade>,
    /// Mark-to-market equity, one point per bar.
    equity_curve: Vec<EquityPoint>,
    /// Per-bar simple returns, from bar one onward.
    bar_returns: Vec<f64>,
    /// Running peak of mark-to-market equity.
    peak_equity: f64,
    /// Equity at the previous bar, or the starting capital before bar zero.
    prev_equity: f64,
    /// Funding settled during the run.
    funding_charges: Vec<FundingCharge>,
    /// Forced closes during the run.
    liquidations: Vec<LiquidationEvent>,
    /// Refused entries during the run.
    rejected_entries: Vec<RejectedEntry>,
    /// A fixed signal script instead of the strategy (tests only).
    scripted: Option<&'a [StrategySignal]>,
}

impl<'a> MarginSession<'a> {
    /// Builds the derived state; the caller has already validated the inputs.
    fn new(
        request: &'a BacktestRequest,
        candles: &'a [Candle],
        terms: PerpTerms,
        provider: ProviderId,
        generated_at: Timestamp,
        scripted: Option<&'a [StrategySignal]>,
    ) -> Self {
        let views = CandleView::series(candles);
        let first_close = views[0].close;
        Self {
            request,
            candles,
            snapshot: IndicatorSnapshot::from_candles(candles),
            views,
            terms,
            provider,
            generated_at,
            fee_rate: decimal(request.fee_bps.max(0.0)) / BPS_DENOMINATOR,
            slip_rate: decimal(request.slippage_bps.max(0.0)) / BPS_DENOMINATOR,
            risk_pct: decimal(request.risk_per_trade_pct.clamp(0.1, 5.0)) / PERCENT_DENOMINATOR,
            stop_mult: decimal(request.stop_loss_atr_mult.max(0.5)),
            first_close,
            collateral: decimal(request.initial_capital),
            position: None,
            pending: None,
            pending_liquidation: None,
            funding_checkpoint: 0,
            bars_in_market: 0,
            trades: Vec::new(),
            equity_curve: Vec::with_capacity(candles.len()),
            bar_returns: Vec::with_capacity(candles.len().saturating_sub(1)),
            peak_equity: request.initial_capital,
            prev_equity: request.initial_capital,
            funding_charges: Vec::new(),
            liquidations: Vec::new(),
            rejected_entries: Vec::new(),
            scripted,
        }
    }

    /// Runs the bar loop, then the final forced close and the metrics.
    fn run(mut self) -> Result<BacktestOutput, BacktestError> {
        for index in 0..self.candles.len() {
            self.accrue_funding(index)?;
            if self.pending_liquidation.is_some() {
                self.execute_liquidation(index)?;
                // A forced flat cancels the order queued by the same close
                // that triggered it: the account must be flat before it can
                // act on a new signal.
                self.pending = None;
            }
            self.execute_pending(index)?;
            self.evaluate(index);
            self.mark(index);
        }
        self.finish()
    }

    /// Step 1: settles every 8-hour boundary this bar's open has reached.
    ///
    /// The boundary grid is `floor(t / 8h)`, so a bar that opens at 08:00
    /// settles boundary 1 even if the previous bar closed at 07:59. The
    /// checkpoint is the boundary index, never a timestamp of the last fill,
    /// so a fill can never push the anchor past a boundary.
    fn accrue_funding(&mut self, index: usize) -> Result<(), BacktestError> {
        let Some(position) = self.position else {
            return Ok(());
        };
        let boundary = epoch_boundary(self.candles[index].time.as_millisecond());
        if boundary <= self.funding_checkpoint {
            return Ok(());
        }
        let price = self.candles[index].open.amount();
        let rate = self.terms.funding_rate_8h;
        let mut cursor = self.funding_checkpoint + 1;
        while cursor <= boundary {
            let amount = money_round(position.qty * price * rate);
            self.collateral = money_round(self.collateral - amount);
            let milliseconds = cursor.checked_mul(FUNDING_INTERVAL_MS).ok_or(
                BacktestError::AccountingOverflow {
                    context: "funding boundary timestamp",
                },
            )?;
            let time = Timestamp::from_millisecond(milliseconds).map_err(|_| {
                BacktestError::AccountingOverflow {
                    context: "funding boundary timestamp",
                }
            })?;
            self.funding_charges.push(FundingCharge {
                time,
                position_qty: position.qty,
                settlement_price: price,
                rate_8h: rate,
                amount,
                collateral_after: self.collateral,
            });
            cursor += 1;
        }
        self.funding_checkpoint = boundary;
        Ok(())
    }

    /// Step 2: executes the liquidation queued by the previous bar's close.
    fn execute_liquidation(&mut self, index: usize) -> Result<(), BacktestError> {
        let Some(trigger) = self.pending_liquidation.take() else {
            return Ok(());
        };
        let Some(position) = self.position else {
            return Ok(());
        };
        let raw_price = self.candles[index].open.amount();
        let time = self.candles[index].time;
        let bankruptcy_price = self.bankruptcy_price(position)?;
        let outcome = self.close_position(raw_price, time, ExitReason::Liquidation)?;
        self.liquidations.push(LiquidationEvent {
            trigger: LiquidationTrigger::MaintenanceMargin,
            trigger_time: trigger.trigger_time,
            executed_at: time,
            side: outcome.side,
            qty: outcome.qty,
            entry_price: outcome.entry_price,
            bankruptcy_price,
            fill_price: outcome.fill_price,
            equity_at_trigger: trigger.equity,
            maintenance_required: trigger.maintenance,
            loss: money_round(outcome.equity_before - outcome.collateral_after),
            shortfall: outcome.shortfall,
            bankrupt: outcome.bankrupt,
        });
        Ok(())
    }

    /// Step 3: fills the signal queued by the previous bar at this bar's open.
    fn execute_pending(&mut self, index: usize) -> Result<(), BacktestError> {
        let Some(target) = self.pending.take() else {
            return Ok(());
        };
        let time = self.candles[index].time;
        let raw_price = self.candles[index].open.amount();
        match target {
            Target::Long => {
                if self
                    .position
                    .is_some_and(|position| position.qty.is_sign_negative())
                {
                    self.close_position(raw_price, time, ExitReason::Signal)?;
                }
                if self.position.is_none() {
                    self.open_position(index, Direction::Long, time)?;
                }
            }
            Target::Short => {
                if self
                    .position
                    .is_some_and(|position| position.qty.is_sign_positive())
                {
                    self.close_position(raw_price, time, ExitReason::Signal)?;
                }
                if self.position.is_none() {
                    self.open_position(index, Direction::Short, time)?;
                }
            }
        }
        Ok(())
    }

    /// Opens a new position at this bar's open, or records why it cannot.
    ///
    /// The leverage gate refuses; it never resizes. A refused entry is
    /// consumed: the strategy must signal again on a later bar.
    fn open_position(
        &mut self,
        index: usize,
        direction: Direction,
        time: Timestamp,
    ) -> Result<(), BacktestError> {
        let raw_price = self.candles[index].open.amount();
        let fill_price = money_round(match direction {
            Direction::Long => raw_price * (Decimal::ONE + self.slip_rate),
            Direction::Short => raw_price * (Decimal::ONE - self.slip_rate),
        });
        let equity = self.collateral;
        if equity <= Decimal::ZERO {
            self.reject(
                time,
                direction,
                EntryRejectionReason::NonPositiveEquity,
                Decimal::ZERO,
                Decimal::ZERO,
                equity,
            );
            return Ok(());
        }

        let atr = self.atr_at(index);
        let stop_distance = (atr * self.stop_mult).max(fill_price * MIN_STOP_FRACTION);
        if stop_distance <= Decimal::ZERO {
            self.reject(
                time,
                direction,
                EntryRejectionReason::ZeroQuantity,
                Decimal::ZERO,
                Decimal::ZERO,
                equity,
            );
            return Ok(());
        }
        let risk_budget = equity * self.risk_pct;
        let risk_qty = qty_round(divide(risk_budget, stop_distance, "entry sizing")?);
        if risk_qty <= Decimal::ZERO {
            self.reject(
                time,
                direction,
                EntryRejectionReason::ZeroQuantity,
                Decimal::ZERO,
                Decimal::ZERO,
                equity,
            );
            return Ok(());
        }

        let notional = money_round(risk_qty * fill_price);
        let max_notional = money_round(equity * self.terms.max_leverage);
        if notional > max_notional {
            self.reject(
                time,
                direction,
                EntryRejectionReason::LeverageExceeded,
                notional,
                max_notional,
                equity,
            );
            return Ok(());
        }

        let fee = money_round(notional * self.fee_rate);
        self.collateral = money_round(self.collateral - fee);
        self.position = Some(PerpPosition {
            qty: risk_qty * direction.sign(),
            entry_price: fill_price,
            entry_time: time,
            entry_fee: fee,
            entry_slippage: money_round(risk_qty * raw_price * self.slip_rate),
        });
        self.funding_checkpoint = epoch_boundary(time.as_millisecond());
        Ok(())
    }

    /// Records a refused entry.
    fn reject(
        &mut self,
        time: Timestamp,
        direction: Direction,
        reason: EntryRejectionReason,
        requested_notional: Decimal,
        max_notional: Decimal,
        equity: Decimal,
    ) {
        self.rejected_entries.push(RejectedEntry {
            time,
            side: direction.trade_side(),
            reason,
            requested_notional,
            max_notional,
            equity,
        });
    }

    /// Step 4: evaluates the strategy on this closed bar and queues the target.
    fn evaluate(&mut self, index: usize) {
        if index + 1 >= self.candles.len() {
            return;
        }
        let signal = self.scripted.map_or_else(
            || {
                evaluate_strategy_at_bar(
                    self.request.strategy_id,
                    self.candles,
                    &self.snapshot,
                    index,
                )
            },
            |script| script.get(index).copied().unwrap_or(StrategySignal::Hold),
        );
        let target = match signal {
            StrategySignal::Buy => Some(Target::Long),
            StrategySignal::Sell => Some(Target::Short),
            _ => None,
        };
        let already_there = self.position.is_some_and(|position| {
            position.qty.is_sign_negative() && target == Some(Target::Short)
                || position.qty.is_sign_positive() && target == Some(Target::Long)
        });
        if target.is_some() && !already_there {
            self.pending = target;
        }
    }

    /// Step 5: marks to this bar's close and checks maintenance margin.
    fn mark(&mut self, index: usize) {
        let bar_close = self.candles[index].close.amount();
        if self.position.is_some() {
            self.bars_in_market += 1;
        }
        let equity = self.equity_at(bar_close);
        let equity_f64 = as_f64(equity);
        if equity_f64 > self.peak_equity {
            self.peak_equity = equity_f64;
        }
        let drawdown_pct = if self.peak_equity > 0.0 {
            ((self.peak_equity - equity_f64) / self.peak_equity) * 100.0
        } else {
            0.0
        };
        let benchmark = self.request.initial_capital * (self.views[index].close / self.first_close);

        if index > 0 && self.prev_equity > 0.0 {
            self.bar_returns
                .push((equity_f64 - self.prev_equity) / self.prev_equity);
        }
        self.prev_equity = equity_f64;

        self.equity_curve.push(EquityPoint {
            time: self.candles[index].time,
            equity: equity_f64,
            drawdown_pct,
            benchmark,
        });

        // A breach is decided here, from the close, and can only be filled at
        // the next open, so the final bar cannot queue one.
        if index + 1 >= self.candles.len() {
            return;
        }
        let Some(position) = self.position else {
            return;
        };
        let maintenance =
            money_round(position.qty.abs() * bar_close * self.terms.maintenance_margin_ratio);
        if equity <= maintenance {
            self.pending_liquidation = Some(PendingLiquidation {
                trigger_time: self.candles[index].time,
                equity,
                maintenance,
            });
            self.pending = None;
        }
    }

    /// Final forced close, then the report document.
    fn finish(mut self) -> Result<BacktestOutput, BacktestError> {
        let last_index = self.candles.len() - 1;
        if let Some(position) = self.position {
            let raw_price = self.candles[last_index].close.amount();
            let time = self.candles[last_index].time;
            let bankruptcy_price = self.bankruptcy_price(position)?;
            let equity_at_trigger = self.equity_at(raw_price);
            let maintenance =
                money_round(position.qty.abs() * raw_price * self.terms.maintenance_margin_ratio);
            let outcome = self.close_position(raw_price, time, ExitReason::EndOfData)?;
            if outcome.bankrupt {
                self.liquidations.push(LiquidationEvent {
                    trigger: LiquidationTrigger::EndOfData,
                    trigger_time: time,
                    executed_at: time,
                    side: outcome.side,
                    qty: outcome.qty,
                    entry_price: outcome.entry_price,
                    bankruptcy_price,
                    fill_price: outcome.fill_price,
                    equity_at_trigger,
                    maintenance_required: maintenance,
                    loss: money_round(outcome.equity_before - outcome.collateral_after),
                    shortfall: outcome.shortfall,
                    bankrupt: true,
                });
            }
        }

        let final_equity = as_f64(self.collateral);
        let metrics = metrics::compute(&metrics::MetricsInput {
            request: self.request,
            candle_count: self.candles.len(),
            start_time: self.candles[0].time,
            end_time: self.candles[last_index].time,
            first_close: self.first_close,
            last_close: self.views[last_index].close,
            equity_curve: &self.equity_curve,
            trades: &self.trades,
            bars_in_market: self.bars_in_market,
            bar_returns: &self.bar_returns,
            final_equity,
        });
        let definition = StrategyRegistry::definition(self.request.strategy_id);

        let result = BacktestResult {
            id: format!("BT-{}", base36_upper(self.generated_at.as_millisecond())),
            symbol: self.request.symbol.clone(),
            timeframe: self.request.timeframe,
            strategy_id: self.request.strategy_id,
            strategy_name: definition.name.to_owned(),
            provider: self.provider,
            candle_count: self.candles.len(),
            start_time: self.candles[0].time,
            end_time: self.candles[last_index].time,
            initial_capital: self.request.initial_capital,
            final_equity,
            assumptions: BacktestAssumptions {
                fee_bps: self.request.fee_bps,
                slippage_bps: self.request.slippage_bps,
                execution_model: execution_model(self.terms),
                annualization_basis: format!(
                    "{} periods/yr ({})",
                    periods_per_year(self.request.timeframe),
                    timeframe_wire(self.request.timeframe)
                ),
                disclaimer: DISCLAIMER.to_owned(),
            },
            metrics,
            equity_curve: self.equity_curve,
            trades: self.trades,
            generated_at: self.generated_at,
        };

        Ok(BacktestOutput {
            result,
            mode: self.terms.mode(),
            funding_charges: self.funding_charges,
            liquidations: self.liquidations,
            rejected_entries: self.rejected_entries,
        })
    }

    /// Closes the open position at `raw_price` with slippage and fees applied.
    ///
    /// The collateral balance floors at zero when the realised loss exceeds
    /// it; the uncapped `net_pnl` and the shortfall stay in the report.
    fn close_position(
        &mut self,
        raw_price: Decimal,
        time: Timestamp,
        reason: ExitReason,
    ) -> Result<CloseOutcome, BacktestError> {
        let Some(position) = self.position.take() else {
            return Err(BacktestError::AccountingOverflow {
                context: "close without an open position",
            });
        };
        let side = if position.qty.is_sign_negative() {
            TradeSide::Short
        } else {
            TradeSide::Long
        };
        let abs_qty = position.qty.abs();
        let fill_price = money_round(match side {
            TradeSide::Long => raw_price * (Decimal::ONE - self.slip_rate),
            _ => raw_price * (Decimal::ONE + self.slip_rate),
        });
        let gross_pnl = money_round((fill_price - position.entry_price) * position.qty);
        let exit_fee = money_round(abs_qty * fill_price * self.fee_rate);
        let exit_slippage = money_round(abs_qty * raw_price * self.slip_rate);
        let equity_before = self.collateral;
        let realised = money_round(equity_before + gross_pnl - exit_fee);
        let (collateral_after, shortfall, bankrupt) = if realised.is_sign_negative() {
            (Decimal::ZERO, money_round(-realised), true)
        } else {
            (realised, Decimal::ZERO, false)
        };
        self.collateral = collateral_after;

        let fees = money_round(position.entry_fee + exit_fee);
        let net_pnl = money_round(gross_pnl - fees);
        let return_pct = if position.entry_price.is_zero() {
            0.0
        } else {
            as_f64(
                divide(
                    fill_price - position.entry_price,
                    position.entry_price,
                    "return",
                )
                .map_or(Decimal::ZERO, |ratio| {
                    ratio * PERCENT_DENOMINATOR * side_sign(side)
                }),
            )
        };

        self.trades.push(BacktestTrade {
            id: format!("BT-{}", self.trades.len() + 1),
            entry_time: position.entry_time,
            exit_time: time,
            side,
            entry_price: as_f64(position.entry_price),
            exit_price: as_f64(fill_price),
            qty: as_f64(abs_qty),
            gross_pnl: as_f64(gross_pnl),
            fees: as_f64(fees),
            slippage_cost: as_f64(money_round(position.entry_slippage + exit_slippage)),
            net_pnl: as_f64(net_pnl),
            return_pct,
            exit_reason: reason,
        });

        Ok(CloseOutcome {
            fill_price,
            equity_before,
            collateral_after,
            shortfall,
            bankrupt,
            qty: abs_qty,
            entry_price: position.entry_price,
            side,
        })
    }

    /// Mark-to-market equity at `mark`.
    fn equity_at(&self, mark: Decimal) -> Decimal {
        self.position.map_or(self.collateral, |position| {
            money_round(self.collateral + (mark - position.entry_price) * position.qty)
        })
    }

    /// The price at which equity reaches exactly zero.
    fn bankruptcy_price(&self, position: PerpPosition) -> Result<Decimal, BacktestError> {
        if position.qty.is_zero() {
            return Ok(Decimal::ZERO);
        }
        Ok(money_round(
            position.entry_price - divide(self.collateral, position.qty, "bankruptcy price")?,
        ))
    }

    /// ATR14 of the previous bar, or the 1.5% fallback while warming up.
    fn atr_at(&self, index: usize) -> Decimal {
        index
            .checked_sub(1)
            .and_then(|previous| self.snapshot.atr14.get(previous).copied().flatten())
            .map_or(
                self.candles[index].open.amount() * FALLBACK_ATR_FRACTION,
                decimal,
            )
    }
}

/// The fixed disclaimer the reference shows with every result.
const DISCLAIMER: &str = "Historical simulation on genuine market data. Past backtest performance does not guarantee future returns.";

/// The margin mode's execution-model sentence.
fn execution_model(terms: PerpTerms) -> String {
    format!(
        "Next-bar open fills; perpetual margin account at up to {}x leverage with {} maintenance margin on notional and {} funding per 8h settled on the epoch grid; liquidation executes at the next bar's open.",
        terms.max_leverage, terms.maintenance_margin_ratio, terms.funding_rate_8h
    )
}

/// `floor(milliseconds / 8h)` on the Unix epoch grid.
///
/// `div_euclid` floors toward negative infinity, which is the required
/// behaviour for instants before 1970 too.
const fn epoch_boundary(milliseconds: i64) -> i64 {
    milliseconds.div_euclid(FUNDING_INTERVAL_MS)
}

/// `+1` for a long, `-1` for a short, so a short's price return is positive
/// when the price falls.
const fn side_sign(side: TradeSide) -> Decimal {
    match side {
        TradeSide::Long => Decimal::ONE,
        _ => Decimal::NEGATIVE_ONE,
    }
}

/// Converts an `f64` input (a request cost or an indicator value) exactly.
///
/// A non-finite input maps to zero; candle prices cannot be non-finite, and
/// the request clamps already removed the pathological cases.
fn decimal(value: f64) -> Decimal {
    Decimal::try_from(value).unwrap_or(Decimal::ZERO)
}

/// Converts a finished decimal report value to the reference's `f64`.
fn as_f64(value: Decimal) -> f64 {
    metrics::decimal_as_f64(value)
}

/// Exact decimal division with an explicit failure instead of a panic.
fn divide(left: Decimal, right: Decimal, context: &'static str) -> Result<Decimal, BacktestError> {
    if right.is_zero() {
        return Err(BacktestError::AccountingOverflow { context });
    }
    left.checked_div(right)
        .ok_or(BacktestError::AccountingOverflow { context })
}

/// Rounds a quantity to [`QTY_DP`] places.
fn qty_round(value: Decimal) -> Decimal {
    value.round_dp_with_strategy(QTY_DP, RoundingStrategy::MidpointAwayFromZero)
}

/// Rounds a money amount to [`MONEY_DP`] places.
fn money_round(value: Decimal) -> Decimal {
    value.round_dp_with_strategy(MONEY_DP, RoundingStrategy::MidpointAwayFromZero)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::float_cmp)]

    use ap_core::enums::Timeframe;
    use ap_core::{Price, Qty};
    use ap_strategy::StrategyId;

    use super::*;

    /// 2026-01-01T00:00:00Z, an exact 8-hour boundary.
    const BASE_MS: i64 = 1_767_225_600_000;

    /// One hour in milliseconds.
    const HOUR_MS: i64 = 3_600_000;

    /// The default synthetic sample length: long enough for the ATR window.
    const BARS: usize = 57;

    /// The standard request; costs and risk are parameterised.
    fn request(risk_per_trade_pct: f64, fee_bps: f64) -> BacktestRequest {
        BacktestRequest {
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::H1,
            strategy_id: StrategyId::EmaCrossover,
            initial_capital: 100_000.0,
            fee_bps,
            slippage_bps: 0.0,
            risk_per_trade_pct,
            stop_loss_atr_mult: 0.5,
        }
    }

    /// Parses an exact decimal literal.
    fn dec(text: &str) -> Decimal {
        text.parse().expect("valid decimal literal")
    }

    /// One synthetic bar at `index` hourly offsets from [`BASE_MS`].
    fn bar(index: usize, open: i64, high: i64, low: i64, close: i64) -> Candle {
        let offset = i64::try_from(index).expect("small index") * HOUR_MS;
        bar_at(BASE_MS + offset, open, high, low, close)
    }

    /// One synthetic bar at an explicit instant.
    fn bar_at(time_ms: i64, open: i64, high: i64, low: i64, close: i64) -> Candle {
        Candle {
            time: Timestamp::from_millisecond(time_ms).expect("valid instant"),
            open: Price::try_from(Decimal::from(open)).expect("valid price"),
            high: Price::try_from(Decimal::from(high)).expect("valid price"),
            low: Price::try_from(Decimal::from(low)).expect("valid price"),
            close: Price::try_from(Decimal::from(close)).expect("valid price"),
            volume: Qty::try_from(Decimal::from(10)).expect("valid qty"),
            trades: None,
        }
    }

    /// A flat series of `count` hourly bars at `price`.
    fn flat(count: usize, price: i64) -> Vec<Candle> {
        (0..count)
            .map(|index| bar(index, price, price, price, price))
            .collect()
    }

    /// A hold-everywhere script with the given overrides.
    fn script(len: usize, overrides: &[(usize, StrategySignal)]) -> Vec<StrategySignal> {
        let mut signals = vec![StrategySignal::Hold; len];
        for (index, signal) in overrides {
            signals[*index] = *signal;
        }
        signals
    }

    /// The frozen generation instant.
    fn generated_at() -> Timestamp {
        Timestamp::from_millisecond(BASE_MS).expect("valid instant")
    }

    /// Runs the margin session with a scripted signal source.
    fn run_script(
        request: &BacktestRequest,
        candles: &[Candle],
        script: &[StrategySignal],
        leverage: i64,
        maintenance_margin_ratio: &str,
        funding_rate_8h: &str,
    ) -> BacktestOutput {
        let terms = PerpTerms::validate(
            Decimal::from(leverage),
            dec(maintenance_margin_ratio),
            dec(funding_rate_8h),
        )
        .expect("valid terms");
        MarginSession::new(
            request,
            candles,
            terms,
            ProviderId::Hyperliquid,
            generated_at(),
            Some(script),
        )
        .run()
        .expect("margin run succeeds")
    }

    /// Compares an `f64` report value against an expectation.
    fn near(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    /// Replaces every bar from `from` onward with a flat bar at `price`.
    fn fill_from(candles: &mut [Candle], from: usize, price: i64) {
        for (index, candle) in candles.iter_mut().enumerate().skip(from) {
            *candle = bar(index, price, price, price, price);
        }
    }

    #[test]
    fn epoch_boundary_floors_on_the_8h_grid() {
        assert_eq!(epoch_boundary(0), 0);
        assert_eq!(epoch_boundary(FUNDING_INTERVAL_MS - 1), 0);
        assert_eq!(epoch_boundary(FUNDING_INTERVAL_MS), 1);
        assert_eq!(epoch_boundary(-1), -1);
        assert_eq!(epoch_boundary(-FUNDING_INTERVAL_MS), -1);
    }

    #[test]
    fn short_profit_is_realised_on_the_signed_quantity() {
        let request = request(0.1, 0.0);
        let mut candles = flat(41, 100);
        fill_from(&mut candles, 26, 90);
        let signals = script(41, &[(19, StrategySignal::Sell)]);
        let output = run_script(&request, &candles, &signals, 3, "0.05", "0");

        assert_eq!(output.result.trades.len(), 1);
        let trade = &output.result.trades[0];
        assert_eq!(trade.side, TradeSide::Short);
        assert_eq!(trade.exit_reason, ExitReason::EndOfData);
        near(trade.entry_price, 100.0);
        near(trade.exit_price, 90.0);
        near(trade.qty, 200.0);
        near(trade.gross_pnl, 2_000.0);
        near(output.result.final_equity, 102_000.0);
    }

    #[test]
    fn short_loss_is_realised_on_the_signed_quantity() {
        let request = request(0.1, 0.0);
        let mut candles = flat(41, 100);
        fill_from(&mut candles, 26, 110);
        let signals = script(41, &[(19, StrategySignal::Sell)]);
        let output = run_script(&request, &candles, &signals, 3, "0.05", "0");

        let trade = &output.result.trades[0];
        assert_eq!(trade.side, TradeSide::Short);
        near(trade.gross_pnl, -2_000.0);
        near(output.result.final_equity, 98_000.0);
    }

    #[test]
    fn entry_above_max_leverage_is_refused_not_resized() {
        let request = request(5.0, 0.0);
        let candles = flat(41, 100);
        let signals = script(41, &[(19, StrategySignal::Buy)]);
        let output = run_script(&request, &candles, &signals, 1, "0.05", "0");

        assert_eq!(output.rejected_entries.len(), 1);
        let rejection = &output.rejected_entries[0];
        assert_eq!(rejection.side, TradeSide::Long);
        assert_eq!(rejection.reason, EntryRejectionReason::LeverageExceeded);
        assert_eq!(rejection.requested_notional, dec("1000000"));
        assert_eq!(rejection.max_notional, dec("100000"));
        assert_eq!(rejection.time.as_millisecond(), BASE_MS + 20 * HOUR_MS);
        assert!(output.result.trades.is_empty());
        near(output.result.final_equity, 100_000.0);
    }

    #[test]
    fn funding_drags_a_long_over_five_boundaries() {
        let request = request(0.1, 0.0);
        let candles = flat(BARS, 100);
        let signals = script(BARS, &[(19, StrategySignal::Buy)]);
        let output = run_script(&request, &candles, &signals, 3, "0.05", "0.001");

        assert_eq!(output.funding_charges.len(), 5);
        for (offset, charge) in output.funding_charges.iter().enumerate() {
            let boundary_hour = 24 + 8 * i64::try_from(offset).expect("small offset");
            assert_eq!(
                charge.time.as_millisecond(),
                BASE_MS + boundary_hour * HOUR_MS
            );
            assert_eq!(charge.position_qty, dec("200"));
            assert_eq!(charge.settlement_price, dec("100"));
            assert_eq!(charge.amount, dec("20"));
        }
        near(output.result.final_equity, 99_900.0);
    }

    #[test]
    fn funding_pays_a_short_and_skips_the_boundary_it_opens_on() {
        let request = request(0.1, 0.0);
        let candles = flat(41, 100);
        // Bar 8 opens at 08:00, an exact boundary. The position is opened by a
        // signal on bar 7 and fills at bar 8's open, so the 08:00 settlement is
        // skipped and the first charge lands at 16:00 (bar 16).
        let signals = script(41, &[(7, StrategySignal::Sell)]);
        let output = run_script(&request, &candles, &signals, 3, "0.05", "0.001");

        assert_eq!(output.funding_charges.len(), 4);
        assert_eq!(
            output.funding_charges[0].time.as_millisecond(),
            BASE_MS + 16 * HOUR_MS
        );
        assert!(
            output
                .funding_charges
                .iter()
                .all(|charge| charge.amount.is_sign_negative())
        );
        assert!(output.result.final_equity > 100_000.0);
    }

    #[test]
    fn funding_settles_on_the_epoch_grid_not_on_bar_closes() {
        // The series starts at 03:00, so the first boundary after entry is
        // 08:00 and the second is 16:00, whatever the bar cadence.
        let start = BASE_MS + 3 * HOUR_MS;
        let candles: Vec<Candle> = (0..41)
            .map(|index| {
                let offset = i64::from(index) * HOUR_MS;
                bar_at(start + offset, 100, 100, 100, 100)
            })
            .collect();
        let request = request(0.1, 0.0);
        let signals = script(41, &[(0, StrategySignal::Sell)]);
        let output = run_script(&request, &candles, &signals, 3, "0.05", "0.0001");

        assert_eq!(output.funding_charges.len(), 5);
        for (offset, charge) in output.funding_charges.iter().enumerate() {
            let boundary_hour = 8 * (i64::try_from(offset).expect("small offset") + 1);
            assert_eq!(
                charge.time.as_millisecond(),
                BASE_MS + boundary_hour * HOUR_MS
            );
        }
    }

    #[test]
    fn maintenance_breach_at_a_close_liquidates_at_the_next_open() {
        let request = request(5.0, 0.0);
        let mut candles = flat(41, 100);
        candles[30] = bar(30, 100, 100, 94, 94);
        fill_from(&mut candles, 31, 93);
        let signals = script(41, &[(19, StrategySignal::Buy)]);
        let output = run_script(&request, &candles, &signals, 10, "0.05", "0");

        assert_eq!(output.liquidations.len(), 1);
        let event = &output.liquidations[0];
        assert_eq!(event.trigger, LiquidationTrigger::MaintenanceMargin);
        assert_eq!(event.trigger_time.as_millisecond(), BASE_MS + 30 * HOUR_MS);
        assert_eq!(event.executed_at.as_millisecond(), BASE_MS + 31 * HOUR_MS);
        assert_eq!(event.fill_price, dec("93"));
        assert_eq!(event.equity_at_trigger, dec("40000"));
        assert_eq!(event.maintenance_required, dec("47000"));
        assert_eq!(event.bankruptcy_price, dec("90"));
        assert_eq!(event.loss, dec("70000"));
        assert_eq!(event.shortfall, dec("0"));
        assert!(!event.bankrupt);

        assert_eq!(output.result.trades.len(), 1);
        assert_eq!(output.result.trades[0].exit_reason, ExitReason::Liquidation);
        near(output.result.final_equity, 30_000.0);
    }

    #[test]
    fn a_gap_past_bankruptcy_reports_the_shortfall_honestly() {
        let request = request(5.0, 0.0);
        let mut candles = flat(41, 100);
        candles[30] = bar(30, 100, 100, 94, 94);
        fill_from(&mut candles, 31, 60);
        let signals = script(41, &[(19, StrategySignal::Buy)]);
        let output = run_script(&request, &candles, &signals, 10, "0.05", "0");

        let event = &output.liquidations[0];
        assert_eq!(event.fill_price, dec("60"));
        assert!(event.bankrupt);
        assert_eq!(event.shortfall, dec("300000"));
        assert_eq!(event.loss, dec("100000"));
        assert_eq!(output.result.final_equity, 0.0);
        // The trade itself is not clamped: it shows the real fill and loss.
        near(output.result.trades[0].net_pnl, -400_000.0);
    }

    #[test]
    fn a_flip_closes_and_reopens_as_two_charged_legs() {
        let request = request(0.1, 10.0);
        let mut candles = flat(41, 100);
        candles[31] = bar(31, 100, 100, 90, 90);
        fill_from(&mut candles, 32, 90);
        let signals = script(41, &[(19, StrategySignal::Buy), (30, StrategySignal::Sell)]);
        let output = run_script(&request, &candles, &signals, 3, "0.05", "0");

        assert_eq!(output.result.trades.len(), 2);
        let long = &output.result.trades[0];
        let short = &output.result.trades[1];
        assert_eq!(long.side, TradeSide::Long);
        assert_eq!(long.exit_reason, ExitReason::Signal);
        assert_eq!(long.exit_time, short.entry_time);
        assert_eq!(short.side, TradeSide::Short);
        assert_eq!(short.exit_reason, ExitReason::EndOfData);
        near(long.entry_price, 100.0);
        near(long.exit_price, 100.0);
        near(short.entry_price, 100.0);
        near(long.fees, 40.0);
        near(short.fees, 37.9848);
        near(output.result.final_equity, 101_921.215_2);
    }

    #[test]
    fn spot_mode_delegates_to_the_unchanged_simulator() {
        let request = request(1.0, 4.0);
        let candles = flat(41, 100);
        let direct =
            run_historical_backtest(&request, &candles, ProviderId::Hyperliquid, generated_at())
                .expect("spot run succeeds");
        let output = run_backtest_with_mode(
            &request,
            &candles,
            AccountMode::Spot,
            ProviderId::Hyperliquid,
            generated_at(),
        )
        .expect("spot dispatch succeeds");

        assert_eq!(output.result, direct);
        assert!(output.mode.is_spot());
        assert!(output.funding_charges.is_empty());
        assert!(output.liquidations.is_empty());
        assert!(output.rejected_entries.is_empty());
    }

    #[test]
    fn invalid_margin_parameters_are_rejected() {
        let request = request(1.0, 0.0);
        let candles = flat(41, 100);
        let negative_leverage = AccountMode::MarginPerp {
            max_leverage: Decimal::ZERO,
            maintenance_margin_ratio: dec("0.05"),
            funding_rate_8h: Decimal::ZERO,
        };
        let error = run_backtest_with_mode(
            &request,
            &candles,
            negative_leverage,
            ProviderId::Hyperliquid,
            generated_at(),
        )
        .expect_err("zero leverage is invalid");
        assert!(matches!(error, BacktestError::InvalidAccountMode { .. }));

        let full_maintenance = AccountMode::MarginPerp {
            max_leverage: Decimal::from(3),
            maintenance_margin_ratio: Decimal::ONE,
            funding_rate_8h: Decimal::ZERO,
        };
        let error = run_backtest_with_mode(
            &request,
            &candles,
            full_maintenance,
            ProviderId::Hyperliquid,
            generated_at(),
        )
        .expect_err("a full-maintenance account is invalid");
        assert!(matches!(error, BacktestError::InvalidAccountMode { .. }));
    }
}
