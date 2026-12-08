//! The `F4` display modal: live theme preview, cancel and commit, key ownership,
//! and the 80x24 render.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_tui::{
    Action, AppState, Keymap, MarketVenue, ThemeName, Viewport, Workspace, active_theme,
    draw_frame, reduce, theme_modal_action,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

/// The theme the process renders with, which a freshly opened modal captures.
fn process_theme() -> ThemeName {
    active_theme().theme().name()
}

/// The theme after `name` in switcher order, wrapping at the end.
fn next_after(name: ThemeName) -> ThemeName {
    ThemeName::ALL[(name.index() + 1) % ThemeName::ALL.len()]
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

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
fn render(state: &AppState, width: u16, height: u16) -> String {
    let mut state = state.clone();
    state.set_viewport(Viewport::new(width, height));
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    draw_frame(&mut terminal, &state).expect("frame renders");
    text_of(&terminal)
}

#[test]
fn opening_captures_the_theme_without_previewing_anything() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenThemeModal);

    let modal = state.theme_modal().expect("the modal is open");
    assert_eq!(modal.original, process_theme());
    assert_eq!(modal.cursor, process_theme());
    assert_eq!(state.theme_override(), None, "opening changes no theme");
}

#[test]
fn moving_the_cursor_previews_live_and_cancel_restores_the_original() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenThemeModal);
    let target = next_after(process_theme());

    let _ = reduce(&mut state, Action::PreviewTheme(target));
    assert_eq!(state.theme_override(), Some(target), "the preview is live");
    assert_eq!(state.theme_modal().expect("open").cursor, target);

    let _ = reduce(&mut state, Action::CancelTheme);
    assert!(!state.theme_modal_visible());
    assert_eq!(
        state.theme_override(),
        None,
        "Esc restores the prior override exactly"
    );
}

#[test]
fn cancel_restores_an_override_that_was_already_set() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SetTheme(ThemeName::Amber));
    let _ = reduce(&mut state, Action::OpenThemeModal);
    let _ = reduce(&mut state, Action::PreviewTheme(ThemeName::Dos));
    let _ = reduce(&mut state, Action::CancelTheme);

    assert_eq!(state.theme_override(), Some(ThemeName::Amber));
}

#[test]
fn commit_keeps_the_cursor_theme_and_closes_the_modal() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenThemeModal);
    let target = next_after(process_theme());
    let _ = reduce(&mut state, Action::PreviewTheme(target));

    let _ = reduce(&mut state, Action::CommitTheme);
    assert!(!state.theme_modal_visible());
    assert_eq!(
        state.theme_override(),
        Some(target),
        "Enter keeps the cursor theme"
    );
}

#[test]
fn esc_with_no_modal_is_a_no_op() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::Dismiss);

    assert!(!state.theme_modal_visible());
    assert_eq!(state.theme_override(), None);
    assert_eq!(state.workspace(), Workspace::Research);
}

#[test]
fn commit_cancel_and_preview_with_no_modal_change_nothing() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::CommitTheme);
    let _ = reduce(&mut state, Action::CancelTheme);
    let _ = reduce(&mut state, Action::PreviewTheme(ThemeName::Dos));

    assert!(!state.theme_modal_visible());
    assert_eq!(state.theme_override(), None);
}

#[test]
fn dismiss_cancels_the_modal_first() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenThemeModal);
    let _ = reduce(&mut state, Action::PreviewTheme(ThemeName::Dos));

    let _ = reduce(&mut state, Action::Dismiss);
    assert!(!state.theme_modal_visible());
    assert_eq!(state.theme_override(), None);
}

#[test]
fn f4_opens_the_modal_from_the_default_keymap() {
    let keymap = Keymap::default();
    assert_eq!(
        keymap.action_for(key(KeyCode::F(4))),
        Some(Action::OpenThemeModal)
    );
}

#[test]
fn while_open_the_modal_owns_the_keys() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenThemeModal);
    let next = next_after(process_theme());

    assert_eq!(
        theme_modal_action(&state, key(KeyCode::Esc)),
        Some(Action::CancelTheme)
    );
    assert_eq!(
        theme_modal_action(&state, key(KeyCode::Enter)),
        Some(Action::CommitTheme)
    );
    assert_eq!(
        theme_modal_action(&state, key(KeyCode::Right)),
        Some(Action::PreviewTheme(next))
    );
    assert_eq!(
        theme_modal_action(&state, key(KeyCode::Char('a'))),
        Some(Action::ToggleAscii)
    );
    assert_eq!(
        theme_modal_action(&state, key(KeyCode::Char('g'))),
        Some(Action::ToggleTelemetry)
    );
    assert_eq!(
        theme_modal_action(&state, key(KeyCode::Char('h'))),
        Some(Action::ToggleHeaderClock)
    );
    assert_eq!(
        theme_modal_action(&state, key(KeyCode::Char('v'))),
        Some(Action::CycleVenue)
    );
    assert_eq!(
        theme_modal_action(&state, key(KeyCode::Char('2'))),
        Some(Action::SetVenue(MarketVenue::Lse))
    );

    // Workspace, pane, and overlay keys must not fire behind the modal.
    for code in [KeyCode::Char('q'), KeyCode::Char('m'), KeyCode::Char('?')] {
        assert_eq!(theme_modal_action(&state, key(code)), None, "{code:?}");
    }
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(theme_modal_action(&state, ctrl_c), Some(Action::Quit));
}

#[test]
fn keys_route_to_nothing_while_the_modal_is_closed() {
    let state = AppState::new();
    assert_eq!(theme_modal_action(&state, key(KeyCode::Esc)), None);
}

/// Submits one `:` command line through the reducer, as the shell does.
fn submit(state: &mut AppState, input: &str) {
    let now = jiff::Timestamp::from_second(1_800_000_000).expect("valid instant");
    let _ = reduce(
        state,
        Action::CommandLineSubmit {
            input: input.to_owned(),
            now,
        },
    );
}

#[test]
fn bare_colon_theme_opens_the_modal() {
    let mut state = AppState::new();
    submit(&mut state, "theme");
    assert!(
        state.theme_modal_visible(),
        "bare :theme opens the display modal"
    );
    assert_eq!(state.theme_override(), None, "opening previews nothing");
}

#[test]
fn colon_theme_next_cycles_and_a_name_sets_without_the_modal() {
    let mut state = AppState::new();
    let next = next_after(process_theme());
    submit(&mut state, "theme next");
    assert!(!state.theme_modal_visible());
    assert_eq!(state.theme_override(), Some(next), ":theme next cycles");

    let mut state = AppState::new();
    submit(&mut state, "theme dos");
    assert!(!state.theme_modal_visible());
    assert_eq!(
        state.theme_override(),
        Some(ThemeName::Dos),
        ":theme <name> sets"
    );
}

#[test]
fn the_toggles_and_venue_switch_do_not_close_the_modal() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenThemeModal);

    let _ = reduce(&mut state, Action::ToggleAscii);
    assert!(state.chrome().ascii);
    let _ = reduce(&mut state, Action::SetVenue(MarketVenue::Tse));
    assert_eq!(state.chrome().venue, MarketVenue::Tse);
    assert!(state.theme_modal_visible(), "toggles keep the modal open");
}

#[test]
fn at_eighty_by_twenty_four_the_modal_lists_all_eight_themes() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenThemeModal);

    let text = render(&state, 80, 24);
    for name in ThemeName::ALL {
        assert!(
            text.contains(name.label()),
            "theme {:?} missing from the modal:\n{text}",
            name.label()
        );
    }
    assert!(text.contains("Display"), "modal title missing:\n{text}");
    for venue in ["NYSE", "LSE", "TSE"] {
        assert!(text.contains(venue), "venue {venue} missing:\n{text}");
    }
    assert!(
        text.contains("SYNC"),
        "without an instant the venues read SYNC:\n{text}"
    );
}

#[test]
fn the_modal_is_absent_until_it_is_opened() {
    let state = AppState::new();
    let text = render(&state, 80, 24);
    assert!(!text.contains("Display · F4"), "{text}");
}

#[test]
fn venue_rows_show_local_time_from_the_injected_instant() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenThemeModal);
    // 14:30 UTC on 2026-12-08 is 09:30 in New York (EST) and 14:30 in London (GMT).
    let instant: jiff::Timestamp = "2026-12-08T14:30:00Z".parse().expect("valid instant");
    let _ = reduce(&mut state, Action::SetMarketClock(instant));

    let text = render(&state, 80, 24);
    assert!(text.contains("09:30"), "NYSE local time missing:\n{text}");
    assert!(text.contains("14:30"), "LSE local time missing:\n{text}");
}
