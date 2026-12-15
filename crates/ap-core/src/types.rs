//! Domain structs ported from the TypeScript reference.
//!
//! These are the shared value types for instruments, market data, risk, orders,
//! fills, positions, the paper portfolio, bots, alerts, and the economic
//! calendar. Field names and optionality match `lib/types.ts`; serde maps the
//! Rust `snake_case` names back to the reference's `camelCase` JSON.
//!
//! # Numeric conventions
//!
//! - Instrument prices and quantities use [`Price`] and [`Qty`], so a value that
//!   is out of scale is rejected on deserialization.
//! - USD-denominated amounts whose reference JSON is a plain number use
//!   [`Decimal`]. This keeps accounting exact while still accepting the golden
//!   fixtures, which encode those amounts as JSON numbers.
//! - Percentages, ratios, and quality scores use `f64`. They are signals, not
//!   ledger values, and never flow into cash balances unchecked.
//! - Instants use [`Timestamp`] internally and Unix milliseconds on the wire, the
//!   format the reference and frozen datasets use.
//!
//! Identifiers are the ULID newtypes from [`crate::ids`]; none of these types
//! accept a free-form string id.

use std::fmt;

use jiff::Timestamp;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::enums::{
    AlertConditionType, AlertSeverity, AssetClass, BotLifecycleStatus, BotLogLevel,
    EconomicCountry, EventImpact, FeedStatus, InstrumentType, IntentStatus, MarketSessionState,
    OperationalMode, OrderSide, OrderStatus, OrderType, ProviderId, TimeInForce, Timeframe,
    TradeSignal,
};
use crate::error::CoreError;
use crate::ids::{AlertRuleId, BotId, FillId, IntentId, OrderId};
use crate::ledger::KillSwitchLevel;
use crate::money::{Price, Qty};

/// Static metadata for a tradable instrument.
///
/// Mirrors the `Instrument` interface in the reference. The registry is data,
/// loaded from `instruments.toml` in Phase 1; live state belongs in
/// [`MarketQuote`], not here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instrument {
    /// Canonical symbol used throughout Algo Pal, for example `BTC/USD`.
    pub symbol: String,
    /// Human-readable instrument name.
    pub name: String,
    /// Data provider that serves this instrument.
    pub provider: ProviderId,
    /// Symbol exactly as the provider spells it.
    pub provider_symbol: String,
    /// Contract type, such as perpetual or spot.
    pub instrument_type: InstrumentType,
    /// Venue or exchange name.
    pub exchange: String,
    /// Asset class the instrument belongs to.
    pub asset_class: AssetClass,
    /// Base asset or currency code.
    pub base_currency: String,
    /// Quote currency code.
    pub quote_currency: String,
    /// Minimum price increment.
    pub tick_size: Price,
    /// Minimum quantity increment.
    pub lot_size: Qty,
    /// Contract multiplier; `1` for spot and perpetuals.
    pub contract_multiplier: f64,
    /// Human-readable trading hours, for example `24/7 UTC`.
    pub trading_hours: String,
    /// Identifier of the venue session calendar used by the scheduler.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_calendar: Option<String>,
    /// Maximum leverage the paper engine may model.
    pub max_leverage: f64,
    /// Decimal places used when displaying prices.
    pub price_precision: u8,
    /// Decimal places used when displaying quantities.
    pub qty_precision: u8,
    /// Currency in which the instrument settles, for example `USDC`.
    pub settlement_currency: String,
    /// Whether paper trading is allowed for this instrument.
    pub tradable_in_paper: bool,
    /// Optional note explaining a paper-trading restriction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tradable_note: Option<String>,
    /// Whether the venue publishes an order book.
    pub has_order_book: bool,
}

impl Instrument {
    /// Whether `qty` is a whole number of lots.
    #[must_use]
    pub fn is_whole_lots(&self, qty: Qty) -> bool {
        is_multiple(qty.amount(), self.lot_size.amount())
    }

    /// Whether `price` sits on a tick.
    #[must_use]
    pub fn is_on_tick(&self, price: Price) -> bool {
        is_multiple(price.amount(), self.tick_size.amount())
    }

    /// The nearest tick to `price` that is no worse for the order's owner:
    /// down for a buy, up for a sell.
    ///
    /// `None` when the tick size is not positive, when the result leaves the
    /// exact range, or when rounding down reaches zero, which is not a price.
    #[must_use]
    pub fn passive_tick(&self, side: OrderSide, price: Price) -> Option<Price> {
        let tick = self.tick_size.amount();
        if tick <= Decimal::ZERO {
            return None;
        }
        let excess = price.amount().checked_rem(tick)?;
        let below = price.amount().checked_sub(excess)?;
        let rounded = if excess.is_zero() || side == OrderSide::Buy {
            below
        } else {
            below.checked_add(tick)?
        };
        Price::new(rounded).ok().filter(Price::is_positive)
    }
}

/// Whether `value` is an exact multiple of a positive `step`.
fn is_multiple(value: Decimal, step: Decimal) -> bool {
    step > Decimal::ZERO
        && value
            .checked_rem(step)
            .is_some_and(|excess| excess.is_zero())
}

/// Normalized top-of-book snapshot for one instrument.
///
/// Mirrors `MarketQuote` in the reference. Provider fields that the venue does
/// not publish are `None`; a missing price is never coerced to zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketQuote {
    /// Canonical symbol.
    pub symbol: String,
    /// Human-readable instrument name.
    pub name: String,
    /// Asset class of the instrument.
    pub asset_class: AssetClass,
    /// Contract type of the instrument.
    pub instrument_type: InstrumentType,
    /// Venue or exchange name.
    pub exchange: String,
    /// Provider that produced the quote.
    pub provider: ProviderId,
    /// Last traded price, or `None` when no print is available.
    pub price: Option<Price>,
    /// Best bid, or `None` when the venue has no book.
    pub bid: Option<Price>,
    /// Best ask, or `None` when the venue has no book.
    pub ask: Option<Price>,
    /// Previous session close.
    pub prev_close: Option<Price>,
    /// Absolute change over 24 hours.
    pub change_24h: Option<Price>,
    /// Percentage change over 24 hours.
    pub change_pct_24h: Option<f64>,
    /// High over 24 hours.
    pub high_24h: Option<Price>,
    /// Low over 24 hours.
    pub low_24h: Option<Price>,
    /// Traded volume over 24 hours.
    pub volume_24h: Option<Qty>,
    /// Open interest in contracts or base units, when published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_interest: Option<Qty>,
    /// Current funding rate, when published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funding_rate: Option<f64>,
    /// Feed health.
    pub status: FeedStatus,
    /// Current venue session.
    pub session_state: MarketSessionState,
    /// Time the provider stamped the data, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub timestamp: Timestamp,
    /// Time Algo Pal received the data, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub received_at: Timestamp,
    /// End-to-end latency in milliseconds.
    pub latency_ms: u32,
    /// Data-quality score, `0..=100`.
    pub data_quality_score: f64,
    /// Whether paper trading is allowed for this instrument.
    pub tradable_in_paper: bool,
    /// Optional note explaining a paper-trading restriction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tradable_note: Option<String>,
    /// Provider error that produced a stale or unavailable quote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One OHLCV bar.
///
/// `time` is the bar's open time in Unix milliseconds, the format used by the
/// reference and the frozen datasets. Indicators see closed bars only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candle {
    /// Bar open time in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub time: Timestamp,
    /// Opening price.
    pub open: Price,
    /// Highest price in the bar.
    pub high: Price,
    /// Lowest price in the bar.
    pub low: Price,
    /// Closing price.
    pub close: Price,
    /// Traded volume.
    pub volume: Qty,
    /// Number of trades in the bar, when the provider reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trades: Option<u32>,
}

/// Pre-trade risk limits for the paper account.
///
/// Mirrors `RiskPolicy` in the reference. [`RiskPolicy::default`] reproduces
/// `DEFAULT_RISK_POLICY` from `lib/engine/risk.ts`, including
/// `live_trading_locked: true`.
///
/// The five independent booleans are deliberate: each one is a separate safety
/// switch that an operator may flip without touching the others, so grouping
/// them into an enum would make partial states harder to express safely.
///
/// # Compat versus corrected mode
///
/// The reference policy had no short flag, no leverage caps, no trading-day
/// zone and no kill-switch level. The five fields below are Phase 5
/// additions, all with serde defaults so every 2026 fixture and config still
/// loads:
///
/// - [`Self::allow_shorting`], [`Self::max_gross_leverage`] and
///   [`Self::max_net_leverage`] are read only by `ap_risk::evaluate_corrected`;
/// - [`Self::trading_day_time_zone`] is read only by `ap_risk::day_roll`;
/// - [`Self::kill_switch_level`] is read by `ap_risk::evaluate_corrected`,
///   where `Some(level)` is authoritative and `None` falls back to
///   [`Self::kill_switch_active`];
/// - `ap_risk::evaluate_pre_trade` (compat) ignores all five and keeps using
///   [`Self::max_leverage`] as the reference's short toggle and
///   [`Self::kill_switch_active`] as its only kill switch (D-033, D-035).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct RiskPolicy {
    /// Maximum absolute notional of a single order, in USD.
    pub max_order_notional_usd: Decimal,
    /// Maximum share of equity one position may represent, in percent.
    pub max_position_concentration_pct: f64,
    /// Maximum loss in one trading day, in percent of day-start equity.
    pub max_daily_loss_pct: f64,
    /// Maximum peak-to-trough account drawdown, in percent.
    pub max_account_drawdown_pct: f64,
    /// Maximum gross leverage.
    pub max_leverage: f64,
    /// Maximum quoted spread allowed at order time, in basis points.
    pub max_spread_bps: f64,
    /// Maximum age of the quote used for an order, in seconds.
    pub max_data_age_seconds: u32,
    /// Maximum number of simultaneously open positions.
    pub max_open_positions: u32,
    /// When `true`, every order is blocked.
    pub kill_switch_active: bool,
    /// When `true`, risk-increasing orders are blocked; reducing orders pass.
    pub freeze_new_positions: bool,
    /// When `true`, only orders that reduce existing exposure pass.
    pub reduce_only_mode: bool,
    /// Hard lock on real-money execution; must stay `true`.
    pub live_trading_locked: bool,
    /// Whether the economic-calendar blackout window is enforced.
    pub blackout_window_enabled: bool,
    /// Minutes before and after a high-impact event in which new risk is blocked.
    pub blackout_minutes_before_after: u32,
    /// Whether a sell may leave the account short (Phase 5, audit M6/M7).
    ///
    /// `false` blocks any order whose resulting quantity is negative, whatever
    /// [`Self::max_leverage`] says. Read only by `evaluate_corrected`; compat
    /// mode keeps the reference's `max_leverage > 1` toggle.
    #[serde(default)]
    pub allow_shorting: bool,
    /// Largest allowed gross exposure, as a multiple of equity (Phase 5).
    ///
    /// Gross is the sum of the absolute notional of every open position, with
    /// the order's own instrument replaced by its resulting quantity valued at
    /// the quote's price (B-34). Read only by `evaluate_corrected`; compat mode
    /// ignores it.
    #[serde(default = "default_leverage_cap")]
    pub max_gross_leverage: f64,
    /// Largest allowed net exposure, as a multiple of equity (Phase 5).
    ///
    /// Net is the absolute signed exposure of the post-trade book: every other
    /// position at its mark, plus the order's instrument at its resulting
    /// quantity valued at the quote's price (B-56, the same valuation as the
    /// gross cap). Read only by `evaluate_corrected`; compat mode ignores it.
    #[serde(default = "default_leverage_cap")]
    pub max_net_leverage: f64,
    /// IANA time zone that defines this account's trading-day boundary.
    ///
    /// An empty string means UTC, which is also the default. An unknown name is
    /// an error in `ap_risk::day_roll`, never a silent fallback. Read only by
    /// `day_roll`; compat mode ignores it.
    #[serde(default = "default_trading_day_time_zone")]
    pub trading_day_time_zone: String,
    /// Kill-switch level enforced by corrected mode (Phase 5, D-035).
    ///
    /// `None` means "fall back to the compat boolean"
    /// [`Self::kill_switch_active`]. `Some(level)` is the authoritative level
    /// in corrected mode: [`KillSwitchLevel::HaltNew`] blocks risk-increasing
    /// orders, [`KillSwitchLevel::Flatten`] also asks the engine to close every
    /// position at market, and [`KillSwitchLevel::Disconnect`] blocks every
    /// order including a close and stops the venue sessions.
    ///
    /// Compat mode never reads this field: it keeps using
    /// [`Self::kill_switch_active`], so all 200 golden cases stay byte-for-byte
    /// identical. Omitting the field from an older policy JSON loads as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_switch_level: Option<KillSwitchLevel>,
}

impl Default for RiskPolicy {
    /// The conservative reference policy plus the Phase 5 risk fields.
    fn default() -> Self {
        Self {
            max_order_notional_usd: Decimal::from(25_000_u32),
            max_position_concentration_pct: 35.0,
            max_daily_loss_pct: 5.0,
            max_account_drawdown_pct: 12.0,
            max_leverage: 1.0,
            max_spread_bps: 120.0,
            max_data_age_seconds: 180,
            max_open_positions: 6,
            kill_switch_active: false,
            freeze_new_positions: false,
            reduce_only_mode: false,
            live_trading_locked: true,
            blackout_window_enabled: false,
            blackout_minutes_before_after: 30,
            allow_shorting: false,
            max_gross_leverage: default_leverage_cap(),
            max_net_leverage: default_leverage_cap(),
            trading_day_time_zone: default_trading_day_time_zone(),
            kill_switch_level: None,
        }
    }
}

/// A [`RiskPolicy`] limit that cannot be enforced as written (B-27).
///
/// Each error names the Rust field and the rule it breaks, so a rejected policy
/// never reaches the evaluator with a limit that would fail open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("risk policy `{field}` {reason}")]
pub struct RiskPolicyError {
    field: &'static str,
    reason: &'static str,
}

impl RiskPolicyError {
    /// The Rust name of the offending [`RiskPolicy`] field.
    #[must_use]
    pub const fn field(&self) -> &'static str {
        self.field
    }

    /// What is wrong with the value, in words that never echo the value.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        self.reason
    }
}

impl RiskPolicy {
    /// Checks every numeric limit, failing closed on NaN, infinity and values
    /// the evaluator cannot use as a limit (B-27).
    ///
    /// Loss and drawdown percentages must be finite and within `0..=100`. The
    /// concentration limit must be finite and not negative, because margined
    /// exposure can exceed equity. The gross and net
    /// leverage caps must be finite and positive, because corrected mode blocks
    /// any other cap. `max_leverage` and `max_spread_bps` must be finite and not
    /// negative. The order notional must not be negative. The live lock must
    /// stay on.
    ///
    /// # Errors
    ///
    /// The first field that breaks its rule, as a [`RiskPolicyError`].
    pub fn validate(&self) -> Result<(), RiskPolicyError> {
        // Concentration is exposure over equity, which margined positions can take
        // past 100%, so it is bounded only below and must be finite.
        check_finite(
            "max_position_concentration_pct",
            self.max_position_concentration_pct,
            0.0,
        )?;
        check_bounded("max_daily_loss_pct", self.max_daily_loss_pct)?;
        check_bounded("max_account_drawdown_pct", self.max_account_drawdown_pct)?;
        check_finite("max_leverage", self.max_leverage, 0.0)?;
        check_finite("max_spread_bps", self.max_spread_bps, 0.0)?;
        check_finite(
            "max_gross_leverage",
            self.max_gross_leverage,
            f64::MIN_POSITIVE,
        )?;
        check_finite("max_net_leverage", self.max_net_leverage, f64::MIN_POSITIVE)?;
        if self.max_order_notional_usd.is_sign_negative() {
            return Err(RiskPolicyError {
                field: "max_order_notional_usd",
                reason: "must not be negative",
            });
        }
        if !self.live_trading_locked {
            return Err(RiskPolicyError {
                field: "live_trading_locked",
                reason: "must stay true: the live lock is not configurable",
            });
        }
        Ok(())
    }
}

/// A percentage limit must be finite and within `0..=100`.
fn check_bounded(field: &'static str, value: f64) -> Result<(), RiskPolicyError> {
    if value.is_finite() && (0.0..=100.0).contains(&value) {
        return Ok(());
    }
    Err(RiskPolicyError {
        field,
        reason: "must be a finite percentage between 0 and 100",
    })
}

/// A numeric limit must be finite and at least `minimum`. `f64::MIN_POSITIVE`
/// as the minimum makes the check "finite and positive".
fn check_finite(field: &'static str, value: f64, minimum: f64) -> Result<(), RiskPolicyError> {
    if value.is_finite() && value >= minimum {
        return Ok(());
    }
    let reason = if minimum > 0.0 {
        "must be a finite number greater than zero"
    } else {
        "must be a finite number that is not negative"
    };
    Err(RiskPolicyError { field, reason })
}

/// Serde default of [`RiskPolicy::max_gross_leverage`] and
/// [`RiskPolicy::max_net_leverage`]: no leverage.
fn default_leverage_cap() -> f64 {
    1.0
}

/// Serde default of [`RiskPolicy::trading_day_time_zone`]: UTC.
fn default_trading_day_time_zone() -> String {
    "UTC".to_owned()
}

/// Result of one risk rule.
///
/// The reference has no warn tier: a check either passes or blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskCheckItem {
    /// Stable rule name, for example `MAX_ORDER_NOTIONAL`.
    pub rule: String,
    /// Whether the rule passed.
    pub passed: bool,
    /// Human-readable explanation shown in the audit trail.
    pub detail: String,
}

/// Outcome of the pre-trade risk evaluation.
///
/// Mirrors `RiskEvaluation` in the reference. `approved` is `true` only when
/// every check passed; each failed check also appears in `blocked_reasons`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskEvaluation {
    /// Whether the order may proceed to confirmation.
    pub approved: bool,
    /// One entry per failed check, in evaluation order.
    pub blocked_reasons: Vec<String>,
    /// Every rule that ran, passing or failing.
    pub checks: Vec<RiskCheckItem>,
    /// Absolute order notional in USD.
    pub estimated_notional_usd: Decimal,
    /// Estimated taker fee in USD.
    pub estimated_fee_usd: Decimal,
    /// Estimated slippage cost in USD.
    pub estimated_slippage_usd: Decimal,
    /// Time the evaluation ran, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub evaluated_at: Timestamp,
}

/// A risk-evaluated request to trade, not yet an order.
///
/// Mirrors `OrderIntent` in the reference. Confirmation is the only door to the
/// OMS, and the risk evaluation is re-run with fresh data before submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderIntent {
    /// Intent identifier.
    pub id: IntentId,
    /// Client-supplied idempotency key.
    pub client_order_id: String,
    /// Instrument symbol.
    pub symbol: String,
    /// Direction of the request.
    pub side: OrderSide,
    /// Execution instruction.
    pub order_type: OrderType,
    /// Time in force, when the order type uses one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_in_force: Option<TimeInForce>,
    /// Requested quantity; always positive for an intent.
    pub qty: Qty,
    /// Limit price for limit and stop-limit orders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_price: Option<Price>,
    /// Stop trigger price for stop, stop-limit, and bracket orders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_price: Option<Price>,
    /// Take-profit leg price, when attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_profit_price: Option<Price>,
    /// Stop-loss leg price, when attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_loss_price: Option<Price>,
    /// Number of slices for a TWAP order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub twap_slices: Option<u32>,
    /// Trailing distance of a trailing stop, in basis points of the extreme
    /// print. Kept in the log so a restarted service can still confirm it (B-51).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailing_distance_bps: Option<u32>,
    /// Price the risk evaluation used, in quote currency.
    pub reference_price: Price,
    /// Provider that supplied the reference price.
    pub provider: ProviderId,
    /// Time the reference price was stamped, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub price_timestamp: Timestamp,
    /// Whether the order may only reduce existing exposure.
    pub reduce_only: bool,
    /// Execution mode. Phase 1 only ever produces [`OperationalMode::Paper`].
    pub mode: OperationalMode,
    /// Bot that requested the intent, when it was not the operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<BotId>,
    /// Confirmation state.
    pub status: IntentStatus,
    /// Risk evaluation captured when the intent was created.
    pub risk_evaluation: RiskEvaluation,
    /// Creation time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub created_at: Timestamp,
    /// Confirmation TTL expiry, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub expires_at: Timestamp,
    /// Good-till-date expiry of a `GTD` order, in Unix milliseconds. Distinct
    /// from `expires_at`, which bounds the confirmation window (B-51).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "jiff::fmt::serde::timestamp::millisecond::optional"
    )]
    pub gtd_expires_at: Option<Timestamp>,
}

/// A paper order.
///
/// The reference calls this `PaperOrder`; it is named `Order` here because the
/// OMS records paper and testnet orders with one shape. The wire fields are
/// unchanged. Fill quantities and prices are exact; fees and slippage are USD
/// amounts that never leave the decimal domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    /// Order identifier.
    pub id: OrderId,
    /// Intent that produced this order.
    pub intent_id: IntentId,
    /// Client-supplied idempotency key, copied from the intent.
    pub client_order_id: String,
    /// Instrument symbol.
    pub symbol: String,
    /// Direction of the order.
    pub side: OrderSide,
    /// Execution instruction.
    pub order_type: OrderType,
    /// Time in force, when the order type uses one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_in_force: Option<TimeInForce>,
    /// Requested quantity.
    pub qty: Qty,
    /// Quantity filled so far.
    pub filled_qty: Qty,
    /// Price requested by the intent.
    pub requested_price: Price,
    /// Stop trigger price, when attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_price: Option<Price>,
    /// Take-profit leg price, when attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_profit_price: Option<Price>,
    /// Stop-loss leg price, when attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_loss_price: Option<Price>,
    /// Number of TWAP slices, when this is a TWAP order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub twap_slices: Option<u32>,
    /// TWAP slices executed so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub twap_slices_done: Option<u32>,
    /// Trailing distance of a trailing stop, in basis points of the extreme
    /// print. Persisted on `ORDER_SUBMITTED` so a restarted service can resume
    /// trailing instead of skipping the order (T-03).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailing_distance_bps: Option<u32>,
    /// Good-till-date expiry of a `GTD` order, in Unix milliseconds. Persisted
    /// so a restarted service restores the order with its real expiry rather
    /// than guessing or skipping it (T-03).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "jiff::fmt::serde::timestamp::millisecond::optional"
    )]
    pub gtd_expires_at: Option<Timestamp>,
    /// Average fill price, or `None` before the first fill.
    pub fill_price: Option<Price>,
    /// Fees paid in USD.
    pub fee_usd: Decimal,
    /// Slippage cost in USD.
    pub slippage_usd: Decimal,
    /// Lifecycle state.
    pub status: OrderStatus,
    /// Execution mode. Phase 1 only ever produces [`OperationalMode::Paper`].
    pub mode: OperationalMode,
    /// Provider used for the reference price and execution.
    pub provider: ProviderId,
    /// Bot that owns the order, when it was not the operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<BotId>,
    /// Whether the order may only reduce existing exposure.
    pub reduce_only: bool,
    /// Realized `PnL` booked by this order, when it closed exposure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realized_pnl_usd: Option<Decimal>,
    /// Why the position was closed, for example `STOP_LOSS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_reason: Option<String>,
    /// Why the order was rejected, when it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    /// Creation time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub created_at: Timestamp,
    /// Last update time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub updated_at: Timestamp,
}

impl Order {
    /// Quantity still open on the order (`qty - filledQty`).
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::QtyOverflow`] if the subtraction leaves the decimal
    /// range.
    pub fn remaining_qty(&self) -> Result<Qty, CoreError> {
        self.qty.checked_sub(self.filled_qty)
    }

    /// Returns `true` while the order can still receive fills.
    ///
    /// Matches the reference's definition of an open order: submitted,
    /// acknowledged, or partially filled.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(
            self.status,
            OrderStatus::Submitted | OrderStatus::Acknowledged | OrderStatus::PartiallyFilled
        )
    }
}

/// One execution against an order.
///
/// The reference has no standalone fill interface; the paper engine applies
/// fills inline. This record is the canonical fill payload for `ap-store` and
/// `ap-oms`, using the same field names the reference's order and ledger use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fill {
    /// Fill identifier.
    pub id: FillId,
    /// Order this fill belongs to.
    pub order_id: OrderId,
    /// Intent that produced the order, when it came from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_id: Option<IntentId>,
    /// Client-supplied idempotency key, copied from the order.
    pub client_order_id: String,
    /// Instrument symbol.
    pub symbol: String,
    /// Direction of the fill.
    pub side: OrderSide,
    /// Quantity executed.
    pub qty: Qty,
    /// Average execution price.
    pub fill_price: Price,
    /// Fees paid in USD.
    pub fee_usd: Decimal,
    /// Slippage cost in USD.
    pub slippage_usd: Decimal,
    /// Realized `PnL` booked by this fill, when it closed exposure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realized_pnl_usd: Option<Decimal>,
    /// Provider that executed the fill.
    pub provider: ProviderId,
    /// Bot that owns the position, when it was not the operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<BotId>,
    /// Execution time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub filled_at: Timestamp,
}

/// A signed position in one instrument.
///
/// Mirrors `PaperPosition` in the reference. `qty` is positive for a long and
/// negative for a short; the reference only opened longs, so the signed form is a
/// deliberate extension required by the perp design. The reference keys positions
/// by symbol; a `PositionId` is assigned when positions are persisted in
/// `ap-store`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    /// Instrument symbol.
    pub symbol: String,
    /// Signed quantity: positive long, negative short, zero flat.
    pub qty: Qty,
    /// Average entry price.
    pub avg_entry_price: Price,
    /// Latest mark price.
    pub mark_price: Price,
    /// Current market value in USD.
    pub market_value_usd: Decimal,
    /// Unrealized `PnL` in USD.
    pub unrealized_pnl_usd: Decimal,
    /// Unrealized `PnL` as a percentage of entry notional.
    pub unrealized_pnl_pct: f64,
    /// Realized `PnL` booked on this position in USD.
    pub realized_pnl_usd: Decimal,
    /// Fees paid on this position in USD.
    pub fees_paid_usd: Decimal,
    /// Attached stop-loss price, when one is working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_loss_price: Option<Price>,
    /// Attached take-profit price, when one is working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_profit_price: Option<Price>,
    /// Bot that owns the position, when it was not the operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<BotId>,
    /// Time the position was opened, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub opened_at: Timestamp,
    /// Last update time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub updated_at: Timestamp,
}

/// One point on the equity curve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioSnapshotPoint {
    /// Sample time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub time: Timestamp,
    /// Account equity in USD.
    pub equity: Decimal,
    /// Cash balance in USD.
    pub cash_usd: Decimal,
    /// Drawdown from peak equity, in percent.
    pub drawdown_pct: f64,
}

/// One row of portfolio attribution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioAttributionRow {
    /// Instrument symbol.
    pub symbol: String,
    /// Asset class of the instrument.
    pub asset_class: AssetClass,
    /// Provider that prices the instrument.
    pub provider: ProviderId,
    /// Current market value in USD.
    pub market_value_usd: Decimal,
    /// Share of equity, in percent.
    pub weight_pct: f64,
    /// Realized `PnL` in USD.
    pub realized_pnl_usd: Decimal,
    /// Unrealized `PnL` in USD.
    pub unrealized_pnl_usd: Decimal,
    /// Fees paid in USD.
    pub fees_usd: Decimal,
    /// Net contribution to equity in USD.
    pub net_contribution_usd: Decimal,
}

/// Snapshot of the paper account.
///
/// Mirrors `PortfolioState` in the reference. Every monetary field is an exact
/// [`Decimal`]; percentages and leverage stay `f64`.
///
/// For cash-settled positions the identity `cash_balance_usd + Σ market_value_usd
/// = equity_usd` holds, and the ledger in `ap-store` enforces it. A margined
/// position (perpetual or future) is different: its `market_value_usd` is
/// exposure (`qty × mark × multiplier`), not equity. Only its unrealized `PnL`
/// counts towards `equity_usd`, and `locked_margin_usd` is the margin the open
/// positions lock (B-24, B-30).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioState {
    /// Execution mode; Phase 1 only ever produces [`OperationalMode::Paper`].
    pub mode: OperationalMode,
    /// Capital allocated when the account was created, in USD.
    pub starting_capital_usd: Decimal,
    /// Net deposits and withdrawals, in USD.
    pub net_deposits_usd: Decimal,
    /// Available cash, in USD.
    pub cash_balance_usd: Decimal,
    /// Margin locked by open positions, in USD.
    pub locked_margin_usd: Decimal,
    /// Cash plus position value, in USD.
    pub equity_usd: Decimal,
    /// Realized `PnL` since inception, in USD.
    pub realized_pnl_usd: Decimal,
    /// Unrealized `PnL` at the current mark, in USD.
    pub unrealized_pnl_usd: Decimal,
    /// Total fees paid since inception, in USD.
    pub total_fees_usd: Decimal,
    /// Highest equity ever observed, in USD.
    pub peak_equity_usd: Decimal,
    /// Drawdown from peak equity, in percent.
    pub drawdown_pct: f64,
    /// Equity at the start of the current trading day, in USD.
    pub daily_start_equity_usd: Decimal,
    /// `PnL` since the day-start baseline, in percent.
    pub daily_pnl_pct: f64,
    /// Gross exposure divided by equity.
    pub leverage: f64,
    /// Open positions.
    pub positions: Vec<Position>,
    /// Sampled equity history.
    pub equity_history: Vec<PortfolioSnapshotPoint>,
    /// Per-instrument attribution rows.
    pub attribution: Vec<PortfolioAttributionRow>,
    /// Number of orders still open.
    pub open_orders_count: u32,
    /// Number of orders that have filled.
    pub filled_orders_count: u32,
    /// Last update time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub updated_at: Timestamp,
}

/// One line in a bot's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotLogEntry {
    /// Log time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub time: Timestamp,
    /// Log severity.
    pub level: BotLogLevel,
    /// Message text.
    pub message: String,
}

/// A configured trading bot.
///
/// Mirrors `TradingBot` in the reference. The bot record is state, not
/// configuration; the strategy definition lives in `ap-strategy`. `strategy_id`
/// stays a string because custom YAML strategies use their own ids as well as the
/// built-in ids from the reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradingBot {
    /// Bot identifier.
    pub id: BotId,
    /// Display name.
    pub name: String,
    /// Built-in strategy id, or the id of a validated custom YAML strategy.
    pub strategy_id: String,
    /// Custom YAML source, when the strategy is not built in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_yaml: Option<String>,
    /// Display name of the custom strategy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_strategy_name: Option<String>,
    /// Instrument symbol the bot trades.
    pub symbol: String,
    /// Bar interval the bot evaluates.
    pub timeframe: Timeframe,
    /// Execution mode. Phase 1 only ever produces [`OperationalMode::Paper`].
    pub mode: OperationalMode,
    /// Capital allocated to the bot, in USD.
    pub allocated_capital_usd: Decimal,
    /// Risk per trade, in percent of allocated capital.
    pub risk_per_trade_pct: f64,
    /// Stop-loss distance in ATR multiples.
    pub stop_loss_atr_mult: f64,
    /// Lifecycle state.
    pub status: BotLifecycleStatus,
    /// Last signal produced.
    pub last_signal: TradeSignal,
    /// Confidence of the last signal, `0..=100`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confidence: Option<f64>,
    /// Human-readable prediction from the last evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prediction: Option<String>,
    /// Time of the last evaluation, or `None` before the first run.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::optional")]
    pub last_evaluated_at: Option<Timestamp>,
    /// Open time of the last closed bar this bot evaluated, in Unix milliseconds.
    #[serde(
        default,
        with = "jiff::fmt::serde::timestamp::millisecond::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_evaluated_bar_time: Option<Timestamp>,
    /// Last price seen, or `None` before the first run.
    pub last_price: Option<Price>,
    /// Number of trades executed.
    pub trades_executed: u32,
    /// Number of winning trades, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub win_count: Option<u32>,
    /// Number of losing trades, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loss_count: Option<u32>,
    /// Realized `PnL` in USD.
    pub realized_pnl_usd: Decimal,
    /// Last heartbeat time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub heartbeat_at: Timestamp,
    /// Recent log lines, newest first.
    pub logs: Vec<BotLogEntry>,
    /// Creation time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub created_at: Timestamp,
}

/// A price or indicator alert.
///
/// Mirrors `AlertRule` in the reference. `webhook_url` must never appear in logs,
/// reports, or `--json` output; [`AlertRule`]'s `Debug` implementation prints a
/// placeholder instead of the URL.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertRule {
    /// Alert rule identifier.
    pub id: AlertRuleId,
    /// Instrument symbol the rule watches.
    pub symbol: String,
    /// Condition that fires the alert.
    pub condition: AlertConditionType,
    /// Threshold compared against the observed value.
    pub threshold: Decimal,
    /// Severity assigned to a trigger.
    pub severity: AlertSeverity,
    /// Minimum time between triggers, in seconds.
    pub cooldown_sec: u32,
    /// Webhook destination; never log or export it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_url: Option<String>,
    /// Whether the rule is active.
    pub enabled: bool,
    /// Time of the last trigger, or `None` if never triggered.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::optional")]
    pub last_triggered_at: Option<Timestamp>,
    /// Total number of triggers.
    pub trigger_count: u32,
    /// Creation time, in Unix milliseconds.
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub created_at: Timestamp,
}

impl fmt::Debug for AlertRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AlertRule")
            .field("id", &self.id)
            .field("symbol", &self.symbol)
            .field("condition", &self.condition)
            .field("threshold", &self.threshold)
            .field("severity", &self.severity)
            .field("cooldown_sec", &self.cooldown_sec)
            .field(
                "webhook_url",
                &self.webhook_url.as_ref().map(|_| "[REDACTED]"),
            )
            .field("enabled", &self.enabled)
            .field("last_triggered_at", &self.last_triggered_at)
            .field("trigger_count", &self.trigger_count)
            .field("created_at", &self.created_at)
            .finish()
    }
}

/// A scheduled economic event that can trigger a risk blackout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EconomicEvent {
    /// Event identifier from the calendar source.
    pub id: String,
    /// Event title, for example `Nonfarm Payrolls`.
    pub title: String,
    /// Country or region the event belongs to.
    pub country: EconomicCountry,
    /// Institution publishing the event.
    pub institution: String,
    /// Expected market impact.
    pub impact: EventImpact,
    /// Scheduled time, in Unix milliseconds (UTC).
    #[serde(with = "jiff::fmt::serde::timestamp::millisecond::required")]
    pub scheduled_at: Timestamp,
    /// Symbols or asset classes affected.
    pub affected_assets: Vec<String>,
    /// Source URL for the event.
    pub source_url: String,
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp
    )]

    use serde_json::json;

    use super::*;

    const ID_A: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    const ID_B: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";

    fn instant(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).expect("test instant is representable")
    }

    fn price(text: &str) -> Price {
        Price::try_from(text).expect("test price is valid")
    }

    fn qty(text: &str) -> Qty {
        Qty::try_from(text).expect("test quantity is valid")
    }

    fn dec(text: &str) -> Decimal {
        Decimal::from_str_exact(text).expect("test decimal is valid")
    }

    fn empty_evaluation(at: Timestamp) -> RiskEvaluation {
        RiskEvaluation {
            approved: true,
            blocked_reasons: Vec::new(),
            checks: Vec::new(),
            estimated_notional_usd: Decimal::ZERO,
            estimated_fee_usd: Decimal::ZERO,
            estimated_slippage_usd: Decimal::ZERO,
            evaluated_at: at,
        }
    }

    #[test]
    fn instrument_deserializes_from_the_registry_shape() {
        let json = r#"{
            "symbol": "BTC/USD",
            "name": "Bitcoin Perpetual",
            "provider": "HYPERLIQUID",
            "providerSymbol": "BTC",
            "instrumentType": "PERPETUAL",
            "exchange": "Hyperliquid",
            "assetClass": "CRYPTO",
            "baseCurrency": "BTC",
            "quoteCurrency": "USD",
            "tickSize": 1,
            "lotSize": 0.0001,
            "contractMultiplier": 1,
            "tradingHours": "24/7 UTC",
            "maxLeverage": 1,
            "pricePrecision": 1,
            "qtyPrecision": 4,
            "settlementCurrency": "USDC",
            "tradableInPaper": true,
            "hasOrderBook": true
        }"#;

        let instrument: Instrument = serde_json::from_str(json).expect("registry entry");
        assert_eq!(instrument.symbol, "BTC/USD");
        assert_eq!(instrument.provider, ProviderId::Hyperliquid);
        assert_eq!(instrument.instrument_type, InstrumentType::Perpetual);
        assert_eq!(instrument.tick_size, price("1"));
        assert_eq!(instrument.lot_size, qty("0.0001"));
        assert_eq!(instrument.tradable_note, None);

        let encoded = serde_json::to_string(&instrument).expect("serializes");
        let back: Instrument = serde_json::from_str(&encoded).expect("round-trips");
        assert_eq!(back, instrument);
    }

    #[test]
    fn market_quote_deserializes_from_the_golden_risk_quote() {
        let json = r#"{
            "ask": 60001,
            "assetClass": "CRYPTO",
            "bid": 59999,
            "change24h": 500,
            "changePct24h": 0.84,
            "dataQualityScore": 99,
            "exchange": "Hyperliquid",
            "fundingRate": 0.0001,
            "high24h": 61000,
            "instrumentType": "PERPETUAL",
            "latencyMs": 10,
            "low24h": 58000,
            "name": "Bitcoin Perpetual",
            "openInterest": 500000,
            "prevClose": 59500,
            "price": 60000,
            "provider": "HYPERLIQUID",
            "receivedAt": 1767225600000,
            "sessionState": "OPEN_24_7",
            "status": "LIVE",
            "symbol": "BTC/USD",
            "timestamp": 1767225600000,
            "tradableInPaper": true,
            "volume24h": 1000000000
        }"#;

        let quote: MarketQuote = serde_json::from_str(json).expect("golden quote");
        assert_eq!(quote.symbol, "BTC/USD");
        assert_eq!(quote.price, Some(price("60000")));
        assert_eq!(quote.bid, Some(price("59999")));
        assert_eq!(quote.ask, Some(price("60001")));
        assert_eq!(quote.change_24h, Some(price("500")));
        assert_eq!(quote.change_pct_24h, Some(0.84));
        assert_eq!(quote.volume_24h, Some(qty("1000000000")));
        assert_eq!(quote.open_interest, Some(qty("500000")));
        assert_eq!(quote.funding_rate, Some(0.0001));
        assert_eq!(quote.status, FeedStatus::Live);
        assert_eq!(quote.session_state, MarketSessionState::Open24x7);
        assert_eq!(quote.timestamp, instant(1_767_225_600_000));
        assert_eq!(quote.received_at, instant(1_767_225_600_000));
        assert_eq!(quote.latency_ms, 10);

        let encoded = serde_json::to_string(&quote).expect("serializes");
        let back: MarketQuote = serde_json::from_str(&encoded).expect("round-trips");
        assert_eq!(back, quote);
    }

    #[test]
    fn candle_deserializes_from_a_frozen_dataset_bar() {
        let json = r#"{
            "time": 1785693600000,
            "open": 63296,
            "high": 63611,
            "low": 63271,
            "close": 63362,
            "volume": 842.4428
        }"#;

        let candle: Candle = serde_json::from_str(json).expect("dataset bar");
        assert_eq!(candle.time, instant(1_785_693_600_000));
        assert_eq!(candle.open, price("63296"));
        assert_eq!(candle.high, price("63611"));
        assert_eq!(candle.low, price("63271"));
        assert_eq!(candle.close, price("63362"));
        assert_eq!(candle.volume, qty("842.4428"));
        assert_eq!(candle.trades, None);

        let value = serde_json::to_value(candle).expect("serializes");
        assert_eq!(value["time"], json!(1_785_693_600_000_i64));
        assert!(value.get("trades").is_none(), "optional field was emitted");
    }

    #[test]
    fn risk_policy_deserializes_from_fixture_numbers_and_matches_default() {
        let json = r#"{
            "blackoutMinutesBeforeAfter": 30,
            "blackoutWindowEnabled": false,
            "freezeNewPositions": false,
            "killSwitchActive": false,
            "liveTradingLocked": true,
            "maxAccountDrawdownPct": 12,
            "maxDailyLossPct": 5,
            "maxDataAgeSeconds": 180,
            "maxLeverage": 1,
            "maxOpenPositions": 6,
            "maxOrderNotionalUsd": 25000,
            "maxPositionConcentrationPct": 35,
            "maxSpreadBps": 120,
            "reduceOnlyMode": false
        }"#;

        let policy: RiskPolicy = serde_json::from_str(json).expect("fixture policy");
        assert_eq!(policy, RiskPolicy::default());
        assert_eq!(policy.max_order_notional_usd, dec("25000"));
        assert!(
            policy.live_trading_locked,
            "live execution must stay locked"
        );

        let encoded = serde_json::to_string(&policy).expect("serializes");
        let back: RiskPolicy = serde_json::from_str(&encoded).expect("round-trips");
        assert_eq!(back, policy);
    }

    #[test]
    fn risk_policy_defaults_the_phase_five_fields_when_json_omits_them() {
        // Start from a complete policy, drop the four Phase 5 keys, and check
        // that serde refills them: this is exactly what a 2026 fixture (or an
        // operator config written before P5) looks like.
        let mut value = serde_json::to_value(RiskPolicy::default()).expect("serializes");
        for key in [
            "allowShorting",
            "maxGrossLeverage",
            "maxNetLeverage",
            "tradingDayTimeZone",
        ] {
            let removed = value
                .as_object_mut()
                .expect("policy serializes to an object")
                .remove(key);
            assert!(removed.is_some(), "{key} missing from the policy");
        }

        let policy: RiskPolicy = serde_json::from_value(value).expect("defaults apply");
        assert_eq!(policy, RiskPolicy::default());
        assert!(!policy.allow_shorting, "shorting stays off by default");
        assert_eq!(policy.max_gross_leverage, 1.0);
        assert_eq!(policy.max_net_leverage, 1.0);
        assert_eq!(policy.trading_day_time_zone, "UTC");

        // Explicit values use the camelCase wire names and round-trip.
        let explicit = RiskPolicy {
            allow_shorting: true,
            max_gross_leverage: 2.5,
            max_net_leverage: 1.5,
            trading_day_time_zone: "America/New_York".to_owned(),
            ..RiskPolicy::default()
        };
        let encoded = serde_json::to_value(&explicit).expect("serializes");
        assert_eq!(encoded["allowShorting"], json!(true));
        assert_eq!(encoded["maxGrossLeverage"], json!(2.5));
        assert_eq!(encoded["maxNetLeverage"], json!(1.5));
        assert_eq!(encoded["tradingDayTimeZone"], json!("America/New_York"));
        let back: RiskPolicy = serde_json::from_value(encoded).expect("round-trips");
        assert_eq!(back, explicit);
    }

    #[test]
    fn default_risk_policy_is_valid() {
        RiskPolicy::default().validate().unwrap();
    }

    #[test]
    fn risk_policy_rejects_non_finite_and_negative_limits_by_name() {
        // Every numeric limit fails closed on NaN, infinity and a negative value.
        type Setter = fn(&mut RiskPolicy, f64);
        let setters: [(&str, Setter); 7] = [
            ("max_position_concentration_pct", |p, v| {
                p.max_position_concentration_pct = v;
            }),
            ("max_daily_loss_pct", |p, v| {
                p.max_daily_loss_pct = v;
            }),
            ("max_account_drawdown_pct", |p, v| {
                p.max_account_drawdown_pct = v;
            }),
            ("max_leverage", |p, v| {
                p.max_leverage = v;
            }),
            ("max_spread_bps", |p, v| {
                p.max_spread_bps = v;
            }),
            ("max_gross_leverage", |p, v| {
                p.max_gross_leverage = v;
            }),
            ("max_net_leverage", |p, v| {
                p.max_net_leverage = v;
            }),
        ];
        for (field, set) in setters {
            for value in [f64::NAN, f64::INFINITY, -1.0] {
                let mut policy = RiskPolicy::default();
                set(&mut policy, value);
                let error = policy.validate().unwrap_err();
                assert_eq!(error.field(), field, "value {value}");
            }
        }
    }

    #[test]
    fn risk_policy_bounds_percentages_and_positive_caps() {
        let mut policy = RiskPolicy {
            max_daily_loss_pct: 100.0,
            // Above 100% is a valid concentration limit: margined exposure can
            // exceed equity, and the test books use 1 000% to switch the rule off.
            max_position_concentration_pct: 1_000.0,
            ..RiskPolicy::default()
        };
        policy.validate().unwrap();
        policy.max_daily_loss_pct = 100.5;
        assert_eq!(policy.validate().unwrap_err().field(), "max_daily_loss_pct");

        // A zero cap admits nothing, and corrected mode blocks it, so it is
        // refused at the boundary rather than at evaluation.
        for field in ["max_gross_leverage", "max_net_leverage"] {
            let mut policy = RiskPolicy::default();
            if field == "max_gross_leverage" {
                policy.max_gross_leverage = 0.0;
            } else {
                policy.max_net_leverage = 0.0;
            }
            let error = policy.validate().unwrap_err();
            assert_eq!(error.field(), field);
            assert_eq!(error.reason(), "must be a finite number greater than zero");
        }
    }

    #[test]
    fn risk_policy_refuses_a_negative_order_notional_and_an_unlocked_live_switch() {
        let negative = RiskPolicy {
            max_order_notional_usd: dec("-1"),
            ..RiskPolicy::default()
        };
        assert_eq!(
            negative.validate().unwrap_err().field(),
            "max_order_notional_usd"
        );

        let unlocked = RiskPolicy {
            live_trading_locked: false,
            ..RiskPolicy::default()
        };
        assert_eq!(
            unlocked.validate().unwrap_err().field(),
            "live_trading_locked"
        );
    }

    #[test]
    fn risk_policy_kill_switch_level_is_optional_and_screaming_snake_case_on_the_wire() {
        // A policy written before P5-T06 has no `killSwitchLevel`: it loads as
        // `None`, and a disarmed level is not written back to the JSON.
        let mut value = serde_json::to_value(RiskPolicy::default()).expect("serializes");
        assert!(
            value.get("killSwitchLevel").is_none(),
            "a disarmed kill switch must stay absent from the wire form"
        );
        let old: RiskPolicy = serde_json::from_value(value.clone()).expect("old policy loads");
        assert_eq!(old.kill_switch_level, None);

        // Explicit levels use the `SCREAMING_SNAKE_CASE` wire spelling.
        for (wire, expected) in [
            ("HALT_NEW", KillSwitchLevel::HaltNew),
            ("FLATTEN", KillSwitchLevel::Flatten),
            ("DISCONNECT", KillSwitchLevel::Disconnect),
        ] {
            value["killSwitchLevel"] = json!(wire);
            let policy: RiskPolicy = serde_json::from_value(value.clone()).expect("level loads");
            assert_eq!(policy.kill_switch_level, Some(expected), "{wire}");
        }

        let armed = RiskPolicy {
            kill_switch_level: Some(KillSwitchLevel::Flatten),
            ..RiskPolicy::default()
        };
        let encoded = serde_json::to_value(&armed).expect("serializes");
        assert_eq!(encoded["killSwitchLevel"], json!("FLATTEN"));
        let back: RiskPolicy = serde_json::from_value(encoded).expect("round-trips");
        assert_eq!(back, armed);
    }

    #[test]
    fn risk_evaluation_deserializes_from_the_golden_pass_case() {
        let evaluation: RiskEvaluation =
            serde_json::from_str(GOLDEN_RISK_EVALUATION).expect("golden risk evaluation");

        assert!(evaluation.approved);
        assert!(evaluation.blocked_reasons.is_empty());
        assert_eq!(evaluation.checks.len(), 13);
        assert_eq!(evaluation.checks[0].rule, "LIVE_EXECUTION_LOCK");
        assert!(evaluation.checks[0].passed);
        assert_eq!(evaluation.checks[6].rule, "MAX_ORDER_NOTIONAL");
        assert_eq!(evaluation.estimated_notional_usd, dec("6000"));
        assert_eq!(evaluation.estimated_fee_usd, dec("2.4"));
        assert_eq!(evaluation.estimated_slippage_usd, dec("1.7999999999999998"));
        assert_eq!(evaluation.evaluated_at, instant(1_767_225_600_000));

        let encoded = serde_json::to_string(&evaluation).expect("serializes");
        let back: RiskEvaluation = serde_json::from_str(&encoded).expect("round-trips");
        assert_eq!(back, evaluation);
    }

    #[test]
    fn portfolio_state_deserializes_from_the_golden_fixture_numbers() {
        let portfolio: PortfolioState =
            serde_json::from_str(GOLDEN_PORTFOLIO).expect("golden portfolio state");

        assert_eq!(portfolio.mode, OperationalMode::Paper);
        assert_eq!(portfolio.starting_capital_usd, dec("100000"));
        assert_eq!(portfolio.net_deposits_usd, dec("100000"));
        assert_eq!(portfolio.cash_balance_usd, dec("100000"));
        assert_eq!(portfolio.equity_usd, dec("100000"));
        assert_eq!(portfolio.peak_equity_usd, dec("100000"));
        assert_eq!(portfolio.daily_start_equity_usd, dec("100000"));
        assert_eq!(portfolio.drawdown_pct, 0.0);
        assert_eq!(portfolio.updated_at, instant(1_767_225_600_000));

        assert_eq!(portfolio.positions.len(), 1);
        let position = &portfolio.positions[0];
        assert_eq!(position.symbol, "BTC/USD");
        assert_eq!(position.qty, qty("0.1"));
        assert_eq!(position.avg_entry_price, price("55000"));
        assert_eq!(position.mark_price, price("60000"));
        assert_eq!(position.market_value_usd, dec("6000"));
        assert_eq!(position.unrealized_pnl_usd, dec("100"));
        assert_eq!(position.unrealized_pnl_pct, 3.33);
        assert_eq!(position.opened_at, instant(1_767_139_200_000));
        assert_eq!(position.stop_loss_price, None);
        assert_eq!(position.bot_id, None);

        let encoded = serde_json::to_string(&portfolio).expect("serializes");
        let back: PortfolioState = serde_json::from_str(&encoded).expect("round-trips");
        assert_eq!(back, portfolio);
    }

    #[test]
    fn order_intent_uses_camel_case_fields_and_round_trips() {
        let created_at = instant(1_767_225_600_000);
        let intent = OrderIntent {
            id: ID_A.parse().expect("valid ULID"),
            client_order_id: "CID-1".to_owned(),
            symbol: "BTC/USD".to_owned(),
            side: OrderSide::Buy,
            order_type: OrderType::Limit,
            time_in_force: Some(TimeInForce::Gtc),
            qty: qty("0.1"),
            limit_price: Some(price("60000")),
            stop_price: None,
            take_profit_price: None,
            stop_loss_price: None,
            twap_slices: None,
            trailing_distance_bps: None,
            gtd_expires_at: None,
            reference_price: price("60000"),
            provider: ProviderId::Hyperliquid,
            price_timestamp: created_at,
            reduce_only: false,
            mode: OperationalMode::Paper,
            bot_id: Some(ID_B.parse().expect("valid ULID")),
            status: IntentStatus::Confirmed,
            risk_evaluation: empty_evaluation(created_at),
            created_at,
            expires_at: instant(1_767_225_720_000),
        };

        let value = serde_json::to_value(&intent).expect("serializes");
        assert_eq!(value["id"], json!(ID_A));
        assert_eq!(value["clientOrderId"], json!("CID-1"));
        assert_eq!(value["orderType"], json!("LIMIT"));
        assert_eq!(value["timeInForce"], json!("GTC"));
        assert_eq!(value["limitPrice"], json!("60000"));
        assert_eq!(value["referencePrice"], json!("60000"));
        assert_eq!(value["priceTimestamp"], json!(1_767_225_600_000_i64));
        assert_eq!(value["mode"], json!("PAPER"));
        assert_eq!(value["botId"], json!(ID_B));
        assert_eq!(value["status"], json!("CONFIRMED"));
        assert_eq!(value["createdAt"], json!(1_767_225_600_000_i64));
        assert!(
            value.get("stopPrice").is_none(),
            "optional field was emitted"
        );
        assert_eq!(value["riskEvaluation"]["estimatedNotionalUsd"], json!("0"));
        // B-51: an intent without the trailing distance or the GTD expiry keeps
        // the bytes it always had, so payloads written before B-51 still verify.
        assert!(value.get("trailingDistanceBps").is_none());
        assert!(value.get("gtdExpiresAt").is_none());

        let back: OrderIntent = serde_json::from_value(value).expect("round-trips");
        assert_eq!(back, intent);

        let mut with_b51 = intent.clone();
        with_b51.trailing_distance_bps = Some(500);
        with_b51.gtd_expires_at = Some(instant(1_767_228_000_000));
        let value = serde_json::to_value(&with_b51).expect("serializes");
        assert_eq!(value["trailingDistanceBps"], json!(500));
        assert_eq!(value["gtdExpiresAt"], json!(1_767_228_000_000_i64));
        let back: OrderIntent = serde_json::from_value(value).expect("round-trips");
        assert_eq!(back, with_b51);
    }

    #[test]
    fn order_keeps_nullable_and_optional_fields_distinct() {
        let at = instant(1_767_225_600_000);
        let order = Order {
            id: ID_A.parse().expect("valid ULID"),
            intent_id: ID_B.parse().expect("valid ULID"),
            client_order_id: "CID-1".to_owned(),
            symbol: "BTC/USD".to_owned(),
            side: OrderSide::Buy,
            order_type: OrderType::Market,
            time_in_force: None,
            qty: qty("0.1"),
            filled_qty: qty("0.05"),
            requested_price: price("60000"),
            stop_price: None,
            take_profit_price: None,
            stop_loss_price: None,
            twap_slices: None,
            twap_slices_done: None,
            trailing_distance_bps: None,
            gtd_expires_at: None,
            fill_price: None,
            fee_usd: dec("1.2"),
            slippage_usd: dec("0.9"),
            status: OrderStatus::PartiallyFilled,
            mode: OperationalMode::Paper,
            provider: ProviderId::Hyperliquid,
            bot_id: None,
            reduce_only: false,
            realized_pnl_usd: None,
            exit_reason: None,
            rejection_reason: None,
            created_at: at,
            updated_at: at,
        };

        assert!(order.is_open());
        assert_eq!(order.remaining_qty().expect("no overflow"), qty("0.05"));

        let value = serde_json::to_value(&order).expect("serializes");
        assert_eq!(value["filledQty"], json!("0.05"));
        assert_eq!(value["feeUsd"], json!("1.2"));
        assert!(value["fillPrice"].is_null(), "nullable field must be null");
        assert!(
            value.get("timeInForce").is_none(),
            "optional field was emitted"
        );
        assert!(
            value.get("realizedPnlUsd").is_none(),
            "optional field was emitted"
        );

        let back: Order = serde_json::from_value(value).expect("round-trips");
        assert_eq!(back, order);
    }

    #[test]
    fn fill_and_position_use_the_reference_field_names() {
        let at = instant(1_767_225_600_000);
        let fill = Fill {
            id: ID_A.parse().expect("valid ULID"),
            order_id: ID_B.parse().expect("valid ULID"),
            intent_id: None,
            client_order_id: "CID-1".to_owned(),
            symbol: "BTC/USD".to_owned(),
            side: OrderSide::Sell,
            qty: qty("0.1"),
            fill_price: price("60000"),
            fee_usd: dec("2.4"),
            slippage_usd: dec("1.8"),
            realized_pnl_usd: Some(dec("100")),
            provider: ProviderId::Hyperliquid,
            bot_id: None,
            filled_at: at,
        };

        let value = serde_json::to_value(&fill).expect("serializes");
        assert_eq!(value["orderId"], json!(ID_B));
        assert_eq!(value["fillPrice"], json!("60000"));
        assert_eq!(value["realizedPnlUsd"], json!("100"));
        assert_eq!(value["filledAt"], json!(1_767_225_600_000_i64));
        assert!(value.get("intentId").is_none());

        let position = Position {
            symbol: "BTC/USD".to_owned(),
            qty: qty("-0.1"),
            avg_entry_price: price("55000"),
            mark_price: price("60000"),
            market_value_usd: dec("-6000"),
            unrealized_pnl_usd: dec("100"),
            unrealized_pnl_pct: 3.33,
            realized_pnl_usd: Decimal::ZERO,
            fees_paid_usd: dec("1.2"),
            stop_loss_price: Some(price("50000")),
            take_profit_price: None,
            bot_id: None,
            opened_at: at,
            updated_at: at,
        };
        assert!(position.qty.is_negative());

        let value = serde_json::to_value(&position).expect("serializes");
        assert_eq!(value["avgEntryPrice"], json!("55000"));
        assert_eq!(value["stopLossPrice"], json!("50000"));
        assert!(value.get("takeProfitPrice").is_none());
    }

    #[test]
    fn trading_bot_deserializes_from_the_reference_factory_shape() {
        let json = r#"{
            "id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "name": "btc-ema-crossover",
            "strategyId": "ema_crossover",
            "symbol": "BTC/USD",
            "timeframe": "15m",
            "mode": "PAPER",
            "allocatedCapitalUsd": 15000,
            "riskPerTradePct": 0.5,
            "stopLossAtrMult": 2.0,
            "status": "PAUSED",
            "lastSignal": "HOLD",
            "lastEvaluatedAt": null,
            "lastPrice": null,
            "tradesExecuted": 0,
            "realizedPnlUsd": 0,
            "heartbeatAt": 1767225600000,
            "logs": [
                {
                    "time": 1767225600000,
                    "level": "INFO",
                    "message": "Initialized in PAPER mode (PAUSED)."
                }
            ],
            "createdAt": 1767225600000
        }"#;

        let bot: TradingBot = serde_json::from_str(json).expect("factory bot");
        assert_eq!(bot.status, BotLifecycleStatus::Paused);
        assert_eq!(bot.last_signal, TradeSignal::Hold);
        assert_eq!(bot.timeframe, Timeframe::M15);
        assert_eq!(bot.last_evaluated_at, None);
        assert_eq!(bot.last_price, None);
        assert_eq!(bot.logs.len(), 1);
        assert_eq!(bot.logs[0].level, BotLogLevel::Info);

        let encoded = serde_json::to_string(&bot).expect("serializes");
        let back: TradingBot = serde_json::from_str(&encoded).expect("round-trips");
        assert_eq!(back, bot);
    }

    #[test]
    fn alert_rule_and_economic_event_round_trip() {
        let at = instant(1_767_225_600_000);
        let rule = AlertRule {
            id: ID_A.parse().expect("valid ULID"),
            symbol: "BTC/USD".to_owned(),
            condition: AlertConditionType::PriceAbove,
            threshold: dec("65000"),
            severity: AlertSeverity::Critical,
            cooldown_sec: 300,
            webhook_url: Some("placeholder-url".to_owned()),
            enabled: true,
            last_triggered_at: None,
            trigger_count: 2,
            created_at: at,
        };

        let rendered = format!("{rule:?}");
        assert!(
            !rendered.contains("placeholder-url"),
            "webhook destination leaked through Debug: {rendered}"
        );
        assert!(rendered.contains("[REDACTED]"));

        let value = serde_json::to_value(&rule).expect("serializes");
        assert_eq!(value["condition"], json!("PRICE_ABOVE"));
        assert_eq!(value["cooldownSec"], json!(300));
        assert_eq!(value["webhookUrl"], json!("placeholder-url"));
        assert!(value["lastTriggeredAt"].is_null());

        let back: AlertRule = serde_json::from_value(value).expect("round-trips");
        assert_eq!(back, rule);

        let event = EconomicEvent {
            id: "NFP-2026-01".to_owned(),
            title: "Nonfarm Payrolls".to_owned(),
            country: EconomicCountry::Us,
            institution: "BLS".to_owned(),
            impact: EventImpact::High,
            scheduled_at: at,
            affected_assets: vec!["USD".to_owned(), "BTC/USD".to_owned()],
            source_url: "https://example.invalid/calendar/nfp".to_owned(),
        };

        let value = serde_json::to_value(&event).expect("serializes");
        assert_eq!(value["country"], json!("US"));
        assert_eq!(value["impact"], json!("HIGH"));
        assert_eq!(value["scheduledAt"], json!(1_767_225_600_000_i64));

        let back: EconomicEvent = serde_json::from_value(value).expect("round-trips");
        assert_eq!(back, event);
    }

    /// `RiskEvaluation` copied verbatim from
    /// `fixtures/golden/risk/cases.json.gz`, case `pass_btc_market_buy`.
    const GOLDEN_RISK_EVALUATION: &str = r#"{
        "approved": true,
        "blockedReasons": [],
        "checks": [
            {"detail": "Paper execution mode active (real funds isolated).", "passed": true, "rule": "LIVE_EXECUTION_LOCK"},
            {"detail": "Kill switch disarmed.", "passed": true, "rule": "GLOBAL_KILL_SWITCH"},
            {"detail": "BTC/USD (PERPETUAL) eligible for paper execution.", "passed": true, "rule": "INSTRUMENT_ELIGIBILITY"},
            {"detail": "Qty 0.1 @ 60000", "passed": true, "rule": "ORDER_PARAMETERS"},
            {"detail": "HYPERLIQUID LIVE (0.0s old <= 180s)", "passed": true, "rule": "DATA_FRESHNESS"},
            {"detail": "Spread 1.5 bps (max 120 bps)", "passed": true, "rule": "SPREAD_THRESHOLD"},
            {"detail": "Notional $6000.00 (max $25000.00)", "passed": true, "rule": "MAX_ORDER_NOTIONAL"},
            {"detail": "Cash $100000.00 >= required $6002.40", "passed": true, "rule": "AVAILABLE_CAPITAL"},
            {"detail": "Resulting qty 0.1000 complies with 1x unlevered cash policy.", "passed": true, "rule": "LEVERAGE_AND_SHORT_POLICY"},
            {"detail": "Projected concentration 6.0% (max 35%)", "passed": true, "rule": "POSITION_CONCENTRATION"},
            {"detail": "Open positions 1/6", "passed": true, "rule": "MAX_OPEN_POSITIONS"},
            {"detail": "Daily PnL 0.00% (limit -5%)", "passed": true, "rule": "DAILY_LOSS_BREAKER"},
            {"detail": "Account drawdown 0.00% (limit 12%)", "passed": true, "rule": "MAX_DRAWDOWN_BREAKER"}
        ],
        "estimatedFeeUsd": 2.4,
        "estimatedNotionalUsd": 6000,
        "estimatedSlippageUsd": 1.7999999999999998,
        "evaluatedAt": 1767225600000
    }"#;

    /// `PortfolioState` copied from `pass_reduce_only_close` in
    /// `fixtures/golden/risk/cases.json.gz`, including one open position.
    const GOLDEN_PORTFOLIO: &str = r#"{
        "attribution": [],
        "cashBalanceUsd": 100000,
        "dailyPnlPct": 0,
        "dailyStartEquityUsd": 100000,
        "drawdownPct": 0,
        "equityHistory": [],
        "equityUsd": 100000,
        "filledOrdersCount": 0,
        "leverage": 0,
        "lockedMarginUsd": 0,
        "mode": "PAPER",
        "netDepositsUsd": 100000,
        "openOrdersCount": 0,
        "peakEquityUsd": 100000,
        "positions": [
            {
                "avgEntryPrice": 55000,
                "feesPaidUsd": 1.2,
                "markPrice": 60000,
                "marketValueUsd": 6000,
                "openedAt": 1767139200000,
                "qty": 0.1,
                "realizedPnlUsd": 0,
                "symbol": "BTC/USD",
                "unrealizedPnlPct": 3.33,
                "unrealizedPnlUsd": 100,
                "updatedAt": 1767225600000
            }
        ],
        "realizedPnlUsd": 0,
        "startingCapitalUsd": 100000,
        "totalFeesUsd": 0,
        "unrealizedPnlUsd": 0,
        "updatedAt": 1767225600000
    }"#;
}
