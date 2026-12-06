//! One indicator snapshot per candle series, aligned to candle indices.
//!
//! [`IndicatorSnapshot`] is built once from a closed-candle series and then
//! read by every strategy at every bar. Every field is a `Vec` with exactly one
//! entry per candle; `None` marks the indicator's warm-up window, so index `i`
//! never exposes a value computed from bars after `i`.
//!
//! The math is delegated to `ap-indicators` batch functions, which are the
//! parity-tested ports of `lib/quant/indicators.ts`:
//! `computeIndicatorSnapshot` calls the same 20 functions with the same
//! periods, and the strategy evaluator only reads the fields below.

use ap_core::types::Candle;
use ap_indicators::CandleView;
use ap_indicators::momentum::{macd, roc, rsi, stochastic};
use ap_indicators::trend::TrendDirection;
use ap_indicators::trend::{donchian, ema, hma, ichimoku, sma, supertrend};
use ap_indicators::volatility::{adx, atr, bollinger, keltner};
use ap_indicators::volume::{cmf, mfi, obv, vwap};

/// Indicator series every built-in strategy reads, one entry per candle.
///
/// Field names are the `snake_case` forms of the reference's `IndicatorSnapshot`
/// members. Only the members the 14 strategies actually use are carried here;
/// the reference's `latest`, `structure`, and `regime` blocks are derived
/// summaries with no strategy consumer.
#[derive(Debug, Clone, PartialEq)]
pub struct IndicatorSnapshot {
    /// EMA of the closes over 20 bars.
    pub ema20: Vec<Option<f64>>,
    /// EMA of the closes over 50 bars.
    pub ema50: Vec<Option<f64>>,
    /// Relative Strength Index over 14 bars.
    pub rsi14: Vec<Option<f64>>,
    /// MACD line (EMA 12 minus EMA 26).
    pub macd_line: Vec<Option<f64>>,
    /// Signal EMA (9) of the MACD line.
    pub macd_signal: Vec<Option<f64>>,
    /// MACD line minus signal line.
    pub macd_hist: Vec<Option<f64>>,
    /// Upper Bollinger Band (20, 2).
    pub bb_upper: Vec<Option<f64>>,
    /// Middle Bollinger Band (the SMA 20).
    pub bb_middle: Vec<Option<f64>>,
    /// Lower Bollinger Band (20, 2).
    pub bb_lower: Vec<Option<f64>>,
    /// Average True Range over 14 bars.
    pub atr14: Vec<Option<f64>>,
    /// Average Directional Index over 14 bars.
    pub adx14: Vec<Option<f64>>,
    /// Cumulative series-anchored VWAP (reference compat form).
    pub vwap: Vec<Option<f64>>,
    /// Simple moving average of volume over 20 bars.
    pub volume_sma20: Vec<Option<f64>>,
    /// Highest high of the trailing 20 bars.
    pub donchian_upper: Vec<Option<f64>>,
    /// Lowest low of the trailing 20 bars.
    pub donchian_lower: Vec<Option<f64>>,
    /// Upper Keltner Channel (EMA 20 plus 2 ATR).
    pub keltner_upper: Vec<Option<f64>>,
    /// Lower Keltner Channel (EMA 20 minus 2 ATR).
    pub keltner_lower: Vec<Option<f64>>,
    /// Hull moving average over 20 bars.
    pub hma20: Vec<Option<f64>>,
    /// Chaikin Money Flow over 20 bars.
    pub cmf20: Vec<Option<f64>>,
    /// Money Flow Index over 14 bars.
    pub mfi14: Vec<Option<f64>>,
    /// On-Balance Volume.
    pub obv: Vec<Option<f64>>,
    /// Supertrend direction (10, 3), `None` until the ATR warm-up completes.
    pub supertrend_dir: Vec<Option<TrendDirection>>,
    /// Ichimoku conversion line (9-bar midpoint).
    pub ichimoku_tenkan: Vec<Option<f64>>,
    /// Ichimoku base line (26-bar midpoint).
    pub ichimoku_kijun: Vec<Option<f64>>,
    /// Stochastic `%K` (14, 3).
    pub stoch_k: Vec<Option<f64>>,
    /// Rate of change over 12 bars, in percent.
    pub roc12: Vec<Option<f64>>,
}

impl IndicatorSnapshot {
    /// Builds every series from a closed-candle series in input order.
    ///
    /// The periods and multipliers are the fixed values
    /// `computeIndicatorSnapshot` uses: EMA 20/50, RSI 14, MACD (12, 26, 9),
    /// Bollinger (20, 2), ATR 14, ADX 14, Donchian 20, Keltner (20, 2), HMA 20,
    /// CMF 20, MFI 14, Supertrend (10, 3), Ichimoku (9, 26), Stochastic
    /// (14, 3), ROC 12, and a 20-bar volume SMA.
    ///
    /// # Examples
    ///
    /// ```
    /// use ap_strategy::IndicatorSnapshot;
    ///
    /// let snapshot = IndicatorSnapshot::from_candles(&[]);
    /// assert!(snapshot.is_empty());
    /// ```
    #[must_use]
    pub fn from_candles(candles: &[Candle]) -> Self {
        let views = CandleView::series(candles);
        let closes: Vec<f64> = views.iter().map(|view| view.close).collect();
        let volumes: Vec<f64> = views.iter().map(|view| view.volume).collect();

        // The 23 series are independent. Rayon short-circuits the snapshot
        // build on multi-core hosts; the exact functions and operation order
        // are unchanged, so parity is unaffected.
        let (((ema20, ema50), (rsi14, macd_values)), ((bands, atr14), (adx14, vwap))) = rayon::join(
            || {
                rayon::join(
                    || rayon::join(|| ema(&closes, 20), || ema(&closes, 50)),
                    || rayon::join(|| rsi(&closes, 14), || macd(&closes, 12, 26, 9)),
                )
            },
            || {
                rayon::join(
                    || rayon::join(|| bollinger(&closes, 20, 2.0), || atr(candles, 14)),
                    || rayon::join(|| adx(candles, 14), || vwap(candles)),
                )
            },
        );
        let (((volume_sma20, channel), (channels, hma20)), ((cmf20, mfi14), (obv, trend))) =
            rayon::join(
                || {
                    rayon::join(
                        || rayon::join(|| sma(&volumes, 20), || donchian(candles, 20)),
                        || rayon::join(|| keltner(candles, 20, 2.0), || hma(&closes, 20)),
                    )
                },
                || {
                    rayon::join(
                        || rayon::join(|| cmf(candles, 20), || mfi(candles, 14)),
                        || rayon::join(|| obv(candles), || supertrend(candles, 10, 3.0)),
                    )
                },
            );
        let ((cloud, stochastics), roc12) = rayon::join(
            || rayon::join(|| ichimoku(candles), || stochastic(candles, 14, 3)),
            || roc(&closes, 12),
        );

        Self {
            ema20,
            ema50,
            rsi14,
            macd_line: macd_values.line,
            macd_signal: macd_values.signal,
            macd_hist: macd_values.hist,
            bb_upper: bands.upper,
            bb_middle: bands.middle,
            bb_lower: bands.lower,
            atr14,
            adx14,
            vwap,
            volume_sma20,
            donchian_upper: channel.upper,
            donchian_lower: channel.lower,
            keltner_upper: channels.upper,
            keltner_lower: channels.lower,
            hma20,
            cmf20,
            mfi14,
            obv,
            supertrend_dir: trend.dir,
            ichimoku_tenkan: cloud.tenkan,
            ichimoku_kijun: cloud.kijun,
            stoch_k: stochastics.k,
            roc12,
        }
    }

    /// Number of bars the snapshot covers.
    ///
    /// Every series has this length, so an index valid for the candle slice is
    /// valid for every series.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ema20.len()
    }

    /// Whether the snapshot was built from an empty candle series.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ema20.is_empty()
    }
}
