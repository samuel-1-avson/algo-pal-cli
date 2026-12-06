//! Default key bindings and the `keymap.toml` overlay.
//!
//! Defaults follow vim: `h/j/k/l` move focus, `Tab` and `Shift+Tab` cycle,
//! `R/M/E/I/G` jump to a workspace, `?` or `F1` opens help, and `q` or
//! `Ctrl+C` quits.
//!
//! A user file extends the defaults:
//!
//! ```toml
//! [[binding]]
//! key = "x"
//! action = "toggle_help"
//!
//! [[binding]]
//! key = "ctrl+r"
//! action = "refresh_health"
//! ```
//!
//! A file binding replaces the default binding for the same chord. Binding the
//! same chord twice in one file is a conflict and is reported instead of one
//! binding silently winning.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde::Deserialize;

use crate::action::Action;

/// One key chord: a key code plus the modifiers that must be held with it.
///
/// Character chords are normalized: the character is lowercased and, when no
/// `Ctrl` or `Alt` is held, `Shift` is dropped. That makes `M`, `m`, and
/// `Shift+m` the same chord while keeping `Ctrl+Shift+P` distinct from
/// `Ctrl+P`. Terminals disagree about whether a shifted character reports
/// `Shift`, and unmodified workspace letters are case-insensitive anyway.
/// Non-character keys keep their modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    code: KeyCode,
    modifiers: KeyModifiers,
}

impl Chord {
    /// Builds a normalized chord.
    #[must_use]
    pub fn new(code: KeyCode, modifiers: KeyModifiers) -> Self {
        let mut modifiers = modifiers;
        let code = match code {
            KeyCode::Char(character) => {
                if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                    modifiers.remove(KeyModifiers::SHIFT);
                }
                KeyCode::Char(character.to_ascii_lowercase())
            }
            other => other,
        };
        Self { code, modifiers }
    }

    /// The key code.
    #[must_use]
    pub const fn code(self) -> KeyCode {
        self.code
    }

    /// The modifiers that must be held.
    #[must_use]
    pub const fn modifiers(self) -> KeyModifiers {
        self.modifiers
    }

    /// Parses a chord such as `ctrl+c`, `shift+tab`, `f1`, or `?`.
    ///
    /// Modifier words are `ctrl`/`control`, `alt`/`meta`, and `shift`. The
    /// final token names the key; `plus` spells a literal plus sign.
    ///
    /// # Errors
    ///
    /// Returns [`KeymapError::UnknownKey`] when the key token is empty,
    /// unknown, or ambiguous.
    pub fn parse(spec: &str) -> Result<Self, KeymapError> {
        let mut modifiers = KeyModifiers::NONE;
        let mut code = None;
        for part in spec.split('+') {
            let token = part.trim();
            if token.is_empty() {
                continue;
            }
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => modifiers.insert(KeyModifiers::CONTROL),
                "alt" | "meta" => modifiers.insert(KeyModifiers::ALT),
                "shift" => modifiers.insert(KeyModifiers::SHIFT),
                _ => {
                    if code.is_some() {
                        return Err(KeymapError::UnknownKey(spec.to_owned()));
                    }
                    code = Some(
                        parse_key_code(token)
                            .ok_or_else(|| KeymapError::UnknownKey(token.to_owned()))?,
                    );
                }
            }
        }
        let code = code.ok_or_else(|| KeymapError::UnknownKey(spec.to_owned()))?;
        Ok(Self::new(code, modifiers))
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<String> = Vec::new();
        if self.modifiers.contains(KeyModifiers::CONTROL) {
            parts.push("ctrl".to_owned());
        }
        if self.modifiers.contains(KeyModifiers::ALT) {
            parts.push("alt".to_owned());
        }
        if self.modifiers.contains(KeyModifiers::SHIFT) {
            parts.push("shift".to_owned());
        }
        parts.push(key_label(self.code));
        write!(formatter, "{}", parts.join("+"))
    }
}

/// One chord-to-action mapping.
#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    /// The chord that triggers the action.
    pub chord: Chord,
    /// The action it triggers.
    pub action: Action,
}

impl Binding {
    /// Builds a binding from a key code and modifiers.
    #[must_use]
    pub fn new(code: KeyCode, modifiers: KeyModifiers, action: Action) -> Self {
        Self {
            chord: Chord::new(code, modifiers),
            action,
        }
    }
}

/// A resolved keymap: an ordered list of unique chords.
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    bindings: Vec<Binding>,
}

impl Keymap {
    /// Builds a keymap, rejecting two bindings for the same chord.
    ///
    /// # Errors
    ///
    /// Returns [`KeymapError::Conflict`] when a chord appears twice.
    pub fn from_bindings(bindings: Vec<Binding>) -> Result<Self, KeymapError> {
        let mut seen = HashSet::with_capacity(bindings.len());
        for binding in &bindings {
            if !seen.insert(binding.chord) {
                return Err(KeymapError::Conflict {
                    chord: binding.chord.to_string(),
                });
            }
        }
        Ok(Self { bindings })
    }

    /// The bindings, in declaration order.
    #[must_use]
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// Maps one key press to an action, or `None` when the key is unbound.
    ///
    /// Key-release and key-repeat events are ignored so a terminal that
    /// reports both phases never fires an action twice.
    #[must_use]
    pub fn action_for(&self, key: KeyEvent) -> Option<Action> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        let chord = Chord::new(key.code, key.modifiers);
        self.bindings
            .iter()
            .find(|binding| binding.chord == chord)
            .map(|binding| binding.action.clone())
    }

    /// Reads a `keymap.toml` overlay from disk.
    ///
    /// # Errors
    ///
    /// Returns [`KeymapError::Io`] when the file cannot be read and the parse
    /// or conflict errors of [`Self::from_toml`].
    pub fn load(path: impl AsRef<Path>) -> Result<Self, KeymapError> {
        let text = fs::read_to_string(path)?;
        Self::from_toml(&text)
    }

    /// Parses a `keymap.toml` document and layers it over the defaults.
    ///
    /// # Errors
    ///
    /// Returns [`KeymapError::Parse`] for invalid TOML,
    /// [`KeymapError::UnknownKey`] or [`KeymapError::UnknownAction`] for an
    /// unrecognized token, and [`KeymapError::Conflict`] when one chord is
    /// bound twice in the file.
    pub fn from_toml(text: &str) -> Result<Self, KeymapError> {
        let file: KeymapFile =
            toml::from_str(text).map_err(|error| KeymapError::Parse(error.to_string()))?;

        let mut overrides = Vec::with_capacity(file.binding.len());
        let mut seen = HashSet::with_capacity(file.binding.len());
        for raw in file.binding {
            let chord = Chord::parse(&raw.key)?;
            if !seen.insert(chord) {
                return Err(KeymapError::Conflict {
                    chord: chord.to_string(),
                });
            }
            let action = Action::from_name(&raw.action)
                .ok_or_else(|| KeymapError::UnknownAction(raw.action.clone()))?;
            overrides.push(Binding { chord, action });
        }

        Ok(Self::default().with_overrides(overrides))
    }

    /// Replaces default actions for overridden chords and appends new ones.
    fn with_overrides(mut self, overrides: Vec<Binding>) -> Self {
        for binding in overrides {
            if let Some(existing) = self
                .bindings
                .iter_mut()
                .find(|candidate| candidate.chord == binding.chord)
            {
                existing.action = binding.action;
            } else {
                self.bindings.push(binding);
            }
        }
        self
    }
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            bindings: default_bindings(),
        }
    }
}

/// The default vim-style bindings.
fn default_bindings() -> Vec<Binding> {
    let none = KeyModifiers::NONE;
    vec![
        Binding::new(KeyCode::Char('q'), none, Action::Quit),
        Binding::new(KeyCode::Char('c'), KeyModifiers::CONTROL, Action::Quit),
        Binding::new(KeyCode::Char('h'), none, Action::FocusLeft),
        Binding::new(KeyCode::Char('j'), none, Action::FocusDown),
        Binding::new(KeyCode::Char('k'), none, Action::FocusUp),
        Binding::new(KeyCode::Char('l'), none, Action::FocusRight),
        Binding::new(KeyCode::Tab, none, Action::FocusNextPane),
        Binding::new(KeyCode::BackTab, none, Action::FocusPrevPane),
        Binding::new(
            KeyCode::Char('r'),
            none,
            Action::SelectWorkspace(crate::state::Workspace::Research),
        ),
        Binding::new(
            KeyCode::Char('m'),
            none,
            Action::SelectWorkspace(crate::state::Workspace::Markets),
        ),
        Binding::new(
            KeyCode::Char('e'),
            none,
            Action::SelectWorkspace(crate::state::Workspace::Execution),
        ),
        Binding::new(
            KeyCode::Char('i'),
            none,
            Action::SelectWorkspace(crate::state::Workspace::Intelligence),
        ),
        Binding::new(
            KeyCode::Char('g'),
            none,
            Action::SelectWorkspace(crate::state::Workspace::Governance),
        ),
        Binding::new(KeyCode::Char(']'), none, Action::NextWorkspace),
        Binding::new(KeyCode::Char('['), none, Action::PrevWorkspace),
        Binding::new(KeyCode::Char('?'), none, Action::ToggleHelp),
        Binding::new(KeyCode::F(1), none, Action::ToggleHelp),
        Binding::new(KeyCode::Esc, none, Action::Dismiss),
        Binding::new(KeyCode::F(5), none, Action::RefreshHealth),
    ]
}

/// Maps one key press to an action using the default keymap.
///
/// This is the allocation-free convenience path for callers that do not load a
/// custom keymap; the shell uses [`Keymap::action_for`] directly.
#[must_use]
pub fn action_for_key(key: KeyEvent) -> Option<Action> {
    static DEFAULT_KEYMAP: LazyLock<Keymap> = LazyLock::new(Keymap::default);
    DEFAULT_KEYMAP.action_for(key)
}

/// The `keymap.toml` document.
#[derive(Debug, Deserialize)]
struct KeymapFile {
    #[serde(default)]
    binding: Vec<RawBinding>,
}

/// One `[[binding]]` entry.
#[derive(Debug, Deserialize)]
struct RawBinding {
    key: String,
    action: String,
}

/// A keymap could not be read, parsed, or resolved.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum KeymapError {
    /// The file could not be read.
    #[error("failed to read keymap: {0}")]
    Io(#[from] std::io::Error),
    /// The document is not valid TOML or does not match the schema.
    #[error("invalid keymap TOML: {0}")]
    Parse(String),
    /// A key token is not recognized.
    #[error("unknown key {0:?}")]
    UnknownKey(String),
    /// An action name is not recognized.
    #[error("unknown action {0:?}")]
    UnknownAction(String),
    /// One chord is bound more than once.
    #[error("key {chord:?} is bound more than once")]
    Conflict {
        /// The duplicated chord, formatted as it appears in the file.
        chord: String,
    },
}

/// Parses the key-name token of a chord specification.
fn parse_key_code(token: &str) -> Option<KeyCode> {
    let lowercase = token.to_ascii_lowercase();
    let named = match lowercase.as_str() {
        "space" => Some(KeyCode::Char(' ')),
        "tab" => Some(KeyCode::Tab),
        "backtab" => Some(KeyCode::BackTab),
        "enter" | "return" => Some(KeyCode::Enter),
        "esc" | "escape" => Some(KeyCode::Esc),
        "backspace" => Some(KeyCode::Backspace),
        "delete" | "del" => Some(KeyCode::Delete),
        "insert" | "ins" => Some(KeyCode::Insert),
        "home" => Some(KeyCode::Home),
        "end" => Some(KeyCode::End),
        "pageup" | "pgup" => Some(KeyCode::PageUp),
        "pagedown" | "pgdn" => Some(KeyCode::PageDown),
        "up" => Some(KeyCode::Up),
        "down" => Some(KeyCode::Down),
        "left" => Some(KeyCode::Left),
        "right" => Some(KeyCode::Right),
        "plus" => Some(KeyCode::Char('+')),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if let Some(number) = lowercase.strip_prefix('f')
        && let Ok(index) = number.parse::<u8>()
        && (1..=12).contains(&index)
    {
        return Some(KeyCode::F(index));
    }
    let mut characters = token.chars();
    match (characters.next(), characters.next()) {
        (Some(character), None) => Some(KeyCode::Char(character)),
        _ => None,
    }
}

/// Formats a key code the way `keymap.toml` spells it.
fn key_label(code: KeyCode) -> String {
    match code {
        KeyCode::Char(' ') => "space".to_owned(),
        KeyCode::Char(character) => character.to_string(),
        KeyCode::Tab => "tab".to_owned(),
        KeyCode::BackTab => "backtab".to_owned(),
        KeyCode::Enter => "enter".to_owned(),
        KeyCode::Esc => "esc".to_owned(),
        KeyCode::Backspace => "backspace".to_owned(),
        KeyCode::Delete => "delete".to_owned(),
        KeyCode::Insert => "insert".to_owned(),
        KeyCode::Home => "home".to_owned(),
        KeyCode::End => "end".to_owned(),
        KeyCode::PageUp => "pageup".to_owned(),
        KeyCode::PageDown => "pagedown".to_owned(),
        KeyCode::Up => "up".to_owned(),
        KeyCode::Down => "down".to_owned(),
        KeyCode::Left => "left".to_owned(),
        KeyCode::Right => "right".to_owned(),
        KeyCode::F(index) => format!("f{index}"),
        other => format!("{other:?}").to_ascii_lowercase(),
    }
}
