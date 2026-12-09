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
    Some(clamp_correlation(if denominator > 0.0 {
        numerator / denominator
    } else {
        0.0
    }))
}

/// Clamps a finite correlation coefficient to the closed interval `[-1, 1]`.
///
/// Rounding can leave a perfectly collinear pair a few ulps outside the
/// interval (`1.0000000000000009`), which callers that treat the coefficient as
/// a bounded score must never see. Non-finite values pass through unchanged:
/// folding a `NaN` or an infinity into `1.0` would hide an overflow instead of
/// reporting it.
#[must_use]
pub(crate) fn clamp_correlation(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        value
    }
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

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp)]

    use super::clamp_correlation;

    #[test]
    fn clamp_correlation_bounds_finite_values() {
        assert_eq!(clamp_correlation(1.000_000_000_000_000_2), 1.0);
        assert_eq!(clamp_correlation(-1.0 - f64::EPSILON), -1.0);
        assert_eq!(clamp_correlation(0.25), 0.25);
    }

    #[test]
    fn clamp_correlation_leaves_non_finite_values_alone() {
        assert!(clamp_correlation(f64::NAN).is_nan());
        assert_eq!(clamp_correlation(f64::INFINITY), f64::INFINITY);
        assert_eq!(clamp_correlation(f64::NEG_INFINITY), f64::NEG_INFINITY);
    }
}
