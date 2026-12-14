//! Status-bar rendering, width behaviour, and mode-badge safety.
//!
//! Every assertion runs through `TestBackend`, the same render path the real
//! terminal uses, and reads visible text rather than colours, so the tests
//! survive a theme change.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::HealthResponse;
use ap_core::enums::OperationalMode;
use ap_tui::{
    Action, AppState, FeedHealth, FeedProvider, Mode, UtcClock, Viewport, Workspace, draw_frame,
    reduce,
};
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

/// Renders one frame at an explicit size and returns the visible text.
///
/// The state viewport is what geometry is solved against, so it is set to the
/// backend size before drawing; rendering itself never reads the terminal.
fn render(state: &AppState, width: u16, height: u16) -> String {
    let mut state = state.clone();
    state.set_viewport(Viewport::new(width, height));
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    draw_frame(&mut terminal, &state).expect("frame renders");
    text_of(&terminal)
}

/// The first rendered row, which is the status bar.
fn status_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// A paper-mode state with a full clock and a spread of feed health values.
fn fully_populated_state() -> AppState {
    let mut state = AppState::new();
    state.apply_health(&HealthResponse::ready("algopal", OperationalMode::Paper));
    let _ = reduce(
        &mut state,
        Action::SetClock(UtcClock::new(14, 32, 7).expect("valid clock")),
    );
    for (provider, health) in [
        (FeedProvider::Hyperliquid, FeedHealth::Live),
        (FeedProvider::Kraken, FeedHealth::Stale),
        (FeedProvider::Oanda, FeedHealth::Down),
        (FeedProvider::Yahoo, FeedHealth::Unknown),
    ] {
        let _ = reduce(&mut state, Action::SetFeedHealth { provider, health });
    }
    state
}

#[test]
fn the_bar_carries_every_designed_field_at_two_hundred_columns() {
    let state = fully_populated_state();
    let text = render(&state, 200, 60);
    let line = status_line(&text);

    assert!(line.contains("QUANT//OS"), "app identity missing: {line:?}");
    assert!(line.contains("PAPER"), "mode badge missing: {line:?}");
    assert!(line.contains("Research"), "workspace missing: {line:?}");
    assert!(line.contains("api 0.1.0"), "version missing: {line:?}");
    assert!(line.contains("online"), "connection missing: {line:?}");
    for chip in ["●HL", "◐KR", "○FX", "◌YF"] {
        assert!(line.contains(chip), "feed chip {chip} missing: {line:?}");
    }
    for placeholder in ["EQ —", "RISK —", "AGENTS —"] {
        assert!(
            line.contains(placeholder),
            "placeholder {placeholder} missing: {line:?}"
        );
    }
    assert!(line.contains("14:32:07 UTC"), "clock missing: {line:?}");
    assert!(line.contains("[Obsidian]"), "theme tag missing: {line:?}");
    assert!(
        line.contains("NY --:-- ◌ SYNC"),
        "venue placeholder missing: {line:?}"
    );
    assert!(
        line.ends_with("14:32:07 UTC [KILL]"),
        "the clock sits just left of the pinned kill switch: {line:?}"
    );
    assert_eq!(line.chars().count(), 200, "the bar fills the row exactly");
}

#[test]
fn the_kill_switch_is_pinned_to_the_right_edge_at_every_width() {
    let mut state = fully_populated_state();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Intelligence));
    let _ = reduce(&mut state, Action::ToggleZoom);
    for width in 24_u16..=240 {
        let text = render(&state, width, 24);
        let line = status_line(&text);
        assert_eq!(line.chars().count(), usize::from(width), "width {width}");
        assert!(line.ends_with("[KILL]"), "width {width}: {line:?}");
        assert!(line.contains("PAPER"), "width {width}: {line:?}");
        if width >= 40 {
            assert!(line.contains("QUANT//OS"), "width {width}: {line:?}");
        }
    }
}

#[test]
fn the_venue_clock_shows_the_session_once_the_shell_injects_an_instant() {
    let mut state = fully_populated_state();
    // Wednesday 2026-07-15 15:00 UTC is 11:00 in New York: regular session.
    let instant: jiff::Timestamp = "2026-07-15T15:00:00Z".parse().unwrap();
    let _ = reduce(&mut state, Action::SetMarketClock(instant));
    let line = status_line(&render(&state, 200, 60)).to_owned();
    assert!(line.contains("NY 11:00 ● OPEN"), "{line:?}");
    assert!(line.contains("Closes in 5h 00m"), "{line:?}");

    let _ = reduce(&mut state, Action::CycleVenue);
    let line = status_line(&render(&state, 200, 60)).to_owned();
    assert!(line.contains("LDN 16:00 ● OPEN"), "{line:?}");
    let _ = reduce(&mut state, Action::CycleVenue);
    let line = status_line(&render(&state, 200, 60)).to_owned();
    assert!(line.contains("TYO 00:00 ○ CLOSED"), "{line:?}");
}

#[test]
fn eighty_columns_keep_identity_mode_health_feeds_and_clock() {
    let state = fully_populated_state();
    let text = render(&state, 80, 24);
    let line = status_line(&text);

    // Feeds compact to one glyph each (fixed provider order, distinct
    // shapes) so identity, health, the clock and [KILL] all fit (D-039).
    for needle in [
        "QUANT//OS",
        "PAPER",
        "Research",
        "api 0.1.0",
        "online",
        "●◐◌○◌",
        "14:32:07 UTC",
        "[KILL]",
    ] {
        assert!(
            line.contains(needle),
            "{needle} must survive at 80 columns: {line:?}"
        );
    }
    assert!(
        !line.contains("AGENTS —"),
        "the lowest-priority placeholder drops first: {line:?}"
    );
    assert_eq!(line.chars().count(), 80, "the bar fills the row exactly");
}

#[test]
fn the_clock_has_an_honest_placeholder_before_the_first_tick() {
    let mut state = AppState::new();
    state.apply_health(&HealthResponse::ready("algopal", OperationalMode::Paper));
    let text = render(&state, 200, 60);
    assert!(
        status_line(&text).contains("--:--:-- UTC"),
        "unset clock placeholder missing"
    );
}

#[test]
fn long_workspace_names_drop_placeholders_before_health() {
    let mut state = fully_populated_state();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Intelligence));

    let text = render(&state, 80, 24);
    let line = status_line(&text);

    assert!(
        line.contains("api 0.1.0"),
        "health must survive a long workspace label: {line:?}"
    );
    assert!(
        line.contains("online"),
        "connection state must survive: {line:?}"
    );
    assert!(
        !line.contains("AGENTS —"),
        "the lowest-priority placeholder drops first: {line:?}"
    );
    assert_eq!(line.chars().count(), 80, "the bar fills the row exactly");
}

#[test]
fn testnet_is_distinct_and_live_is_not_compiled_in() {
    assert!(
        !Mode::live_available(),
        "the live feature must stay off in every build"
    );

    let mut paper = AppState::new();
    paper.apply_health(&HealthResponse::ready("algopal", OperationalMode::Paper));
    let paper_line = render(&paper, 200, 60);
    let paper_line = status_line(&paper_line).to_owned();
    assert!(paper_line.contains("PAPER"));
    assert!(!paper_line.contains("TESTNET"));
    assert!(!paper_line.contains("LIVE"));

    let mut testnet = AppState::new();
    testnet.apply_health(&HealthResponse::ready("algopal", OperationalMode::Testnet));
    let testnet_line = render(&testnet, 200, 60);
    let testnet_line = status_line(&testnet_line).to_owned();
    assert!(testnet_line.contains("TESTNET"));
    assert!(!testnet_line.contains("PAPER"));
    assert!(!testnet_line.contains("LIVE"));
}

#[test]
fn the_mode_badge_and_workspace_are_visible_at_every_practical_width() {
    let state = fully_populated_state();
    for width in [40u16, 60, 79, 80, 120] {
        let text = render(&state, width, 24);
        let line = status_line(&text);
        assert!(line.contains("QUANT//OS"), "width {width}: {line:?}");
        assert!(line.contains("PAPER"), "width {width}: {line:?}");
        assert!(line.chars().count() <= usize::from(width), "width {width}");
    }
}

#[test]
fn narrow_viewports_truncate_the_bar_without_panicking() {
    let state = fully_populated_state();
    for (width, height) in [(32u16, 10u16), (12, 6), (6, 4), (1, 1), (3, 2)] {
        let text = render(&state, width, height);
        assert_eq!(
            text.lines().count(),
            usize::from(height),
            "frame must fill {width}x{height}"
        );
        let line = status_line(&text);
        assert!(
            line.chars().count() <= usize::from(width),
            "{width} columns overflowed: {line:?}"
        );
    }
}

#[test]
fn a_multibyte_status_message_truncates_between_characters() {
    let mut state = AppState::new();
    state.report_offline(
        "データフィードが停止しました。接続を再試行しています。ネットワークを確認してください。",
    );

    let text = render(&state, 200, 60);
    let line = status_line(&text);

    assert!(
        line.contains("offline:"),
        "message prefix missing: {line:?}"
    );
    assert!(
        line.contains('デ'),
        "the message should be cut inside the text, not dropped: {line:?}"
    );
    assert!(
        !line.contains('\u{FFFD}'),
        "no replacement characters may appear"
    );
    assert!(line.chars().count() <= 200);

    // The exact same state must also survive a narrow frame.
    let narrow = render(&state, 24, 8);
    assert!(status_line(&narrow).chars().count() <= 24);
}

#[test]
fn the_zoom_marker_still_fits_at_eighty_columns() {
    let mut state = fully_populated_state();
    let _ = reduce(&mut state, Action::ToggleZoom);

    let text = render(&state, 80, 24);
    let line = status_line(&text);
    assert!(line.contains("ZOOM"), "zoom marker missing: {line:?}");
    assert!(line.contains("PAPER"), "mode badge missing next to zoom");
}

#[cfg(debug_assertions)]
#[test]
fn a_slow_debug_frame_does_not_read_sys_critical() {
    use std::time::Duration;

    // Debug builds draw far slower than the release binary the 16.7 ms frame
    // budget describes, so a frame over budget here says nothing about
    // overload. The strip must stay neutral instead of alarming.
    let mut state = fully_populated_state();
    for _ in 0..3 {
        state.record_frame_time(Duration::from_millis(30));
    }
    state.publish_telemetry();

    let text = render(&state, 160, 48);
    let strip = text.lines().nth(1).expect("telemetry strip row");
    assert!(strip.contains("SYS "), "telemetry strip missing: {strip:?}");
    assert!(
        strip.contains("SYS ◇ DEBUG"),
        "a debug build shows the neutral DEBUG state: {strip:?}"
    );
    assert!(
        !strip.contains("CRITICAL"),
        "slow debug drawing is not system overload: {strip:?}"
    );
}
