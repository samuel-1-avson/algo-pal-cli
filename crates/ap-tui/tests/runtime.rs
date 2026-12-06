//! Event translation and dirty-frame/frame-cap rules.
//!
//! No terminal, no runtime, and no network: the limiter takes an injected
//! `Instant`, and every event is constructed in memory.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use ap_tui::{Action, FrameLimiter, Keymap, LoopOptions, action_for_event};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn mouse(kind: MouseEventKind) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    })
}

#[test]
fn the_default_loop_runs_at_thirty_fps() {
    let options = LoopOptions::default();
    assert_eq!(options.max_fps, 30);
    assert_eq!(options.tick, Duration::from_millis(16));
}

#[test]
fn a_clean_state_never_draws() {
    let mut limiter = FrameLimiter::new(30);
    let start = Instant::now();
    assert!(
        limiter.should_draw(true, start),
        "the first dirty frame draws"
    );

    limiter.mark_drawn(start);
    assert!(
        !limiter.should_draw(false, start + Duration::from_secs(10)),
        "a clean state must not redraw even after the cap"
    );
}

#[test]
fn the_frame_cap_blocks_a_second_frame_inside_the_interval() {
    let mut limiter = FrameLimiter::new(30);
    let start = Instant::now();
    assert!(limiter.should_draw(true, start));
    limiter.mark_drawn(start);

    assert!(!limiter.should_draw(true, start + Duration::from_millis(10)));
    assert!(!limiter.should_draw(true, start + Duration::from_millis(33)));
    assert!(limiter.should_draw(true, start + Duration::from_millis(34)));
}

#[test]
fn zero_fps_is_clamped_to_one_frame_per_second() {
    let mut limiter = FrameLimiter::new(0);
    let start = Instant::now();
    assert!(limiter.should_draw(true, start));
    limiter.mark_drawn(start);

    assert!(!limiter.should_draw(true, start + Duration::from_millis(999)));
    assert!(limiter.should_draw(true, start + Duration::from_secs(1)));
}

#[test]
fn key_events_go_through_the_default_keymap() {
    let keymap = Keymap::default();

    assert_eq!(
        action_for_event(&key(KeyCode::Char('h')), &keymap),
        Some(Action::FocusLeft)
    );
    assert_eq!(
        action_for_event(&key(KeyCode::Char('j')), &keymap),
        Some(Action::FocusDown)
    );
    assert_eq!(
        action_for_event(&key(KeyCode::Char('k')), &keymap),
        Some(Action::FocusUp)
    );
    assert_eq!(
        action_for_event(&key(KeyCode::Char('l')), &keymap),
        Some(Action::FocusRight)
    );
    assert_eq!(
        action_for_event(&key(KeyCode::Tab), &keymap),
        Some(Action::FocusNextPane)
    );
}

#[test]
fn mouse_wheel_and_resize_translate_to_actions() {
    let keymap = Keymap::default();

    assert_eq!(
        action_for_event(&mouse(MouseEventKind::ScrollUp), &keymap),
        Some(Action::ScrollUp)
    );
    assert_eq!(
        action_for_event(&mouse(MouseEventKind::ScrollDown), &keymap),
        Some(Action::ScrollDown)
    );
    assert_eq!(
        action_for_event(&Event::Resize(120, 40), &keymap),
        Some(Action::Resize)
    );
}

#[test]
fn clicks_and_key_releases_are_ignored() {
    let keymap = Keymap::default();

    assert_eq!(
        action_for_event(
            &mouse(MouseEventKind::Down(crossterm::event::MouseButton::Left)),
            &keymap
        ),
        None
    );

    let release = Event::Key(KeyEvent {
        kind: KeyEventKind::Release,
        ..KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
    });
    assert_eq!(action_for_event(&release, &keymap), None);
}

#[test]
fn scroll_actions_move_focus_through_the_reducer() {
    let mut state = ap_tui::AppState::new();
    let _ = ap_tui::reduce(&mut state, Action::ScrollDown);
    assert_eq!(state.focus(), ap_tui::PaneId::new(1));
    let _ = ap_tui::reduce(&mut state, Action::ScrollUp);
    assert_eq!(state.focus(), ap_tui::PaneId::new(0));
}
