//! Palette and `:` command-line behaviour through the real reducer and
//! `TestBackend` render path.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_tui::{
    Action, AppState, CommandLineState, Effect, Keymap, PaletteState, Viewport, Workspace,
    draw_frame, palette_entries, palette_filtered, reduce,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;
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

fn render(state: &AppState, width: u16, height: u16) -> String {
    let mut state = state.clone();
    state.set_viewport(Viewport::new(width, height));
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    draw_frame(&mut terminal, &state).expect("frame renders");
    text_of(&terminal)
}

fn type_text(state: &mut AppState, text: &str) {
    for character in text.chars() {
        let _ = reduce(state, Action::PaletteInput(character));
    }
}

#[test]
fn ctrl_k_opens_the_palette_and_escape_closes_it() {
    let keymap = Keymap::default();
    let open = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert_eq!(keymap.action_for(open), Some(Action::OpenPalette));

    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenPalette);
    assert!(state.palette_visible());
    let text = render(&state, 80, 24);
    assert!(
        text.contains("Command Palette"),
        "palette title missing:\n{text}"
    );
    assert!(
        text.contains("Workspaces"),
        "workspace group missing:\n{text}"
    );

    let _ = reduce(&mut state, Action::ClosePalette);
    assert!(!state.palette_visible());
}

#[test]
fn the_palette_finds_all_fourteen_strategies() {
    let state = AppState::new();
    assert_eq!(
        palette_entries(&state)
            .iter()
            .filter(|entry| entry.group == "Strategies")
            .count(),
        14
    );

    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenPalette);
    type_text(&mut state, "ema");
    let filtered = palette_filtered(&state);
    assert!(!filtered.is_empty());
    assert!(filtered[0].label.contains("EMA"));
    let text = render(&state, 200, 60);
    assert!(
        text.contains(&filtered[0].label),
        "strategy label missing from palette:\n{text}"
    );
}

#[test]
fn the_command_line_uses_the_cli_workspace_verb() {
    let keymap = Keymap::default();
    let open = KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE);
    assert_eq!(keymap.action_for(open), Some(Action::OpenCommandLine));

    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenCommandLine);
    for character in "workspace markets".chars() {
        let _ = reduce(&mut state, Action::CommandLineInput(character));
    }
    let text = render(&state, 80, 24);
    assert!(
        text.contains("quant@os:~$ workspace markets"),
        "command line missing:\n{text}"
    );

    let now = "2026-12-06T00:00:00Z".parse::<Timestamp>().unwrap();
    let _ = reduce(
        &mut state,
        Action::CommandLineSubmit {
            input: "workspace markets".to_owned(),
            now,
        },
    );
    assert_eq!(state.workspace(), Workspace::Markets);
    assert!(!state.command_line_visible());
}

#[test]
fn an_invalid_command_stays_open_with_an_error() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenCommandLine);
    let now = "2026-12-06T00:00:00Z".parse::<Timestamp>().unwrap();
    let _ = reduce(
        &mut state,
        Action::CommandLineSubmit {
            input: "workspace nowhere".to_owned(),
            now,
        },
    );
    assert!(state.command_line_visible());
    assert!(state.command_line().error().is_some());
    assert!(render(&state, 80, 24).contains("unknown workspace"));
}

#[test]
fn a_backtest_command_emits_the_same_effect_as_the_cli_path() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenCommandLine);
    let now = "2026-12-06T00:00:00Z".parse::<Timestamp>().unwrap();
    let effects = reduce(
        &mut state,
        Action::CommandLineSubmit {
            input: "backtest --strategy ema_crossover --symbol BTC/USD --tf 1h --from 2024-01-01"
                .to_owned(),
            now,
        },
    );
    let [effect] = effects.as_slice() else {
        panic!("expected exactly one effect, got {effects:?}");
    };
    assert!(matches!(effect.call(), Effect::Backtest(_)));
    assert!(!state.command_line_visible());
}

#[test]
fn a_lower_palette_selection_scrolls_into_view() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::OpenPalette);
    for _ in 0..30 {
        let _ = reduce(&mut state, Action::PaletteNext);
    }
    let entries = palette_filtered(&state);
    let selected = state
        .palette()
        .selected()
        .min(entries.len().saturating_sub(1));
    let label = entries[selected].label.clone();
    let text = render(&state, 80, 24);
    assert!(
        text.contains(&label),
        "selected palette row `{label}` must stay visible:\n{text}"
    );
}

#[test]
fn palette_and_command_line_state_are_exposed_for_tests() {
    let palette = PaletteState::default();
    assert!(!palette.is_open());
    let command_line = CommandLineState::default();
    assert!(!command_line.is_open());
}
