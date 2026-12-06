//! Statistical indicators: Pearson correlation and log returns.
//!
//! Parity source: `lib/quant/indicators.ts`. Both functions are pure summaries
//! of the supplied series; they never read the clock, the filesystem, or the
//! network, and they use `f64` only for statistics.

use num_traits::ToPrimitive;

/// Pearson correlation of the common tail of two series.
///
/// Mirrors `calcPearsonCorrelation`: the shorter series sets the length, the
/// last `n` values of each series are aligned, and fewer than five aligned
/// observations yields `None`. A zero denominator (a flat series) yields
/// `Some(0.0)`, matching the reference.
#[must_use]
pub fn pearson_correlation(first: &[f64], second: &[f64]) -> Option<f64> {
    let n = first.len().min(second.len());
    if n < 5 {
        return None;
    }

    let xs = &first[first.len() - n..];
    let ys = &second[second.len() - n..];
    let n_f = n.to_f64().unwrap_or(f64::NAN);

    let mut sum_x = 0.0;
    let mut sum_y = 0.0;
    for (&x, &y) in xs.iter().zip(ys) {
        sum_x += x;
        sum_y += y;
    }
    let mean_x = sum_x / n_f;
    let mean_y = sum_y / n_f;

    let mut numerator = 0.0;
    let mut sum_squared_x = 0.0;
    let mut sum_squared_y = 0.0;
    for (&x, &y) in xs.iter().zip(ys) {
        let dx = x - mean_x;
        let dy = y - mean_y;
        numerator += dx * dy;
        sum_squared_x += dx * dx;
        sum_squared_y += dy * dy;
    }

    let denominator = (sum_squared_x * sum_squared_y).sqrt();
    Some(if denominator > 0.0 {
        numerator / denominator
    } else {
        0.0
    })
}

/// Natural-log returns of consecutive closes.
///
/// One return per adjacent pair whose two closes are strictly positive;
/// non-positive ratios are skipped rather than replaced, matching the
/// reference. A strictly positive series therefore produces `n - 1` values.
#[must_use]
pub fn log_returns(closes: &[f64]) -> Vec<f64> {
    let mut returns = Vec::with_capacity(closes.len().saturating_sub(1));
    for pair in closes.windows(2) {
        if pair[0] > 0.0 && pair[1] > 0.0 {
            returns.push((pair[1] / pair[0]).ln());
        }
    }
    returns
}
