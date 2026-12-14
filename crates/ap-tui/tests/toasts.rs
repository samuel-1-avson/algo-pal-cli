//! Toast lifecycle and rendering through the reducer.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::ApiError;
use ap_tui::{Action, AppState, RequestKind, ToastSeverity, Viewport, draw_frame, reduce};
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
/// Geometry is solved against the state viewport, so it is set to the backend
/// size before drawing.
fn render(state: &AppState, width: u16, height: u16) -> String {
    let mut state = state.clone();
    state.set_viewport(Viewport::new(width, height));
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    draw_frame(&mut terminal, &state).expect("frame renders");
    text_of(&terminal)
}

/// Pushes one toast through the reducer.
fn notify(state: &mut AppState, severity: ToastSeverity, message: &str) {
    let _ = reduce(
        state,
        Action::Notify {
            severity,
            message: message.to_owned(),
        },
    );
}

#[test]
fn a_toast_renders_with_its_severity_word_and_message() {
    let mut state = AppState::new();
    notify(&mut state, ToastSeverity::Warning, "feed stalled on BTC");

    let text = render(&state, 80, 24);
    assert!(text.contains("WARN"), "severity word missing:\n{text}");
    assert!(
        text.contains("feed stalled on BTC"),
        "message missing:\n{text}"
    );
    assert!(text.contains('⚠'), "severity glyph missing:\n{text}");
}

#[test]
fn every_severity_has_its_own_word_and_glyph() {
    for (severity, word, glyph) in [
        (ToastSeverity::Info, "INFO", 'ℹ'),
        (ToastSeverity::Success, "OK", '✓'),
        (ToastSeverity::Warning, "WARN", '⚠'),
        (ToastSeverity::Error, "ERR", '✕'),
    ] {
        let mut state = AppState::new();
        notify(&mut state, severity, "checked");
        let text = render(&state, 80, 24);
        assert!(text.contains(word), "{word} missing:\n{text}");
        assert!(text.contains(glyph), "{glyph} missing:\n{text}");
    }
}

#[test]
fn a_toast_expires_after_its_ttl_ticks() {
    let mut state = AppState::new();
    notify(&mut state, ToastSeverity::Info, "loaded strategies");
    assert_eq!(state.toasts().visible().len(), 1);

    for _ in 1..ToastSeverity::Info.ttl_ticks() {
        let _ = reduce(&mut state, Action::Tick);
    }
    assert_eq!(
        state.toasts().visible().len(),
        1,
        "the toast must survive until its expiry tick"
    );

    let _ = reduce(&mut state, Action::Tick);
    assert!(
        state.toasts().is_empty(),
        "the toast must be gone after its TTL"
    );
    let text = render(&state, 80, 24);
    assert!(!text.contains("loaded strategies"));
}

#[test]
fn errors_linger_longer_than_successes() {
    assert!(ToastSeverity::Error.ttl_ticks() > ToastSeverity::Success.ttl_ticks());
}

#[test]
fn at_most_three_toasts_render_and_the_newest_win() {
    let mut state = AppState::new();
    for message in ["first", "second", "third", "fourth", "fifth"] {
        notify(&mut state, ToastSeverity::Info, message);
    }

    assert_eq!(state.toasts().visible().len(), 3);
    let text = render(&state, 80, 24);
    assert!(text.contains("third"), "newest toast missing:\n{text}");
    assert!(text.contains("fourth"), "newest toast missing:\n{text}");
    assert!(text.contains("fifth"), "newest toast missing:\n{text}");
    assert!(!text.contains("first"), "oldest toast must drop:\n{text}");
    assert!(!text.contains("second"), "oldest toast must drop:\n{text}");
}

#[test]
fn dismiss_drops_the_oldest_toast_before_touching_anything_else() {
    let mut state = AppState::new();
    notify(&mut state, ToastSeverity::Info, "one");
    notify(&mut state, ToastSeverity::Info, "two");

    let _ = reduce(&mut state, Action::Dismiss);
    let remaining: Vec<&str> = state
        .toasts()
        .visible()
        .iter()
        .map(ap_tui::Toast::message)
        .collect();
    assert_eq!(remaining, vec!["two"]);
    assert!(!state.help_visible(), "dismiss must not open anything");
}

#[test]
fn dismissing_with_nothing_queued_is_a_no_op() {
    let mut state = AppState::new();
    state.mark_clean();
    let _ = reduce(&mut state, Action::Dismiss);
    assert!(!state.is_dirty(), "an empty dismiss must not redraw");
}

#[test]
fn a_tick_that_expires_nothing_does_not_force_a_redraw() {
    let mut state = AppState::new();
    notify(&mut state, ToastSeverity::Warning, "slow feed");
    state.mark_clean();

    let _ = reduce(&mut state, Action::Tick);
    assert!(
        !state.is_dirty(),
        "a tick with a live toast must stay quiet"
    );
}

#[test]
fn a_failed_request_raises_an_error_toast() {
    let mut state = AppState::new();
    let _ = reduce(
        &mut state,
        Action::RequestFailed {
            request: RequestKind::Strategies,
            reason: "connection refused".into(),
        },
    );

    let visible = state.toasts().visible();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].severity(), ToastSeverity::Error);
    assert!(visible[0].message().contains("connection refused"));

    let text = render(&state, 80, 24);
    assert!(text.contains("ERR"), "error toast missing:\n{text}");
    assert!(text.contains("connection refused"));
}

#[test]
fn toasts_stay_above_the_footer_at_both_reference_sizes() {
    let mut state = AppState::new();
    notify(&mut state, ToastSeverity::Warning, "watch this space");

    for (width, height) in [(80u16, 24u16), (200, 60)] {
        let text = render(&state, width, height);
        let rows: Vec<&str> = text.lines().collect();
        let row = rows
            .iter()
            .position(|line| line.contains("watch this space"))
            .unwrap_or_else(|| panic!("toast row missing at {width}x{height}"));
        assert!(row > 0, "a toast must not cover the status bar");
        assert!(
            row < rows.len() - 1,
            "a toast must stay above the footer at {width}x{height}"
        );
    }
}

#[test]
fn a_long_store_command_wraps_and_its_tail_stays_readable() {
    let mut state = AppState::new();
    let path = "C:/Users/samue/.algopal-audit-20261213/agents/tui/soak/ledger.sqlite";
    notify(
        &mut state,
        ToastSeverity::Warning,
        &format!(
            "STOPPED NOTHING: algopal kill halt --store \"{path}\" stops trading; \
             not connected to the daemon"
        ),
    );

    let text = render(&state, 80, 24);
    let rows: Vec<&str> = text.lines().collect();
    let first = rows
        .iter()
        .position(|row| row.contains("STOPPED NOTHING"))
        .expect("warning row");
    let last = first
        + rows[first..]
            .iter()
            .position(|row| row.contains("daemon"))
            .expect("tail row");
    // Slice the toast's own 46 columns (x = 80 - 46 - 2).
    let toast_text: String = rows[first..=last]
        .iter()
        .map(|row| row.chars().skip(32).take(46).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    let flat: String = toast_text.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        flat.contains(
            "--store\"C:/Users/samue/.algopal-audit-20261213/agents/tui/soak/ledger.sqlite\""
        ),
        "the store command was not readable in full:\n{toast_text}"
    );
    assert!(
        flat.contains("notconnectedtothedaemon"),
        "the hint's tail was elided:\n{toast_text}"
    );
    // The toast's own rows are wrapped, never elided.
    assert!(
        toast_text.lines().all(|row| !row.contains('…')),
        "a readable hint must not be elided:\n{toast_text}"
    );
    // Every wrapped row stays above the footer.
    let footer = rows.len() - 1;
    assert!(
        rows[..footer]
            .iter()
            .all(|row| !row.contains("quant@os:~$")),
        "the toast covered the footer:\n{text}"
    );
    assert!(
        rows[footer].contains("quant@os:~$"),
        "the footer must stay on the last row:\n{text}"
    );
}

#[test]
fn a_multibyte_toast_message_is_cut_between_characters() {
    let mut state = AppState::new();
    notify(
        &mut state,
        ToastSeverity::Error,
        "データフィードの接続が切断されました。再試行しています。",
    );

    let text = render(&state, 80, 24);
    assert!(text.contains("ERR"), "severity missing:\n{text}");
    assert!(text.contains('デ'), "message missing:\n{text}");
    assert!(!text.contains('\u{FFFD}'));
}

/// Compiles against the public error type the shell maps into a toast reason.
#[test]
fn api_errors_can_be_rendered_as_toast_text() {
    let error = ApiError::history("history store offline");
    let mut state = AppState::new();
    notify(&mut state, ToastSeverity::Error, &error.to_string());
    assert!(
        state.toasts().visible()[0]
            .message()
            .contains("history store offline")
    );
}
