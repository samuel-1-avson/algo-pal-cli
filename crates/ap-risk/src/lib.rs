//! Pre-trade risk checks for Algo Pal.
//!
//! This crate is pure (D-031): no clock, I/O, network, randomness or global
//! state. Every input, including the evaluation instant and the macro blackout
//! status, is passed in, so an evaluation is reproducible from its inputs.
//!
//! # Compat mode
//!
//! [`evaluate_pre_trade`] ports the reference's `evaluatePreTradeRisk`
//! (`lib/engine/risk.ts`): the 16 [`RiskRule`]s run in the reference's order,
//! under its conditions, with detail text that matches every one of the 200
//! golden cases in `fixtures/golden/risk/cases.json.gz` byte for byte. Exact
//! decimal arithmetic makes a few comparisons stricter than the reference's
//! binary doubles, and it can differ in the last cent of a printed amount;
//! both are documented, with examples, in the evaluator module (D-033).
//!
//! Money stays exact: notional, fee, slippage and required cash are
//! `Decimal`. Percentages and policy ratios that `ap-core` stores as `f64`
//! stay `f64`.
//!
//! The corrected mode (day roll, real leverage caps, short policy, margin)
//! and budgets and kill-switch levels arrive in later tasks.
//!
//! # Example
//!
//! ```
//! use ap_core::enums::OrderSide;
//! use ap_core::instruments::InstrumentRegistry;
//! use ap_core::types::{MarketQuote, PortfolioState, RiskPolicy};
//! use ap_risk::{BlackoutStatus, EvalContext, PreTradeRequest, RequestedMode, evaluate_pre_trade};
//!
//! fn approve_btc_buy(
//!     registry: &InstrumentRegistry,
//!     quote: &MarketQuote,
//!     portfolio: &PortfolioState,
//!     now: jiff::Timestamp,
//! ) -> Option<bool> {
//!     let policy = RiskPolicy::default();
//!     let request = PreTradeRequest {
//!         instrument: registry.get("BTC/USD")?,
//!         quote,
//!         portfolio,
//!         policy: &policy,
//!         side: OrderSide::Buy,
//!         qty: "0.1".parse().ok()?,
//!         order_price: "60000".parse().ok()?,
//!         spread_bps: Some(1.5),
//!         reduce_only: false,
//!         requested_mode: RequestedMode::Paper,
//!     };
//!     // The engine passes the ap-data calendar; no events here.
//!     let blackout = BlackoutStatus::for_policy(&policy, now, &[]);
//!     let evaluation = evaluate_pre_trade(&request, &EvalContext::new(now, blackout));
//!     Some(evaluation.approved)
//! }
//! ```

mod blackout;
mod compat_fmt;
mod eval;
mod input;
mod rules;

pub use blackout::{
    BlackoutStatus, DEFAULT_BLACKOUT_WINDOW_MINUTES, MAX_BLACKOUT_HALF_WINDOW_MINUTES,
    MIN_BLACKOUT_HALF_WINDOW_MINUTES, compat_window_minutes, half_window_minutes,
};
pub use eval::{PAPER_FEE_BPS, PAPER_SLIPPAGE_BPS, evaluate_pre_trade};
pub use input::{EvalContext, PreTradeRequest, RequestedMode};
pub use rules::RiskRule;
