//! Indicator series plans for DSL v2.
//!
//! The compiler reduces every function call with constant arguments to one
//! `SeriesSpec`. Building a context then computes each distinct series once
//! over the whole candle slice, so per-bar evaluation is a slot lookup.
//!
//! When a spec matches one of the fields already carried by
//! [`IndicatorSnapshot`], the snapshot value is cloned: that is what makes a
//! converted v1 predicate bit-identical to the v1 evaluator. Non-canonical
//! periods are computed with the same batch functions. CCI is always computed
//! with the reference v1 trailing-window call so `cci_20` matches v1 exactly
//! even though `sma` uses a rolling sum internally.

use ap_core::types::Candle;
use ap_indicators::CandleView;
use ap_indicators::momentum::{cci, macd, roc, rsi, stochastic};
use ap_indicators::trend::TrendDirection;
use ap_indicators::trend::{donchian, ema, hma, ichimoku, sma, supertrend, wma};
use ap_indicators::volatility::{adx, atr, bollinger, keltner};
use ap_indicators::volume::{cmf, mfi as mfi_indicator, obv, vwap};

use crate::snapshot::IndicatorSnapshot;

use super::ast::Column;

/// One planned indicator series.
///
/// The multiplier is stored as `f64` bits so the type can derive `Ord` and be
/// used as a deterministic deduplication key. Values are validated finite
/// before a spec is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum SeriesSpec {
    /// Raw OHLCV column.
    Column(Column),
    /// Simple moving average over a column.
    Sma(Column, u16),
    /// Exponential moving average over a column.
    Ema(Column, u16),
    /// Weighted moving average over a column.
    Wma(Column, u16),
    /// Hull moving average over a column.
    Hma(Column, u16),
    /// Relative Strength Index over a column.
    Rsi(Column, u16),
    /// Rate of change over a column.
    Roc(Column, u16),
    /// MACD line.
    MacdLine(u16, u16, u16),
    /// MACD signal line.
    MacdSignal(u16, u16, u16),
    /// MACD histogram.
    MacdHist(u16, u16, u16),
    /// Upper Bollinger band, with the multiplier's bit pattern.
    BollingerUpper(u16, u64),
    /// Middle Bollinger band, with the multiplier's bit pattern.
    BollingerMiddle(u16, u64),
    /// Lower Bollinger band, with the multiplier's bit pattern.
    BollingerLower(u16, u64),
    /// Average True Range.
    Atr(u16),
    /// Average Directional Index.
    Adx(u16),
    /// Series-anchored VWAP.
    Vwap,
    /// Donchian upper channel.
    DonchianUpper(u16),
    /// Donchian lower channel.
    DonchianLower(u16),
    /// Upper Keltner channel, with the multiplier's bit pattern.
    KeltnerUpper(u16, u64),
    /// Lower Keltner channel, with the multiplier's bit pattern.
    KeltnerLower(u16, u64),
    /// Chaikin Money Flow.
    Cmf(u16),
    /// Money Flow Index.
    Mfi(u16),
    /// On-Balance Volume.
    Obv,
    /// Commodity Channel Index, computed with the v1 trailing-window method.
    Cci(u16),
    /// Stochastic `%K`.
    StochK(u16, u16),
    /// Supertrend direction encoded as `1.0` up and `-1.0` down.
    SupertrendDir,
    /// Ichimoku conversion line.
    IchimokuTenkan,
    /// Ichimoku base line.
    IchimokuKijun,
}

impl SeriesSpec {
    /// Builds a Bollinger spec from a validated multiplier.
    pub(crate) fn bollinger_upper(period: u16, multiplier: f64) -> Self {
        Self::BollingerUpper(period, multiplier.to_bits())
    }

    /// Builds a Bollinger middle spec from a validated multiplier.
    pub(crate) fn bollinger_middle(period: u16, multiplier: f64) -> Self {
        Self::BollingerMiddle(period, multiplier.to_bits())
    }

    /// Builds a Bollinger lower spec from a validated multiplier.
    pub(crate) fn bollinger_lower(period: u16, multiplier: f64) -> Self {
        Self::BollingerLower(period, multiplier.to_bits())
    }

    /// Builds a Keltner upper spec from a validated multiplier.
    pub(crate) fn keltner_upper(period: u16, multiplier: f64) -> Self {
        Self::KeltnerUpper(period, multiplier.to_bits())
    }

    /// Builds a Keltner lower spec from a validated multiplier.
    pub(crate) fn keltner_lower(period: u16, multiplier: f64) -> Self {
        Self::KeltnerLower(period, multiplier.to_bits())
    }
}

/// Computes every planned series over the same candle slice.
///
/// The output vector is aligned with `specs`: `out[i]` has one entry per
/// candle for `specs[i]`. A snapshot is only used when its length matches the
/// candles, which keeps a mismatched caller-supplied snapshot from silently
/// shifting every value.
pub(crate) fn build_series(
    specs: &[SeriesSpec],
    candles: &[Candle],
    snapshot: &IndicatorSnapshot,
) -> Vec<Vec<Option<f64>>> {
    let views = CandleView::series(candles);
    let snapshot = if snapshot.len() == candles.len() {
        Some(snapshot)
    } else {
        None
    };
    specs
        .iter()
        .map(|spec| build_one(*spec, candles, &views, snapshot))
        .collect()
}

fn build_one(
    spec: SeriesSpec,
    candles: &[Candle],
    views: &[CandleView],
    snapshot: Option<&IndicatorSnapshot>,
) -> Vec<Option<f64>> {
    if let Some(values) = canonical(spec, snapshot) {
        return values;
    }
    let closes: Vec<f64> = views.iter().map(|view| view.close).collect();
    match spec {
        SeriesSpec::Column(column) => column_values(views, column).into_iter().map(Some).collect(),
        SeriesSpec::Sma(source, period) => sma(&column_values(views, source), usize::from(period)),
        SeriesSpec::Ema(source, period) => ema(&column_values(views, source), usize::from(period)),
        SeriesSpec::Wma(source, period) => wma(&column_values(views, source), usize::from(period)),
        SeriesSpec::Hma(source, period) => hma(&column_values(views, source), usize::from(period)),
        SeriesSpec::Rsi(source, period) => rsi(&column_values(views, source), usize::from(period)),
        SeriesSpec::Roc(source, period) => roc(&column_values(views, source), usize::from(period)),
        SeriesSpec::MacdLine(fast, slow, signal) => {
            macd(
                &closes,
                usize::from(fast),
                usize::from(slow),
                usize::from(signal),
            )
            .line
        }
        SeriesSpec::MacdSignal(fast, slow, signal) => {
            macd(
                &closes,
                usize::from(fast),
                usize::from(slow),
                usize::from(signal),
            )
            .signal
        }
        SeriesSpec::MacdHist(fast, slow, signal) => {
            macd(
                &closes,
                usize::from(fast),
                usize::from(slow),
                usize::from(signal),
            )
            .hist
        }
        SeriesSpec::BollingerUpper(period, bits) => {
            bollinger(&closes, usize::from(period), f64::from_bits(bits)).upper
        }
        SeriesSpec::BollingerMiddle(period, bits) => {
            bollinger(&closes, usize::from(period), f64::from_bits(bits)).middle
        }
        SeriesSpec::BollingerLower(period, bits) => {
            bollinger(&closes, usize::from(period), f64::from_bits(bits)).lower
        }
        SeriesSpec::Atr(period) => atr(candles, usize::from(period)),
        SeriesSpec::Adx(period) => adx(candles, usize::from(period)),
        SeriesSpec::Vwap => vwap(candles),
        SeriesSpec::DonchianUpper(period) => donchian(candles, usize::from(period)).upper,
        SeriesSpec::DonchianLower(period) => donchian(candles, usize::from(period)).lower,
        SeriesSpec::KeltnerUpper(period, bits) => {
            keltner(candles, usize::from(period), f64::from_bits(bits)).upper
        }
        SeriesSpec::KeltnerLower(period, bits) => {
            keltner(candles, usize::from(period), f64::from_bits(bits)).lower
        }
        SeriesSpec::Cmf(period) => cmf(candles, usize::from(period)),
        SeriesSpec::Mfi(period) => mfi_indicator(candles, usize::from(period)),
        SeriesSpec::Obv => obv(candles),
        SeriesSpec::Cci(period) => cci_trailing(candles, usize::from(period)),
        SeriesSpec::StochK(k_period, d_period) => {
            stochastic(candles, usize::from(k_period), usize::from(d_period)).k
        }
        SeriesSpec::SupertrendDir => supertrend_direction(candles, snapshot),
        SeriesSpec::IchimokuTenkan => ichimoku(candles).tenkan,
        SeriesSpec::IchimokuKijun => ichimoku(candles).kijun,
    }
}

/// Returns the snapshot-backed value for a canonical spec, if it exists.
fn canonical(spec: SeriesSpec, snapshot: Option<&IndicatorSnapshot>) -> Option<Vec<Option<f64>>> {
    let snapshot = snapshot?;
    let two = 2.0_f64.to_bits();
    Some(match spec {
        SeriesSpec::Ema(Column::Close, 20) => snapshot.ema20.clone(),
        SeriesSpec::Ema(Column::Close, 50) => snapshot.ema50.clone(),
        SeriesSpec::Rsi(Column::Close, 14) => snapshot.rsi14.clone(),
        SeriesSpec::Roc(Column::Close, 12) => snapshot.roc12.clone(),
        SeriesSpec::MacdLine(12, 26, 9) => snapshot.macd_line.clone(),
        SeriesSpec::MacdSignal(12, 26, 9) => snapshot.macd_signal.clone(),
        SeriesSpec::MacdHist(12, 26, 9) => snapshot.macd_hist.clone(),
        SeriesSpec::BollingerUpper(20, bits) if bits == two => snapshot.bb_upper.clone(),
        SeriesSpec::BollingerMiddle(20, bits) if bits == two => snapshot.bb_middle.clone(),
        SeriesSpec::BollingerLower(20, bits) if bits == two => snapshot.bb_lower.clone(),
        SeriesSpec::Atr(14) => snapshot.atr14.clone(),
        SeriesSpec::Adx(14) => snapshot.adx14.clone(),
        SeriesSpec::Vwap => snapshot.vwap.clone(),
        SeriesSpec::Sma(Column::Volume, 20) => snapshot.volume_sma20.clone(),
        SeriesSpec::DonchianUpper(20) => snapshot.donchian_upper.clone(),
        SeriesSpec::DonchianLower(20) => snapshot.donchian_lower.clone(),
        SeriesSpec::KeltnerUpper(20, bits) if bits == two => snapshot.keltner_upper.clone(),
        SeriesSpec::KeltnerLower(20, bits) if bits == two => snapshot.keltner_lower.clone(),
        SeriesSpec::Hma(Column::Close, 20) => snapshot.hma20.clone(),
        SeriesSpec::Cmf(20) => snapshot.cmf20.clone(),
        SeriesSpec::Mfi(14) => snapshot.mfi14.clone(),
        SeriesSpec::Obv => snapshot.obv.clone(),
        SeriesSpec::StochK(14, 3) => snapshot.stoch_k.clone(),
        SeriesSpec::IchimokuTenkan => snapshot.ichimoku_tenkan.clone(),
        SeriesSpec::IchimokuKijun => snapshot.ichimoku_kijun.clone(),
        _ => return None,
    })
}

fn column_values(views: &[CandleView], column: Column) -> Vec<f64> {
    views
        .iter()
        .map(|view| match column {
            Column::Open => view.open,
            Column::High => view.high,
            Column::Low => view.low,
            Column::Close => view.close,
            Column::Volume => view.volume,
        })
        .collect()
}

/// CCI with the exact v1 per-bar window method.
///
/// `ap_indicators::momentum::cci` seeds its rolling mean with a running sum;
/// calling it per trailing window (as the v1 evaluator does) keeps the last
/// bits identical to the v1 CCI predicate. The cost is `O(bars × period)`,
/// bounded by the period cap and the dataset length.
fn cci_trailing(candles: &[Candle], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; candles.len()];
    let Some(first) = period.checked_sub(1) else {
        return out;
    };
    for (index, slot) in out.iter_mut().enumerate().skip(first) {
        let start = index + 1 - period;
        let Some(window) = candles.get(start..=index) else {
            continue;
        };
        *slot = cci(window, period).last().copied().flatten();
    }
    out
}

fn supertrend_direction(
    candles: &[Candle],
    snapshot: Option<&IndicatorSnapshot>,
) -> Vec<Option<f64>> {
    let directions = if let Some(snapshot) = snapshot {
        snapshot.supertrend_dir.clone()
    } else {
        supertrend(candles, 10, 3.0).dir
    };
    directions
        .into_iter()
        .map(|direction| {
            direction.map(|direction| match direction {
                TrendDirection::Up => 1.0,
                TrendDirection::Down => -1.0,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn column_specs_hold_ohlcv() {
        let views = vec![CandleView {
            open: 1.0,
            high: 2.0,
            low: 0.5,
            close: 1.5,
            volume: 10.0,
        }];
        assert_eq!(column_values(&views, Column::High), vec![2.0]);
        assert_eq!(column_values(&views, Column::Volume), vec![10.0]);
    }

    #[test]
    fn spec_dedup_is_structural() {
        assert_eq!(
            SeriesSpec::bollinger_upper(20, 2.0),
            SeriesSpec::BollingerUpper(20, 2.0_f64.to_bits())
        );
        assert_ne!(
            SeriesSpec::bollinger_upper(20, 2.0),
            SeriesSpec::bollinger_upper(21, 2.0)
        );
    }
}
