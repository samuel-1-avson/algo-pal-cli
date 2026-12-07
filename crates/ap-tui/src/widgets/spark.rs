//! Sparklines and density tapes.
//!
//! Ports `renderSparkline` from `lib/terminal/ascii-chart.ts` and
//! `renderDensitySparkTape` from `lib/terminal/ascii-telemetry.ts`. Both are
//! single-line strings: the sparkline scales each value into the glyph ramp by
//! truncation, while the tape reuses the four-shade telemetry density ramp and
//! left-pads a short history with the lightest glyph.

/// Eight-level Unicode block ramp, lightest first.
pub const UNICODE_SPARK_GLYPHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Five-level strict ASCII ramp, lightest first.
pub const STRICT_ASCII_SPARK_GLYPHS: [char; 5] = ['_', '.', '-', '^', '#'];

/// Renders a sparkline, one glyph per value.
///
/// An empty series is an empty string. The index is
/// `floor((value - min) / (max - min) * levels)`, clamped to the last glyph;
/// a flat series divides by one, so every value lands on the lightest glyph.
#[must_use]
#[allow(clippy::float_cmp)] // `max - min === 0` is the reference's exact check
#[allow(clippy::cast_precision_loss)] // the ramp has five or eight cells
pub fn render_sparkline(values: &[f64], strict_ascii: bool) -> String {
    if values.is_empty() {
        return String::new();
    }
    let glyphs: &[char] = if strict_ascii {
        &STRICT_ASCII_SPARK_GLYPHS
    } else {
        &UNICODE_SPARK_GLYPHS
    };
    let minimum = values.iter().copied().fold(f64::INFINITY, f64::min);
    let maximum = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let raw_range = maximum - minimum;
    let range = if raw_range == 0.0 { 1.0 } else { raw_range };

    values
        .iter()
        .map(|value| {
            let index = super::numfmt::floor_index((value - minimum) / range * glyphs.len() as f64);
            glyphs[index.min(glyphs.len() - 1)]
        })
        .collect()
}

/// Renders a rolling density tape exactly `width` cells wide.
///
/// The width is clamped to `[4, 48]`; only the most recent `width` samples are
/// shown, and a shorter history is left-padded with the lightest density glyph.
/// A non-finite or non-positive `max` is treated as one.
#[must_use]
pub fn render_density_spark_tape(
    values: &[f64],
    max: f64,
    width: usize,
    strict_ascii: bool,
) -> String {
    let safe_width = width.clamp(4, 48);
    let empty = if strict_ascii {
        super::gauge::STRICT_ASCII_DENSITY_RAMP[0]
    } else {
        super::gauge::UNICODE_DENSITY_RAMP[0]
    };
    let safe_max = if max.is_finite() && max > 0.0 {
        max
    } else {
        1.0
    };
    let start = values.len().saturating_sub(safe_width);
    let recent = &values[start..];
    let mut tape = String::with_capacity(safe_width);
    for _ in recent.len()..safe_width {
        tape.push(empty);
    }
    for value in recent {
        tape.push(super::gauge::value_to_density_char(
            value / safe_max,
            strict_ascii,
        ));
    }
    tape
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{render_density_spark_tape, render_sparkline};

    #[test]
    fn sparkline_scales_each_value_into_the_ramp() {
        assert_eq!(render_sparkline(&[], false), "");
        assert_eq!(render_sparkline(&[1.0, 2.0, 3.0, 4.0], false), "▁▃▆█");
        assert_eq!(render_sparkline(&[1.0, 2.0, 3.0, 4.0], true), "_.^#");
        assert_eq!(render_sparkline(&[7.0, 7.0], false), "▁▁");
    }

    #[test]
    fn density_tape_pads_short_histories_to_the_exact_width() {
        assert_eq!(
            render_density_spark_tape(&[0.1, 0.25, 0.5, 0.75, 0.95, 0.3, 0.6], 1.0, 16, false),
            "░░░░░░░░░░▒▓██▒▓"
        );
        assert_eq!(
            render_density_spark_tape(&[0.2, 0.4, 0.8], 1.0, 8, true),
            "......:@"
        );
        assert_eq!(render_density_spark_tape(&[], 0.0, 4, false), "░░░░");
    }
}
