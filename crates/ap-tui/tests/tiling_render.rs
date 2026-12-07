//! Frame-level assertions for the tiling layer: zoom, tabs, and mouse row
//! selection through `TestBackend`. No real terminal is opened.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_tui::{Action, AppState, Workspace, draw_frame, reduce};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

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

fn render_at(state: &AppState, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    draw_frame(&mut terminal, state).expect("frame renders");
    text_of(&terminal)
}

#[test]
fn zoom_renders_only_the_focused_pane_and_a_zoom_badge() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::ToggleZoom);

    let text = render_at(&state, 80, 24);

    assert!(text.contains("Backtest"), "focused pane missing:\n{text}");
    assert!(text.contains("zoom"), "zoom title marker missing:\n{text}");
    assert!(text.contains("ZOOM"), "status badge missing:\n{text}");
    assert!(
        !text.contains("Strategy Lab"),
        "unfocused panes leaked into the zoom frame:\n{text}"
    );
}

#[test]
fn a_second_tab_renders_a_tab_strip_and_shifts_the_panes() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::NewTab);

    let text = render_at(&state, 80, 24);

    assert!(text.contains("main"), "first tab label missing:\n{text}");
    assert!(text.contains(" 2 "), "second tab label missing:\n{text}");
    assert!(
        text.contains("tab 2"),
        "footer should name the active tab:\n{text}"
    );
    assert!(text.contains("Backtest"), "pane titles missing:\n{text}");
}

#[test]
fn a_clicked_row_is_visible_in_the_frame() {
    let mut state = AppState::new();
    // The generic Execution placeholder is the tiling-layer fixture; Markets
    // and Research now draw their real content.
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Execution));
    let _ = reduce(&mut state, Action::MouseDown { column: 20, row: 6 });

    let text = render_at(&state, 80, 24);
    assert!(text.contains("row 5"), "selected row missing:\n{text}");
}

#[test]
fn a_scrolled_pane_shows_its_offset() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Execution));
    let _ = reduce(&mut state, Action::ScrollFocused(3));

    let text = render_at(&state, 80, 24);
    assert!(text.contains("scroll 3"), "scroll offset missing:\n{text}");
}

#[test]
fn the_busy_layout_renders_at_two_hundred_by_sixty() {
    let mut state = AppState::new();
    let _ = reduce(
        &mut state,
        Action::ResizeTo {
            width: 200,
            height: 60,
        },
    );
    let _ = reduce(&mut state, Action::NewTab);
    let _ = reduce(&mut state, Action::ToggleZoom);

    let text = render_at(&state, 200, 60);

    assert_eq!(text.lines().count(), 60, "frame must fill the backend");
    assert!(text.contains("Backtest"));
    assert!(text.contains("ZOOM"));
}
