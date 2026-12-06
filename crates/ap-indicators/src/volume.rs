//! Volume indicators: VWAP, OBV, MFI, and CMF.
//!
//! Parity source: `lib/quant/indicators.ts`. Every function is strictly causal:
//! output index `i` uses only inputs `[0..=i]`. Volume and price inputs are
//! converted once through [`CandleView`]; the math stays in `f64` because these
//! are dimensionless signals, never order or ledger amounts.

use ap_core::types::Candle;

use crate::CandleView;

/// Volume-weighted average price.
///
/// This is the reference's cumulative, series-anchored form: every bar updates
/// one running price-volume and volume total, a non-positive volume counts as
/// one unit, and the first bar therefore already has a value. Session anchoring
/// and zero-volume skipping are the Phase 3 corrected-mode behavior (DV-03),
/// not this parity function.
#[must_use]
pub fn vwap(candles: &[Candle]) -> Vec<Option<f64>> {
    let views = CandleView::series(candles);
    let mut out = Vec::with_capacity(views.len());
    let mut cumulative_price_volume = 0.0;
    let mut cumulative_volume = 0.0;

    for view in &views {
        let typical = (view.high + view.low + view.close) / 3.0;
        let volume = if view.volume > 0.0 { view.volume } else { 1.0 };
        cumulative_price_volume += typical * volume;
        cumulative_volume += volume;
        out.push(Some(if cumulative_volume > 0.0 {
            cumulative_price_volume / cumulative_volume
        } else {
            view.close
        }));
    }

    out
}

/// On-Balance Volume.
///
/// The first bar is `0.0`; each later bar adds its volume on an up close and
/// subtracts it on a down close, holding on an unchanged close.
#[must_use]
pub fn obv(candles: &[Candle]) -> Vec<Option<f64>> {
    let views = CandleView::series(candles);
    let mut out = vec![None; views.len()];
    if views.is_empty() {
        return out;
    }

    let mut running = 0.0;
    out[0] = Some(running);
    for (index, pair) in views.windows(2).enumerate() {
        if pair[1].close > pair[0].close {
            running += pair[1].volume;
        } else if pair[1].close < pair[0].close {
            running -= pair[1].volume;
        }
        out[index + 1] = Some(running);
    }

    out
}

/// Money Flow Index over a rolling `period` window.
///
/// Each bar's money flow is its typical price times non-negative volume. A bar
/// counts as positive when its typical price is at least the previous bar's,
/// so the comparison uses `j - 1`, exactly like the reference. The first value
/// lands at index `period`; a zero negative flow yields `100.0`.
#[must_use]
pub fn mfi(candles: &[Candle], period: usize) -> Vec<Option<f64>> {
    let views = CandleView::series(candles);
    let mut out = vec![None; views.len()];
    if period == 0 || views.len() <= period {
        return out;
    }

    let typical: Vec<f64> = views
        .iter()
        .map(|view| (view.high + view.low + view.close) / 3.0)
        .collect();
    let money_flow: Vec<f64> = views
        .iter()
        .zip(&typical)
        .map(|(view, typical)| typical * view.volume.max(0.0))
        .collect();

    for (index, slot) in out.iter_mut().enumerate().skip(period) {
        let start = index + 1 - period;
        let mut positive = 0.0;
        let mut negative = 0.0;
        for offset in start..=index {
            if typical[offset] >= typical[offset - 1] {
                positive += money_flow[offset];
            } else {
                negative += money_flow[offset];
            }
        }
        *slot = Some(if is_zero(negative) {
            100.0
        } else {
            100.0 - 100.0 / (1.0 + positive / negative)
        });
    }

    out
}

/// Chaikin Money Flow over a rolling `period` window.
///
/// The money-flow multiplier is the close location inside the bar range,
/// normalized to `-1..=1`; a zero range contributes a zero multiplier. The
/// output is the volume-weighted multiplier sum divided by the window volume,
/// or `0.0` when the window has no volume.
#[must_use]
pub fn cmf(candles: &[Candle], period: usize) -> Vec<Option<f64>> {
    let views = CandleView::series(candles);
    let mut out = vec![None; views.len()];
    if period == 0 || views.len() < period {
        return out;
    }

    for index in (period - 1)..views.len() {
        let start = index + 1 - period;
        let mut money_flow_volume = 0.0;
        let mut volume_sum = 0.0;
        for view in &views[start..=index] {
            let range = view.high - view.low;
            let multiplier = if range > 0.0 {
                ((view.close - view.low) - (view.high - view.close)) / range
            } else {
                0.0
            };
            money_flow_volume += multiplier * view.volume;
            volume_sum += view.volume;
        }
        out[index] = Some(if volume_sum > 0.0 {
            money_flow_volume / volume_sum
        } else {
            0.0
        });
    }

    out
}

/// Exact zero test mirroring the reference's `=== 0` checks.
///
/// An epsilon comparison would change the index of a series whose negative
/// flow is nonzero but tiny, so the exact comparison is deliberate.
#[allow(clippy::float_cmp)]
fn is_zero(value: f64) -> bool {
    value == 0.0
}
