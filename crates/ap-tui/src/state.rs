//! The application state tree.
//!
//! Phase 4 foundation: one workspace at a time, three placeholder panes per
//! workspace, focus, a status line, help visibility, and a dirty flag. Later
//! tasks replace the placeholders with real panes, but the shape stays: a
//! plain struct tree that only [`crate::reduce::reduce`] mutates.
//!
//! Nothing here reads a clock, a file, or the network, so a whole session can
//! be replayed deterministically in a unit test.

use ap_api::{CandlesResponse, HealthResponse, HealthStatus, StrategyDetail, StrategySummary};
use ap_backtest::BacktestResult;
use ap_core::enums::OperationalMode;

use crate::action::RequestKind;

/// One of the five top-level workspaces (`TARGET_ARCHITECTURE` §9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Workspace {
    /// Backtest runner, strategy lab, and report.
    Research,
    /// Watchlist, chart, and order book.
    Markets,
    /// Order ticket, blotter, and positions.
    Execution,
    /// Bots, strategy manager, and agent console.
    Intelligence,
    /// Risk policy, audit, and health.
    Governance,
}

impl Workspace {
    /// Every workspace in rail order.
    pub const ALL: [Self; 5] = [
        Self::Research,
        Self::Markets,
        Self::Execution,
        Self::Intelligence,
        Self::Governance,
    ];

    /// The single-letter badge shown in the navigation rail.
    #[must_use]
    pub const fn badge(self) -> char {
        match self {
            Self::Research => 'R',
            Self::Markets => 'M',
            Self::Execution => 'E',
            Self::Intelligence => 'I',
            Self::Governance => 'G',
        }
    }

    /// The workspace name shown in the status bar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Research => "Research",
            Self::Markets => "Markets",
            Self::Execution => "Execution",
            Self::Intelligence => "Intelligence",
            Self::Governance => "Governance",
        }
    }

    /// Placeholder pane titles for this workspace, in focus order.
    ///
    /// Phase 4 task T06 onward replaces these with real widgets.
    #[must_use]
    pub const fn panes(self) -> &'static [&'static str] {
        match self {
            Self::Research => &["Backtest", "Strategy Lab", "Report"],
            Self::Markets => &["Watchlist", "Chart", "Order Book"],
            Self::Execution => &["Order Ticket", "Blotter", "Positions"],
            Self::Intelligence => &["Bots", "Strategies", "Agent Console"],
            Self::Governance => &["Risk Policy", "Audit", "Health"],
        }
    }

    /// The next workspace in rail order, wrapping at the end.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Research => Self::Markets,
            Self::Markets => Self::Execution,
            Self::Execution => Self::Intelligence,
            Self::Intelligence => Self::Governance,
            Self::Governance => Self::Research,
        }
    }

    /// The previous workspace in rail order, wrapping at the start.
    #[must_use]
    pub const fn previous(self) -> Self {
        match self {
            Self::Research => Self::Governance,
            Self::Markets => Self::Research,
            Self::Execution => Self::Markets,
            Self::Intelligence => Self::Execution,
            Self::Governance => Self::Intelligence,
        }
    }
}

/// Stable index of one pane inside the current workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PaneId(usize);

impl PaneId {
    /// Wraps a zero-based pane index.
    #[must_use]
    pub const fn new(index: usize) -> Self {
        Self(index)
    }

    /// The zero-based index.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0
    }
}

/// One pane in the current layout.
///
/// The foundation only carries a title; the body is a placeholder drawn by
/// [`crate::render`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaneState {
    /// Focus identity.
    pub id: PaneId,
    /// Title shown in the pane border.
    pub title: &'static str,
}

/// Trading mode shown in the always-visible badge.
///
/// There is deliberately no live variant: real-money execution is a
/// compile-time feature that stays off (AGENTS.md golden rule 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Mode {
    /// Simulated paper trading with virtual funds.
    Paper,
    /// Testnet execution against a venue sandbox.
    Testnet,
}

impl Mode {
    /// The badge spelling.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Paper => "PAPER",
            Self::Testnet => "TESTNET",
        }
    }
}

/// Whether the app last reached its data source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ConnectionState {
    /// The last health probe succeeded.
    Online,
    /// No endpoint answered.
    Offline,
}

impl ConnectionState {
    /// The status-line spelling.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
        }
    }
}

/// Fields rendered in the top status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusState {
    /// Mode badge.
    pub mode: Mode,
    /// Connection indicator.
    pub connection: ConnectionState,
    /// Schema version reported by the endpoint, when one answered.
    pub api_version: Option<String>,
    /// Last human-readable status. Never contains secrets.
    pub message: String,
}

impl Default for StatusState {
    fn default() -> Self {
        Self {
            mode: Mode::Paper,
            connection: ConnectionState::Offline,
            api_version: None,
            message: "starting".to_owned(),
        }
    }
}

impl StatusState {
    /// Records a healthy endpoint.
    pub fn set_online(&mut self, api_version: &str) {
        self.connection = ConnectionState::Online;
        self.api_version = Some(api_version.to_owned());
        "ready".clone_into(&mut self.message);
    }

    /// Records an endpoint that answered but is not fully healthy.
    pub fn set_degraded(&mut self, api_version: &str, detail: Option<&str>) {
        self.connection = ConnectionState::Online;
        self.api_version = Some(api_version.to_owned());
        self.message = detail.map_or_else(
            || "degraded".to_owned(),
            |detail| format!("degraded: {detail}"),
        );
    }

    /// Records that no endpoint answered.
    pub fn set_offline(&mut self, reason: &str) {
        self.connection = ConnectionState::Offline;
        self.message = format!("offline: {reason}");
    }
}

/// Everything the TUI has loaded from its data endpoint.
///
/// The fields are plain owned values: the reducer stores a response here and
/// the render pass only borrows it. Nothing in this struct is a handle, a lock,
/// or a future.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DataState {
    /// Built-in strategy listings, in registry order.
    pub strategies: Vec<StrategySummary>,
    /// Whether [`Self::strategies`] has been fetched at least once.
    pub strategies_loaded: bool,
    /// Metadata of the most recently opened strategy.
    pub strategy_detail: Option<StrategyDetail>,
    /// Most recently loaded candle window.
    pub candles: Option<CandlesResponse>,
    /// Most recently completed backtest report.
    pub backtest: Option<BacktestResult>,
    /// Last API failure, cleared by the next successful call.
    pub last_error: Option<String>,
    /// Requests dispatched but not yet answered.
    pub pending_requests: u32,
}

/// The complete state of one TUI session.
#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    workspace: Workspace,
    focus: PaneId,
    panes: Vec<PaneState>,
    status: StatusState,
    data: DataState,
    help_visible: bool,
    running: bool,
    dirty: bool,
}

impl AppState {
    /// A fresh session on the Research workspace, marked dirty so the first
    /// frame always draws.
    #[must_use]
    pub fn new() -> Self {
        Self::for_workspace(Workspace::Research)
    }

    /// Builds the state for one workspace.
    fn for_workspace(workspace: Workspace) -> Self {
        Self {
            workspace,
            focus: PaneId::new(0),
            panes: panes_for(workspace),
            status: StatusState::default(),
            data: DataState::default(),
            help_visible: false,
            running: true,
            dirty: true,
        }
    }

    /// The active workspace.
    #[must_use]
    pub const fn workspace(&self) -> Workspace {
        self.workspace
    }

    /// The focused pane.
    #[must_use]
    pub const fn focus(&self) -> PaneId {
        self.focus
    }

    /// The panes of the active workspace, in focus order.
    #[must_use]
    pub fn panes(&self) -> &[PaneState] {
        &self.panes
    }

    /// The status-bar fields.
    #[must_use]
    pub const fn status(&self) -> &StatusState {
        &self.status
    }

    /// Everything loaded from the data endpoint.
    #[must_use]
    pub const fn data(&self) -> &DataState {
        &self.data
    }

    /// Whether the help overlay is visible.
    #[must_use]
    pub const fn help_visible(&self) -> bool {
        self.help_visible
    }

    /// Whether the event loop should keep running.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    /// Whether the state changed since the last draw.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Marks the state as rendered.
    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    /// Marks the state as needing a redraw, for events the reducer does not
    /// model (a terminal resize, for example).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Applies a health report to the status fields.
    pub fn apply_health(&mut self, health: &HealthResponse) {
        self.status.mode = match health.mode {
            OperationalMode::Testnet => Mode::Testnet,
            _ => Mode::Paper,
        };
        if health.status == HealthStatus::Ok {
            self.status.set_online(&health.api_version);
        } else {
            self.status
                .set_degraded(&health.api_version, health.detail.as_deref());
        }
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Records an unreachable endpoint in the status fields.
    pub fn report_offline(&mut self, reason: &str) {
        self.status.set_offline(reason);
        self.dirty = true;
    }

    /// Records that a request was dispatched.
    pub(crate) fn begin_request(&mut self, _request: RequestKind) {
        self.data.pending_requests = self.data.pending_requests.saturating_add(1);
    }

    /// Records that a request was answered, successfully or not.
    pub(crate) fn finish_request(&mut self, _request: RequestKind) {
        self.data.pending_requests = self.data.pending_requests.saturating_sub(1);
    }

    /// Stores a strategy listing.
    pub(crate) fn store_strategies(&mut self, strategies: Vec<StrategySummary>) {
        self.data.strategies = strategies;
        self.data.strategies_loaded = true;
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Stores one strategy's metadata.
    pub(crate) fn store_strategy(&mut self, detail: StrategyDetail) {
        self.data.strategy_detail = Some(detail);
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Stores a candle window.
    pub(crate) fn store_candles(&mut self, candles: CandlesResponse) {
        self.data.candles = Some(candles);
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Stores a completed backtest report.
    pub(crate) fn store_backtest(&mut self, result: BacktestResult) {
        self.data.backtest = Some(result);
        self.data.last_error = None;
        self.dirty = true;
    }

    /// Records a failed request in the status line.
    pub(crate) fn fail_request(&mut self, request: RequestKind, reason: &str) {
        self.data.last_error = Some(reason.to_owned());
        self.data.pending_requests = self.data.pending_requests.saturating_sub(1);
        if matches!(request, RequestKind::Health) {
            self.status.set_offline(reason);
        } else {
            self.status.message = format!("{} failed: {reason}", request.label());
        }
        self.dirty = true;
    }

    /// Switches workspace, resetting the pane list and focus.
    pub(crate) fn set_workspace(&mut self, workspace: Workspace) {
        if self.workspace == workspace {
            return;
        }
        self.workspace = workspace;
        self.panes = panes_for(workspace);
        self.focus = PaneId::new(0);
        self.dirty = true;
    }

    /// Moves focus to the next pane, wrapping at the end.
    pub(crate) fn focus_next(&mut self) {
        let count = self.panes.len();
        if count == 0 {
            return;
        }
        self.focus = PaneId::new((self.focus.index() + 1) % count);
        self.dirty = true;
    }

    /// Moves focus to the previous pane, wrapping at the start.
    pub(crate) fn focus_previous(&mut self) {
        let count = self.panes.len();
        if count == 0 {
            return;
        }
        let index = if self.focus.index() == 0 {
            count - 1
        } else {
            self.focus.index() - 1
        };
        self.focus = PaneId::new(index);
        self.dirty = true;
    }

    /// Shows or hides the help overlay.
    pub(crate) fn set_help_visible(&mut self, visible: bool) {
        if self.help_visible == visible {
            return;
        }
        self.help_visible = visible;
        self.dirty = true;
    }

    /// Stops the event loop.
    pub(crate) fn stop(&mut self) {
        self.running = false;
        self.dirty = true;
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// Builds the placeholder pane list for one workspace.
fn panes_for(workspace: Workspace) -> Vec<PaneState> {
    workspace
        .panes()
        .iter()
        .enumerate()
        .map(|(index, title)| PaneState {
            id: PaneId::new(index),
            title,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_workspace_has_three_placeholders_and_wraps() {
        let mut seen = Vec::new();
        let mut workspace = Workspace::Research;
        for _ in 0..Workspace::ALL.len() {
            assert_eq!(workspace.panes().len(), 3);
            seen.push(workspace);
            workspace = workspace.next();
        }
        assert_eq!(seen, Workspace::ALL);
        assert_eq!(workspace, Workspace::Research, "next wraps");

        for workspace in Workspace::ALL {
            assert_eq!(workspace.next().previous(), workspace);
            assert_eq!(workspace.previous().next(), workspace);
        }
    }

    #[test]
    fn a_new_state_is_dirty_and_offline_until_health_arrives() {
        let mut state = AppState::new();
        assert!(state.is_dirty());
        assert!(state.is_running());
        assert_eq!(state.workspace(), Workspace::Research);
        assert_eq!(state.focus(), PaneId::new(0));
        assert_eq!(state.panes().len(), 3);
        assert_eq!(state.status().connection, ConnectionState::Offline);

        state.mark_clean();
        assert!(!state.is_dirty());
        state.mark_dirty();
        assert!(state.is_dirty());
    }
}
