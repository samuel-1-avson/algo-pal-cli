//! Terminal lifecycle and the shell entry point.
//!
//! The async loop lives in [`crate::event`]; this module owns the terminal
//! modes and the panic hook. That split keeps the dangerous part small: only
//! [`TerminalSession::enter`] changes terminal state, and exactly one guarded
//! path restores it.
//!
//! # Terminal safety
//!
//! [`TerminalSession::enter`] enables raw mode, enters the alternate screen,
//! and hides the cursor. Restoration runs on normal quit, from `Drop`, and from
//! a process-wide panic hook installed before the first mode change.
//!
//! Restoration is idempotent: the first caller claims the session and emits
//! the leave/show sequence; every later caller is a no-op. That matters
//! because a panic unwinds through `Drop` and the panic hook, and both may run
//! for the same session.

use std::io::{self, Stdout, Write};
use std::panic::{PanicHookInfo, set_hook, take_hook};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};

use crate::TuiError;
use crate::event::{LoopOptions, SharedClient, run_with};
use crate::keymap::Keymap;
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
/// Uses the default keymap and a 30 fps frame cap. The health probe is the
/// first effect, so a slow or unavailable data source never blocks startup.
///
/// # Errors
///
/// Returns [`TuiError::Io`] when the runtime cannot be built or the terminal
/// cannot be entered, drawn, or read.
pub fn run(client: SharedClient) -> Result<(), TuiError> {
    run_with(client, Keymap::default(), LoopOptions::default())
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
        // Claim the session *before* the escape sequences: a panic in
        // `execute!` must still find an active session to restore.
        SESSION_ACTIVE.store(true, Ordering::SeqCst);

        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen, Hide, EnableMouseCapture) {
            let _ = restore_session();
            return Err(error);
        }

        let terminal = match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => terminal,
            Err(error) => {
                let _ = restore_session();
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

    /// The current terminal size.
    ///
    /// # Errors
    ///
    /// Returns the backend's I/O error.
    pub fn size(&self) -> io::Result<ratatui::layout::Size> {
        self.terminal.size()
    }

    /// Restores the terminal immediately.
    ///
    /// Dropping the session afterwards is a no-op because restoration is
    /// idempotent.
    ///
    /// # Errors
    ///
    /// Returns the I/O error from leaving the alternate screen or disabling
    /// raw mode.
    pub fn restore(&mut self) -> io::Result<()> {
        restore_session()
    }

    /// The underlying terminal, for tests and future layout code.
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
        let _ = restore_session();
    }
}

/// Leaves the alternate screen, shows the cursor, and disables raw mode.
///
/// Best-effort by design: it runs from `Drop` and from the panic hook, where
/// no error can be reported.
fn restore_session() -> io::Result<()> {
    let mut stdout = io::stdout();
    match restore_once(&SESSION_ACTIVE, &mut stdout) {
        Ok(true) => {
            let mouse = disable_mouse_capture();
            let raw = disable_raw_mode();
            mouse.and(raw)
        }
        Ok(false) => Ok(()),
        Err(error) => {
            // Raw mode must not survive a failed escape-sequence write.
            let _ = disable_mouse_capture();
            let _ = disable_raw_mode();
            Err(error)
        }
    }
}

/// Claims the session and emits the restore sequence at most once.
///
/// Returns `true` when this call performed the restoration and `false` when
/// another caller already did. Generic over the writer so the sequence can be
/// asserted against an in-memory buffer without a terminal.
fn restore_once<W: Write>(active: &AtomicBool, writer: &mut W) -> io::Result<bool> {
    if !active.swap(false, Ordering::SeqCst) {
        return Ok(false);
    }
    write_restore_commands(writer)?;
    Ok(true)
}

/// Writes the escape sequences that leave the alternate screen and show the
/// cursor.
///
/// Deliberately limited to ANSI sequences: the mouse-mode change is a separate
/// console call on Windows, and keeping it out lets this function be tested
/// against an in-memory writer.
fn write_restore_commands<W: Write>(writer: &mut W) -> io::Result<()> {
    execute!(writer, LeaveAlternateScreen, Show)
}

/// Turns terminal mouse reporting back off.
///
/// Best-effort: it is a console call on Windows and cannot be exercised with a
/// plain writer, so it runs only where a real terminal exists.
fn disable_mouse_capture() -> io::Result<()> {
    execute!(io::stdout(), DisableMouseCapture)
}

/// Installs a panic hook that restores the terminal before delegating to the
/// hook that was active when the session started.
fn install_panic_hook() {
    let previous: &'static PanicHook = PREVIOUS_HOOK.get_or_init(take_hook);
    set_hook(Box::new(move |info| {
        if SESSION_ACTIVE.load(Ordering::SeqCst) {
            let _ = restore_session();
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::restore_once;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn restore_commands_are_emitted_exactly_once_per_session() {
        let active = AtomicBool::new(true);
        let mut output = Vec::new();

        assert!(restore_once(&active, &mut output).expect("first restore writes"));
        let written = output.len();
        assert!(written > 0, "the restore sequence must reach the writer");

        assert!(
            !restore_once(&active, &mut output).expect("second restore is a no-op"),
            "a second restore must not claim the session"
        );
        assert_eq!(output.len(), written, "no duplicate escape sequences");
        assert!(!active.load(std::sync::atomic::Ordering::SeqCst));
    }
}
