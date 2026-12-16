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
pub mod ticket_modal;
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

/// Removes ANSI/ECMA-48 escape sequences (CSI, OSC, DCS/SOS/PM/APC strings,
/// and two-byte `ESC` commands) plus C1 control characters from untrusted text.
///
/// Market symbols and feed messages arrive from outside the process; a raw
/// `ESC [ 31 m` or `ESC ] 0 ; title BEL` must never reach the terminal.
#[must_use]
pub(crate) fn strip_escape_sequences(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut stripped = String::with_capacity(text.len());
    let mut index = 0;
    while let Some(&character) = characters.get(index) {
        match character {
            '\u{1b}' => match characters.get(index + 1).copied() {
                Some('[') => index = skip_csi(&characters, index + 2),
                Some(']') => index = skip_osc(&characters, index + 2),
                Some('P' | 'X' | '^' | '_') => {
                    index = skip_st_string(&characters, index + 2);
                }
                Some(_) => index += 2,
                None => index += 1,
            },
            '\u{9b}' => index = skip_csi(&characters, index + 1),
            '\u{9d}' => index = skip_osc(&characters, index + 1),
            '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => {
                index = skip_st_string(&characters, index + 1);
            }
            '\u{80}'..='\u{9f}' => index += 1,
            _ => {
                stripped.push(character);
                index += 1;
            }
        }
    }
    stripped
}

/// Skips the body and final byte of a CSI sequence (`ESC [` or C1 CSI).
fn skip_csi(characters: &[char], mut index: usize) -> usize {
    while let Some(&character) = characters.get(index) {
        match character {
            '\u{20}'..='\u{3f}' => index += 1,
            '\u{40}'..='\u{7e}' => return index + 1,
            _ => return index,
        }
    }
    index
}

/// Skips an OSC string up to BEL, ST (`ESC \`), or C1 ST.
fn skip_osc(characters: &[char], mut index: usize) -> usize {
    while let Some(&character) = characters.get(index) {
        match character {
            '\u{7}' | '\u{9c}' => return index + 1,
            '\u{1b}' if characters.get(index + 1) == Some(&'\\') => return index + 2,
            _ => index += 1,
        }
    }
    index
}

/// Skips a DCS/SOS/PM/APC string up to ST (`ESC \`) or C1 ST.
fn skip_st_string(characters: &[char], mut index: usize) -> usize {
    while let Some(&character) = characters.get(index) {
        match character {
            '\u{9c}' => return index + 1,
            '\u{1b}' if characters.get(index + 1) == Some(&'\\') => return index + 2,
            _ => index += 1,
        }
    }
    index
}

/// Replaces control characters (including newlines and tabs) with a space
/// after stripping any complete terminal escape sequences.
///
/// Status lines, toast rows, and help titles are single-line surfaces; a
/// message carrying a newline or an ANSI sequence from an API error must not
/// break or hijack the frame.
#[must_use]
pub(crate) fn sanitize(text: &str) -> String {
    strip_escape_sequences(text)
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Width of one character in terminal cells, without allocating.
fn char_width(character: char) -> usize {
    let mut buffer = [0u8; 4];
    text_width(character.encode_utf8(&mut buffer))
}

/// Word-wraps `text` into lines of at most `width` terminal cells.
///
/// Breaks between words where it can and inside a word when a single token
/// (a file path, a URL) is wider than a whole line. Runs of whitespace collapse
/// to one space between words; a width of zero yields no lines.
#[must_use]
pub(crate) fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_width = 0usize;

    for word in text.split_whitespace() {
        let word_width = text_width(word);
        let gap = usize::from(!current.is_empty());
        if current_width + gap + word_width <= width {
            if gap == 1 {
                current.push(' ');
            }
            current.push_str(word);
            current_width += gap + word_width;
            continue;
        }
        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            current_width = 0;
        }
        if word_width <= width {
            current.push_str(word);
            current_width = word_width;
            continue;
        }
        // The token is wider than a line: cut it between characters.
        let mut chunk = String::new();
        let mut chunk_width = 0usize;
        for character in word.chars() {
            let width_of_character = char_width(character);
            if chunk_width + width_of_character > width && !chunk.is_empty() {
                lines.push(std::mem::take(&mut chunk));
                chunk_width = 0;
            }
            chunk.push(character);
            chunk_width += width_of_character;
        }
        if !chunk.is_empty() {
            current = chunk;
            current_width = chunk_width;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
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

    use super::{elide, sanitize, truncate_to_width, wrap_text};

    #[test]
    fn wrapping_breaks_at_words_and_inside_long_tokens() {
        assert_eq!(wrap_text("short message", 20), vec!["short message"]);
        assert_eq!(
            wrap_text("STOPPED NOTHING: algopal kill halt", 16),
            vec!["STOPPED NOTHING:", "algopal kill", "halt"]
        );

        // A single path longer than a line is broken between characters, never
        // dropped, and every row fits the budget.
        let path = "\"C:/Users/samue/.algopal-audit/agents/tui/ledger.sqlite\"";
        let wrapped = wrap_text(path, 12);
        assert_eq!(wrapped.concat(), path);
        assert!(wrapped.iter().all(|line| super::text_width(line) <= 12));

        // Wide characters are measured in cells, not characters.
        let wide = wrap_text("日本語テスト", 5);
        assert_eq!(wide, vec!["日本", "語テ", "スト"]);
        assert!(wide.iter().all(|line| super::text_width(line) <= 5));

        assert!(wrap_text("ignored", 0).is_empty());
        assert!(wrap_text("   ", 10).is_empty());
    }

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
