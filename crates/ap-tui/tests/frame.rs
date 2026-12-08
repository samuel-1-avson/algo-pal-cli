//! Frame-level tests through `ratatui::backend::TestBackend`.
//!
//! These exercise the exact render path the real terminal uses, at the
//! reference 80×24 size, and assert on visible text rather than colours so the
//! tests survive a theme change.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::HealthResponse;
use ap_core::enums::OperationalMode;
use ap_tui::{Action, AppState, draw_frame, reduce};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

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

/// Renders one frame at 80×24 and returns the visible text.
fn render_at_80x24(state: &AppState) -> String {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test terminal");
    draw_frame(&mut terminal, state).expect("frame renders");
    text_of(&terminal)
}

#[test]
fn renders_the_app_name_status_bar_and_placeholder_panes() {
    let mut state = AppState::new();
    state.apply_health(&HealthResponse::ready("algopal", OperationalMode::Paper));

    let text = render_at_80x24(&state);

    assert!(text.contains("QUANT//OS"), "app name missing:\n{text}");
    assert!(text.contains("Research"), "workspace missing:\n{text}");
    assert!(text.contains("PAPER"), "mode badge missing:\n{text}");
    assert!(text.contains("online"), "connection missing:\n{text}");
    assert!(text.contains("api 0.1.0"), "version missing:\n{text}");
    assert!(text.contains("Backtest"), "pane title missing:\n{text}");
    assert!(text.contains("Strategy Lab"), "pane title missing:\n{text}");
    assert!(text.contains("Report"), "pane title missing:\n{text}");
    assert_eq!(text.lines().count(), 24, "frame must fill the backend");
}

#[test]
fn an_offline_state_still_renders_a_frame() {
    let state = AppState::new();
    let text = render_at_80x24(&state);

    assert!(text.contains("QUANT//OS"));
    assert!(
        text.contains("offline"),
        "offline indicator missing:\n{text}"
    );
    assert!(
        text.contains("api ?"),
        "unknown version placeholder missing:\n{text}"
    );
}

#[test]
fn the_help_overlay_lists_the_foundation_keys() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::ToggleHelp);

    let text = render_at_80x24(&state);

    assert!(text.contains("Help"), "overlay title missing:\n{text}");
    assert!(
        text.contains("focus next / previous pane"),
        "navigation hint missing:\n{text}"
    );
    assert!(text.contains("quit"), "quit hint missing:\n{text}");
}

#[test]
fn switching_workspace_changes_the_visible_pane_titles() {
    let mut state = AppState::new();
    let _ = reduce(
        &mut state,
        Action::SelectWorkspace(ap_tui::Workspace::Markets),
    );

    let text = render_at_80x24(&state);

    assert!(text.contains("Watchlist"), "markets panes missing:\n{text}");
    assert!(
        text.contains("Order Book"),
        "markets panes missing:\n{text}"
    );
    assert!(
        !text.contains("Strategy Lab"),
        "research panes leaked:\n{text}"
    );
}
