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
    BacktestRunRequest, CandlesQuery, CandlesResponse, DaemonSnapshot, HealthResponse,
    SqlQueryRequest, SqlQueryResponse, StrategyDetail, StrategySummary,
};
use ap_backtest::{BacktestResult, CpcvResult, MonteCarloResult, WalkForwardResult};
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_data::MarketEvent;
use std::sync::Arc;
use std::time::Duration;

use ap_strategy::{IndicatorSnapshot, StrategyId};
use jiff::Timestamp;

use crate::chrome::{RailCounts, RailMode, TelemetryMode};
use crate::daemon::WatchedLedger;
use crate::layout::Direction;
use crate::preset::{LayoutPreset, LayoutProfile};
use crate::state::{ChartStyle, OverlayPreset, PaneId, ResearchTab, Workspace};
use crate::theme::ThemeName;
use crate::widgets::chart::ChartScale;
use crate::widgets::clock::MarketVenue;
use crate::widgets::status::{FeedHealth, FeedProvider, UtcClock};
use crate::widgets::strategy_table::Accuracy;
use crate::widgets::toast::ToastSeverity;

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
    /// [`ap_api::ApiClient::candles`] for an MTF grid tile.
    MtfCandles,
    /// [`ap_api::ApiClient::run_backtest`].
    Backtest,
    /// One offline research study (`walk_forward`, `cpcv`, `monte_carlo`).
    Research,
    /// [`ap_api::ApiClient::sql_query`].
    Sql,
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
            Self::MtfCandles => "mtf",
            Self::Backtest => "backtest",
            Self::Research => "research",
            Self::Sql => "sql",
        }
    }
}

/// The one place in the state that a request fills.
///
/// Two requests compete only when they share a target: the newer one takes it
/// over. The three studies of one backtest have a target each, and so do the
/// tiles of the MTF grid, because all of them are wanted at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum RequestTarget {
    /// The endpoint's health.
    Health,
    /// The strategy listing.
    Strategies,
    /// The opened strategy.
    Strategy,
    /// The chart window.
    Candles,
    /// The MTF grid tile of one timeframe.
    MtfCandles(Timeframe),
    /// The backtest report.
    Backtest,
    /// One study of the backtest report.
    Research(ResearchStudy),
    /// The SQL console table.
    Sql,
}

/// Names one dispatched request, so its answer can be told from the answer to
/// a request made before or after it (F11).
///
/// The shell runs every call on its own worker, so answers arrive in any order.
/// The query cannot name the request: the same query asked twice can have two
/// answers, because the store changes in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId {
    /// What the answer fills.
    pub target: RequestTarget,
    /// Monotonic within a session, across all targets.
    pub generation: u64,
}

/// One offline research study runnable over the last backtest request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResearchStudy {
    /// Rolling in-sample/out-of-sample walk-forward analysis.
    WalkForward,
    /// Combinatorial purged cross-validation.
    Cpcv,
    /// Seeded block-bootstrap Monte Carlo over trade returns.
    MonteCarlo,
}

impl ResearchStudy {
    /// Every study in tab order.
    pub const ALL: [Self; 3] = [Self::WalkForward, Self::Cpcv, Self::MonteCarlo];

    /// The short `:research` argument and guidance spelling.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::WalkForward => "wf",
            Self::Cpcv => "cpcv",
            Self::MonteCarlo => "mc",
        }
    }

    /// Full display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::WalkForward => "Walk-Forward",
            Self::Cpcv => "CPCV",
            Self::MonteCarlo => "Monte Carlo",
        }
    }

    /// The Research Report tab that shows this study.
    #[must_use]
    pub const fn tab(self) -> ResearchTab {
        match self {
            Self::WalkForward => ResearchTab::WalkForward,
            Self::Cpcv => ResearchTab::Cpcv,
            Self::MonteCarlo => ResearchTab::MonteCarlo,
        }
    }

    /// The command that runs this study after a backtest.
    #[must_use]
    pub const fn command(self) -> &'static str {
        match self {
            Self::WalkForward => "research wf",
            Self::Cpcv => "research cpcv",
            Self::MonteCarlo => "research mc",
        }
    }
}

/// One completed research study, tagged with its kind.
#[derive(Debug, Clone, PartialEq)]
pub enum ResearchResult {
    /// Result of [`ResearchStudy::WalkForward`].
    WalkForward(Box<WalkForwardResult>),
    /// Result of [`ResearchStudy::Cpcv`].
    Cpcv(Box<CpcvResult>),
    /// Result of [`ResearchStudy::MonteCarlo`].
    MonteCarlo(Box<MonteCarloResult>),
}

/// Everything one off-thread indicator computation produced.
///
/// The blocking worker builds it, [`Action::IndicatorsReady`] carries it, and
/// the reducer installs it only if its `generation` is still the newest.
#[derive(Debug, Clone, PartialEq)]
pub struct IndicatorOutput {
    /// Generation of the job that produced this output.
    pub generation: u64,
    /// Snapshot aligned to the candle window the job carried.
    ///
    /// `None` when that window had no bars: there is nothing to align to.
    pub snapshot: Option<IndicatorSnapshot>,
    /// Directional accuracy of each built-in strategy over the same window, in
    /// registry order. Filled by the same worker, so the table never re-runs
    /// the maths on the reducer thread.
    pub accuracy: Vec<Option<Accuracy>>,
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
    /// Open the fuzzy command palette.
    OpenPalette,
    /// Close the command palette without running anything.
    ClosePalette,
    /// Append one character to the palette query.
    PaletteInput(char),
    /// Remove the last character of the palette query.
    PaletteBackspace,
    /// Move the palette selection down, wrapping at the end.
    PaletteNext,
    /// Move the palette selection up, wrapping at the start.
    PalettePrev,
    /// Run the selected palette entry.
    PaletteAccept,
    /// Open the `:` command line.
    OpenCommandLine,
    /// Close the command line without running anything.
    CloseCommandLine,
    /// Append one character to the command line.
    CommandLineInput(char),
    /// Remove the last character of the command line.
    CommandLineBackspace,
    /// Parse and run the command line. `now` is injected by the shell so the
    /// reducer stays clock-free.
    CommandLineSubmit {
        /// The text after the leading colon.
        input: String,
        /// Wall-clock instant used for a backtest's end and generation time.
        now: Timestamp,
    },
    /// Open one built-in strategy and load its metadata.
    OpenStrategy(StrategyId),
    /// Open the selected row of the focused pane (`Enter`).
    ///
    /// In the Markets watchlist this loads the latest closed candles of the
    /// selected symbol; elsewhere it does nothing. `now` is injected by the
    /// shell so the reducer stays clock-free, which is also why the action is
    /// not bindable from `keymap.toml`.
    ActivateSelection {
        /// Wall-clock instant that ends the requested candle window.
        now: Timestamp,
    },
    /// Focus a pane by its visible title.
    FocusPaneNamed(String),
    /// Close the topmost modal surface, if any.
    Dismiss,
    /// Queue a toast notification.
    Notify {
        /// How serious the message is.
        severity: ToastSeverity,
        /// The single-line message. Blank messages are ignored.
        message: String,
    },
    /// Advance the transient UI clock by one tick.
    ///
    /// The shell sends one per second; the reducer expires toasts whose TTL
    /// has elapsed and asks for a redraw only when something changed.
    Tick,
    /// Set the UTC clock shown at the right edge of the status bar.
    ///
    /// Time is injected rather than read, so every frame is reproducible.
    SetClock(UtcClock),
    /// Record one market-data provider's health.
    SetFeedHealth {
        /// The provider the report belongs to.
        provider: FeedProvider,
        /// Its last known health.
        health: FeedHealth,
    },
    /// Record that the live feed promoted `to` because `from` stopped delivering.
    SetFeedFailover {
        /// The member that failed.
        from: FeedProvider,
        /// The member now serving.
        to: FeedProvider,
    },
    /// The terminal changed size; the next frame must redraw.
    Resize,
    /// The mouse wheel scrolled up.
    ScrollUp,
    /// The mouse wheel scrolled down.
    ScrollDown,
    /// Focus one specific pane (a mouse click or a future palette jump).
    FocusPane(PaneId),
    /// Toggle full-body zoom of the focused pane (`z`).
    ToggleZoom,
    /// Swap the focused pane with the next pane in identity order (`s`).
    SwapPaneNext,
    /// Move the focused pane one position in a direction.
    MovePane(Direction),
    /// Move the boundary of the focused pane's nearest split.
    ResizePane(Direction),
    /// Activate the next tab of the current workspace.
    NextTab,
    /// Activate the previous tab of the current workspace.
    PrevTab,
    /// Open a new tab cloned from the active one.
    NewTab,
    /// Scroll the focused pane by a signed number of rows.
    ScrollFocused(i16),
    /// Move the selected row of the focused pane by a signed number of rows.
    SelectRow(i16),
    /// Scroll the pane under a mouse cell by a signed number of rows.
    ScrollAt {
        /// Column of the wheel event.
        column: u16,
        /// Row of the wheel event.
        row: u16,
        /// Signed row delta; positive scrolls down.
        delta: i16,
    },
    /// Left mouse button pressed at a cell.
    MouseDown {
        /// Column of the press.
        column: u16,
        /// Row of the press.
        row: u16,
    },
    /// Mouse dragged to a cell while a button is held.
    MouseDrag {
        /// Column of the drag.
        column: u16,
        /// Row of the drag.
        row: u16,
    },
    /// Left mouse button released.
    MouseUp,
    /// The terminal was resized to explicit dimensions.
    ResizeTo {
        /// New width in columns.
        width: u16,
        /// New height in rows.
        height: u16,
    },
    /// Probe the endpoint's health and capabilities.
    RefreshHealth,
    /// List the built-in strategies.
    LoadStrategies,
    /// Load the full metadata of one strategy.
    LoadStrategy(StrategyId),
    /// Read closed candles for a window.
    LoadCandles(Box<CandlesQuery>),
    /// Reload the chart at `timeframe` for the symbol already on screen
    /// (`1`–`5`). `now` is the shell-stamped end of the window.
    SetChartTimeframe {
        /// Interval to load.
        timeframe: Timeframe,
        /// Wall-clock instant the window ends at.
        now: Timestamp,
    },
    /// Step the chart timeframe one rung up (`delta > 0`) or down (`Shift+↑`
    /// and `Shift+↓`).
    CycleChartTimeframe {
        /// Ladder steps to move; negative steps to a shorter interval.
        delta: i8,
        /// Wall-clock instant the window ends at.
        now: Timestamp,
    },
    /// Replay a strategy over stored candles.
    RunBacktest(Box<BacktestRunRequest>),
    /// Run one offline research study over the last backtest request.
    RunResearchStudy(ResearchStudy),
    /// Cycle the Research Report tab (`F6`).
    CycleResearchTab,
    /// Select one Research Report tab.
    SetResearchTab(ResearchTab),
    /// The worker of one dispatched request finished, with a result or an error.
    ///
    /// The reducer applies `answer` only while `request` is the newest one for
    /// its target. An answer that comes too late changes nothing but the number
    /// of calls in flight.
    Answered {
        /// The request the worker ran.
        request: RequestId,
        /// What it brought back: a result action or [`Action::RequestFailed`].
        answer: Box<Action>,
    },
    /// A health probe succeeded.
    HealthLoaded(Box<HealthResponse>),
    /// The strategy listing arrived.
    StrategiesLoaded(Box<Vec<StrategySummary>>),
    /// One strategy's metadata arrived.
    StrategyLoaded(Box<StrategyDetail>),
    /// A candle window arrived.
    CandlesLoaded(Box<CandlesResponse>),
    /// An off-thread indicator computation finished.
    ///
    /// Arrives once per dispatched [`crate::reduce::IndicatorsJob`]. The
    /// reducer discards it when a newer job already owns the chart.
    IndicatorsReady(Box<IndicatorOutput>),
    /// The indicator worker stopped without an answer (it panicked or its task
    /// was cancelled).
    IndicatorsFailed {
        /// Generation of the job that died.
        generation: u64,
        /// Human-readable reason. Never contains secrets.
        reason: Box<str>,
    },
    /// A backtest report arrived.
    BacktestFinished {
        /// The report.
        result: Box<BacktestResult>,
        /// The closed bars the study replayed, or none when the endpoint did
        /// not hand them over.
        candles: Arc<[Candle]>,
    },
    /// One offline research study arrived.
    ResearchFinished {
        /// Which study produced `result`.
        study: ResearchStudy,
        /// Completed study payload.
        result: Box<ResearchResult>,
    },
    /// One API call failed.
    RequestFailed {
        /// Which call failed.
        request: RequestKind,
        /// Human-readable reason. Never contains secrets.
        reason: Box<str>,
    },
    /// Switch to a specific built-in theme at runtime.
    SetTheme(ThemeName),
    /// Cycle to the next built-in theme.
    CycleTheme,
    /// Switch the Markets chart to a specific rendering style.
    SetChartStyle(ChartStyle),
    /// Cycle the Markets chart rendering style (`HD CANDLE` → `HD HEIKIN` → `BRAILLE LINE` → `BRAILLE AREA` → `CLASSIC ASCII`).
    CycleChartStyle,
    /// Step the chart view scale: `+1` coarser (`+`), `-1` finer (`-`).
    StepChartScale(i8),
    /// Set the chart view scale outright (`:zoom 15`).
    SetChartScale(ChartScale),
    /// Cycle the price-matrix window (`24B` → `48B` → `72B`, `w`).
    CycleMatrixWindow,
    /// Toggle the price-matrix volume strip (`u`).
    ToggleMatrixVolume,
    /// Cycle the watchlist asset-class filter (`Alt+g`).
    CycleWatchFilter,
    /// Star or unstar the selected watchlist row (`n`).
    ToggleWatchStar,
    /// Show only starred watchlist rows (`d`).
    ToggleWatchStarsOnly,
    /// Open the display modal (`F4`): theme picker, display toggles, venue switcher.
    OpenThemeModal,
    /// Copy the focused view as plain ASCII over OSC 52 (`y`): the Markets matrix
    /// chart, the Research report, or the open exec log.
    CopyFocused,
    /// Export the stored backtest report as a self-contained HTML tearsheet (`F7`).
    ExportTearsheet,
    /// The tearsheet was written to this path and is this many bytes long.
    TearsheetExported {
        /// Full path written on disk.
        path: String,
        /// Exact file size in bytes.
        size_bytes: u64,
    },
    /// Writing the tearsheet failed; the reason is shown in a toast.
    TearsheetExportFailed(String),
    /// Write the current theme to the saved-theme file (`:theme save`).
    SaveTheme,
    /// The saved theme was written to this path.
    ThemeSaved(String),
    /// Writing the saved theme failed; the reason is shown in a toast.
    ThemeSaveFailed(String),
    /// Preview one theme under the display modal's cursor. The runtime theme
    /// override follows the cursor, so the whole UI previews live.
    PreviewTheme(ThemeName),
    /// Keep the previewed theme and close the display modal (`Enter`). Nothing
    /// is written to configuration.
    CommitTheme,
    /// Restore the theme the display modal opened with and close it (`Esc`).
    CancelTheme,
    /// Switch the Markets chart indicator overlays to a preset.
    SetOverlays(OverlayPreset),
    /// Switch the Markets chart indicator overlays (`EMA 20/50` → `BB+VWAP` → `FULL` → `CLEAN`).
    CycleOverlays,
    /// Apply one built-in named workflow layout preset.
    ApplyLayoutPreset(LayoutPreset),
    /// Cycle through the 5 built-in layout presets (`p`).
    CycleLayoutPreset,
    /// Save the current workspace splits and view defaults to `layouts/<name>.toml`.
    SaveLayoutProfile(String),
    /// Load a named layout profile from `layouts/<name>.toml` (or built-in preset).
    LoadLayoutProfile(String),
    /// List available built-in and saved layout profiles.
    ListLayoutProfiles,
    /// A custom layout profile finished loading from disk.
    LayoutProfileLoaded(Box<LayoutProfile>),
    /// A custom layout profile finished saving to disk.
    LayoutProfileSaved {
        /// Saved layout stem name.
        name: String,
        /// Full path written on disk.
        path: String,
    },
    /// Discovered saved layout profile names in `layouts/`.
    LayoutProfilesListed(Vec<String>),
    /// A layout save, load, or listing operation failed.
    LayoutProfileFailed {
        /// Verb that failed (`save`, `load`, or `list`).
        action: String,
        /// Human-readable reason.
        reason: String,
    },
    /// Execute a read-only `DuckDB` SQL query over local market history.
    RunSql {
        /// Raw query text entered by the operator.
        query: String,
        /// Structured API request payload.
        request: Box<SqlQueryRequest>,
    },
    /// Clear the active SQL console result from Research Report.
    ClearSqlResult,
    /// A `DuckDB` SQL query completed.
    SqlLoaded {
        /// Original query string.
        query: String,
        /// Returned table rows, columns, and timing.
        response: Box<SqlQueryResponse>,
    },
    /// Toggle the 2×2 synchronized MTF chart grid (`f`) using loaded context.
    ToggleMtfGrid,
    /// Advance the Strategies filter (`Alt+f`): ALL, then ACTIVE, then PAUSED.
    CycleStrategyFilter,
    /// Advance the Strategies sort key (`Alt+o`).
    CycleStrategySort,
    /// Turn the Strategies ASCII bars on or off (`Alt+b`).
    ToggleStrategyBars,
    /// Explicitly configure and load the 2×2 MTF chart grid (`:mtf` / startup).
    ConfigureMtfGrid {
        /// Target symbol, or `None` to keep current symbol.
        symbol: Option<String>,
        /// Target 4 timeframes, or `None` to keep current set.
        timeframes: Option<[Timeframe; 4]>,
        /// Wall-clock instant ending each MTF window.
        now: Timestamp,
    },
    /// One timeframe tile for the MTF grid finished loading.
    MtfCandlesLoaded(Box<CandlesResponse>),
    /// Step the synchronized crosshair across bars (`delta < 0` moves left).
    StepCrosshair(isize),
    /// Clear the synchronized chart crosshair.
    ClearCrosshair,
    /// Mark a live public WebSocket preview stream active.
    EnableLiveFeed(ProviderId),
    /// Mark the multi-venue public tape active (`--live --universe`).
    EnableTapeFeed,
    /// One normalized market-data event streamed by `--live-feed`.
    LiveMarketEvent(Box<MarketEvent>),
    /// The wall-clock instant behind the venue clock and session tag.
    ///
    /// Injected by the shell once per second, floored to the second, next to
    /// [`Self::SetClock`]; the reducer evaluates the venue session from it.
    SetMarketClock(Timestamp),
    /// Pair the UTC clock with `venue`.
    SetVenue(MarketVenue),
    /// Pair the UTC clock with the next venue (`v`).
    CycleVenue,
    /// Toggle the labelled navigation rail (`b`).
    ToggleRail,
    /// Set the navigation-rail width policy.
    SetRailMode(RailMode),
    /// Toggle the telemetry strip (`F2`).
    ToggleTelemetry,
    /// Set the telemetry-strip policy.
    SetTelemetryMode(TelemetryMode),
    /// Toggle the three-row block-clock header.
    ToggleHeaderClock,
    /// Show or hide the three-row block-clock header.
    SetHeaderClock(bool),
    /// Toggle strict 7-bit ASCII glyphs.
    ToggleAscii,
    /// Switch strict 7-bit ASCII glyphs on or off.
    SetAscii(bool),
    /// Toggle the exec-log drawer (`Ctrl+O`).
    ToggleExecLog,
    /// The `[KILL]` control was activated: open its confirmation.
    KillSwitchRequested,
    /// A key typed into the kill confirmation. Routed only while it is open.
    KillConfirmInput(char),
    /// Backspace in the kill confirmation.
    KillConfirmBackspace,
    /// Enter in the kill confirmation: stop trading if `HALT` was typed.
    KillConfirmSubmit,
    /// Esc in the kill confirmation: nothing is sent.
    KillConfirmCancel,
    /// What became of a stop the app sent. Never bound to a key.
    KillSwitchAnswered(ap_api::KillAnswer),
    /// Open the app's paper order ticket (AP-023 T-04a).
    OrderTicketRequested,
    /// A character typed into the open order-ticket form or prompt.
    OrderTicketInput(char),
    /// Backspace in the order-ticket form or prompt.
    OrderTicketBackspace,
    /// Move to the previous ticket field.
    OrderTicketUp,
    /// Move to the next ticket field.
    OrderTicketDown,
    /// Choose the previous value of a ticket choice field (or clear price).
    OrderTicketLeft,
    /// Choose the next value of a ticket choice field (or type).
    OrderTicketRight,
    /// Submit the form, cancel id, or confirm id.
    OrderTicketSubmit,
    /// Move an approved preview to the typed-word confirmation.
    OrderTicketProceed,
    /// Submit the typed `PLACE` confirmation.
    OrderTicketConfirmSubmit,
    /// Switch the ticket to entering a working order id to cancel.
    OrderTicketCancelMode,
    /// Close the ticket without sending anything.
    OrderTicketClose,
    /// What became of `order.preview`. Never bound to a key.
    OrderPreviewAnswered(ap_api::TicketAnswer),
    /// What became of `order.confirm`. Never bound to a key.
    OrderConfirmAnswered(ap_api::TicketAnswer),
    /// What became of `order.cancel`. Never bound to a key.
    OrderCancelAnswered(ap_api::TicketAnswer),
    /// The AI terminal was requested (`Ctrl+J`).
    AiTerminalRequested,
    /// The engine reported its kill-switch state. Never bound to a key.
    SetKillSwitch(bool),
    /// Daemons reported rail counters. Never bound to a key.
    SetRailCounts(RailCounts),
    /// The session watches the daemon of this ledger. Never bound to a key.
    WatchDaemon(WatchedLedger),
    /// The daemon answered one look. Never bound to a key.
    DaemonHeard(Box<DaemonSnapshot>),
    /// The daemon did not answer, and why. Never bound to a key.
    DaemonMissed(Box<str>),
    /// One health probe's measured round trip. Never bound to a key.
    ApiLatency(Duration),
    /// One frame draw's measured duration, reported by the shell after the
    /// draw. Never bound to a key, and never marks the state dirty.
    FrameRendered(Duration),
    /// Accept the command line's ghost completion (`Tab`).
    CommandLineComplete,
    /// Recall command history: negative is older (`↑`), positive newer (`↓`).
    CommandLineHistory(isize),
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
            "open_palette" => Some(Self::OpenPalette),
            "open_command_line" => Some(Self::OpenCommandLine),
            "dismiss" => Some(Self::Dismiss),
            "toggle_zoom" => Some(Self::ToggleZoom),
            "swap_pane_next" => Some(Self::SwapPaneNext),
            "move_pane_left" => Some(Self::MovePane(Direction::Left)),
            "move_pane_right" => Some(Self::MovePane(Direction::Right)),
            "move_pane_up" => Some(Self::MovePane(Direction::Up)),
            "move_pane_down" => Some(Self::MovePane(Direction::Down)),
            "resize_pane_left" => Some(Self::ResizePane(Direction::Left)),
            "resize_pane_right" => Some(Self::ResizePane(Direction::Right)),
            "resize_pane_up" => Some(Self::ResizePane(Direction::Up)),
            "resize_pane_down" => Some(Self::ResizePane(Direction::Down)),
            "next_tab" => Some(Self::NextTab),
            "prev_tab" => Some(Self::PrevTab),
            "new_tab" => Some(Self::NewTab),
            "scroll_focused_up" => Some(Self::ScrollFocused(-3)),
            "scroll_focused_down" => Some(Self::ScrollFocused(3)),
            "select_row_up" => Some(Self::SelectRow(-1)),
            "select_row_down" => Some(Self::SelectRow(1)),
            "refresh_health" => Some(Self::RefreshHealth),
            "load_strategies" => Some(Self::LoadStrategies),
            "workspace_research" => Some(Self::SelectWorkspace(Workspace::Research)),
            "workspace_markets" => Some(Self::SelectWorkspace(Workspace::Markets)),
            "workspace_execution" => Some(Self::SelectWorkspace(Workspace::Execution)),
            "workspace_intelligence" => Some(Self::SelectWorkspace(Workspace::Intelligence)),
            "workspace_governance" => Some(Self::SelectWorkspace(Workspace::Governance)),
            "cycle_theme" => Some(Self::CycleTheme),
            "cycle_chart_style" => Some(Self::CycleChartStyle),
            "scale_chart_wider" => Some(Self::StepChartScale(1)),
            "scale_chart_finer" => Some(Self::StepChartScale(-1)),
            "cycle_matrix_window" => Some(Self::CycleMatrixWindow),
            "toggle_matrix_volume" => Some(Self::ToggleMatrixVolume),
            "cycle_watch_filter" => Some(Self::CycleWatchFilter),
            "toggle_watch_star" => Some(Self::ToggleWatchStar),
            "toggle_watch_stars_only" => Some(Self::ToggleWatchStarsOnly),
            "open_theme_modal" => Some(Self::OpenThemeModal),
            "commit_theme" => Some(Self::CommitTheme),
            "cancel_theme" => Some(Self::CancelTheme),
            "copy_focused" => Some(Self::CopyFocused),
            "export_tearsheet" => Some(Self::ExportTearsheet),
            "save_theme" => Some(Self::SaveTheme),
            "cycle_overlays" => Some(Self::CycleOverlays),
            "cycle_layout_preset" => Some(Self::CycleLayoutPreset),
            "layout_default" => Some(Self::ApplyLayoutPreset(LayoutPreset::Default)),
            "layout_scalping" => Some(Self::ApplyLayoutPreset(LayoutPreset::Scalping)),
            "layout_swing" => Some(Self::ApplyLayoutPreset(LayoutPreset::Swing)),
            "layout_quant_lab" => Some(Self::ApplyLayoutPreset(LayoutPreset::QuantLab)),
            "layout_ops_monitor" => Some(Self::ApplyLayoutPreset(LayoutPreset::OpsMonitor)),
            "toggle_mtf_grid" => Some(Self::ToggleMtfGrid),
            "cycle_strategy_filter" => Some(Self::CycleStrategyFilter),
            "cycle_strategy_sort" => Some(Self::CycleStrategySort),
            "toggle_strategy_bars" => Some(Self::ToggleStrategyBars),
            "crosshair_left" => Some(Self::StepCrosshair(-1)),
            "crosshair_right" => Some(Self::StepCrosshair(1)),
            "clear_crosshair" => Some(Self::ClearCrosshair),
            "cycle_venue" => Some(Self::CycleVenue),
            "toggle_rail" => Some(Self::ToggleRail),
            "toggle_telemetry" => Some(Self::ToggleTelemetry),
            "toggle_header_clock" => Some(Self::ToggleHeaderClock),
            "toggle_ascii" => Some(Self::ToggleAscii),
            "toggle_exec_log" => Some(Self::ToggleExecLog),
            "kill_switch" => Some(Self::KillSwitchRequested),
            "open_order_ticket" => Some(Self::OrderTicketRequested),
            "ai_terminal" => Some(Self::AiTerminalRequested),
            _ => None,
        }
    }
}
