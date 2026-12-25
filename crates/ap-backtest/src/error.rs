//! Failure modes of the research backtester.

use thiserror::Error;

/// The reference's minimum history requirement, in closed candles.
///
/// `runHistoricalBacktest` throws before touching any state when the series is
/// shorter than this; the warm-up windows of the indicators need it.
pub const MINIMUM_CANDLES: usize = 35;

/// Error returned by [`crate::run_historical_backtest`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum BacktestError {
    /// The candle series is shorter than [`MINIMUM_CANDLES`].
    ///
    /// The message is byte-for-byte the reference's thrown `Error`, so a CLI
    /// or TUI surface reads the same text it did before the port.
    #[error(
        "Insufficient historical candles for {symbol} ({received} received, minimum {minimum} required)."
    )]
    InsufficientCandles {
        /// Instrument symbol the request asked for.
        symbol: String,
        /// Number of candles the caller supplied.
        received: usize,
        /// Minimum the simulator requires.
        minimum: usize,
    },
    /// The margin parameters cannot describe a valid account.
    #[error("Invalid margin account mode: {reason}.")]
    InvalidAccountMode {
        /// Which parameter was out of range.
        reason: String,
    },
    /// A decimal division had no finite result.
    #[error("Accounting arithmetic failed in {context}.")]
    AccountingOverflow {
        /// Which computation failed.
        context: &'static str,
    },
    /// The caller cancelled the run before it finished.
    #[error("Backtest cancelled by caller.")]
    Cancelled,
    /// The run exceeded its wall-clock time budget.
    #[error("Backtest exceeded the time budget.")]
    TimedOut,
}
