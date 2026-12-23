//! Longer price series for measurements.

use ap_core::types::Candle;

/// `count` bars made of `bars` forwards, then backwards, then forwards again.
///
/// The frozen datasets have at most 3,000 bars and some speed budgets are for
/// more. A bar that is played backwards opens at its close, so prices do not
/// jump where two copies meet, and nothing is rounded. Bar times go on with the
/// interval of the first two bars. Fewer than two bars have no interval and give
/// an empty series.
#[must_use]
pub fn mirrored(bars: &[Candle], count: usize) -> Vec<Candle> {
    let [first, second, ..] = bars else {
        return Vec::new();
    };
    let interval = second.time.duration_since(first.time);
    let mut time = first.time;
    let backwards = bars.iter().rev().map(|bar| Candle {
        open: bar.close,
        close: bar.open,
        ..*bar
    });
    bars.iter()
        .copied()
        .chain(backwards)
        .cycle()
        .take(count)
        .map(|bar| {
            let bar = Candle { time, ..bar };
            time += interval;
            bar
        })
        .collect()
}
