//! Reusable chrome widgets: the status bar, transient toasts, and the help
//! overlay.
//!
//! Every widget here is a pure view over [`crate::state::AppState`]: it reads
//! no clock, performs no I/O, and never mutates state. Text that reaches a
//! terminal edge is measured with the same Unicode width rules ratatui uses
//! (`Span::width`) and cut between characters, so a multibyte message can
//! never panic a render pass.

pub mod chart;
pub mod clipboard;
pub mod clock;
pub mod clock_header;
pub mod cmdline;
pub mod display_modal;
pub mod gauge;
pub mod hd_chart;
pub mod help;
pub mod kill_confirm;
pub mod nav_rail;
pub(crate) mod numfmt;
pub mod orderbook;
pub mod palette;
pub mod price;
pub mod price_matrix;
pub mod spark;
pub mod status;
pub mod strategy_table;
pub mod telemetry;
pub mod telemetry_strip;
pub mod toast;

pub use help::HelpView;
pub use status::{FeedHealth, FeedProvider, FeedStatus, StatusBar, UtcClock};
pub use toast::{MAX_VISIBLE_TOASTS, Toast, ToastSeverity, Toasts};

use ratatui::text::Span;

/// Width of `text` in terminal cells, using ratatui's Unicode width rules.
#[must_use]
pub(crate) fn text_width(text: &str) -> usize {
    Span::raw(text).width()
}

/// Replaces control characters (including newlines and tabs) with a space.
///
/// Status lines, toast rows, and help titles are single-line surfaces; a
/// message carrying a newline from an API error must not break the frame.
#[must_use]
pub(crate) fn sanitize(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Cuts `text` to at most `max` terminal cells, between character boundaries.
///
/// Returns an owned string because the cut point may fall inside a multi-byte
/// character. Zero-width characters at the cut are dropped with it; the result
/// is never wider than `max`.
#[must_use]
pub(crate) fn truncate_to_width(text: &str, max: usize) -> String {
    // Every character is at least one cell wide except combining marks and
    // control characters, so `max` characters is an upper bound on the prefix.
    let mut cut: String = text.chars().take(max).collect();
    while text_width(&cut) > max && cut.pop().is_some() {}
    cut
}

/// Cuts `text` to `max` cells, ending with `…` when anything was removed.
#[must_use]
pub(crate) fn elide(text: &str, max: usize) -> String {
    if text_width(text) <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut cut = truncate_to_width(text, max.saturating_sub(1));
    cut.push('…');
    while text_width(&cut) > max && cut.pop().is_some() {}
    cut
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{elide, sanitize, truncate_to_width};

    #[test]
    fn truncation_counts_cells_not_bytes() {
        assert_eq!(truncate_to_width("abcdef", 3), "abc");
        assert_eq!(truncate_to_width("abc", 10), "abc");

        // Each CJK character occupies two cells, so three cells hold one.
        let wide = "日本語";
        let cut = truncate_to_width(wide, 3);
        assert_eq!(cut, "日");
        assert!(cut.len() > 1, "the cut must keep whole characters");

        // Never wider than the budget, even when the budget lands mid-glyph.
        let text = "日本語テスト";
        for budget in 0..12usize {
            let cut = truncate_to_width(text, budget);
            assert!(super::text_width(&cut) <= budget, "budget {budget}");
            assert!(
                text.starts_with(&cut) || cut.is_empty(),
                "the cut must be a prefix of the source"
            );
        }
    }

    #[test]
    fn elision_adds_a_single_cell_ellipsis_only_when_it_cuts() {
        assert_eq!(elide("short", 10), "short");
        assert_eq!(elide("abcdef", 4), "abc…");
        assert!(super::text_width(&elide("abcdef", 4)) <= 4);
        assert_eq!(elide("anything", 0), "");
        assert_eq!(elide("日本語", 3), "日…");
    }

    #[test]
    fn control_characters_never_reach_a_single_line_surface() {
        assert_eq!(sanitize("a\nb\tc"), "a b c");
        assert_eq!(sanitize("ready"), "ready");
    }
}
