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

use crate::action::{Action, RequestKind};
use crate::layout::Direction;
use crate::state::AppState;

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
            let visible = !state.help_visible();
            state.set_help_visible(visible);
            Vec::new()
        }
        Action::Dismiss => {
            // Help is the topmost surface; a toast is the next one down.
            if state.help_visible() {
                state.set_help_visible(false);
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
