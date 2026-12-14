//! The `[KILL]` control (D-112).
//!
//! `[KILL]`, `:kill` and the palette entry open a confirmation that takes every
//! key. Trading stops only when `HALT` is typed and Enter pressed: four letters
//! in order, which no stray key and no key held down produces. The app then
//! sends one `kill.set` with its own key ([`ap_api::halt_trading`]) and says
//! what the daemon answered. It never shows a halt the daemon has not
//! reported: the status bar follows the daemon's own looks.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::action::Action;

/// The word that confirms a halt.
pub const CONFIRM_WORD: &str = "HALT";

/// How long the daemon has to answer a stop.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// The most letters the confirmation holds; more are ignored.
const MAX_TYPED: usize = 8;

/// The state of the `[KILL]` control.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KillControl {
    /// What has been typed into the open confirmation; `None` while it is closed.
    typed: Option<String>,
    /// A stop is on its way to the daemon.
    sending: bool,
}

impl KillControl {
    /// What has been typed, while the confirmation is open.
    #[must_use]
    pub fn typed(&self) -> Option<&str> {
        self.typed.as_deref()
    }

    /// Whether a stop is on its way to the daemon.
    #[must_use]
    pub const fn sending(&self) -> bool {
        self.sending
    }

    /// Whether what has been typed confirms the halt.
    #[must_use]
    pub fn confirmed(&self) -> bool {
        self.typed.as_deref() == Some(CONFIRM_WORD)
    }

    pub(crate) fn open(&mut self) {
        self.typed = Some(String::new());
    }

    /// Adds a letter, in upper case. Anything else is ignored.
    pub(crate) fn type_letter(&mut self, letter: char) {
        if let Some(typed) = self.typed.as_mut()
            && letter.is_ascii_alphabetic()
            && typed.len() < MAX_TYPED
        {
            typed.push(letter.to_ascii_uppercase());
        }
    }

    pub(crate) fn backspace(&mut self) {
        if let Some(typed) = self.typed.as_mut() {
            typed.pop();
        }
    }

    /// Closes the confirmation; whether it was open.
    pub(crate) fn close(&mut self) -> bool {
        self.typed.take().is_some()
    }

    pub(crate) fn sent(&mut self) {
        self.typed = None;
        self.sending = true;
    }

    pub(crate) fn answered(&mut self) {
        self.sending = false;
    }
}

/// Turns a key into an action while the confirmation is open.
///
/// Every key is consumed here, so nothing acts behind the box. Only `Ctrl+C`
/// quits.
#[must_use]
pub fn kill_confirm_action(key: KeyEvent) -> Option<Action> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Esc => Some(Action::KillConfirmCancel),
        KeyCode::Enter => Some(Action::KillConfirmSubmit),
        KeyCode::Backspace => Some(Action::KillConfirmBackspace),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Char(character)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            Some(Action::KillConfirmInput(character))
        }
        _ => None,
    }
}
