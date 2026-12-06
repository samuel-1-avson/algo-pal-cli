//! Streaming and batch technical indicators.
//!
//! The reference implementations in `lib/quant/indicators.ts` are the parity
//! contract. Every function is strictly causal: output index `i` uses only
//! inputs `[0..=i]`. Batch functions return one `Option<f64>` per input, with
//! `None` during warm-up; `f64` is used only for indicator math, never for
//! order prices, quantities, or account money.
//!
//! The family modules are deliberately separate so indicator work can proceed
//! without shared-file conflicts:
//! - [`trend`]: moving averages, channels, Supertrend, Ichimoku;
//! - [`volatility`]: Bollinger, ATR, Keltner;
//! - [`momentum`]: RSI, MACD, Stochastic, CCI, Williams %R, ROC, ADX;
//! - [`volume`]: VWAP, OBV, MFI, CMF;
//! - [`stats`]: Pearson correlation and log returns.

pub mod momentum;
pub mod stats;
pub mod streaming;
pub mod trend;
pub mod volatility;
pub mod volume;

mod view;

pub use view::CandleView;
