//! The `F1` / `?` help overlay: content, scrolling, closing, and opacity.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_tui::{
    Action, AppState, ColorCapability, HelpView, PaneId, ResolveOptions, Theme, ThemeName,
    Viewport, Workspace, draw_frame, reduce, resolve_theme,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::Color;

/// Reads the rendered cells back as plain text, one line per row.
fn text_of(terminal: &Terminal<TestBackend>) -> String {
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

/// Renders one frame at an explicit size and returns the visible text.
///
/// Geometry is solved against the state viewport, so it is set to the backend
/// size before drawing.
fn render(state: &AppState, width: u16, height: u16) -> String {
    let mut state = state.clone();
    state.set_viewport(Viewport::new(width, height));
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    draw_frame(&mut terminal, &state).expect("frame renders");
    text_of(&terminal)
}

/// Presses one key through the default keymap.
fn press(state: &mut AppState, code: KeyCode) {
    let keymap = ap_tui::Keymap::default();
    let event = KeyEvent::new(code, KeyModifiers::NONE);
    if let Some(action) = keymap.action_for(event) {
        let _ = reduce(state, action);
    }
}

#[test]
fn f1_and_question_mark_both_open_the_overlay() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));
    assert!(state.help_visible());
    press(&mut state, KeyCode::F(1));
    assert!(!state.help_visible(), "F1 closes the overlay again");

    press(&mut state, KeyCode::Char('?'));
    assert!(state.help_visible(), "? opens the overlay");
    press(&mut state, KeyCode::Char('?'));
    assert!(!state.help_visible(), "? closes the overlay again");
}

#[test]
fn escape_closes_the_overlay() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));
    assert!(state.help_visible());

    press(&mut state, KeyCode::Esc);
    assert!(!state.help_visible());
}

#[test]
fn the_overlay_documents_every_implemented_layer() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));

    // The large overlay shows the whole reference, so every layer can be
    // asserted in one frame.
    let text = render(&state, 200, 60);
    for needle in [
        "Help",
        "Workspaces",
        "focus next / previous pane",
        "zoom the focused pane",
        "swap with the next pane",
        "resize the nearest split",
        "move the focused pane",
        "next tab",
        "scroll the focused pane",
        "mouse drag",
        "refresh health",
        "toggle this help",
        "quit",
    ] {
        assert!(text.contains(needle), "help is missing {needle:?}:\n{text}");
    }
}

#[test]
fn the_first_screen_covers_navigation_and_tiling_at_eighty_columns() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));

    let text = render(&state, 80, 24);
    for needle in [
        "Workspaces",
        "focus next / previous pane",
        "zoom the focused pane",
        "swap with the next pane",
        "next tab",
    ] {
        assert!(
            text.contains(needle),
            "help is missing {needle:?} on the first screen:\n{text}"
        );
    }
}

#[test]
fn the_overlay_scrolls_with_the_pane_keys_and_clamps_at_both_ends() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));
    assert_eq!(state.help_scroll(), 0);

    let _ = reduce(&mut state, Action::ScrollFocused(3));
    assert_eq!(state.help_scroll(), 3, "PgDn scrolls the help, not a pane");

    let _ = reduce(&mut state, Action::SelectRow(1));
    assert_eq!(state.help_scroll(), 4, "the row keys scroll the help too");

    let _ = reduce(&mut state, Action::ScrollFocused(-100));
    assert_eq!(state.help_scroll(), 0, "scrolling up clamps at the top");

    let _ = reduce(&mut state, Action::ScrollFocused(1000));
    let bottom = state.help_scroll();
    assert!(bottom > 0, "scrolling down must move the overlay");
    assert_eq!(
        bottom,
        ap_tui::widgets::help::max_scroll(),
        "scrolling down clamps at the last line"
    );

    let text = render(&state, 80, 24);
    assert!(
        text.contains("Esc closes"),
        "the end of the reference must be reachable:\n{text}"
    );
}

#[test]
fn scrolling_while_the_overlay_is_closed_still_moves_the_pane() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::ScrollFocused(3));
    assert_eq!(state.help_scroll(), 0);
    assert_eq!(
        state.panes()[state.focus().index()].scroll,
        3,
        "without help, PgDn scrolls the focused pane"
    );
}

#[test]
fn reopening_the_overlay_starts_at_the_top() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));
    let _ = reduce(&mut state, Action::ScrollFocused(9));
    assert!(state.help_scroll() > 0);

    press(&mut state, KeyCode::Esc);
    press(&mut state, KeyCode::F(1));
    assert_eq!(state.help_scroll(), 0);
}

#[test]
fn the_overlay_is_opaque_and_never_leaks_pane_content_at_eighty_columns() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));

    let text = render(&state, 80, 24);
    assert!(
        !text.contains("pane placeholder"),
        "pane text leaked through the overlay:\n{text}"
    );
    assert!(
        !text.contains("Backtest"),
        "a pane title leaked through the overlay:\n{text}"
    );
}

#[test]
fn the_whole_reference_fits_the_large_overlay_without_leaking() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));

    let text = render(&state, 200, 60);
    assert!(
        text.contains("Esc closes"),
        "the complete reference must fit at 200x60:\n{text}"
    );

    let popup = ap_tui::widgets::help::area(Rect::new(0, 0, 200, 60));
    let rows: Vec<&str> = text.lines().collect();
    for y in popup.y..popup.bottom() {
        let row = rows[usize::from(y)];
        let cells: String = row
            .chars()
            .skip(usize::from(popup.x))
            .take(usize::from(popup.width))
            .collect();
        assert!(
            !cells.contains("pane placeholder"),
            "pane text leaked inside the popup on row {y}: {cells:?}"
        );
    }
}

#[test]
fn the_overlay_does_not_change_workspace_or_focus() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::FocusNextPane);
    let focus = state.focus();
    assert_eq!(focus, PaneId::new(1));

    press(&mut state, KeyCode::F(1));
    let _ = reduce(&mut state, Action::ScrollFocused(6));
    press(&mut state, KeyCode::Esc);

    assert_eq!(state.workspace(), Workspace::Research);
    assert_eq!(state.focus(), focus);
}

#[test]
fn the_overlay_stays_readable_on_a_narrow_terminal() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));

    let text = render(&state, 40, 12);
    assert!(text.contains("Help"), "title missing:\n{text}");
    assert!(text.contains("Workspaces"), "content missing:\n{text}");
}

#[test]
fn the_overlay_lists_the_display_modal_and_the_watchlist_keys() {
    let mut state = AppState::new();
    press(&mut state, KeyCode::F(1));

    let text = render(&state, 200, 60);
    for needle in [
        "F4 or :theme",
        "display modal",
        ":theme save",
        "Markets",
        "Alt+g",
        "n / d",
        "copy the chart",
        "1-5",
        "chart timeframe",
        "Shift+↑/↓",
    ] {
        assert!(text.contains(needle), "help is missing {needle:?}:\n{text}");
    }
}

#[test]
fn the_overlay_takes_its_styles_from_the_theme_and_stays_legible_without_colour() {
    // The overlay used to pin ANSI white/cyan/yellow, which is unreadable on a
    // light background and ignores NO_COLOR. Its styles now come from the
    // resolved theme, so `no_color` reduces every cell to the terminal default.
    let theme = resolve_theme(
        Theme::builtin(ThemeName::Obsidian),
        ResolveOptions::new(true, ColorCapability::TrueColor),
    );
    assert!(!theme.colors_enabled());

    let mut terminal = Terminal::new(TestBackend::new(200, 60)).expect("test terminal");
    terminal
        .draw(|frame| {
            HelpView::new(0).render_with_theme(frame, frame.area(), &theme);
        })
        .expect("frame renders");

    let buffer = terminal.backend().buffer();
    for (index, cell) in buffer.content.iter().enumerate() {
        assert_eq!(cell.fg, Color::Reset, "cell {index} kept a foreground");
        assert_eq!(cell.bg, Color::Reset, "cell {index} kept a background");
    }

    let text = text_of(&terminal);
    assert!(
        text.contains("keyboard reference"),
        "the title must still draw without colour:\n{text}"
    );
    assert!(
        text.contains("focus next / previous pane"),
        "the reference must still draw without colour:\n{text}"
    );
}
