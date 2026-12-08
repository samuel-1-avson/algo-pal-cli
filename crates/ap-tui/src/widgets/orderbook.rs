//! Order-book depth model: cumulative bid/ask volume, spread in basis points
//! and the `%B/%S` imbalance gauge.
//!
//! Everything here is display maths over already-validated levels: prices and
//! quantities arrive as display doubles from `Price`/`Qty`, and no value from
//! this module ever reaches an order, ledger or risk path.
//!
//! Pure functions only: no clocks, no I/O, no panics.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

/// One aggregated price level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DepthLevel {
    /// Level price.
    pub price: f64,
    /// Resting size at the level.
    pub qty: f64,
}

/// Cumulative depth for both sides of one book.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DepthModel {
    /// Bid levels, best first.
    pub bids: Vec<DepthLevel>,
    /// Ask levels, best first.
    pub asks: Vec<DepthLevel>,
    /// Cumulative bid size per level (same order as `bids`).
    pub cum_bids: Vec<f64>,
    /// Cumulative ask size per level (same order as `asks`).
    pub cum_asks: Vec<f64>,
    /// Largest cumulative value on either side, `>= 1e-9`.
    pub max_cum: f64,
    /// Total resting bid size.
    pub bid_total: f64,
    /// Total resting ask size.
    pub ask_total: f64,
    /// Best-ask minus best-bid; zero when either side is empty.
    pub spread: f64,
    /// Spread in basis points of the mid price; zero when it cannot be computed.
    pub spread_bps: f64,
    /// Bid share of the visible book in `[0, 100]`; 50 when the book is empty.
    pub bid_pct: f64,
}

impl DepthModel {
    /// Ask share of the visible book in `[0, 100]`.
    #[must_use]
    pub fn ask_pct(&self) -> f64 {
        100.0 - self.bid_pct
    }

    /// Fraction of `max_cum` held by cumulative bid size `index`.
    #[must_use]
    pub fn bid_fill(&self, index: usize) -> f64 {
        self.cum_bids
            .get(index)
            .map_or(0.0, |cum| (cum / self.max_cum).clamp(0.0, 1.0))
    }

    /// Fraction of `max_cum` held by cumulative ask size `index`.
    #[must_use]
    pub fn ask_fill(&self, index: usize) -> f64 {
        self.cum_asks
            .get(index)
            .map_or(0.0, |cum| (cum / self.max_cum).clamp(0.0, 1.0))
    }
}

fn cumulative(levels: &[DepthLevel]) -> Vec<f64> {
    let mut running = 0.0;
    levels
        .iter()
        .map(|level| {
            running += level.qty.max(0.0);
            running
        })
        .collect()
}

/// Builds the cumulative model. Levels are used in the order given, so callers
/// pass bids and asks already sorted best-first.
#[must_use]
pub fn build_depth_model(bids: &[DepthLevel], asks: &[DepthLevel]) -> DepthModel {
    let cum_bids = cumulative(bids);
    let cum_asks = cumulative(asks);
    let bid_total = cum_bids.last().copied().unwrap_or(0.0);
    let ask_total = cum_asks.last().copied().unwrap_or(0.0);
    let max_cum = bid_total.max(ask_total).max(1e-9);
    let visible = bid_total + ask_total;
    let bid_pct = if visible > 0.0 {
        bid_total / visible * 100.0
    } else {
        50.0
    };
    let (spread, spread_bps) = match (bids.first(), asks.first()) {
        (Some(best_bid), Some(best_ask)) if best_ask.price >= best_bid.price => {
            let diff = best_ask.price - best_bid.price;
            let mid = f64::midpoint(best_ask.price, best_bid.price);
            let bps = if mid > 0.0 {
                diff / mid * 10_000.0
            } else {
                0.0
            };
            (diff, bps)
        }
        _ => (0.0, 0.0),
    };

    DepthModel {
        bids: bids.to_vec(),
        asks: asks.to_vec(),
        cum_bids,
        cum_asks,
        max_cum,
        bid_total,
        ask_total,
        spread,
        spread_bps,
        bid_pct,
    }
}

/// Renders a proportional bar of `width` cells: filled blocks for `fill`, then
/// light shade for the remainder.
#[must_use]
pub fn cumulative_bar(fill: f64, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let clamped = if fill.is_finite() {
        fill.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = (clamped * width as f64).round() as usize;
    let filled = filled.min(width);
    let mut bar = String::with_capacity(width);
    bar.extend(std::iter::repeat_n('█', filled));
    bar.extend(std::iter::repeat_n('░', width - filled));
    bar
}

/// One-line spread and imbalance summary, e.g.
/// `SPREAD 0.1000 · 8.7 bps · IMB B 62% / A 38%`.
#[must_use]
pub fn summary_text(model: &DepthModel) -> String {
    if model.bids.is_empty() && model.asks.is_empty() {
        return "SPREAD -- · -- bps · IMB --".to_owned();
    }
    format!(
        "SPREAD {:.4} · {:.1} bps · IMB B {:.0}% / A {:.0}%",
        model.spread,
        model.spread_bps,
        model.bid_pct,
        model.ask_pct()
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]

    use super::*;

    fn levels(pairs: &[(f64, f64)]) -> Vec<DepthLevel> {
        pairs
            .iter()
            .map(|&(price, qty)| DepthLevel { price, qty })
            .collect()
    }

    #[test]
    fn cumulative_depth_is_monotonic_and_totals_the_book() {
        let bids = levels(&[(100.0, 2.0), (99.5, 3.0), (99.0, 5.0)]);
        let asks = levels(&[(100.5, 4.0), (101.0, 6.0)]);
        let model = build_depth_model(&bids, &asks);
        assert_eq!(model.cum_bids, vec![2.0, 5.0, 10.0]);
        assert_eq!(model.cum_asks, vec![4.0, 10.0]);
        assert_eq!(model.bid_total, 10.0);
        assert_eq!(model.ask_total, 10.0);
        assert_eq!(model.max_cum, 10.0);
        assert!((model.bid_fill(2) - 1.0).abs() < 1e-12);
        assert!((model.ask_fill(0) - 0.4).abs() < 1e-12);
    }

    #[test]
    fn imbalance_is_fifty_fifty_for_equal_sides_and_leans_with_size() {
        let equal = build_depth_model(&levels(&[(100.0, 5.0)]), &levels(&[(100.5, 5.0)]));
        assert!((equal.bid_pct - 50.0).abs() < 1e-9);
        let heavy_bid = build_depth_model(&levels(&[(100.0, 9.0)]), &levels(&[(100.5, 1.0)]));
        assert!((heavy_bid.bid_pct - 90.0).abs() < 1e-9);
        assert!((heavy_bid.ask_pct() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn spread_reports_absolute_and_basis_points() {
        let model = build_depth_model(&levels(&[(100.0, 1.0)]), &levels(&[(100.5, 1.0)]));
        assert!((model.spread - 0.5).abs() < 1e-9);
        // 0.5 / 100.25 * 10_000 = 49.875...
        assert!((model.spread_bps - 49.875_311_7).abs() < 1e-3);
    }

    #[test]
    fn empty_and_crossed_books_fail_soft() {
        let empty = build_depth_model(&[], &[]);
        assert_eq!(empty.bid_pct, 50.0);
        assert_eq!(empty.spread, 0.0);
        assert!(summary_text(&empty).contains("SPREAD --"));
        let crossed = build_depth_model(&levels(&[(101.0, 1.0)]), &levels(&[(100.0, 1.0)]));
        assert_eq!(crossed.spread, 0.0, "a crossed book reports no spread");
        assert_eq!(crossed.spread_bps, 0.0);
    }

    #[test]
    fn bars_are_exact_width_and_clamped() {
        assert_eq!(cumulative_bar(1.0, 5), "█████");
        assert_eq!(cumulative_bar(0.0, 5), "░░░░░");
        assert_eq!(cumulative_bar(0.5, 4), "██░░");
        assert_eq!(cumulative_bar(f64::NAN, 3), "░░░");
        assert_eq!(cumulative_bar(2.0, 3), "███");
        assert_eq!(cumulative_bar(0.5, 0), "");
    }
}
