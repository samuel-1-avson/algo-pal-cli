//! The optional three-row block-clock header (`:header clock`).
//!
//! Shown only at ≥ 160×44 when requested. Left: the `QUANT//OS` compact
//! wordmark (`renderCompactAsciiLogo`). Right: the UTC and venue clocks in
//! the compact block font (`renderCompactBlockTime`) with their labels and
//! the session tag. The venue digits take the session colour, and the tag
//! spells the status out, so colour is never the only signal.
//!
//! ```text
//!  ▄▀▀▄ █  █ ▄▀▀▄ █▄ █ ▀█▀ ╱╱ ▄▀▀▄ ▄▀▀▀        UTC     ▄█  ▄▄█ ▄ ▀▀█ ▀▀█   NY      █▀█ █▀▀ ▄ ▀▀█ ▀▀█
//!  █  █ █  █ █▀▀█ █ ▀█  █ ╱╱  █  █ ▀▀▀▄        Jul 15   █  ▀▀█    ▀█ █▀▀   ● OPEN  █ █ ▀▀█    ▀█ █▀▀
//!   ▀▄█  ▀▀  █  █ █  █  █╱╱    ▀▀  ▀▀▀         Wed     ▄█▄ ▄▄█ ▀ ▄▄█ █▄▄   Jul 15  █▄█ ▄▄█ ▀ ▄▄█ █▄▄
//! ```

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]

use std::sync::LazyLock;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::AppState;
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::clock::{ClockTimeParts, MarketSessionStatus, compact_block_rows};
use crate::widgets::text_width;

/// Width of the label column beside each block clock.
const LABEL_WIDTH: usize = 8;

/// The block-glyph wordmark, padded to a uniform width.
static UNICODE_LOGO: LazyLock<[String; 3]> = LazyLock::new(|| {
    pad_rows([
        " ▄▀▀▄ █  █ ▄▀▀▄ █▄ █ ▀█▀ ╱╱ ▄▀▀▄ ▄▀▀▀",
        " █  █ █  █ █▀▀█ █ ▀█  █ ╱╱  █  █ ▀▀▀▄",
        "  ▀▄█  ▀▀  █  █ █  █  █╱╱    ▀▀  ▀▀▀ ",
    ])
});

/// The 7-bit wordmark. `~` stands for a backslash so the table needs no
/// escapes; it is swapped once at first use.
static ASCII_LOGO: LazyLock<[String; 3]> = LazyLock::new(|| {
    pad_rows(
        [
            "  ___  _   _   _   _  _ _____ //  ___  ___ ",
            " / _ ~| | | | /_~ | ~| |_   _/// / _ ~/ __|",
            " ~__~_~~___//_/ ~_~_|~_| |_| //  ~___/|___/",
        ]
        .map(|row| row.replace('~', "\u{5c}")),
    )
});

fn pad_rows<S: AsRef<str>>(rows: [S; 3]) -> [String; 3] {
    let width = rows
        .iter()
        .map(|row| text_width(row.as_ref()))
        .max()
        .unwrap_or(0);
    rows.map(|row| {
        let row = row.as_ref();
        format!("{row}{}", " ".repeat(width - text_width(row)))
    })
}

/// The compact wordmark rows (`renderCompactAsciiLogo`), uniform width.
#[must_use]
pub fn compact_logo_rows(strict_ascii: bool) -> &'static [String; 3] {
    if strict_ascii {
        &ASCII_LOGO
    } else {
        &UNICODE_LOGO
    }
}

/// One labelled block clock: label column plus digit rows.
struct ClockBlock {
    labels: [String; 3],
    digits: [String; 3],
    label_style: [Style; 3],
    digit_style: Style,
}

impl ClockBlock {
    fn width(&self) -> usize {
        LABEL_WIDTH + text_width(&self.digits[0])
    }
}

/// `Jul 15` from `Wed, Jul 15 2026`.
fn month_day(parts: &ClockTimeParts) -> String {
    parts
        .date_label
        .split(", ")
        .nth(1)
        .and_then(|rest| rest.rsplit_once(' '))
        .map_or_else(String::new, |(month_day, _)| month_day.to_owned())
}

/// `Wed` from `Wed, Jul 15 2026`.
fn weekday(parts: &ClockTimeParts) -> String {
    parts
        .date_label
        .split(',')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Draws the header into `area` (three rows).
pub fn render(frame: &mut Frame<'_>, area: Rect, state: &AppState, theme: &ResolvedTheme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let lines = lines(state, area.width, theme);
    frame.render_widget(Paragraph::new(lines).style(theme.surface_alt_style()), area);
}

/// Builds the three header rows at exactly `width` cells or fewer. Pure.
#[must_use]
pub fn lines(state: &AppState, width: u16, theme: &ResolvedTheme) -> Vec<Line<'static>> {
    let width = usize::from(width);
    let chrome = state.chrome();
    let ascii = chrome.ascii;
    let muted = theme.style(ColorRole::Muted);
    let bright = theme.bright_style().add_modifier(Modifier::BOLD);

    let reading = chrome
        .clock
        .as_ref()
        .filter(|reading| reading.venue == chrome.venue);
    let utc = ClockBlock {
        labels: reading.map_or_else(
            || ["UTC".to_owned(), "--".to_owned(), String::new()],
            |reading| {
                [
                    "UTC".to_owned(),
                    month_day(&reading.utc),
                    weekday(&reading.utc),
                ]
            },
        ),
        digits: compact_block_rows(
            &reading.map_or_else(|| "--:--".to_owned(), |reading| reading.utc.hhmm()),
            ascii,
        ),
        label_style: [bright, muted, muted],
        digit_style: bright,
    };
    let (session_text, session_role) =
        reading.map_or(("◌ SYNC".to_owned(), ColorRole::Muted), |reading| {
            let (glyph, role) = match reading.session.status {
                MarketSessionStatus::Open => ("●", ColorRole::Up),
                MarketSessionStatus::PreMarket => ("◐", ColorRole::Warn),
                MarketSessionStatus::AfterHours => ("◑", ColorRole::Warn),
                _ => ("○", ColorRole::Muted),
            };
            (
                format!("{glyph} {}", reading.session.status.short_label()),
                role,
            )
        });
    let venue = ClockBlock {
        labels: [
            chrome.venue.short_code().to_owned(),
            session_text,
            reading.map_or_else(String::new, |reading| month_day(&reading.local)),
        ],
        digits: compact_block_rows(
            &reading.map_or_else(|| "--:--".to_owned(), |reading| reading.local.hhmm()),
            ascii,
        ),
        label_style: [
            bright,
            theme.style(session_role).add_modifier(Modifier::BOLD),
            muted,
        ],
        digit_style: theme.style(session_role).add_modifier(Modifier::BOLD),
    };

    let gap = 3;
    let clocks_width = utc.width() + gap + venue.width() + 1;
    let logo = compact_logo_rows(ascii);
    let logo_width = text_width(&logo[0]) + 1;
    let show_logo = logo_width + 2 + clocks_width <= width;
    let show_venue = clocks_width <= width;
    let show_utc = utc.width() < width;

    let accent = theme.style(ColorRole::Accent).add_modifier(Modifier::BOLD);
    (0..3)
        .map(|row| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut used = 0;
            if show_logo {
                spans.push(Span::styled(format!(" {}", logo[row]), accent));
                used += logo_width;
            }
            let mut right: Vec<Span<'static>> = Vec::new();
            let mut right_width = 0;
            let blocks: Vec<&ClockBlock> = match (show_utc, show_venue) {
                (true, true) => vec![&utc, &venue],
                (true, false) => vec![&utc],
                _ => Vec::new(),
            };
            for (index, block) in blocks.iter().enumerate() {
                if index > 0 {
                    right.push(Span::raw(" ".repeat(gap)));
                    right_width += gap;
                }
                let label = &block.labels[row];
                let label_pad = LABEL_WIDTH.saturating_sub(text_width(label));
                right.push(Span::styled(
                    format!("{label}{}", " ".repeat(label_pad)),
                    block.label_style[row],
                ));
                right.push(Span::styled(block.digits[row].clone(), block.digit_style));
                right_width += block.width();
            }
            let pad = width.saturating_sub(used + right_width + 1);
            spans.push(Span::raw(" ".repeat(pad)));
            spans.extend(right);
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{compact_logo_rows, lines};
    use crate::state::AppState;
    use crate::theme::{ColorCapability, ResolveOptions, Theme, ThemeName, resolve};
    use crate::widgets::text_width;

    #[test]
    fn logos_are_uniform_and_the_ascii_logo_is_seven_bit() {
        for strict in [false, true] {
            let rows = compact_logo_rows(strict);
            let width = text_width(&rows[0]);
            assert!(rows.iter().all(|row| text_width(row) == width));
        }
        let ascii = compact_logo_rows(true);
        assert!(ascii.iter().all(|row| row.is_ascii()));
        assert!(ascii[1].contains('\u{5c}'), "backslashes survive the table");
        assert_eq!(ascii[2].matches('\u{5c}').count(), 8);
    }

    #[test]
    fn the_header_never_overflows_and_drops_the_logo_first() {
        let theme = resolve(
            Theme::builtin(ThemeName::Obsidian),
            ResolveOptions::new(false, ColorCapability::TrueColor),
        );
        let state = AppState::new();
        for width in [0_u16, 10, 30, 60, 100, 160, 240] {
            for line in lines(&state, width, &theme) {
                assert!(line.width() <= usize::from(width), "width {width}");
            }
        }
        let text: String = lines(&state, 70, &theme)[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("UTC") && text.contains("NY"), "{text}");
        assert!(
            !text.contains("▄▀▀▄"),
            "the logo goes before a clock: {text}"
        );
    }
}
