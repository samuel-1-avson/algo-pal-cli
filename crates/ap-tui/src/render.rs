//! Pure rendering: `AppState` → one ratatui frame, or linear plain text.
//!
//! The frame function only writes widgets into the frame's buffer. It performs
//! no I/O, takes no locks, reads no clock, and never waits, so it behaves
//! identically under `CrosstermBackend` and `TestBackend`.
//!
//! Every rectangle comes from `AppState::frame_regions` and
//! `AppState::geometry`, the same two functions the mouse hit-test uses
//! (`TARGET_ARCHITECTURE` §9.1). Layout for the foundation, top to bottom:
//!
//! ```text
//! status bar (1 row)                 widgets::status        identity · mode · pulse │ venue · UTC · [KILL]
//! block-clock header (3 rows, opt.)  widgets::clock_header  `:header clock`, ≥ 160×44
//! telemetry strip (1 row, opt.)      widgets::telemetry_strip  PULSE · RSI · L2 │ FR · NET · WS · OMS · SYS
//! tab bar (1 row, only with several tabs)
//! nav rail (5 or 20 cols) │ split tree body
//! quant@os:~$ footer (1 row)         widgets::cmdline
//! exec-log drawer, toasts, help, palette (overlays, painted last)
//! ```
//!
//! [`render`] resolves the active [`crate::theme::Theme`] once from the
//! environment. [`render_with_theme`] is the fully injected seam used by tests
//! and by callers that already know their terminal capabilities. `NO_COLOR`
//! is enforced on every cell at the end of the pass, so even widgets that were
//! written before theming existed cannot leak colour.
//!
//! With strict ASCII on (`--ascii`, `:ascii on`), a final pass transliterates
//! every non-ASCII cell (box drawing, blocks, Braille, glyphs) to 7-bit
//! equivalents, so the frame is pure ASCII whatever a widget drew.
//!
//! [`render_plain`] is the accessible `--plain` path: linear text, no box
//! drawing, and no ANSI escapes. It never depends on colour to carry meaning.

// The module and its central function intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use crate::daemon::{DaemonLink, is_running};
use crate::layout::PaneRect;
use crate::state::{AppState, PaneState, Workspace};
use crate::theme::{ColorRole, ResolvedTheme};
use crate::widgets::help::HelpView;
use crate::widgets::status::StatusBar;
use crate::widgets::{
    clock_header, cmdline, display_modal, nav_rail, palette, telemetry_strip, toast,
};
use crate::workspaces::daemon_panes::usd;
use crate::workspaces::{execution, governance, intelligence, markets, research};

/// Environment variable that requests plain output when truthy.
pub const PLAIN_ENV: &str = "ALGO_PAL_PLAIN";

/// Draws the whole interface for `state` into `frame`.
pub fn render(frame: &mut Frame<'_>, state: &AppState) {
    render_with_theme(frame, state, crate::theme::active());
}

/// Draws the whole interface using an explicit resolved theme.
///
/// This is the pure seam: the caller supplies every terminal-dependent choice
/// and the function never consults the environment. When the theme has colour
/// disabled, every cell is reset to the terminal default at the end, including
/// cells painted by widgets that predate theming.
pub fn render_with_theme(frame: &mut Frame<'_>, state: &AppState, theme: &ResolvedTheme) {
    let override_theme = state
        .theme_override()
        .map(|name| theme.with_theme_name(name));
    let theme = override_theme.as_ref().unwrap_or(theme);

    frame.render_widget(Block::default().style(theme.canvas_style()), frame.area());

    let regions = state.frame_regions();

    StatusBar::new(state).render_themed(frame, regions.status, theme);
    if let Some(header) = regions.header {
        clock_header::render(frame, header, state, theme);
    }
    if let Some(strip) = regions.telemetry {
        telemetry_strip::render(frame, strip, state, theme);
    }
    if let Some(tabs) = regions.tabs {
        render_tab_bar(frame, tabs, state, theme);
    }
    nav_rail::render(frame, regions.rail, state, theme);
    render_body(frame, state, theme);
    if state.command_line_visible() {
        cmdline::render_with_theme(frame, regions.footer, state, theme);
    } else {
        cmdline::render_idle(frame, regions.footer, state, theme);
    }

    // The drawer and toasts sit above pane content but below the modal
    // surfaces, so neither can punch a hole through help or the palette.
    cmdline::render_drawer(frame, frame.area(), regions.footer, state, theme);
    toast::render_with_theme(frame, frame.area(), regions.footer, state.toasts(), theme);
    if state.help_visible() {
        HelpView::new(state.help_scroll()).render_with_theme(frame, frame.area(), theme);
    }
    palette::render_with_theme(frame, state, theme);
    // The display modal is topmost, so it is painted after everything else.
    display_modal::render_with_theme(frame, state, theme);
    crate::widgets::kill_confirm::render(frame, state, theme);
    crate::widgets::ticket_modal::render(frame, state, theme);

    if !theme.colors_enabled() {
        strip_colors(frame);
    }
    if state.chrome().ascii {
        force_ascii(frame);
    }
}

/// Transliterates every non-ASCII cell to a 7-bit equivalent.
///
/// The cell grid is unchanged: a wide glyph's continuation cell is already a
/// blank, so replacing the glyph with one ASCII character keeps alignment.
fn force_ascii(frame: &mut Frame<'_>) {
    for cell in &mut frame.buffer_mut().content {
        let symbol = cell.symbol();
        if !symbol.is_ascii() {
            let replacement = symbol.chars().next().map_or(" ", ascii_fallback);
            cell.set_symbol(replacement);
        }
    }
}

/// The 7-bit stand-in for one glyph.
#[must_use]
pub fn ascii_fallback(character: char) -> &'static str {
    match character {
        '─' | '━' | '═' | '┄' | '┅' | '┈' | '┉' | '╌' | '╍' | '–' | '—' | '╴' | '╶' => {
            "-"
        }
        '│' | '┃' | '║' | '┆' | '┇' | '┊' | '┋' | '╎' | '╏' | '╵' | '╷' | '▏' | '▕' => {
            "|"
        }
        '┌'..='╋' | '╒'..='╬' | '╭' | '╮' | '╯' | '╰' => "+",
        '╱' => "/",
        '╲' => "\\",
        '█' | '▇' | '▉' | '▊' | '▓' => "#",
        '▆' | '▅' | '▋' | '▌' | '▐' | '▍' => "=",
        '▄' | '▃' | '▒' => ":",
        '▂' | '▁' | '░' | '▎' | '◌' | '·' | '∙' | '⋅' | '\u{2801}'..='\u{28ff}' => {
            "."
        }
        '▀' | '▔' => "\"",
        '●' | '◆' | '◈' | '■' | '★' | '•' => "*",
        '○' | '◇' | '◐' | '◑' | '◒' | '◓' | '◯' | '□' => "o",
        '▲' | '△' | '↑' | '⇡' => "^",
        '▼' | '▽' | '↓' | '⇣' | '✓' | '✔' => "v",
        '◄' | '◀' | '←' | '«' | '‹' => "<",
        '►' | '▶' | '→' | '»' | '›' | '↵' => ">",
        '…' => "~",
        '✗' | '✘' | '×' => "x",
        '\u{2800}' => " ",
        _ => "?",
    }
}

/// Clears foreground and background on every cell.
///
/// Modifiers (bold, reverse, underline) survive, so selection and focus remain
/// visible without colour. This is the `NO_COLOR` guarantee applied after all
/// widgets have drawn, including widgets that still use named colours.
fn strip_colors(frame: &mut Frame<'_>) {
    for cell in &mut frame.buffer_mut().content {
        cell.fg = Color::Reset;
        cell.bg = Color::Reset;
    }
}

/// The split tree: one bordered pane per solved pane rectangle.
fn render_body(frame: &mut Frame<'_>, state: &AppState, theme: &ResolvedTheme) {
    let geometry = state.geometry();
    for rect in &geometry.panes {
        let Some(pane) = state.pane(rect.pane) else {
            continue;
        };
        render_pane(
            frame,
            rect,
            pane,
            state.focus() == pane.id,
            state.zoomed(),
            theme,
            state,
        );
    }
}

/// One pane with a focused or unfocused border, elevated surface, and
/// workspace-specific content.
fn render_pane(
    frame: &mut Frame<'_>,
    rect: &PaneRect,
    pane: &PaneState,
    focused: bool,
    zoomed: bool,
    theme: &ResolvedTheme,
    state: &AppState,
) {
    let workspace = state.workspace();
    let (border, border_type, title_style) = if focused {
        (
            theme.style(ColorRole::Focus),
            BorderType::Thick,
            theme.bright_style(),
        )
    } else {
        (
            theme.style(ColorRole::Border),
            BorderType::Rounded,
            theme.style(ColorRole::Muted),
        )
    };
    let title = if zoomed && focused {
        format!(" ◈ {} · zoom ", pane.title)
    } else if focused {
        format!(" ◈ {} ", pane.title)
    } else {
        format!(" {} ", pane.title)
    };
    let mut block = Block::bordered()
        .border_type(border_type)
        .title(Line::from(Span::styled(title.clone(), title_style)))
        .border_style(border)
        .style(theme.surface_style());
    if let Some(badge) = pane_badge(pane, state, rect.area.width, &title) {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" {badge} "),
                if focused {
                    theme.info_style()
                } else {
                    theme.style(ColorRole::Muted)
                },
            ))
            .right_aligned(),
        );
    }
    let inner = block.inner(rect.area);
    frame.render_widget(block, rect.area);

    match workspace {
        Workspace::Markets => {
            markets::render_pane_content(frame, inner, pane, state, theme);
        }
        Workspace::Research => {
            research::render_pane_content(frame, inner, pane, state, theme);
        }
        Workspace::Execution => {
            execution::render_pane_content(frame, inner, pane, state, theme);
        }
        Workspace::Intelligence => {
            intelligence::render_pane_content(frame, inner, pane, state, theme);
        }
        Workspace::Governance => {
            governance::render_pane_content(frame, inner, pane, state, theme);
        }
    }
}

/// Optional contextual badge displayed at the top-right corner of a pane border.
///
/// Badges are only attached when both the full pane title and the badge fit
/// comfortably inside the border width so pane titles are never clipped.
fn pane_badge(pane: &PaneState, state: &AppState, pane_width: u16, title: &str) -> Option<String> {
    let total_width = usize::from(pane_width);
    let title_width = crate::widgets::text_width(title);
    let fits =
        |candidate: &str| title_width + crate::widgets::text_width(candidate) + 5 <= total_width;

    match (state.workspace(), pane.title) {
        (Workspace::Markets, "Chart") => {
            let full = format!(
                "[{}] [{}]",
                state.chart_style().label(),
                state.overlay_preset().label()
            );
            if fits(&full) {
                return Some(full);
            }
            let compact = format!("[{}]", state.chart_style().label());
            fits(&compact).then_some(compact)
        }
        (Workspace::Markets, "Watchlist") => {
            let badge = format!("[{} SYM]", state.visible_watchlist().len());
            fits(&badge).then_some(badge)
        }
        (Workspace::Intelligence, "Strategies") => {
            fits("[14 BUILT-IN]").then(|| "[14 BUILT-IN]".to_owned())
        }
        (Workspace::Research, "Report") => {
            let badge = if state.data().backtest.is_some() {
                "[REPORT]"
            } else {
                "[AWAITING]"
            };
            fits(badge).then(|| badge.to_owned())
        }
        (Workspace::Governance, "Risk Policy") => {
            fits("[LIVE LOCKED]").then(|| "[LIVE LOCKED]".to_owned())
        }
        _ => None,
    }
}

/// The workspace tab strip, rendered only when a workspace has several tabs.
fn render_tab_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState, theme: &ResolvedTheme) {
    let mut spans = Vec::with_capacity(state.tab_count() * 2);
    for index in 0..state.tab_count() {
        let name = state.tab_name_at(index).unwrap_or_default();
        let style = if index == state.active_tab() {
            active_badge_style(theme)
        } else {
            theme.style(ColorRole::Muted)
        };
        spans.push(Span::styled(format!(" {} {name} ", index + 1), style));
        spans.push(Span::raw(" "));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(theme.surface_alt_style()),
        area,
    );
}

/// The style for an active rail badge or tab.
///
/// Without colour the badge keeps a reverse-video modifier, so the active
/// workspace is never signalled by colour alone.
fn active_badge_style(theme: &ResolvedTheme) -> Style {
    let surfaces = theme.surfaces();
    theme.badge_style(surfaces.accent_fg, theme.theme().get(ColorRole::Focus))
}

/// Whether a value requests plain output.
///
/// An absent, empty, `0`, `false`, `no`, or `off` value leaves the TUI on.
#[must_use]
pub fn plain_requested(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        let value = value.trim();
        !value.is_empty()
            && !matches!(
                value.to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
    })
}

/// Whether the process environment requests plain output.
///
/// The CLI maps its `--plain` flag to [`PLAIN_ENV`] before starting the shell;
/// callers that already parsed a flag can use [`plain_requested`] directly.
#[must_use]
pub fn plain_requested_from_env() -> bool {
    plain_requested(std::env::var(PLAIN_ENV).ok().as_deref())
}

/// Renders the current state as linear, screen-reader-friendly text.
///
/// The output contains no ANSI escapes, no colours, and no Unicode box-drawing
/// characters. It is a point-in-time snapshot of the same state the TUI draws:
/// status, workspace, tab, focus, panes, modal surfaces, and notifications.
/// A CLI `--plain` invocation prints the string and exits instead of entering
/// the alternate screen.
#[must_use]
pub fn render_plain(state: &AppState) -> String {
    let mut lines = Vec::new();
    lines.push(plain_status_line(state));
    lines.push(plain_clock_line(state));
    lines.push(plain_telemetry_line(state));
    lines.extend(plain_daemon_line(state));
    lines.push(format!("Workspace: {}", state.workspace().label()));
    lines.push(format!(
        "Tab: {} ({}/{})",
        state.tab_name(),
        state.active_tab().saturating_add(1),
        state.tab_count()
    ));

    let focus = state.pane(state.focus()).map_or("none", |pane| pane.title);
    lines.push(format!("Focus: {focus}"));
    if state.zoomed() {
        lines.push("Zoom: focused pane fills the workspace".to_owned());
    }

    lines.push("Panes:".to_owned());
    for pane in state.panes() {
        let marker = if pane.id == state.focus() { ">" } else { "-" };
        let mut line = format!("  {marker} {}", pane.title);
        if pane.scroll > 0 {
            line.push_str(", scroll ");
            line.push_str(&pane.scroll.to_string());
        }
        if let Some(row) = pane.selected_row {
            line.push_str(", selected row ");
            line.push_str(&row.to_string());
        }
        lines.push(line);
    }

    if state.help_visible() {
        lines.push("Help overlay: open (F1 closes it)".to_owned());
    }
    if state.palette_visible() {
        lines.push("Command palette: open".to_owned());
    }
    if let Some(modal) = state.theme_modal() {
        lines.push(format!(
            "Display modal: open, previewing {} (Enter keeps, Esc reverts)",
            modal.cursor.label()
        ));
    }
    if let Some(typed) = state.kill().typed() {
        lines.push(format!(
            "Kill switch: type HALT and press Enter to stop trading (typed: {typed:?}; Esc cancels)"
        ));
    }
    if state.command_line_visible() {
        lines.push(format!(
            "Command line: open: {} {}",
            crate::widgets::cmdline::PROMPT,
            state.command_line().input()
        ));
    }
    for toast in state.toasts().visible() {
        lines.push(format!(
            "Notification [{}]: {}",
            toast.severity().label(),
            toast.message()
        ));
    }

    lines.push(
        "Keys: F1 help | : command line | Ctrl+K palette | z zoom | s swap | b rail | v venue | q quit"
            .to_owned(),
    );

    let mut text = String::new();
    for line in lines {
        text.push_str(&plain_text(&line));
        text.push('\n');
    }
    text
}

/// Builds the plain status line with ASCII separators only.
fn plain_status_line(state: &AppState) -> String {
    let status = state.status();
    let chrome = state.chrome();
    let mut fields = vec![
        "QUANT//OS".to_owned(),
        status.mode.badge().to_owned(),
        state.workspace().label().to_owned(),
    ];
    if chrome.halted {
        fields.insert(2, "HALTED".to_owned());
    }
    fields.push(
        status
            .api_version
            .as_deref()
            .map_or_else(|| "api ?".to_owned(), |version| format!("api {version}")),
    );
    fields.push(status.connection.label().to_owned());

    if !status.feeds.is_empty() {
        let feeds = status
            .feeds
            .iter()
            .map(|feed| format!("{} {}", feed.provider.tag(), feed.health.label()))
            .collect::<Vec<_>>()
            .join(", ");
        fields.push(format!("feeds {feeds}"));
    }
    let message = status.message.trim();
    if !message.is_empty() {
        fields.push(message.to_owned());
    }
    fields.join(" | ")
}

/// The plain clock line: UTC, venue time, session status and detail.
fn plain_clock_line(state: &AppState) -> String {
    let chrome = state.chrome();
    let utc = state.status().clock.map_or_else(
        || "--:--:-- UTC".to_owned(),
        crate::widgets::UtcClock::label,
    );
    match chrome
        .clock
        .as_ref()
        .filter(|reading| reading.venue == chrome.venue)
    {
        Some(reading) => format!(
            "Clock: {utc} | {} {} {} | {}",
            chrome.venue.id(),
            reading.local.hhmm(),
            reading.session.status.short_label(),
            reading.session.detail
        ),
        None => format!("Clock: {utc} | {} --:-- SYNC", chrome.venue.id()),
    }
}

/// The plain telemetry line: pulse plus measured system values, `--` when
/// nothing was measured.
fn plain_telemetry_line(state: &AppState) -> String {
    let chrome = state.chrome();
    let telemetry = chrome.samples.snapshot();
    let pulse = chrome.pulse.as_ref().map_or_else(
        || "--".to_owned(),
        |pulse| {
            let last = pulse
                .last
                .map_or_else(|| "--".to_owned(), |last| last.to_string());
            let change = pulse.change_pct.map_or_else(
                || "--".to_owned(),
                |change| format!("{change:+.2}% {}", pulse.change_window),
            );
            format!("{} {last} {change}", pulse.symbol)
        },
    );
    let micros = |value: Option<u32>| {
        value.map_or_else(
            || "--".to_owned(),
            |us| format!("{:.2}ms", f64::from(us) / 1_000.0),
        )
    };
    let band = telemetry.system_band().map_or_else(
        || {
            if telemetry.frame_timing_unbanded() {
                "DEBUG"
            } else {
                "SYNC"
            }
        },
        crate::chrome::TelemetryBand::label,
    );
    let oms = match state.daemon_link() {
        DaemonLink::Absent => "AWAITING DAEMON",
        DaemonLink::Live(_) => "CONNECTED",
        DaemonLink::Lost { .. } => "LOST",
    };
    format!(
        "Telemetry: pulse {pulse} | frame {} | net {} | oms {oms} | sys {band}",
        micros(telemetry.frame_last_us),
        micros(telemetry.net_rtt_us)
    )
}

/// The plain account line. Nothing until a daemon has answered.
fn plain_daemon_line(state: &AppState) -> Option<String> {
    let (daemon, lost) = match state.daemon_link() {
        DaemonLink::Absent => return None,
        DaemonLink::Live(daemon) => (daemon, String::new()),
        DaemonLink::Lost { last, why } => (last, format!(" | LAST KNOWN VALUES, lost: {why}")),
    };
    let unknown = |what: &str| format!("{what} unknown");
    let positions = daemon.positions.as_ref().map_or_else(
        |_| unknown("open positions"),
        |rows| match rows.len() {
            1 => "1 open position".to_owned(),
            count => format!("{count} open positions"),
        },
    );
    let orders = daemon.working.as_ref().map_or_else(
        |_| unknown("working orders"),
        |rows| match rows.len() {
            1 => "1 working order".to_owned(),
            count => format!("{count} working orders"),
        },
    );
    let bots = daemon.bots.as_ref().map_or_else(
        |_| unknown("bots"),
        |bots| {
            let running = bots.iter().filter(|bot| is_running(bot)).count();
            format!("{running} of {} bots running", bots.len())
        },
    );
    let equity = daemon.risk.as_ref().map_or_else(
        |_| unknown("equity"),
        |risk| format!("equity {}", usd(risk.equity)),
    );
    let kill = daemon.kill_switch.as_ref().map_or_else(
        |_| unknown("kill switch"),
        |level| format!("kill switch {level}"),
    );
    Some(format!(
        "Daemon: pid {} | {equity} | {positions} | {orders} | {bots} | {kill}{lost}",
        daemon.health.pid
    ))
}

/// Replaces control characters and any box-drawing glyph with ASCII after
/// removing complete ANSI/ECMA-48 escape sequences.
fn plain_text(text: &str) -> String {
    crate::widgets::strip_escape_sequences(text)
        .chars()
        .map(|character| {
            if is_box_drawing(character) {
                '-'
            } else if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Whether `character` belongs to a Unicode box-drawing or block-element block.
fn is_box_drawing(character: char) -> bool {
    matches!(character, '\u{2500}'..='\u{259f}')
}
