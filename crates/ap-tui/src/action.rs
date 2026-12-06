//! User intent produced by the keymap and consumed by the reducer.
//!
//! `Action` is the single input of [`crate::reduce::reduce`]. Effects on the
//! outside world (quitting, API calls) come back as
//! [`crate::reduce::Effect`] values instead of happening in the reducer, which
//! keeps the transition function pure and testable.
//!
//! Request actions (`RefreshHealth`, `LoadStrategies`, …) are intents to read
//! data; result actions (`HealthLoaded`, `RequestFailed`, …) carry the answer
//! back into the reducer from the effect runner. Splitting the two keeps every
//! state transition synchronous even though the I/O is not.

// The module and its central type intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use ap_api::{
    BacktestRunRequest, CandlesQuery, CandlesResponse, HealthResponse, StrategyDetail,
    StrategySummary,
};
use ap_backtest::BacktestResult;
use ap_strategy::StrategyId;

use crate::state::Workspace;

/// The data request a [`Action::RequestFailed`] belongs to.
///
/// One variant per [`ap_api::ApiClient`] method so the status line can say
/// which call failed without parsing an error string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RequestKind {
    /// [`ap_api::ApiClient::health`].
    Health,
    /// [`ap_api::ApiClient::strategies`].
    Strategies,
    /// [`ap_api::ApiClient::strategy`].
    Strategy,
    /// [`ap_api::ApiClient::candles`].
    Candles,
    /// [`ap_api::ApiClient::run_backtest`].
    Backtest,
}

impl RequestKind {
    /// The short spelling used in the status bar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Health => "health",
            Self::Strategies => "strategies",
            Self::Strategy => "strategy",
            Self::Candles => "candles",
            Self::Backtest => "backtest",
        }
    }
}

/// One state transition request.
///
/// Every variant is plain data: no handle, no clock, and no I/O. Large
/// payloads are boxed so an `Action` stays small enough to move through the
/// result channel without copying.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Action {
    /// Leave the TUI.
    Quit,
    /// Move to the next workspace.
    NextWorkspace,
    /// Move to the previous workspace.
    PrevWorkspace,
    /// Jump directly to a workspace.
    SelectWorkspace(Workspace),
    /// Focus the next pane in the current workspace.
    FocusNextPane,
    /// Focus the previous pane in the current workspace.
    FocusPrevPane,
    /// Focus the pane to the left (vim `h`).
    FocusLeft,
    /// Focus the pane to the right (vim `l`).
    FocusRight,
    /// Focus the pane above (vim `k`).
    FocusUp,
    /// Focus the pane below (vim `j`).
    FocusDown,
    /// Show or hide the help overlay.
    ToggleHelp,
    /// Close the topmost modal surface, if any.
    Dismiss,
    /// The terminal changed size; the next frame must redraw.
    Resize,
    /// The mouse wheel scrolled up.
    ScrollUp,
    /// The mouse wheel scrolled down.
    ScrollDown,
    /// Probe the endpoint's health and capabilities.
    RefreshHealth,
    /// List the built-in strategies.
    LoadStrategies,
    /// Load the full metadata of one strategy.
    LoadStrategy(StrategyId),
    /// Read closed candles for a window.
    LoadCandles(Box<CandlesQuery>),
    /// Replay a strategy over stored candles.
    RunBacktest(Box<BacktestRunRequest>),
    /// A health probe succeeded.
    HealthLoaded(Box<HealthResponse>),
    /// The strategy listing arrived.
    StrategiesLoaded(Box<Vec<StrategySummary>>),
    /// One strategy's metadata arrived.
    StrategyLoaded(Box<StrategyDetail>),
    /// A candle window arrived.
    CandlesLoaded(Box<CandlesResponse>),
    /// A backtest report arrived.
    BacktestFinished(Box<BacktestResult>),
    /// One API call failed.
    RequestFailed {
        /// Which call failed.
        request: RequestKind,
        /// Human-readable reason. Never contains secrets.
        reason: Box<str>,
    },
}

impl Action {
    /// Maps a `keymap.toml` action name to the action it names.
    ///
    /// Only user-triggerable actions are accepted: result actions are produced
    /// by the effect runner and must not be bindable to a key.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim() {
            "quit" => Some(Self::Quit),
            "next_workspace" => Some(Self::NextWorkspace),
            "prev_workspace" => Some(Self::PrevWorkspace),
            "focus_next_pane" => Some(Self::FocusNextPane),
            "focus_prev_pane" => Some(Self::FocusPrevPane),
            "focus_left" => Some(Self::FocusLeft),
            "focus_right" => Some(Self::FocusRight),
            "focus_up" => Some(Self::FocusUp),
            "focus_down" => Some(Self::FocusDown),
            "toggle_help" => Some(Self::ToggleHelp),
            "dismiss" => Some(Self::Dismiss),
            "refresh_health" => Some(Self::RefreshHealth),
            "load_strategies" => Some(Self::LoadStrategies),
            "workspace_research" => Some(Self::SelectWorkspace(Workspace::Research)),
            "workspace_markets" => Some(Self::SelectWorkspace(Workspace::Markets)),
            "workspace_execution" => Some(Self::SelectWorkspace(Workspace::Execution)),
            "workspace_intelligence" => Some(Self::SelectWorkspace(Workspace::Intelligence)),
            "workspace_governance" => Some(Self::SelectWorkspace(Workspace::Governance)),
            _ => None,
        }
    }
}
