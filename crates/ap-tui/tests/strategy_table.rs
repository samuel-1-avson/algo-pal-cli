//! The Strategies table in the Intelligence workspace: the `Alt+f`, `Alt+o` and
//! `Alt+b` view keys, Enter on the displayed order, the accuracy column once
//! candles load, and the empty state while no bot runs.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ap_api::CandlesResponse;
use ap_core::enums::Timeframe;
use ap_core::money::{Price, Qty};
use ap_core::types::Candle;
use ap_strategy::StrategyRegistry;
use ap_tui::keymap::Keymap;
use ap_tui::widgets::strategy_table::{MIN_ACCURACY_SIGNALS, StrategyFilter, StrategySort};
use ap_tui::{Action, AppState, ToastSeverity, Viewport, Workspace, draw_frame, reduce};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

mod common;

/// `2026-01-01T00:00:00Z`, the workspace's frozen test epoch.
const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

fn instant(millis: i64) -> Timestamp {
    Timestamp::from_millisecond(millis).expect("valid instant")
}

fn price(value: f64) -> Price {
    Price::try_from(format!("{value:.4}").as_str()).expect("test price")
}

fn qty(value: f64) -> Qty {
    Qty::try_from(format!("{value:.4}").as_str()).expect("test quantity")
}

/// An hourly BTC/USD window with the given closes.
fn candles(closes: &[f64]) -> CandlesResponse {
    CandlesResponse {
        symbol: "BTC/USD".to_owned(),
        timeframe: Timeframe::H1,
        venue: None,
        candles: closes
            .iter()
            .enumerate()
            .map(|(index, close)| {
                let previous = if index == 0 {
                    *close
                } else {
                    closes[index - 1]
                };
                let index = u32::try_from(index).expect("small window");
                Candle {
                    time: instant(OPEN_MS + i64::from(index) * HOUR_MS),
                    open: price(previous),
                    high: price(close.max(previous) + 1.0),
                    low: price(close.min(previous) - 1.0),
                    close: price(*close),
                    volume: qty(100.0 + f64::from(index)),
                    trades: None,
                }
            })
            .collect(),
    }
}

/// A drifting series with a sine wave on top, which gives every family signals.
fn wave(count: u32) -> Vec<f64> {
    (0..count)
        .map(|i| 1000.0 + f64::from(i) * 0.5 + 12.0 * (f64::from(i) * 0.45).sin())
        .collect()
}

/// Whether the exec log holds an entry with `severity` whose text has `needle`.
fn logged(state: &AppState, severity: ToastSeverity, needle: &str) -> bool {
    state.chrome().log.iter().any(|entry| {
        entry.text.contains(needle) && matches!(entry.severity, Some(found) if found == severity)
    })
}

/// Renders the whole frame at `width` by `height` and returns its text.
fn render(state: &AppState, width: u16, height: u16) -> String {
    let mut state = state.clone();
    state.set_viewport(Viewport::new(width, height));
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    draw_frame(&mut terminal, &state).expect("frame renders");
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

/// A state on the Intelligence workspace with the Strategies pane focused.
fn strategies_focused() -> AppState {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::SelectWorkspace(Workspace::Intelligence));
    let _ = reduce(&mut state, Action::FocusPaneNamed("Strategies".to_owned()));
    state
}

#[test]
fn alt_f_alt_o_and_alt_b_are_the_strategy_view_keys() {
    let keymap = Keymap::default();
    let alt = |code| KeyEvent::new(code, KeyModifiers::ALT);
    assert_eq!(
        keymap.action_for(alt(KeyCode::Char('f'))),
        Some(Action::CycleStrategyFilter)
    );
    assert_eq!(
        keymap.action_for(alt(KeyCode::Char('o'))),
        Some(Action::CycleStrategySort)
    );
    assert_eq!(
        keymap.action_for(alt(KeyCode::Char('b'))),
        Some(Action::ToggleStrategyBars)
    );
    // The plain letters keep their workspace and chart meanings.
    assert_eq!(
        keymap.action_for(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE)),
        Some(Action::ToggleRail)
    );
}

#[test]
fn each_view_key_changes_its_setting_and_announces_it() {
    let mut state = AppState::new();
    assert_eq!(state.strategy_view().filter, StrategyFilter::All);

    let _ = reduce(&mut state, Action::CycleStrategyFilter);
    assert_eq!(state.strategy_view().filter, StrategyFilter::Active);
    assert!(logged(
        &state,
        ToastSeverity::Info,
        "Strategy filter: ACTIVE"
    ));

    let _ = reduce(&mut state, Action::CycleStrategySort);
    assert_eq!(state.strategy_view().sort, StrategySort::Accuracy);
    assert!(logged(
        &state,
        ToastSeverity::Info,
        "Strategy sort: ACCURACY"
    ));

    let _ = reduce(&mut state, Action::ToggleStrategyBars);
    assert!(!state.strategy_view().bars);
    assert!(logged(&state, ToastSeverity::Info, "Strategy bars: OFF"));
}

#[test]
fn enter_opens_the_strategy_at_the_top_of_the_sorted_table() {
    let mut state = strategies_focused();
    // STATUS → ACCURACY → WIN RATE → PNL → NAME.
    for _ in 0..4 {
        let _ = reduce(&mut state, Action::CycleStrategySort);
    }
    assert_eq!(state.strategy_view().sort, StrategySort::Name);

    let expected = StrategyRegistry::definitions()
        .iter()
        .min_by(|a, b| a.name.cmp(b.name))
        .expect("the registry is not empty")
        .id;

    let effects = reduce(
        &mut state,
        Action::ActivateSelection {
            now: instant(OPEN_MS),
        },
    );
    assert_eq!(
        state.workspace(),
        Workspace::Research,
        "Enter opens the Strategy Lab"
    );
    // `Effect` prints the variant name (`Strategy(AiAdaptiveEnsemble)`), so match that form.
    let expected_variant = format!("{expected:?}");
    assert!(
        effects
            .iter()
            .any(|effect| format!("{effect:?}").contains(&expected_variant)),
        "Enter loads the first displayed strategy, {expected_variant}: {effects:?}"
    );
}

#[test]
fn filters_for_bots_show_an_honest_empty_state() {
    let mut state = strategies_focused();
    let text = render(&state, 200, 60);
    assert!(text.contains("ACCURACY"), "the column header:\n{text}");
    assert!(text.contains("IDLE"), "every row is idle:\n{text}");
    assert!(!text.contains("cannot show running bots"), "ALL has rows");

    let _ = reduce(&mut state, Action::CycleStrategyFilter);
    let text = render(&state, 200, 60);
    assert!(
        text.contains("cannot show running bots"),
        "ACTIVE says why it is empty:\n{text}"
    );
}

#[test]
fn accuracy_is_computed_from_loaded_candles_and_bounded() {
    let mut state = AppState::new();
    assert!(
        state.data().strategy_accuracy.is_empty(),
        "nothing is computed before candles load"
    );

    // The accuracy column is filled by the same off-thread job as the snapshot;
    // settle it the way the shell's worker does.
    common::load_candles(&mut state, candles(&wave(150)));
    let accuracy = &state.data().strategy_accuracy;
    assert_eq!(accuracy.len(), StrategyRegistry::definitions().len());
    assert!(
        accuracy.iter().flatten().any(|found| found.signals > 0),
        "a 150-bar wave gives at least one strategy scorable signals: {accuracy:?}"
    );
    assert!(
        accuracy
            .iter()
            .flatten()
            .all(|found| found.hits <= found.signals),
        "every accuracy is a share: {accuracy:?}"
    );

    common::load_candles(&mut state, candles(&wave(20)));
    assert!(
        state.data().strategy_accuracy.iter().all(Option::is_none),
        "under 36 bars nothing is scored"
    );
}

/// A strategy that gave nine signals and was right nine times is not a strategy
/// that is right all the time.
#[test]
fn a_strategy_with_few_signals_shows_how_many_and_no_percentage() {
    let mut state = strategies_focused();
    common::load_candles(&mut state, candles(&wave(240)));
    let accuracy = state.data().strategy_accuracy.clone();
    let names = StrategyRegistry::definitions().iter().map(|it| it.name);
    for bars in [true, false] {
        if state.strategy_view().bars != bars {
            let _ = reduce(&mut state, Action::ToggleStrategyBars);
        }
        let text = render(&state, 200, 60);
        let (mut few, mut enough) = (0, 0);
        for (name, found) in names.clone().zip(&accuracy) {
            let found = found.expect("240 bars are enough to check");
            let start: String = name.chars().take(12).collect();
            let row = text.lines().find(|line| line.contains(&start));
            let row = row.unwrap_or_else(|| panic!("{name} missing:\n{text}"));
            if found.signals < MIN_ACCURACY_SIGNALS {
                few += 1;
                let said = match (found.signals, bars) {
                    (1, true) => "1 signal ".to_owned(),
                    (count, true) => format!("{count} signals"),
                    (count, false) => format!("{count} sig"),
                };
                assert!(row.contains(&said), "{said:?}: {row}");
                assert!(!row.contains('%'), "{row}");
            } else {
                enough += 1;
                let rate = f64::from(found.hits) * 100.0 / f64::from(found.signals);
                assert!(row.contains(&format!("{rate:.1}%")), "{found:?}: {row}");
            }
        }
        assert!(
            few > 0 && enough > 0,
            "{few} with few, {enough} with enough"
        );
    }
}

#[test]
fn the_help_overlay_lists_the_strategy_view_keys() {
    let mut state = AppState::new();
    let _ = reduce(&mut state, Action::ToggleHelp);
    let text = render(&state, 200, 60);
    assert!(
        text.contains("Alt+f/o/b"),
        "help lists the view keys:\n{text}"
    );
}
