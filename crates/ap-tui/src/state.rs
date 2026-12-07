//! The application state tree.
//!
//! Phase 4 foundation plus the tiling layer:
//!
//! - five workspaces, each with one or more tabs,
//! - every tab owns a [`LayoutTree`], a focused pane, and a zoom flag,
//! - one pane list per tab with per-pane scroll offset and selected row,
//! - the viewport size and any in-flight split drag.
//!
//! Everything is a plain struct tree that only [`crate::reduce::reduce`]
//! mutates. Nothing here reads a clock, a file, or the network, so a whole
//! session can be replayed deterministically in a unit test.
//!
//! [`AppState::geometry`] and [`AppState::hit_test`] run the same layout solver
//! the renderer uses, which is why a click can never land on a different pane
//! than the one under the cursor.

use ap_api::{CandlesResponse, HealthResponse, HealthStatus, StrategyDetail, StrategySummary};
use ap_backtest::BacktestResult;
use ap_core::enums::OperationalMode;
use ratatui::layout::{Position, Rect};

use crate::action::RequestKind;
use crate::cmdline::CommandLineState;
use crate::layout::{
    Axis, Direction, FrameRegions, Geometry, Hit, LayoutTree, MAX_RATIO, SplitId, Viewport,
    frame_regions,
};
use crate::palette::PaletteState;
use crate::widgets::help;
use crate::widgets::status::{FeedHealth, FeedProvider, FeedStatus, UtcClock};
use crate::widgets::toast::{ToastSeverity, Toasts};

/// One of the five top-level workspaces (`TARGET_ARCHITECTURE` §9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Workspace {
    /// Backtest runner, strategy lab, and report.
    Research,
    /// Watchlist, chart, order book, news, and calendar (five panes).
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

    /// Position in [`Self::ALL`], used to index per-workspace state.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Research => 0,
            Self::Markets => 1,
            Self::Execution => 2,
            Self::Intelligence => 3,
            Self::Governance => 4,
        }
    }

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
            Self::Markets => &["Watchlist", "Chart", "Order Book", "News", "Calendar"],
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

/// One pane in a tab.
///
/// The foundation only carries a title and a little view state; the body is a
/// placeholder drawn by [`crate::render`]. Every field is `Copy`, so a pane can
/// be snapshotted for tests without cloning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PaneState {
    /// Focus identity.
    pub id: PaneId,
    /// Title shown in the pane border.
    pub title: &'static str,
    /// Vertical scroll offset, in rows, clamped to zero.
    pub scroll: u16,
    /// Row selected by a mouse click, relative to the pane top.
    pub selected_row: Option<u16>,
}

impl PaneState {
    /// The pane's title.
    #[must_use]
    pub const fn title(&self) -> &'static str {
        self.title
    }
}

/// One tab of a workspace: panes plus the tree that arranges them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TabState {
    name: String,
    panes: Vec<PaneState>,
    tree: LayoutTree,
    focus: PaneId,
    zoomed: bool,
}

impl TabState {
    fn new(name: &str, workspace: Workspace) -> Self {
        let panes = panes_for(workspace);
        let focus = panes.first().map_or(PaneId::new(0), |pane| pane.id);
        let tree = if panes.len() == 5 {
            LayoutTree::five_pane_default()
        } else {
            LayoutTree::three_pane_default()
        };
        Self {
            name: name.to_owned(),
            panes,
            tree,
            focus,
            zoomed: false,
        }
    }

    fn pane(&self, pane: PaneId) -> Option<&PaneState> {
        self.panes.get(pane.index())
    }
}

/// The tabs of one workspace and the active tab index.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkspaceState {
    tabs: Vec<TabState>,
    active: usize,
}

impl WorkspaceState {
    fn new(workspace: Workspace) -> Self {
        Self {
            tabs: vec![TabState::new("main", workspace)],
            active: 0,
        }
    }

    fn active_tab(&self) -> &TabState {
        // Invariant: `tabs` is built with one element and is never emptied.
        &self.tabs[self.active]
    }

    fn active_tab_mut(&mut self) -> &mut TabState {
        &mut self.tabs[self.active]
    }
}

/// Trading mode shown in the always-visible badge.
///
/// Real-money execution is a compile-time feature that stays off (AGENTS.md
/// golden rule 1): [`Mode::Live`] exists only when `ap-tui` is built with the
/// gated `live` feature, which the manifest does not declare yet. Nothing in
/// this crate can construct it today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Mode {
    /// Simulated paper trading with virtual funds.
    Paper,
    /// Testnet execution against a venue sandbox.
    Testnet,
    /// Real-money execution; compiled in only by the gated `live` feature.
    #[cfg(feature = "live")]
    Live,
}

impl Mode {
    /// The badge spelling.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Paper => "PAPER",
            Self::Testnet => "TESTNET",
            #[cfg(feature = "live")]
            Self::Live => "LIVE",
        }
    }

    /// Whether this build includes the gated live-trading feature.
    ///
    /// Always `false` in every build, test, and CI job today; the check exists
    /// so the safety tests can assert the gate rather than trust it.
    #[must_use]
    pub const fn live_available() -> bool {
        #[cfg(feature = "live")]
        {
            true
        }
        #[cfg(not(feature = "live"))]
        {
            false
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
    /// Health of every market-data provider, in display order.
    pub feeds: Vec<FeedStatus>,
    /// The UTC clock the shell last injected. Rendering never reads one.
    pub clock: Option<UtcClock>,
}

impl Default for StatusState {
    fn default() -> Self {
        Self {
            mode: Mode::Paper,
            connection: ConnectionState::Offline,
            api_version: None,
            message: "starting".to_owned(),
            feeds: FeedStatus::unknown_all(),
            clock: None,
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

/// A split drag started by pressing on a divider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SplitDrag {
    split: SplitId,
    axis: Axis,
    outer: Rect,
}

/// The complete state of one TUI session.
#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    workspace: Workspace,
    workspaces: [WorkspaceState; 5],
    status: StatusState,
    data: DataState,
    toasts: Toasts,
    help_visible: bool,
    help_scroll: u16,
    palette: PaletteState,
    command_line: CommandLineState,
    running: bool,
    dirty: bool,
    viewport: Viewport,
    drag: Option<SplitDrag>,
}

impl AppState {
    /// A fresh session on the Research workspace, marked dirty so the first
    /// frame always draws.
    #[must_use]
    pub fn new() -> Self {
        Self {
            workspace: Workspace::Research,
            workspaces: Workspace::ALL.map(WorkspaceState::new),
            status: StatusState::default(),
            data: DataState::default(),
            toasts: Toasts::default(),
            help_visible: false,
            help_scroll: 0,
            palette: PaletteState::default(),
            command_line: CommandLineState::default(),
            running: true,
            dirty: true,
            viewport: Viewport::default(),
            drag: None,
        }
    }

    /// The active workspace.
    #[must_use]
    pub const fn workspace(&self) -> Workspace {
        self.workspace
    }

    /// The focused pane of the active tab.
    #[must_use]
    pub fn focus(&self) -> PaneId {
        self.current_tab().focus
    }

    /// The panes of the active tab, in stable title order.
    #[must_use]
    pub fn panes(&self) -> &[PaneState] {
        &self.current_tab().panes
    }

    /// One pane of the active tab.
    #[must_use]
    pub fn pane(&self, pane: PaneId) -> Option<&PaneState> {
        self.current_tab().pane(pane)
    }

    /// The split tree of the active tab.
    #[must_use]
    pub fn layout(&self) -> &LayoutTree {
        &self.current_tab().tree
    }

    /// Whether the focused pane is zoomed to the whole body.
    #[must_use]
    pub fn zoomed(&self) -> bool {
        self.current_tab().zoomed
    }

    /// The command palette state.
    #[must_use]
    pub const fn palette(&self) -> &PaletteState {
        &self.palette
    }

    /// The command palette state, for reducer-owned mutations.
    pub(crate) fn palette_mut(&mut self) -> &mut PaletteState {
        &mut self.palette
    }

    /// Whether the command palette is on screen.
    #[must_use]
    pub const fn palette_visible(&self) -> bool {
        self.palette.is_open()
    }

    /// The `:` command-line state.
    #[must_use]
    pub const fn command_line(&self) -> &CommandLineState {
        &self.command_line
    }

    /// The `:` command-line state, for reducer-owned mutations.
    pub(crate) fn command_line_mut(&mut self) -> &mut CommandLineState {
        &mut self.command_line
    }

    /// Whether the command line is on screen.
    #[must_use]
    pub const fn command_line_visible(&self) -> bool {
        self.command_line.is_open()
    }

    /// Number of tabs in the active workspace.
    #[must_use]
    pub fn tab_count(&self) -> usize {
        self.workspaces[self.workspace.index()].tabs.len()
    }

    /// Index of the active tab.
    #[must_use]
    pub fn active_tab(&self) -> usize {
        self.workspaces[self.workspace.index()].active
    }

    /// Name of the active tab.
    #[must_use]
    pub fn tab_name(&self) -> &str {
        &self.current_tab().name
    }

    /// Name of one tab of the active workspace.
    #[must_use]
    pub fn tab_name_at(&self, index: usize) -> Option<&str> {
        self.workspaces[self.workspace.index()]
            .tabs
            .get(index)
            .map(|tab| tab.name.as_str())
    }

    /// The terminal size all geometry is solved against.
    #[must_use]
    pub const fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// The split being dragged, when a mouse drag is in flight.
    #[must_use]
    pub fn drag(&self) -> Option<SplitId> {
        self.drag.map(|drag| drag.split)
    }

    /// The fixed chrome regions at the current viewport.
    #[must_use]
    pub fn frame_regions(&self) -> FrameRegions {
        frame_regions(self.viewport, self.tab_count() > 1)
    }

    /// The pane rectangles of the active tab.
    ///
    /// While zoomed, the focused pane is the only visible pane.
    #[must_use]
    pub fn geometry(&self) -> Geometry {
        let tab = self.current_tab();
        let zoom = tab.zoomed.then_some(tab.focus);
        tab.tree.geometry(self.frame_regions().body, zoom)
    }

    /// Resolves a cell to a pane or divider, or `None` for chrome.
    #[must_use]
    pub fn hit_test(&self, column: u16, row: u16) -> Option<Hit> {
        self.geometry().hit_test(Position::new(column, row))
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

    /// The queued toasts.
    #[must_use]
    pub const fn toasts(&self) -> &Toasts {
        &self.toasts
    }

    /// The help overlay's scroll offset, in lines.
    #[must_use]
    pub const fn help_scroll(&self) -> u16 {
        self.help_scroll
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

    /// Records the terminal size. Geometry is re-solved on demand.
    pub fn set_viewport(&mut self, viewport: Viewport) {
        if self.viewport == viewport {
            return;
        }
        self.viewport = viewport;
        self.drag = None;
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

    /// Queues a toast. Blank and control-only messages are ignored.
    pub(crate) fn notify(&mut self, severity: ToastSeverity, message: &str) {
        if self.toasts.push(severity, message) {
            self.dirty = true;
        }
    }

    /// Advances the toast clock by one tick.
    ///
    /// Marks the state dirty only when a toast expired, so a tick stream does
    /// not force a redraw every second by itself.
    pub(crate) fn tick_toasts(&mut self) {
        if self.toasts.tick() > 0 {
            self.dirty = true;
        }
    }

    /// Drops the oldest toast, redrawing only when one was visible.
    pub(crate) fn dismiss_toast(&mut self) {
        if self.toasts.dismiss_oldest() {
            self.dirty = true;
        }
    }

    /// Records the UTC clock rendered in the status bar.
    ///
    /// The shell injects this; nothing in the render path reads a clock.
    pub(crate) fn set_clock(&mut self, clock: UtcClock) {
        if self.status.clock == Some(clock) {
            return;
        }
        self.status.clock = Some(clock);
        self.dirty = true;
    }

    /// Records one provider's feed health.
    pub(crate) fn set_feed_health(&mut self, provider: FeedProvider, health: FeedHealth) {
        if let Some(feed) = self
            .status
            .feeds
            .iter_mut()
            .find(|feed| feed.provider == provider)
        {
            if feed.health == health {
                return;
            }
            feed.health = health;
        } else {
            self.status.feeds.push(FeedStatus { provider, health });
        }
        self.dirty = true;
    }

    /// Scrolls the help overlay, clamped to its last content line.
    pub(crate) fn scroll_help(&mut self, delta: i16) {
        let max = help::max_scroll();
        let next = if delta >= 0 {
            self.help_scroll.saturating_add(delta.unsigned_abs())
        } else {
            self.help_scroll.saturating_sub(delta.unsigned_abs())
        }
        .min(max);
        if next != self.help_scroll {
            self.help_scroll = next;
            self.dirty = true;
        }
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

    /// Records a failed request in the status line and as an error toast.
    pub(crate) fn fail_request(&mut self, request: RequestKind, reason: &str) {
        self.data.last_error = Some(reason.to_owned());
        self.data.pending_requests = self.data.pending_requests.saturating_sub(1);
        if matches!(request, RequestKind::Health) {
            self.status.set_offline(reason);
        } else {
            self.status.message = format!("{} failed: {reason}", request.label());
        }
        self.notify(ToastSeverity::Error, reason);
        self.dirty = true;
    }

    /// The active tab of the active workspace.
    fn current_tab(&self) -> &TabState {
        self.workspaces[self.workspace.index()].active_tab()
    }

    /// Mutable active tab of the active workspace.
    fn current_tab_mut(&mut self) -> &mut TabState {
        self.workspaces[self.workspace.index()].active_tab_mut()
    }

    /// Switches workspace. Each workspace keeps its own tabs, layouts, and
    /// focus, so returning to one restores it.
    pub(crate) fn set_workspace(&mut self, workspace: Workspace) {
        if self.workspace == workspace {
            return;
        }
        self.workspace = workspace;
        self.drag = None;
        self.dirty = true;
    }

    /// Moves focus to the next pane, wrapping at the end.
    pub(crate) fn focus_next(&mut self) {
        let tab = self.current_tab_mut();
        let count = tab.panes.len();
        if count == 0 {
            return;
        }
        tab.focus = PaneId::new((tab.focus.index() + 1) % count);
        self.dirty = true;
    }

    /// Moves focus to the previous pane, wrapping at the start.
    pub(crate) fn focus_previous(&mut self) {
        let tab = self.current_tab_mut();
        let count = tab.panes.len();
        if count == 0 {
            return;
        }
        let index = if tab.focus.index() == 0 {
            count - 1
        } else {
            tab.focus.index() - 1
        };
        tab.focus = PaneId::new(index);
        self.dirty = true;
    }

    /// Focuses one pane when it exists in the active tab.
    pub(crate) fn focus_pane(&mut self, pane: PaneId) {
        if !self.current_tab().tree.contains(pane) || self.current_tab().focus == pane {
            return;
        }
        self.current_tab_mut().focus = pane;
        self.dirty = true;
    }

    /// Focuses the pane whose title matches `title`, case-insensitively.
    ///
    /// Returns `false` when no pane in the active tab has that title.
    pub(crate) fn focus_pane_by_title(&mut self, title: &str) -> bool {
        let Some(pane) = self
            .current_tab()
            .panes
            .iter()
            .find(|pane| pane.title.eq_ignore_ascii_case(title.trim()))
            .map(|pane| pane.id)
        else {
            return false;
        };
        self.focus_pane(pane);
        true
    }

    /// Opens the command palette, closing the other modal surfaces.
    pub(crate) fn open_palette(&mut self) {
        self.help_visible = false;
        self.command_line.close();
        self.palette.open();
        self.dirty = true;
    }

    /// Closes the command palette.
    pub(crate) fn close_palette(&mut self) {
        if !self.palette.is_open() {
            return;
        }
        self.palette.close();
        self.dirty = true;
    }

    /// Opens the `:` command line, closing the other modal surfaces.
    pub(crate) fn open_command_line(&mut self) {
        self.help_visible = false;
        self.palette.close();
        self.command_line.open();
        self.dirty = true;
    }

    /// Closes the `:` command line.
    pub(crate) fn close_command_line(&mut self) {
        if !self.command_line.is_open() {
            return;
        }
        self.command_line.close();
        self.dirty = true;
    }

    /// Moves focus to the nearest pane in `direction`, if one exists.
    ///
    /// Uses the unzoomed tree so navigation still works while zoomed; the new
    /// focused pane is then shown full-area.
    pub(crate) fn focus_direction(&mut self, direction: Direction) {
        let tab = self.current_tab();
        let geometry = tab.tree.geometry(self.frame_regions().body, None);
        if let Some(neighbor) = geometry.neighbor(tab.focus, direction) {
            self.focus_pane(neighbor);
        }
    }

    /// Toggles zoom of the focused pane.
    pub(crate) fn toggle_zoom(&mut self) {
        let tab = self.current_tab_mut();
        tab.zoomed = !tab.zoomed;
        self.drag = None;
        self.dirty = true;
    }

    /// Swaps the focused pane with the next pane in identity order.
    pub(crate) fn swap_next(&mut self) {
        let tab = self.current_tab_mut();
        let count = tab.panes.len();
        if count < 2 {
            return;
        }
        let next = PaneId::new((tab.focus.index() + 1) % count);
        if tab.tree.swap(tab.focus, next) {
            self.drag = None;
            self.dirty = true;
        }
    }

    /// Moves the focused pane one position toward `direction`.
    pub(crate) fn move_focused(&mut self, direction: Direction) {
        let tab = self.current_tab();
        let geometry = tab.tree.geometry(self.frame_regions().body, None);
        let Some(neighbor) = geometry.neighbor(tab.focus, direction) else {
            return;
        };
        let tab = self.current_tab_mut();
        if tab.tree.swap(tab.focus, neighbor) {
            self.drag = None;
            self.dirty = true;
        }
    }

    /// Resizes the nearest split of the focused pane on the direction's axis.
    ///
    /// A no-op while zoomed, because no boundary is visible.
    pub(crate) fn resize_focused(&mut self, direction: Direction) {
        let tab = self.current_tab_mut();
        if tab.zoomed {
            return;
        }
        if tab.tree.resize_focused(tab.focus, direction) {
            self.drag = None;
            self.dirty = true;
        }
    }

    /// Activates the next tab, wrapping at the end.
    pub(crate) fn next_tab(&mut self) {
        let state = &mut self.workspaces[self.workspace.index()];
        if state.tabs.len() < 2 {
            return;
        }
        state.active = (state.active + 1) % state.tabs.len();
        self.drag = None;
        self.dirty = true;
    }

    /// Activates the previous tab, wrapping at the start.
    pub(crate) fn previous_tab(&mut self) {
        let state = &mut self.workspaces[self.workspace.index()];
        if state.tabs.len() < 2 {
            return;
        }
        state.active = if state.active == 0 {
            state.tabs.len() - 1
        } else {
            state.active - 1
        };
        self.drag = None;
        self.dirty = true;
    }

    /// Opens a new tab cloned from the active one, with pane zero focused.
    pub(crate) fn new_tab(&mut self) {
        let state = &mut self.workspaces[self.workspace.index()];
        let mut tab = state.active_tab().clone();
        tab.name = (state.tabs.len() + 1).to_string();
        tab.focus = PaneId::new(0);
        tab.zoomed = false;
        state.tabs.push(tab);
        state.active = state.tabs.len() - 1;
        self.drag = None;
        self.dirty = true;
    }

    /// Scrolls one pane by `delta` rows, clamped at zero.
    pub(crate) fn scroll_pane(&mut self, pane: PaneId, delta: i16) {
        let changed = {
            let tab = self.current_tab_mut();
            let Some(state) = tab.panes.get_mut(pane.index()) else {
                return;
            };
            let next = if delta >= 0 {
                state.scroll.saturating_add(delta.unsigned_abs())
            } else {
                state.scroll.saturating_sub(delta.unsigned_abs())
            };
            let changed = next != state.scroll;
            state.scroll = next;
            changed
        };
        if changed {
            self.dirty = true;
        }
    }

    /// Scrolls the focused pane by `delta` rows.
    pub(crate) fn scroll_focused(&mut self, delta: i16) {
        let focus = self.current_tab().focus;
        self.scroll_pane(focus, delta);
    }

    /// Moves the selected row of the focused pane by `delta` rows.
    pub(crate) fn select_row(&mut self, delta: i16) {
        let changed = {
            let tab = self.current_tab_mut();
            let Some(pane) = tab.panes.get_mut(tab.focus.index()) else {
                return;
            };
            let current = pane.selected_row.unwrap_or(0);
            let next = if delta >= 0 {
                current.saturating_add(delta.unsigned_abs())
            } else {
                current.saturating_sub(delta.unsigned_abs())
            };
            let changed = pane.selected_row != Some(next);
            pane.selected_row = Some(next);
            changed
        };
        if changed {
            self.dirty = true;
        }
    }

    /// Scrolls the pane under a cell, without changing focus.
    pub(crate) fn scroll_at(&mut self, column: u16, row: u16, delta: i16) {
        if let Some(Hit::Pane { pane, .. }) = self.hit_test(column, row) {
            self.scroll_pane(pane, delta);
        }
    }

    /// Handles a left-button press: focus the pane and select its row, or
    /// begin dragging a divider.
    pub(crate) fn mouse_down(&mut self, column: u16, row: u16) {
        match self.hit_test(column, row) {
            Some(Hit::Divider { split, axis }) => {
                let geometry = self.geometry();
                if let Some(divider) = geometry
                    .dividers
                    .iter()
                    .find(|divider| divider.split == split)
                {
                    self.drag = Some(SplitDrag {
                        split,
                        axis,
                        outer: divider.outer,
                    });
                    self.dirty = true;
                }
            }
            Some(Hit::Pane {
                pane,
                row: pane_row,
            }) => {
                self.drag = None;
                self.focus_pane(pane);
                if let Some(state) = self.current_tab_mut().panes.get_mut(pane.index()) {
                    state.selected_row = Some(pane_row);
                }
                self.dirty = true;
            }
            None => {}
        }
    }

    /// Handles a drag: when a divider is held, its ratio follows the cursor.
    pub(crate) fn mouse_drag(&mut self, column: u16, row: u16) {
        let Some(drag) = self.drag else {
            return;
        };
        let (offset, length) = match drag.axis {
            Axis::Horizontal => (column.saturating_sub(drag.outer.x), drag.outer.width),
            Axis::Vertical => (row.saturating_sub(drag.outer.y), drag.outer.height),
        };
        if length == 0 {
            return;
        }
        let ratio = u32::from(offset) * 1000 / u32::from(length);
        let ratio = u16::try_from(ratio).unwrap_or(MAX_RATIO);
        self.current_tab_mut().tree.set_ratio(drag.split, ratio);
        self.dirty = true;
    }

    /// Handles a left-button release, ending any split drag.
    pub(crate) fn mouse_up(&mut self) {
        if self.drag.take().is_some() {
            self.dirty = true;
        }
    }

    /// Records an explicit terminal resize.
    pub(crate) fn resize_to(&mut self, width: u16, height: u16) {
        self.set_viewport(Viewport::new(width, height));
    }

    /// Shows or hides the help overlay.
    ///
    /// Opening always starts at the top, so `F1` is a predictable "show me the
    /// keys" gesture no matter where a previous visit scrolled to.
    pub(crate) fn set_help_visible(&mut self, visible: bool) {
        if self.help_visible == visible {
            return;
        }
        self.help_visible = visible;
        if visible {
            self.help_scroll = 0;
        }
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
            scroll: 0,
            selected_row: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_workspace_has_its_placeholders_and_wraps() {
        let mut seen = Vec::new();
        let mut workspace = Workspace::Research;
        for _ in 0..Workspace::ALL.len() {
            let expected = if workspace == Workspace::Markets {
                5
            } else {
                3
            };
            assert_eq!(workspace.panes().len(), expected);
            seen.push(workspace);
            workspace = workspace.next();
        }
        assert_eq!(seen, Workspace::ALL);
        assert_eq!(workspace, Workspace::Research, "next wraps");

        for workspace in Workspace::ALL {
            assert_eq!(workspace.next().previous(), workspace);
            assert_eq!(workspace.previous().next(), workspace);
            assert_eq!(Workspace::ALL[workspace.index()], workspace);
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
        assert_eq!(state.tab_count(), 1);
        assert_eq!(state.active_tab(), 0);
        assert_eq!(state.tab_name(), "main");
        assert_eq!(state.viewport(), Viewport::default());
        assert_eq!(state.status().connection, ConnectionState::Offline);

        state.mark_clean();
        assert!(!state.is_dirty());
        state.mark_dirty();
        assert!(state.is_dirty());
    }

    #[test]
    fn the_default_geometry_follows_the_stored_viewport() {
        let mut state = AppState::new();
        assert_eq!(state.frame_regions().body, Rect::new(5, 1, 75, 22));
        assert_eq!(state.geometry().panes.len(), 3);

        state.set_viewport(Viewport::new(200, 60));
        assert_eq!(state.frame_regions().body, Rect::new(5, 1, 195, 58));
    }
}
