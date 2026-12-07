//! The pure reducer: `(AppState, Action) → (AppState, Vec<Effect>)`.
//!
//! The function has no I/O and no clock. It mutates `state` and returns the
//! effects the shell must perform; it never performs one itself. That split is
//! what makes every UI transition a plain unit test.
//!
//! Request actions produce exactly one request effect. Result actions store the
//! response and never produce another effect, so an API answer can never loop
//! back into a second call on its own.

// The module and its central function intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use ap_api::{BacktestRunRequest, CandlesQuery};
use ap_strategy::StrategyId;
use jiff::Timestamp;

use crate::action::{Action, RequestKind};
use crate::cmdline;
use crate::layout::Direction;
use crate::palette;
use crate::state::{AppState, Workspace};
use crate::widgets::toast::ToastSeverity;
use crate::workspaces::markets;

/// A side effect the shell must perform after a reduction.
///
/// Effects are plain data. The async shell turns each one into exactly one
/// [`crate::ApiClient`] call on a blocking worker and feeds the answer back as
/// an [`Action`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Effect {
    /// Leave the event loop and restore the terminal.
    Quit,
    /// Probe the endpoint's health.
    Health,
    /// List the built-in strategies.
    Strategies,
    /// Load one strategy's metadata.
    Strategy(StrategyId),
    /// Read closed candles for a window.
    Candles(Box<CandlesQuery>),
    /// Replay a strategy over stored candles.
    Backtest(Box<BacktestRunRequest>),
}

/// Applies `action` to `state` and returns the effects to run.
///
/// Every action that can change what is on screen marks the state dirty, so
/// the shell knows to redraw. A no-op action leaves both the state and the
/// dirty flag untouched.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn reduce(state: &mut AppState, action: Action) -> Vec<Effect> {
    match action {
        Action::Quit => {
            state.stop();
            vec![Effect::Quit]
        }
        Action::NextWorkspace => {
            let next = state.workspace().next();
            state.set_workspace(next);
            Vec::new()
        }
        Action::PrevWorkspace => {
            let previous = state.workspace().previous();
            state.set_workspace(previous);
            Vec::new()
        }
        Action::SelectWorkspace(workspace) => {
            state.set_workspace(workspace);
            Vec::new()
        }
        Action::FocusNextPane | Action::ScrollDown => {
            state.focus_next();
            Vec::new()
        }
        Action::FocusPrevPane | Action::ScrollUp => {
            state.focus_previous();
            Vec::new()
        }
        Action::FocusLeft => {
            state.focus_direction(Direction::Left);
            Vec::new()
        }
        Action::FocusRight => {
            state.focus_direction(Direction::Right);
            Vec::new()
        }
        Action::FocusUp => {
            state.focus_direction(Direction::Up);
            Vec::new()
        }
        Action::FocusDown => {
            state.focus_direction(Direction::Down);
            Vec::new()
        }
        Action::FocusPane(pane) => {
            state.focus_pane(pane);
            Vec::new()
        }
        Action::ToggleZoom => {
            state.toggle_zoom();
            Vec::new()
        }
        Action::SwapPaneNext => {
            state.swap_next();
            Vec::new()
        }
        Action::MovePane(direction) => {
            state.move_focused(direction);
            Vec::new()
        }
        Action::ResizePane(direction) => {
            state.resize_focused(direction);
            Vec::new()
        }
        Action::NextTab => {
            state.next_tab();
            Vec::new()
        }
        Action::PrevTab => {
            state.previous_tab();
            Vec::new()
        }
        Action::NewTab => {
            state.new_tab();
            Vec::new()
        }
        Action::ScrollFocused(delta) => {
            // The help overlay is modal for scrolling: while it is open, the
            // pane scroll keys move its text instead of the pane underneath.
            if state.help_visible() {
                state.scroll_help(delta);
            } else {
                state.scroll_focused(delta);
            }
            Vec::new()
        }
        Action::SelectRow(delta) => {
            if state.help_visible() {
                state.scroll_help(delta);
            } else {
                state.select_row(delta);
            }
            Vec::new()
        }
        Action::ScrollAt { column, row, delta } => {
            if state.help_visible() {
                state.scroll_help(delta);
            } else {
                state.scroll_at(column, row, delta);
            }
            Vec::new()
        }
        Action::MouseDown { column, row } => {
            state.mouse_down(column, row);
            Vec::new()
        }
        Action::MouseDrag { column, row } => {
            state.mouse_drag(column, row);
            Vec::new()
        }
        Action::MouseUp => {
            state.mouse_up();
            Vec::new()
        }
        Action::ResizeTo { width, height } => {
            state.resize_to(width, height);
            Vec::new()
        }
        Action::ToggleHelp => {
            if state.palette_visible() {
                state.close_palette();
            }
            if state.command_line_visible() {
                state.close_command_line();
            }
            let visible = !state.help_visible();
            state.set_help_visible(visible);
            Vec::new()
        }
        Action::OpenPalette => {
            state.open_palette();
            Vec::new()
        }
        Action::ClosePalette => {
            state.close_palette();
            Vec::new()
        }
        Action::PaletteInput(character) => {
            state.palette_mut().input(character);
            palette::clamp_selection(state);
            Vec::new()
        }
        Action::PaletteBackspace => {
            state.palette_mut().backspace();
            palette::clamp_selection(state);
            Vec::new()
        }
        Action::PaletteNext => {
            let count = palette::filtered(state).len();
            if count > 0 {
                let selected = (state.palette().selected() + 1) % count;
                state.palette_mut().set_selected(selected);
                state.mark_dirty();
            }
            Vec::new()
        }
        Action::PalettePrev => {
            let count = palette::filtered(state).len();
            if count > 0 {
                let selected = (state.palette().selected() + count - 1) % count;
                state.palette_mut().set_selected(selected);
                state.mark_dirty();
            }
            Vec::new()
        }
        Action::PaletteAccept => {
            let action = palette::selected_action(state);
            state.close_palette();
            action.map_or_else(Vec::new, |action| reduce(state, action))
        }
        Action::OpenCommandLine => {
            state.open_command_line();
            Vec::new()
        }
        Action::CloseCommandLine => {
            state.close_command_line();
            Vec::new()
        }
        Action::CommandLineInput(character) => {
            state.command_line_mut().push_char(character);
            state.mark_dirty();
            Vec::new()
        }
        Action::CommandLineBackspace => {
            state.command_line_mut().backspace();
            state.mark_dirty();
            Vec::new()
        }
        Action::CommandLineSubmit { input, now } => match cmdline::parse(&input) {
            Ok(command) => match command.into_actions(now) {
                Ok(actions) => {
                    state.close_command_line();
                    let mut effects = Vec::new();
                    for action in actions {
                        effects.extend(reduce(state, action));
                    }
                    effects
                }
                Err(error) => {
                    state.command_line_mut().set_error(error.to_string());
                    state.mark_dirty();
                    Vec::new()
                }
            },
            Err(error) => {
                state.command_line_mut().set_error(error.to_string());
                state.mark_dirty();
                Vec::new()
            }
        },
        Action::OpenStrategy(id) => {
            let mut effects = reduce(
                state,
                Action::SelectWorkspace(crate::state::Workspace::Research),
            );
            effects.extend(reduce(state, Action::LoadStrategy(id)));
            effects
        }
        Action::ActivateSelection { now } => activate_selection(state, now),
        Action::FocusPaneNamed(title) => {
            if state.focus_pane_by_title(&title) {
                Vec::new()
            } else {
                reduce(
                    state,
                    Action::Notify {
                        severity: ToastSeverity::Warning,
                        message: format!("no pane named `{title}` in this workspace"),
                    },
                )
            }
        }
        Action::Dismiss => {
            // Help and the palette are the topmost surfaces; the command line
            // and a toast are next.
            if state.help_visible() {
                state.set_help_visible(false);
            } else if state.palette_visible() {
                state.close_palette();
            } else if state.command_line_visible() {
                state.close_command_line();
            } else {
                state.dismiss_toast();
            }
            Vec::new()
        }
        Action::Notify { severity, message } => {
            state.notify(severity, &message);
            Vec::new()
        }
        Action::Tick => {
            state.tick_toasts();
            Vec::new()
        }
        Action::SetClock(clock) => {
            state.set_clock(clock);
            Vec::new()
        }
        Action::SetFeedHealth { provider, health } => {
            state.set_feed_health(provider, health);
            Vec::new()
        }
        Action::Resize => {
            state.mark_dirty();
            Vec::new()
        }
        Action::RefreshHealth => {
            state.begin_request(RequestKind::Health);
            vec![Effect::Health]
        }
        Action::LoadStrategies => {
            state.begin_request(RequestKind::Strategies);
            vec![Effect::Strategies]
        }
        Action::LoadStrategy(id) => {
            state.begin_request(RequestKind::Strategy);
            vec![Effect::Strategy(id)]
        }
        Action::LoadCandles(query) => {
            state.begin_request(RequestKind::Candles);
            vec![Effect::Candles(query)]
        }
        Action::RunBacktest(request) => {
            state.begin_request(RequestKind::Backtest);
            vec![Effect::Backtest(request)]
        }
        Action::HealthLoaded(health) => {
            state.apply_health(&health);
            state.finish_request(RequestKind::Health);
            Vec::new()
        }
        Action::StrategiesLoaded(strategies) => {
            state.store_strategies(*strategies);
            state.finish_request(RequestKind::Strategies);
            Vec::new()
        }
        Action::StrategyLoaded(detail) => {
            state.store_strategy(*detail);
            state.finish_request(RequestKind::Strategy);
            Vec::new()
        }
        Action::CandlesLoaded(candles) => {
            state.store_candles(*candles);
            state.finish_request(RequestKind::Candles);
            Vec::new()
        }
        Action::BacktestFinished(result) => {
            state.store_backtest(*result);
            state.finish_request(RequestKind::Backtest);
            Vec::new()
        }
        Action::RequestFailed { request, reason } => {
            state.fail_request(request, &reason);
            Vec::new()
        }
    }
}

/// Opens the focused pane's selected row.
///
/// Only the Markets watchlist has an open action today: it loads the latest
/// [`markets::DEFAULT_CANDLE_LIMIT`] closed bars of the selected symbol at
/// [`markets::DEFAULT_CANDLE_TIMEFRAME`], ending at the shell-supplied `now`.
/// Any other pane, or an open help overlay, makes this a no-op.
fn activate_selection(state: &mut AppState, now: Timestamp) -> Vec<Effect> {
    if state.help_visible() || state.workspace() != Workspace::Markets {
        return Vec::new();
    }
    let focus = state.focus();
    let Some(pane) = state.panes().iter().find(|pane| pane.id == focus) else {
        return Vec::new();
    };
    if pane.title != "Watchlist" {
        return Vec::new();
    }
    let row = usize::from(pane.selected_row.unwrap_or(0));
    let Some(symbol) = markets::watchlist_symbol(row) else {
        return Vec::new();
    };

    match markets::latest_candles_query(
        symbol,
        markets::DEFAULT_CANDLE_TIMEFRAME,
        markets::DEFAULT_CANDLE_LIMIT,
        None,
        now,
    ) {
        Ok(query) => reduce(state, Action::LoadCandles(Box::new(query))),
        Err(message) => reduce(
            state,
            Action::Notify {
                severity: ToastSeverity::Warning,
                message,
            },
        ),
    }
}
