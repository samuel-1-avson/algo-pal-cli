//! Density gauges for utilisation readouts.
//!
//! Ports `valueToDensityChar` and `renderDensityGauge` from
//! `lib/terminal/ascii-telemetry.ts`: a fixed-width bar where filled cells use
//! the densest ramp glyph, the frontier cell transitions through the middle
//! shades, and empty cells use the lightest glyph.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]
// Gauges convert their 4..=32 cell width to f64 for the reference's ratio math.
#![allow(clippy::cast_precision_loss)]

/// Densest-to-lightest ramp for Unicode terminals.
pub const UNICODE_DENSITY_RAMP: [char; 4] = ['░', '▒', '▓', '█'];

/// Densest-to-lightest ramp for strict ASCII terminals.
pub const STRICT_ASCII_DENSITY_RAMP: [char; 4] = ['.', ':', '#', '@'];

/// Maps a normalised ratio in `[0, 1]` to a single density glyph.
///
/// `░` covers `[0, 0.25)`, `▒` `[0.25, 0.5)`, `▓` `[0.5, 0.75)` and `█`
/// `[0.75, 1]`; strict ASCII uses `. : # @`. A non-finite ratio is treated as
/// zero, and a non-positive ratio returns the lightest glyph.
#[must_use]
pub fn value_to_density_char(ratio: f64, strict_ascii: bool) -> char {
    let ramp = if strict_ascii {
        STRICT_ASCII_DENSITY_RAMP
    } else {
        UNICODE_DENSITY_RAMP
    };
    let clamped = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if clamped <= 0.0 {
        return ramp[0];
    }
    let index = super::numfmt::floor_index(clamped * ramp.len() as f64);
    ramp[index.min(ramp.len() - 1)]
}

/// Renders a fixed-width density gauge such as `████▓░░░░░`.
///
/// The width is clamped to `[4, 32]`. Filled cells use the densest glyph, a
/// remaining fraction above `0.05` of a cell is shown with the matching
/// intermediate glyph, and the rest uses the lightest glyph. A non-finite or
/// non-positive `max` reads as an empty gauge.
#[must_use]
pub fn render_density_gauge(value: f64, max: f64, width: usize, strict_ascii: bool) -> String {
    let safe_width = width.clamp(4, 32);
    let ramp = if strict_ascii {
        STRICT_ASCII_DENSITY_RAMP
    } else {
        UNICODE_DENSITY_RAMP
    };
    let empty = ramp[0];
    let full = ramp[ramp.len() - 1];

    let ratio = if !value.is_finite() || !max.is_finite() || max <= 0.0 {
        0.0
    } else {
        (value / max).clamp(0.0, 1.0)
    };

    let scaled = ratio * safe_width as f64;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let full_cells = scaled.floor() as usize;
    let remainder = scaled - scaled.floor();

    let mut gauge = String::with_capacity(safe_width);
    for index in 0..safe_width {
        if index < full_cells {
            gauge.push(full);
        } else if index == full_cells && remainder > 0.05 {
            let sub_index = super::numfmt::ceil_index(remainder * (ramp.len() - 1) as f64)
                .clamp(1, ramp.len() - 1);
            gauge.push(ramp[sub_index]);
        } else {
            gauge.push(empty);
        }
    }
    gauge
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{render_density_gauge, value_to_density_char};

    #[test]
    fn density_characters_cover_the_four_shades() {
        assert_eq!(value_to_density_char(0.0, false), '░');
        assert_eq!(value_to_density_char(0.24, false), '░');
        assert_eq!(value_to_density_char(0.25, false), '▒');
        assert_eq!(value_to_density_char(0.5, false), '▓');
        assert_eq!(value_to_density_char(0.75, false), '█');
        assert_eq!(value_to_density_char(1.0, false), '█');
        assert_eq!(value_to_density_char(f64::NAN, false), '░');
        assert_eq!(value_to_density_char(0.8, true), '@');
    }

    #[test]
    fn gauge_matches_the_reference_shapes() {
        assert_eq!(render_density_gauge(0.42, 1.0, 10, false), "████▒░░░░░");
        assert_eq!(
            render_density_gauge(0.87, 1.0, 16, true),
            "@@@@@@@@@@@@@@.."
        );
        assert_eq!(render_density_gauge(5.0, 10.0, 4, false), "██░░");
        assert_eq!(render_density_gauge(0.0, 0.0, 10, false), "░░░░░░░░░░");
        assert_eq!(render_density_gauge(1.0, -1.0, 10, false), "░░░░░░░░░░");
    }
}
