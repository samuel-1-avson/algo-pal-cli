//! Terminal lifecycle and the blocking event loop.
//!
//! The shell is deliberately small: enter the terminal, draw when the state is
//! dirty, read one crossterm event, reduce it, repeat. Phase 4 task T01
//! replaces `event::read` with the async event stream and a tick; the terminal
//! guard, the reducer, and the rendering path stay the same.
//!
//! # Terminal safety
//!
//! [`TerminalSession::enter`] enables raw mode and the alternate screen. A
//! `RestoreGuard` restores both on drop, and a process-wide panic hook restores
//! them before the previous hook prints the panic message. A session that never
//! entered the terminal cannot corrupt a later normal-mode exit, because the
//! hook only acts while the `SESSION_ACTIVE` flag is set.

use std::io::{self, Stdout};
use std::panic::{PanicHookInfo, set_hook, take_hook};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use ap_api::ApiClient;
use crossterm::cursor::Show;
use crossterm::event::{self, Event};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};

use crate::TuiError;
use crate::keymap::action_for_key;
use crate::reduce::{Effect, reduce};
use crate::render::render;
use crate::state::AppState;

/// Whether a session currently owns the terminal modes.
static SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);

type PanicHook = Box<dyn Fn(&PanicHookInfo<'_>) + Send + Sync + 'static>;

/// The hook installed before ours, invoked after the terminal is restored so
/// panic reporting and backtraces keep working.
static PREVIOUS_HOOK: OnceLock<PanicHook> = OnceLock::new();

/// Runs the TUI until the user quits.
///
/// The health probe runs before the terminal is entered. A failed probe opens
/// the interface in the offline state instead of aborting, so the operator can
/// still see the frame and the reason.
///
/// # Errors
///
/// Returns [`TuiError::Io`] when the terminal cannot be entered, drawn, or
/// read.
pub fn run(client: &dyn ApiClient) -> Result<(), TuiError> {
    let mut state = AppState::new();
    match client.health() {
        Ok(health) => state.apply_health(&health),
        Err(error) => state.report_offline(&error.to_string()),
    }

    let mut session = TerminalSession::enter()?;
    loop {
        if state.is_dirty() {
            session.draw(&state)?;
            state.mark_clean();
        }

        match event::read()? {
            Event::Key(key) => {
                if let Some(action) = action_for_key(key) {
                    let effects = reduce(&mut state, action);
                    if should_quit(&effects) {
                        break;
                    }
                }
            }
            Event::Resize(_, _) => state.mark_dirty(),
            _ => {}
        }
    }
    Ok(())
}

/// An entered terminal session that restores the terminal when dropped.
#[derive(Debug)]
pub struct TerminalSession {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    _guard: RestoreGuard,
}

impl TerminalSession {
    /// Enables raw mode, enters the alternate screen, and builds the terminal.
    ///
    /// On any failure the terminal is restored before the error is returned.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error from enabling raw mode, entering the
    /// alternate screen, or querying the terminal size.
    pub fn enter() -> io::Result<Self> {
        install_panic_hook();
        enable_raw_mode()?;

        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(error);
        }

        SESSION_ACTIVE.store(true, Ordering::SeqCst);
        let terminal = match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => terminal,
            Err(error) => {
                SESSION_ACTIVE.store(false, Ordering::SeqCst);
                let _ = restore_terminal();
                return Err(error);
            }
        };

        Ok(Self {
            terminal,
            _guard: RestoreGuard,
        })
    }

    /// Draws one frame from `state`.
    ///
    /// # Errors
    ///
    /// Returns the backend's I/O error.
    pub fn draw(&mut self, state: &AppState) -> io::Result<()> {
        draw_frame(&mut self.terminal, state)
    }

    /// The underlying terminal, for tests and the future async event loop.
    pub fn terminal_mut(&mut self) -> &mut Terminal<CrosstermBackend<Stdout>> {
        &mut self.terminal
    }
}

/// Draws one frame into any ratatui backend.
///
/// This is the testable seam: `TestBackend` exercises the exact render path
/// the real terminal uses.
///
/// # Errors
///
/// Returns the backend's own error type (I/O for both the crossterm and test
/// backends).
pub fn draw_frame<B: Backend>(
    terminal: &mut Terminal<B>,
    state: &AppState,
) -> Result<(), B::Error> {
    terminal.draw(|frame| render(frame, state))?;
    Ok(())
}

/// The guard that owns terminal restoration.
#[derive(Debug)]
struct RestoreGuard;

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        SESSION_ACTIVE.store(false, Ordering::SeqCst);
        let _ = restore_terminal();
    }
}

/// Leaves the alternate screen, shows the cursor, and disables raw mode.
///
/// Best-effort by design: it runs from `Drop` and from the panic hook, where
/// no error can be reported.
fn restore_terminal() -> io::Result<()> {
    let mut stdout = io::stdout();
    execute!(stdout, LeaveAlternateScreen, Show)?;
    disable_raw_mode()
}

/// Installs a panic hook that restores the terminal before delegating to the
/// hook that was active when the session started.
fn install_panic_hook() {
    let previous: &'static PanicHook = PREVIOUS_HOOK.get_or_init(take_hook);
    set_hook(Box::new(move |info| {
        if SESSION_ACTIVE.load(Ordering::SeqCst) {
            let _ = restore_terminal();
        }
        previous(info);
    }));
}

/// A single action applied outside the loop, used by the shell to decide
/// whether to stop. Kept private: the loop is the only caller.
fn should_quit(effects: &[Effect]) -> bool {
    effects.iter().any(|effect| matches!(effect, Effect::Quit))
}

#[cfg(test)]
mod tests {
    use super::should_quit;
    use crate::reduce::Effect;

    #[test]
    fn quit_is_the_only_effect_that_stops_the_loop() {
        assert!(should_quit(&[Effect::Quit]));
        assert!(!should_quit(&[]));
    }
}
