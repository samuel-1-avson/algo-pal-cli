//! `keymap.toml` loading, overrides, and conflict detection.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;

use ap_tui::keymap::Chord;
use ap_tui::{Action, Keymap, KeymapError, Workspace};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn lookup(keymap: &Keymap, code: KeyCode) -> Option<Action> {
    keymap.action_for(press(code, KeyModifiers::NONE))
}

#[test]
fn default_bindings_are_unique_and_cover_the_vim_surface() {
    let keymap = Keymap::default();
    let unique: HashSet<Chord> = keymap.bindings().iter().map(|row| row.chord).collect();
    assert_eq!(
        unique.len(),
        keymap.bindings().len(),
        "the default keymap must not bind one chord twice"
    );

    assert_eq!(lookup(&keymap, KeyCode::Char('q')), Some(Action::Quit));
    assert_eq!(lookup(&keymap, KeyCode::Char('h')), Some(Action::FocusLeft));
    assert_eq!(lookup(&keymap, KeyCode::Char('j')), Some(Action::FocusDown));
    assert_eq!(lookup(&keymap, KeyCode::Char('k')), Some(Action::FocusUp));
    assert_eq!(
        lookup(&keymap, KeyCode::Char('l')),
        Some(Action::FocusRight)
    );
    assert_eq!(lookup(&keymap, KeyCode::Tab), Some(Action::FocusNextPane));
    assert_eq!(lookup(&keymap, KeyCode::F(1)), Some(Action::ToggleHelp));
    assert_eq!(
        lookup(&keymap, KeyCode::Char('?')),
        Some(Action::ToggleHelp)
    );
    assert_eq!(lookup(&keymap, KeyCode::Esc), Some(Action::Dismiss));
}

#[test]
fn workspace_letters_are_case_insensitive() {
    let keymap = Keymap::default();
    for (code, workspace) in [
        (KeyCode::Char('R'), Workspace::Research),
        (KeyCode::Char('m'), Workspace::Markets),
        (KeyCode::Char('E'), Workspace::Execution),
        (KeyCode::Char('i'), Workspace::Intelligence),
        (KeyCode::Char('G'), Workspace::Governance),
    ] {
        assert_eq!(
            lookup(&keymap, code),
            Some(Action::SelectWorkspace(workspace))
        );
    }
}

#[test]
fn control_c_quits_with_the_default_map() {
    let keymap = Keymap::default();
    assert_eq!(
        keymap.action_for(press(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        Some(Action::Quit)
    );
}

#[test]
fn a_toml_overlay_replaces_defaults_and_adds_bindings() {
    let keymap = Keymap::from_toml(
        r#"
        [[binding]]
        key = "x"
        action = "toggle_help"

        [[binding]]
        key = "q"
        action = "dismiss"
        "#,
    )
    .expect("overlay parses");

    assert_eq!(
        lookup(&keymap, KeyCode::Char('x')),
        Some(Action::ToggleHelp)
    );
    assert_eq!(
        lookup(&keymap, KeyCode::Char('q')),
        Some(Action::Dismiss),
        "a file binding replaces the default"
    );
    assert_eq!(
        lookup(&keymap, KeyCode::Char('h')),
        Some(Action::FocusLeft),
        "untouched defaults remain"
    );
}

#[test]
fn chord_specs_parse_modifiers_and_named_keys() {
    let ctrl_shift_p = Chord::parse("ctrl+shift+p").expect("parses");
    assert_eq!(ctrl_shift_p.code(), KeyCode::Char('p'));
    assert!(ctrl_shift_p.modifiers().contains(KeyModifiers::CONTROL));
    assert!(ctrl_shift_p.modifiers().contains(KeyModifiers::SHIFT));

    assert_eq!(Chord::parse("f5").expect("parses").code(), KeyCode::F(5));
    assert_eq!(
        Chord::parse("?").expect("parses").code(),
        KeyCode::Char('?')
    );
    assert_eq!(
        Chord::parse("space").expect("parses").code(),
        KeyCode::Char(' ')
    );
}

#[test]
fn a_chord_bound_twice_in_one_file_is_a_conflict() {
    let error = Keymap::from_toml(
        r#"
        [[binding]]
        key = "x"
        action = "toggle_help"

        [[binding]]
        key = "X"
        action = "dismiss"
        "#,
    )
    .expect_err("duplicate chord must fail");

    assert!(
        matches!(error, KeymapError::Conflict { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn unknown_actions_and_keys_are_typed_errors() {
    let bad_action = Keymap::from_toml(
        r#"
        [[binding]]
        key = "x"
        action = "does_not_exist"
        "#,
    )
    .expect_err("unknown action must fail");
    assert!(
        matches!(bad_action, KeymapError::UnknownAction(_)),
        "unexpected error: {bad_action}"
    );

    let bad_key = Keymap::from_toml(
        r#"
        [[binding]]
        key = "ctrl+hyper+x"
        action = "toggle_help"
        "#,
    )
    .expect_err("unknown key must fail");
    assert!(
        matches!(bad_key, KeymapError::UnknownKey(_)),
        "unexpected error: {bad_key}"
    );
}

#[test]
fn invalid_toml_is_a_parse_error() {
    let error = Keymap::from_toml("[[binding]\nkey = ").expect_err("invalid TOML must fail");
    assert!(
        matches!(error, KeymapError::Parse(_)),
        "unexpected error: {error}"
    );
}

#[test]
fn a_missing_file_is_an_io_error() {
    let missing =
        std::env::temp_dir().join(format!("ap-tui-keymap-missing-{}.toml", std::process::id()));
    let error = Keymap::load(missing).expect_err("missing file must fail");
    assert!(
        matches!(error, KeymapError::Io(_)),
        "unexpected error: {error}"
    );
}

#[test]
fn an_empty_file_keeps_every_default() {
    let keymap = Keymap::from_toml("").expect("empty overlay parses");
    assert_eq!(keymap.bindings().len(), Keymap::default().bindings().len());
    assert_eq!(lookup(&keymap, KeyCode::Char('q')), Some(Action::Quit));
}
