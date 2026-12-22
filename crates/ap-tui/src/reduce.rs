//! The pure reducer: `(AppState, Action) → (AppState, Vec<Effect>)`.
//!
//! The function has no I/O and no clock. It mutates `state` and returns the
//! effects the shell must perform; it never performs one itself. That split is
//! what makes every UI transition a plain unit test.
//!
//! Request actions produce exactly one request effect, named by a
//! [`RequestId`]. Its answer comes back as [`Action::Answered`] and counts only
//! while that request is the newest for its target. Result actions store the
//! response and never produce another effect, so an API answer can never loop
//! back into a second call on its own. The one thing the reducer refuses to do
//! inline is the indicator maths: a candle load stores the window and returns
//! an [`Effect::Indicators`] job, whose answer re-enters as
//! [`Action::IndicatorsReady`] or [`Action::IndicatorsFailed`].

// The module and its central function intentionally share a name.
#![allow(clippy::module_name_repetitions)]

use ap_api::{BacktestRunRequest, CandlesQuery, SqlQueryRequest};
use ap_backtest::{
    BacktestResult, RealityCheckSection, TearsheetInput, suggested_file_name, write_tearsheet,
};
use ap_core::enums::Timeframe;
use ap_core::types::Candle;
use ap_data::{Bar, MarketEvent, timeframe_millis};
use ap_strategy::{IndicatorSnapshot, StrategyId};
use jiff::{SignedDuration, Timestamp};
use std::path::PathBuf;
use std::sync::Arc;

use crate::action::{
    Action, IndicatorOutput, RequestId, RequestKind, RequestTarget, ResearchStudy,
};
use crate::client::HistoryCoverage;
use crate::cmdline;
use crate::layout::Direction;
use crate::palette;
use crate::preset::{LayoutPreset, LayoutProfile, is_reserved_preset_name, validate_profile_name};
use crate::state::{AppState, ChromeHit, Workspace};
use crate::theme::ThemeName;
use crate::widgets::clipboard;
use crate::widgets::toast::ToastSeverity;
use crate::workspaces::{markets, research};

/// A side effect the shell must perform after a reduction.
///
/// Effects are plain data. The async shell turns each one into one off-thread
/// [`crate::ApiClient`] or layout-persistence call and feeds the answer back as
/// an [`Action`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Effect {
    /// Leave the event loop and restore the terminal.
    Quit,
    /// Make one API call and hand its answer back under `id`, as
    /// [`Action::Answered`].
    ///
    /// Every API call the reducer asks for travels in one of these, so the
    /// reducer can tell its answer from the answer to another call (F11).
    Request {
        /// The name the answer has to carry.
        id: RequestId,
        /// The call: one of the API effects below, never another request.
        call: Box<Effect>,
    },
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
    /// Run one offline research study over the last backtest request.
    Research {
        /// Which study to run.
        study: ResearchStudy,
        /// The backtest window the study replays.
        request: Box<BacktestRunRequest>,
    },
    /// Save a custom layout profile TOML file under `layouts/`.
    SaveLayoutProfile(Box<LayoutProfile>),
    /// Load a named custom layout profile from `layouts/<name>.toml`.
    LoadLayoutProfile(String),
    /// List custom `*.toml` layout profiles in `layouts/`.
    ListLayoutProfiles,
    /// Execute a read-only `DuckDB` SQL query via [`crate::ApiClient::sql_query`].
    Sql {
        /// Original query string entered by the user.
        query: String,
        /// Request payload.
        request: Box<SqlQueryRequest>,
    },
    /// Fetch closed bars for one MTF chart grid tile.
    MtfCandles(Box<CandlesQuery>),
    /// Write the theme to the saved-theme file (`:theme save`).
    SaveTheme(ThemeName),
    /// Copy this plain-ASCII text to the clipboard over OSC 52 (`y`).
    Clipboard(String),
    /// Compute one candle window's indicator snapshot and strategy accuracy.
    ///
    /// Dispatched by a candle load. The shell runs it on a blocking worker —
    /// the maths touches every bar, so it must never sit between a keystroke
    /// and the next frame — and answers with [`Action::IndicatorsReady`].
    Indicators(Box<IndicatorsJob>),
    /// Ask the daemon of this ledger to halt trading, as the app, and answer
    /// with [`Action::KillSwitchAnswered`] (D-112).
    HaltTrading(std::path::PathBuf),
    /// Preview one paper order as the app; answers with [`Action::OrderPreviewAnswered`].
    OrderPreview {
        /// Ledger whose daemon owns the paper account.
        ledger: std::path::PathBuf,
        /// `order.preview` parameters.
        params: serde_json::Value,
    },
    /// Confirm one approved paper intent as the app; answers with [`Action::OrderConfirmAnswered`].
    OrderConfirm {
        /// Ledger whose daemon owns the paper account.
        ledger: std::path::PathBuf,
        /// The pre-created intent id to confirm.
        intent_id: String,
    },
    /// Cancel one working paper order as the app; answers with [`Action::OrderCancelAnswered`].
    OrderCancel {
        /// Ledger whose daemon owns the paper account.
        ledger: std::path::PathBuf,
        /// The order id to cancel.
        order_id: String,
    },
    /// Render the last backtest report to an offline HTML tearsheet (`F7`).
    ///
    /// Dispatched on a blocking worker because it formats and writes the file;
    /// the answer re-enters as [`Action::TearsheetExported`] or
    /// [`Action::TearsheetExportFailed`].
    ExportTearsheet(Box<TearsheetJob>),
}

impl Effect {
    /// The API call inside a request, or the effect itself when it is none.
    #[must_use]
    pub fn call(&self) -> &Self {
        match self {
            Self::Request { call, .. } => call,
            other => other,
        }
    }
}

/// Starts one API call that fills `target`, replacing the one before it.
fn request(state: &mut AppState, target: RequestTarget, call: Effect) -> Effect {
    Effect::Request {
        id: state.begin_request(target),
        call: Box::new(call),
    }
}

/// One tearsheet write handed to a blocking worker.
///
/// The export does not run the Reality Check, so the document marks it as not
/// run and points at the CLI for the full report.
#[derive(Debug, Clone, PartialEq)]
pub struct TearsheetJob {
    /// The stored backtest report to render.
    pub result: BacktestResult,
    /// The closed bars the report was made from; none when they are unknown.
    pub candles: Arc<[Candle]>,
    /// How much of the window that was asked for those bars cover.
    pub coverage: Option<HistoryCoverage>,
    /// The destination HTML path; parent directories are created on write.
    pub destination: PathBuf,
}

/// Renders and writes one [`TearsheetJob`], mapping the outcome to an action.
///
/// The MAE/MFE panel is measured from the bars of the study, as it is in the
/// CLI's export. The Reality Check panel records why it was not run rather
/// than showing a verdict that was never computed.
#[must_use]
pub fn run_tearsheet_export(job: &TearsheetJob) -> Action {
    let coverage = job.coverage.as_ref().map(HistoryCoverage::sentence);
    let input = TearsheetInput {
        result: &job.result,
        candles: &job.candles,
        reality_check: RealityCheckSection::Unavailable {
            reason: "The terminal export does not run the Reality Check; run \
                     `algopal backtest --export-html <path>` for the full report.",
        },
        coverage: coverage.as_deref(),
    };
    match write_tearsheet(&job.destination, &input) {
        Ok(export) => Action::TearsheetExported {
            path: job.destination.display().to_string(),
            size_bytes: export.size_bytes,
        },
        Err(error) => Action::TearsheetExportFailed(error.to_string()),
    }
}

/// One off-thread indicator computation.
///
/// The job carries everything the worker needs and nothing the reducer keeps.
/// The series is copied once, into the `Arc` the worker owns — never per frame,
/// and never into the render path.
#[derive(Debug, Clone, PartialEq)]
pub struct IndicatorsJob {
    /// Monotonic generation of the request that produced this job.
    ///
    /// The reducer only installs a completion whose generation is still the
    /// newest one in [`crate::state::DataState::indicators_loading`].
    pub generation: u64,
    /// Closed candles the snapshot is aligned to.
    pub candles: Arc<[Candle]>,
}

/// Computes one [`IndicatorsJob`] and maps it to the action that installs it.
///
/// Synchronous and pure on purpose: the shell calls it from `spawn_blocking`,
/// and tests call it to settle a pending job without sleeping or racing a
/// real thread. It always answers — the reducer decides whether the generation
/// still matters.
#[must_use]
pub fn run_indicators_job(job: &IndicatorsJob) -> Action {
    let snapshot = (!job.candles.is_empty()).then(|| IndicatorSnapshot::from_candles(&job.candles));
    Action::IndicatorsReady(Box::new(IndicatorOutput {
        generation: job.generation,
        snapshot,
        accuracy: crate::widgets::strategy_table::accuracy_table(&job.candles),
    }))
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
            if let Some(hit) = state.chrome_hit(column, row) {
                reduce(state, chrome_action(hit))
            } else {
                state.mouse_down(column, row);
                Vec::new()
            }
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
        Action::CommandLineSubmit { input, now } => {
            if !input.trim().is_empty() {
                state.command_line_mut().remember(&input);
                state.log_command(&input);
            }
            match cmdline::parse(&input) {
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
            }
        }
        Action::CommandLineComplete => {
            if state.command_line_mut().complete() {
                state.mark_dirty();
            }
            Vec::new()
        }
        Action::CommandLineHistory(delta) => {
            if state.command_line_mut().recall(delta) {
                state.mark_dirty();
            }
            Vec::new()
        }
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
            // The display modal is the topmost surface, and Esc reverts its
            // preview. Help and the palette come next; the command line and a
            // toast follow.
            if state.theme_modal_visible() {
                state.cancel_theme_modal();
            } else if state.help_visible() {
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
            state.publish_telemetry();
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
        Action::SetFeedFailover { from, to } => {
            state.set_feed_failover(from, to);
            Vec::new()
        }
        Action::Resize => {
            state.mark_dirty();
            Vec::new()
        }
        Action::RefreshHealth => {
            vec![request(state, RequestTarget::Health, Effect::Health)]
        }
        Action::LoadStrategies => {
            vec![request(
                state,
                RequestTarget::Strategies,
                Effect::Strategies,
            )]
        }
        Action::LoadStrategy(id) => {
            vec![request(
                state,
                RequestTarget::Strategy,
                Effect::Strategy(id),
            )]
        }
        Action::LoadCandles(mut query) => {
            // The tape routes each symbol to one venue, so an unpinned load
            // (a typed `:candles SYM`) reads that venue instead of letting the
            // client pick one by recency and splice history onto the tape's
            // own bars.
            if query.venue.is_none() && state.data().live.tape {
                query.venue = markets::chart_venue_for(state, &query.symbol);
            }
            vec![request(
                state,
                RequestTarget::Candles,
                Effect::Candles(query),
            )]
        }
        Action::SetChartTimeframe { timeframe, now } => set_chart_timeframe(state, timeframe, now),
        Action::CycleChartTimeframe { delta, now } => cycle_chart_timeframe(state, delta, now),
        Action::RunBacktest(run) => {
            state.start_backtest(*run.clone());
            vec![request(
                state,
                RequestTarget::Backtest,
                Effect::Backtest(run),
            )]
        }
        Action::RunResearchStudy(study) => {
            if let Some(run) = state.data().last_backtest_request.clone() {
                state.set_research_tab(study.tab());
                let call = Effect::Research {
                    study,
                    request: Box::new(run),
                };
                vec![request(state, RequestTarget::Research(study), call)]
            } else {
                state.notify(
                    ToastSeverity::Warning,
                    &format!("Run :backtest first, then :{}.", study.command()),
                );
                Vec::new()
            }
        }
        Action::CycleResearchTab => {
            state.cycle_research_tab();
            Vec::new()
        }
        Action::SetResearchTab(tab) => {
            state.set_research_tab(tab);
            Vec::new()
        }
        Action::Answered { request, answer } => {
            if state.accept_answer(request) {
                reduce(state, *answer)
            } else {
                Vec::new()
            }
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
            // Storing the window is a move; the maths is not. The snapshot is
            // computed on a blocking worker so a 250k-bar import cannot queue
            // keystrokes behind it, and the generation it carries is what makes
            // a late answer from an older window harmless.
            let generation = state.begin_indicator_load(candles.candles.len());
            let job = IndicatorsJob {
                generation,
                candles: Arc::from(candles.candles.as_slice()),
            };
            state.store_candles(*candles);
            state.finish_request(RequestKind::Candles);
            vec![Effect::Indicators(Box::new(job))]
        }
        Action::IndicatorsReady(output) => {
            state.apply_indicators(*output);
            Vec::new()
        }
        Action::IndicatorsFailed { generation, reason } => {
            state.fail_indicators(generation, &reason);
            Vec::new()
        }
        Action::BacktestFinished { result, candles } => {
            state.store_backtest(*result, candles);
            state.finish_request(RequestKind::Backtest);
            Vec::new()
        }
        Action::ResearchFinished { study, result } => {
            state.store_research_result(study, *result);
            state.finish_request(RequestKind::Research);
            Vec::new()
        }
        Action::RequestFailed { request, reason } => {
            state.fail_request(request, &reason);
            Vec::new()
        }
        Action::SetTheme(theme) => {
            state.set_theme_override(theme);
            state.notify(ToastSeverity::Info, &format!("Theme: {}", theme.label()));
            Vec::new()
        }
        Action::CycleTheme => {
            let current = state
                .theme_override()
                .unwrap_or_else(|| crate::theme::active().theme().name());
            let next = ThemeName::ALL[(current.index() + 1) % ThemeName::ALL.len()];
            state.set_theme_override(next);
            state.notify(ToastSeverity::Info, &format!("Theme: {}", next.label()));
            Vec::new()
        }
        Action::SetChartStyle(style) => {
            state.set_chart_style(style);
            state.notify(ToastSeverity::Info, &format!("Chart: {}", style.label()));
            Vec::new()
        }
        Action::CycleChartStyle => {
            let next = state.chart_style().next();
            state.set_chart_style(next);
            state.notify(ToastSeverity::Info, &format!("Chart: {}", next.label()));
            Vec::new()
        }
        Action::StepChartScale(direction) => {
            let current = state.chart_scale();
            let next = if direction > 0 {
                current.wider()
            } else {
                current.finer()
            };
            if state.set_chart_scale(next) {
                state.notify(ToastSeverity::Info, &format!("View scale: {next}"));
            }
            Vec::new()
        }
        Action::SetChartScale(scale) => {
            if state.set_chart_scale(scale) {
                state.notify(ToastSeverity::Info, &format!("View scale: {scale}"));
            }
            Vec::new()
        }
        Action::CycleMatrixWindow => {
            let window = state.matrix_window().next();
            state.set_matrix_window(window);
            state.notify(
                ToastSeverity::Info,
                &format!("Matrix window: {}", window.label()),
            );
            Vec::new()
        }
        Action::ToggleMatrixVolume => {
            let visible = !state.matrix_volume();
            state.set_matrix_volume(visible);
            state.notify(
                ToastSeverity::Info,
                if visible {
                    "Matrix volume: on"
                } else {
                    "Matrix volume: off"
                },
            );
            Vec::new()
        }
        Action::CycleWatchFilter => {
            state.cycle_watch_filter();
            state.notify(
                ToastSeverity::Info,
                &format!("Watchlist: {}", state.watch_filter().label()),
            );
            Vec::new()
        }
        Action::ToggleWatchStar => {
            if let Some(symbol) = state.selected_watch_symbol() {
                state.toggle_watch_star(symbol);
                let starred = state.is_starred(symbol);
                state.notify(
                    ToastSeverity::Info,
                    &format!("{symbol} {}", if starred { "starred" } else { "unstarred" }),
                );
            }
            Vec::new()
        }
        Action::ToggleWatchStarsOnly => {
            state.toggle_watch_stars_only();
            state.notify(
                ToastSeverity::Info,
                if state.watch_stars_only() {
                    "Watchlist: starred only"
                } else {
                    "Watchlist: all rows"
                },
            );
            Vec::new()
        }
        Action::OpenThemeModal => {
            state.open_theme_modal();
            Vec::new()
        }
        Action::PreviewTheme(theme) => {
            state.preview_theme(theme);
            Vec::new()
        }
        Action::CommitTheme => {
            state.commit_theme_modal();
            Vec::new()
        }
        Action::CancelTheme => {
            state.cancel_theme_modal();
            Vec::new()
        }
        Action::CopyFocused => copy_focused(state),
        Action::ExportTearsheet => {
            let Some(result) = state.data().backtest.clone() else {
                state.notify(
                    ToastSeverity::Warning,
                    "Nothing to export — run :backtest first, then press F7",
                );
                return Vec::new();
            };
            let Some(dir) = crate::preset::default_tearsheets_dir() else {
                state.notify(
                    ToastSeverity::Error,
                    "Could not export tearsheet: no configuration directory is available",
                );
                return Vec::new();
            };
            vec![Effect::ExportTearsheet(Box::new(TearsheetJob {
                destination: dir.join(suggested_file_name(&result)),
                result,
                candles: Arc::clone(&state.data().backtest_candles),
                coverage: state.data().coverage,
            }))]
        }
        Action::TearsheetExported { path, size_bytes } => {
            state.notify(
                ToastSeverity::Success,
                &format!("Exported tearsheet to {path} ({size_bytes} bytes)"),
            );
            Vec::new()
        }
        Action::TearsheetExportFailed(reason) => {
            state.notify(
                ToastSeverity::Error,
                &format!("Could not export tearsheet: {reason}"),
            );
            Vec::new()
        }
        Action::SaveTheme => {
            let theme = state
                .theme_override()
                .unwrap_or_else(|| crate::theme::active().theme().name());
            vec![Effect::SaveTheme(theme)]
        }
        Action::ThemeSaved(path) => {
            state.notify(ToastSeverity::Success, &format!("Saved theme to {path}"));
            Vec::new()
        }
        Action::ThemeSaveFailed(reason) => {
            state.notify(
                ToastSeverity::Error,
                &format!("Could not save theme: {reason}"),
            );
            Vec::new()
        }
        Action::SetOverlays(preset) => {
            state.set_overlay_preset(preset);
            state.notify(
                ToastSeverity::Info,
                &format!("Overlays: {}", preset.label()),
            );
            Vec::new()
        }
        Action::CycleOverlays => {
            let next = state.overlay_preset().next();
            state.set_overlay_preset(next);
            state.notify(ToastSeverity::Info, &format!("Overlays: {}", next.label()));
            Vec::new()
        }
        Action::ApplyLayoutPreset(preset) => {
            apply_builtin_preset(state, preset);
            Vec::new()
        }
        Action::CycleLayoutPreset => {
            let current = state
                .layout_preset_name()
                .parse::<LayoutPreset>()
                .unwrap_or(LayoutPreset::Default);
            apply_builtin_preset(state, current.next());
            Vec::new()
        }
        Action::SaveLayoutProfile(name) => save_layout_profile_action(state, &name),
        Action::LoadLayoutProfile(name) => load_layout_profile_action(state, name),
        Action::ListLayoutProfiles => vec![Effect::ListLayoutProfiles],
        Action::LayoutProfileLoaded(profile) => {
            if let Err(reason) = state.apply_layout_profile(&profile) {
                state.notify(
                    ToastSeverity::Error,
                    &format!("layout '{}' failed: {reason}", profile.name),
                );
            } else {
                state.notify(
                    ToastSeverity::Success,
                    &format!("Loaded layout '{}'", profile.name),
                );
            }
            Vec::new()
        }
        Action::LayoutProfileSaved { name, path } => {
            state.record_saved_layout(name.clone());
            state.set_active_layout_preset(name.clone());
            state.notify(
                ToastSeverity::Success,
                &format!("Saved layout '{name}' -> {path}"),
            );
            Vec::new()
        }
        Action::LayoutProfilesListed(names) => {
            state.set_saved_layouts(names.clone());
            let builtins = LayoutPreset::ALL
                .iter()
                .map(|preset| preset.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let message = if names.is_empty() {
                format!("Built-in layouts: {builtins} (no custom layouts saved)")
            } else {
                format!(
                    "Layouts — built-in: {builtins} · saved: {}",
                    names.join(", ")
                )
            };
            state.notify(ToastSeverity::Info, &message);
            Vec::new()
        }
        Action::LayoutProfileFailed { action, reason } => {
            state.notify(
                ToastSeverity::Error,
                &format!("layout {action} failed: {reason}"),
            );
            Vec::new()
        }
        Action::RunSql {
            query,
            request: sql,
        } => {
            let call = Effect::Sql {
                query,
                request: sql,
            };
            vec![request(state, RequestTarget::Sql, call)]
        }
        Action::ClearSqlResult => {
            state.clear_sql_result();
            state.notify(ToastSeverity::Info, "Cleared SQL console view");
            Vec::new()
        }
        Action::SqlLoaded { query, response } => {
            let rows = response.rows.len();
            let ms = response.elapsed_ms;
            state.store_sql_result(query, *response);
            state.finish_request(RequestKind::Sql);
            state.notify(
                ToastSeverity::Success,
                &format!("SQL returned {rows} row(s) in {ms} ms"),
            );
            Vec::new()
        }
        Action::CycleStrategyFilter => {
            state.cycle_strategy_filter();
            let label = state.strategy_view().filter.label();
            state.notify(ToastSeverity::Info, &format!("Strategy filter: {label}"));
            Vec::new()
        }
        Action::CycleStrategySort => {
            state.cycle_strategy_sort();
            let label = state.strategy_view().sort.label();
            state.notify(ToastSeverity::Info, &format!("Strategy sort: {label}"));
            Vec::new()
        }
        Action::ToggleStrategyBars => {
            state.toggle_strategy_bars();
            let word = if state.strategy_view().bars {
                "ON"
            } else {
                "OFF"
            };
            state.notify(ToastSeverity::Info, &format!("Strategy bars: {word}"));
            Vec::new()
        }
        Action::ToggleMtfGrid => {
            let next_enabled = !state.data().mtf.enabled;
            state.set_mtf_enabled(next_enabled);
            if !next_enabled {
                state.notify(ToastSeverity::Info, "MTF 2×2 grid: OFF");
                return Vec::new();
            }
            let sym = state.data().mtf.symbol.clone();
            state.notify(ToastSeverity::Info, &format!("MTF 2×2 grid: ON ({sym})"));
            mtf_effects_from_loaded(state)
        }
        Action::ConfigureMtfGrid {
            symbol,
            timeframes,
            now,
        } => {
            state.configure_mtf(symbol, timeframes);
            let sym = state.data().mtf.symbol.clone();
            state.notify(ToastSeverity::Info, &format!("MTF 2×2 grid: {sym}"));
            mtf_effects_for_anchor(state, now)
        }
        Action::MtfCandlesLoaded(candles) => {
            state.store_mtf_candles(*candles);
            state.finish_request(RequestKind::MtfCandles);
            Vec::new()
        }
        Action::StepCrosshair(delta) => {
            if state.chart_style().is_matrix() {
                state.move_matrix_cursor(if delta < 0 { -1 } else { 1 });
            } else {
                state.step_crosshair(delta);
            }
            Vec::new()
        }
        Action::ClearCrosshair => {
            state.clear_crosshair();
            Vec::new()
        }
        Action::EnableLiveFeed(venue) => {
            state.set_live_active(venue);
            Vec::new()
        }
        Action::EnableTapeFeed => {
            state.set_live_tape();
            Vec::new()
        }
        Action::LiveMarketEvent(event) => {
            state.apply_live_event(&event);
            match event.as_ref() {
                MarketEvent::Bar(bar) => refresh_short_chart(state, bar),
                _ => Vec::new(),
            }
        }
        Action::SetMarketClock(instant) => {
            state.set_market_clock(instant);
            Vec::new()
        }
        Action::SetVenue(venue) => {
            state.set_venue(venue);
            Vec::new()
        }
        Action::CycleVenue => {
            let next = state.chrome().venue.next();
            state.set_venue(next);
            Vec::new()
        }
        Action::ToggleRail => {
            state.toggle_rail();
            Vec::new()
        }
        Action::SetRailMode(mode) => {
            state.set_rail_mode(mode);
            Vec::new()
        }
        Action::ToggleTelemetry => {
            state.toggle_telemetry();
            Vec::new()
        }
        Action::SetTelemetryMode(mode) => {
            state.set_telemetry_mode(mode);
            Vec::new()
        }
        Action::ToggleHeaderClock => {
            let on = !state.chrome().header_clock;
            state.set_header_clock(on);
            if on && !header_fits(state) {
                state.notify(
                    ToastSeverity::Info,
                    "Block-clock header needs at least 160x44; it appears when the terminal is that large",
                );
            }
            Vec::new()
        }
        Action::SetHeaderClock(on) => {
            state.set_header_clock(on);
            Vec::new()
        }
        Action::ToggleAscii => {
            let on = !state.chrome().ascii;
            state.set_ascii(on);
            Vec::new()
        }
        Action::SetAscii(on) => {
            state.set_ascii(on);
            Vec::new()
        }
        Action::ToggleExecLog => {
            state.toggle_exec_log();
            Vec::new()
        }
        Action::KillSwitchRequested => {
            if state.kill().sending() {
                state.notify(
                    ToastSeverity::Info,
                    "A HALT is already on its way to the daemon",
                );
            } else if state.daemon().ledger().is_some()
                && !matches!(state.daemon_link(), crate::daemon::DaemonLink::Absent)
            {
                // A daemon that stopped answering may only be slow: the halt is
                // still worth sending, and its answer will say what happened.
                state.open_kill_confirm();
            } else {
                // Nothing to send it to. First of all what does stop trading: a
                // toast is cut at the width of its box.
                let option = state.daemon().store_option();
                state.notify(
                    ToastSeverity::Warning,
                    &format!(
                        "STOPPED NOTHING: algopal kill halt{option} stops trading; \
                         not connected to the daemon"
                    ),
                );
            }
            Vec::new()
        }
        Action::KillConfirmInput(letter) => {
            state.kill_mut().type_letter(letter);
            Vec::new()
        }
        Action::KillConfirmBackspace => {
            state.kill_mut().backspace();
            Vec::new()
        }
        Action::KillConfirmCancel => {
            if state.kill_mut().close() {
                state.notify(
                    ToastSeverity::Info,
                    "NOTHING STOPPED: the halt was cancelled",
                );
            }
            Vec::new()
        }
        Action::KillConfirmSubmit => submit_kill(state),
        Action::KillSwitchAnswered(answer) => {
            kill_answered(state, answer);
            Vec::new()
        }
        Action::OrderTicketRequested => {
            if ticket_ledger(state).is_none() {
                let option = state.daemon().store_option();
                state.notify(
                    ToastSeverity::Warning,
                    &format!(
                        "NO ORDER TICKET: start the daemon on this ledger, or use algopal order preview{option}; \
                         not connected to the daemon"
                    ),
                );
                return Vec::new();
            }
            let symbol = state.selected_watch_symbol().unwrap_or("BTC/USD");
            state.open_order_ticket(symbol);
            Vec::new()
        }
        Action::OrderTicketInput(character) => {
            state.ticket_mut().type_char(character);
            Vec::new()
        }
        Action::OrderTicketBackspace => {
            state.ticket_mut().backspace();
            Vec::new()
        }
        Action::OrderTicketUp => {
            state.ticket_mut().up();
            Vec::new()
        }
        Action::OrderTicketDown => {
            state.ticket_mut().down();
            Vec::new()
        }
        Action::OrderTicketLeft => {
            state.ticket_mut().left();
            Vec::new()
        }
        Action::OrderTicketRight => {
            state.ticket_mut().right();
            Vec::new()
        }
        Action::OrderTicketSubmit => submit_order_ticket(state),
        Action::OrderTicketProceed => {
            state.ticket_mut().proceed();
            Vec::new()
        }
        Action::OrderTicketConfirmSubmit => submit_order_confirm(state),
        Action::OrderTicketCancelMode => {
            state.ticket_mut().begin_cancel();
            Vec::new()
        }
        Action::OrderTicketClose => {
            state.ticket_mut().close();
            Vec::new()
        }
        Action::OrderPreviewAnswered(answer) => {
            state.ticket_mut().preview_answered(answer);
            Vec::new()
        }
        Action::OrderConfirmAnswered(answer) => {
            state.ticket_mut().confirm_answered(answer);
            Vec::new()
        }
        Action::OrderCancelAnswered(answer) => {
            state.ticket_mut().cancel_answered(answer);
            Vec::new()
        }
        Action::AiTerminalRequested => {
            state.notify(
                ToastSeverity::Info,
                "AI terminal: AWAITING DAEMON (ap-ai lands in Phase 6)",
            );
            Vec::new()
        }
        Action::SetKillSwitch(halted) => {
            state.set_halted(halted);
            Vec::new()
        }
        Action::SetRailCounts(counts) => {
            state.set_rail_counts(counts);
            Vec::new()
        }
        Action::WatchDaemon(ledger) => {
            state.watch_daemon(ledger);
            Vec::new()
        }
        Action::DaemonHeard(snapshot) => {
            state.daemon_heard(*snapshot);
            Vec::new()
        }
        Action::DaemonMissed(why) => {
            state.daemon_missed(&why);
            Vec::new()
        }
        Action::ApiLatency(elapsed) => {
            state.record_api_latency(elapsed);
            Vec::new()
        }
        Action::FrameRendered(elapsed) => {
            state.record_frame_time(elapsed);
            Vec::new()
        }
    }
}

/// The action a chrome click stands for.
const fn chrome_action(hit: ChromeHit) -> Action {
    match hit {
        ChromeHit::Workspace(workspace) => Action::SelectWorkspace(workspace),
        ChromeHit::Palette => Action::OpenPalette,
        ChromeHit::AiTerminal => Action::AiTerminalRequested,
        ChromeHit::RailToggle => Action::ToggleRail,
        ChromeHit::KillSwitch => Action::KillSwitchRequested,
    }
}

/// The `y` action: copies the focused view as plain ASCII over OSC 52.
///
/// The open exec log wins. Otherwise the Markets matrix chart and the Research
/// report are copyable. Anything else warns in a toast and emits no effect.
/// Sends the halt once `HALT` has been typed; any other text keeps the box open.
/// The ledger a ticket call may go to, when a daemon is watching it.
fn ticket_ledger(state: &AppState) -> Option<std::path::PathBuf> {
    if matches!(state.daemon_link(), crate::daemon::DaemonLink::Absent) {
        return None;
    }
    state.daemon().ledger().map(|ledger| ledger.path.clone())
}

fn ticket_no_daemon(state: &mut AppState, what: &str) {
    state.ticket_mut().close();
    let option = state.daemon().store_option();
    state.notify(
        ToastSeverity::Warning,
        &format!(
            "NOT SENT ({what}): the ticket is closed and nothing reached a daemon; \
             run algopal order preview{option} from the command line"
        ),
    );
}

/// Validates the open ticket and emits the request its stage calls for.
fn submit_order_ticket(state: &mut AppState) -> Vec<Effect> {
    use crate::ticket::Stage;
    let current = state.ticket().stage();
    let request = match current {
        Stage::Form => state
            .ticket_mut()
            .submit_preview()
            .map(TicketRequest::Preview),
        Stage::CancelId => state
            .ticket_mut()
            .submit_cancel()
            .map(TicketRequest::Cancel),
        _ => return Vec::new(),
    };
    let (what, request) = match request {
        Ok(TicketRequest::Preview(params)) => ("preview", TicketRequest::Preview(params)),
        Ok(TicketRequest::Cancel(order_id)) => ("cancel", TicketRequest::Cancel(order_id)),
        Err(_) => return Vec::new(),
    };
    let Some(ledger) = ticket_ledger(state) else {
        ticket_no_daemon(state, what);
        return Vec::new();
    };
    state.notify(
        if what == "preview" {
            ToastSeverity::Info
        } else {
            ToastSeverity::Warning
        },
        if what == "preview" {
            "ORDER PREVIEW: waiting for the daemon to answer"
        } else {
            "ORDER CANCEL SENT: waiting for the daemon to answer"
        },
    );
    match request {
        TicketRequest::Preview(params) => vec![Effect::OrderPreview { ledger, params }],
        TicketRequest::Cancel(order_id) => vec![Effect::OrderCancel { ledger, order_id }],
    }
}

enum TicketRequest {
    Preview(serde_json::Value),
    Cancel(String),
}

/// Sends the confirmed paper order only after `PLACE` was typed.
fn submit_order_confirm(state: &mut AppState) -> Vec<Effect> {
    let Ok(intent_id) = state.ticket_mut().submit_confirm() else {
        return Vec::new();
    };
    let Some(ledger) = ticket_ledger(state) else {
        ticket_no_daemon(state, "confirm");
        return Vec::new();
    };
    state.notify(
        ToastSeverity::Warning,
        "ORDER CONFIRM SENT: waiting for the daemon to answer",
    );
    vec![Effect::OrderConfirm { ledger, intent_id }]
}

fn submit_kill(state: &mut AppState) -> Vec<Effect> {
    if !state.kill().confirmed() {
        return Vec::new();
    }
    let Some(ledger) = state.daemon().ledger().map(|ledger| ledger.path.clone()) else {
        state.kill_mut().close();
        return Vec::new();
    };
    state.kill_mut().sent();
    state.notify(
        ToastSeverity::Warning,
        "HALT SENT: waiting for the daemon to answer",
    );
    vec![Effect::HaltTrading(ledger)]
}

/// Says what became of a stop, in the daemon's words. The halt itself shows
/// in the status bar once the daemon's next look reports it.
fn kill_answered(state: &mut AppState, answer: ap_api::KillAnswer) {
    use ap_api::KillAnswer;

    state.kill_mut().answered();
    let option = state.daemon().store_option();
    let (severity, message) = match answer {
        KillAnswer::Set { level, seq } => {
            let at = seq.map_or_else(String::new, |seq| format!(", seq {seq}"));
            (
                ToastSeverity::Warning,
                format!(
                    "KILL SWITCH {}: set by the daemon{at}; clear it with algopal kill off{option}",
                    level.to_ascii_uppercase()
                ),
            )
        }
        // A toast is cut at the width of its box, so what to do comes first.
        KillAnswer::Refused(why) => (
            ToastSeverity::Error,
            format!("NOT STOPPED: run algopal kill halt{option}; the daemon refused: {why}"),
        ),
        KillAnswer::Unreachable(why) => (
            ToastSeverity::Error,
            format!("NOT STOPPED: run algopal kill halt{option}; {why}"),
        ),
        KillAnswer::Unknown(why) => (
            ToastSeverity::Error,
            format!("UNKNOWN if stopped: check algopal kill status{option}; {why}"),
        ),
    };
    state.notify(severity, &message);
}

fn copy_focused(state: &mut AppState) -> Vec<Effect> {
    let focused = state
        .pane(state.focus())
        .map(crate::state::PaneState::title);
    let copied = if state.chrome().log_open {
        exec_log_copy(state)
    } else {
        match (state.workspace(), focused) {
            (Workspace::Markets, Some("Chart")) => markets::copyable_matrix(state),
            (Workspace::Research, Some("Report")) => research::copyable_report(state),
            _ => None,
        }
    };
    if let Some((label, text)) = copied {
        state.notify(ToastSeverity::Success, &format!("Copied {label}"));
        vec![Effect::Clipboard(clipboard::payload(&text))]
    } else {
        state.notify(
            ToastSeverity::Warning,
            "Nothing to copy here: focus the chart or report, or open the exec log (^O)",
        );
        Vec::new()
    }
}

/// The exec log as one line per entry, with its severity, or `None` when empty.
fn exec_log_copy(state: &AppState) -> Option<(String, String)> {
    let lines: Vec<String> = state
        .chrome()
        .log
        .iter()
        .map(|entry| {
            let severity = entry.severity.map_or("LOG", ToastSeverity::label);
            format!("{severity:<8} {}", entry.text)
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    let label = format!("exec log ({} lines)", lines.len());
    Some((label, lines.join("\n") + "\n"))
}

/// Whether the viewport is large enough for the block-clock header.
fn header_fits(state: &AppState) -> bool {
    let (width, height) = crate::chrome::HEADER_CLOCK_MIN;
    let viewport = state.viewport();
    viewport.width >= width && viewport.height >= height
}

/// Number of bars fetched per tile in the 2×2 MTF chart grid.
const MTF_TILE_BARS: u32 = 160;

fn mtf_effects_from_loaded(state: &mut AppState) -> Vec<Effect> {
    let Some(anchor) = state.data().candles.as_ref().and_then(|resp| {
        let last = resp.candles.last()?;
        let step = timeframe_millis(resp.timeframe);
        last.time
            .checked_add(SignedDuration::from_millis(step))
            .ok()
    }) else {
        return Vec::new();
    };
    mtf_effects_for_anchor(state, anchor)
}

fn mtf_effects_for_anchor(state: &mut AppState, anchor_end: Timestamp) -> Vec<Effect> {
    // A tile of the grid before this one may have a timeframe this grid lacks,
    // so no new request would take its place.
    state.stop_awaiting(|target| matches!(target, RequestTarget::MtfCandles(_)));
    let symbol = state.data().mtf.symbol.clone();
    let timeframes: [Timeframe; 4] = state.data().mtf.timeframes;
    let venue = state.data().candles.as_ref().and_then(|c| c.venue);
    let mut effects = Vec::with_capacity(4);
    for tf in timeframes {
        if let Ok(query) =
            markets::latest_candles_query(&symbol, tf, MTF_TILE_BARS, venue, anchor_end)
        {
            effects.push(request(
                state,
                RequestTarget::MtfCandles(tf),
                Effect::MtfCandles(Box::new(query)),
            ));
        }
    }
    effects
}

fn apply_builtin_preset(state: &mut AppState, preset: LayoutPreset) {
    let profile = preset.profile();
    if let Err(reason) = state.apply_layout_profile(&profile) {
        state.notify(
            ToastSeverity::Error,
            &format!("layout {} failed: {reason}", preset.as_str()),
        );
    } else {
        state.notify(
            ToastSeverity::Info,
            &format!("Layout: {} ({})", preset.label(), preset.description()),
        );
    }
}

fn save_layout_profile_action(state: &mut AppState, name: &str) -> Vec<Effect> {
    if let Err(err) = validate_profile_name(name) {
        state.notify(ToastSeverity::Warning, &err.to_string());
        return Vec::new();
    }
    if is_reserved_preset_name(name) {
        state.notify(
            ToastSeverity::Warning,
            &format!("layout name `{name}` is reserved by a built-in preset"),
        );
        return Vec::new();
    }
    let profile = state.capture_layout_profile(name);
    vec![Effect::SaveLayoutProfile(Box::new(profile))]
}

fn load_layout_profile_action(state: &mut AppState, name: String) -> Vec<Effect> {
    if let Ok(preset) = name.parse::<LayoutPreset>() {
        apply_builtin_preset(state, preset);
        return Vec::new();
    }
    if let Err(err) = validate_profile_name(&name) {
        state.notify(ToastSeverity::Warning, &err.to_string());
        return Vec::new();
    }
    vec![Effect::LoadLayoutProfile(name)]
}

/// Reloads a tape chart that is still short of its window.
///
/// A tape bar closes once a minute, and the background universe warm writes
/// history into the same store while the TUI runs. Reloading at that moment is
/// what lets a chart opened mid-warm fill in on its own; a chart that already
/// holds its window costs nothing beyond the length check.
///
/// It gives way to a chart load that is already running. That one is what the
/// user asked for, and this one, being newer, would replace it with the chart
/// it is about to leave.
fn refresh_short_chart(state: &mut AppState, bar: &Bar) -> Vec<Effect> {
    if !state.data().live.tape || state.awaits(RequestTarget::Candles) {
        return Vec::new();
    }
    let Some(candles) = state.data().candles.as_ref() else {
        return Vec::new();
    };
    if !candles.symbol.eq_ignore_ascii_case(&bar.symbol) || candles.timeframe != bar.timeframe {
        return Vec::new();
    }
    let window = markets::timeframe_bars(candles.timeframe);
    if candles.candles.len() >= window as usize {
        return Vec::new();
    }
    let Ok(close) = bar
        .open_time
        .checked_add(SignedDuration::from_millis(timeframe_millis(bar.timeframe)))
    else {
        return Vec::new();
    };
    match markets::latest_candles_query(
        &candles.symbol,
        candles.timeframe,
        window,
        markets::chart_venue_for(state, &candles.symbol),
        close,
    ) {
        Ok(query) => vec![request(
            state,
            RequestTarget::Candles,
            Effect::Candles(Box::new(query)),
        )],
        Err(_) => Vec::new(),
    }
}

/// Opens the focused pane's selected row.
///
/// In the Markets watchlist this loads the latest
/// [`markets::DEFAULT_CANDLE_LIMIT`] closed bars of the selected symbol at
/// [`markets::chart_timeframe`] (the streaming interval while a live feed runs,
/// else the default), ending at the shell-supplied `now`.
/// In the Intelligence Strategies pane this opens the selected built-in
/// strategy inside Research's Strategy Lab. Any other pane, or an open help
/// overlay, makes this a no-op.
fn activate_selection(state: &mut AppState, now: Timestamp) -> Vec<Effect> {
    if state.help_visible() {
        return Vec::new();
    }
    let focus = state.focus();
    let Some(pane) = state.panes().iter().find(|pane| pane.id == focus) else {
        return Vec::new();
    };
    if state.workspace() == Workspace::Intelligence && pane.title == "Strategies" {
        // The selected row is an index into the filtered, sorted table, so Enter
        // resolves it through the same list the renderer draws.
        let row = usize::from(pane.selected_row.unwrap_or(0));
        let Some(id) = crate::widgets::strategy_table::view_rows(state)
            .get(row)
            .map(|shown| shown.id)
        else {
            return Vec::new();
        };
        return reduce(state, Action::OpenStrategy(id));
    }
    if state.workspace() != Workspace::Markets || pane.title != "Watchlist" {
        return Vec::new();
    }
    let row = usize::from(pane.selected_row.unwrap_or(0));
    let Some(symbol) = markets::watchlist_view(state).get(row).copied() else {
        return Vec::new();
    };

    let timeframe = markets::chart_timeframe(state);
    match markets::latest_candles_query(
        symbol,
        timeframe,
        markets::timeframe_bars(timeframe),
        markets::chart_venue_for(state, symbol),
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

/// The ladder `Shift+↑` / `Shift+↓` walk, shortest interval first.
///
/// Public because the startup history backfill primes exactly the series the
/// chart can switch to (`commands::live_history`).
pub const TIMEFRAME_LADDER: [Timeframe; 6] = [
    Timeframe::M1,
    Timeframe::M5,
    Timeframe::M15,
    Timeframe::H1,
    Timeframe::H4,
    Timeframe::D1,
];

/// The symbol a timeframe key reloads: the chart's own series first, then the
/// focused watchlist row.
fn chart_symbol(state: &AppState) -> Option<String> {
    state
        .data()
        .candles
        .as_ref()
        .map(|response| response.symbol.clone())
        .or_else(|| state.selected_watch_symbol().map(str::to_owned))
}

/// Loads `symbol` at `timeframe` into the chart and says so.
fn load_chart_timeframe(
    state: &mut AppState,
    symbol: &str,
    timeframe: Timeframe,
    now: Timestamp,
) -> Vec<Effect> {
    let bars = markets::timeframe_bars(timeframe);
    let venue = markets::chart_venue_for(state, symbol);
    let query = match markets::latest_candles_query(symbol, timeframe, bars, venue, now) {
        Ok(query) => query,
        Err(message) => {
            return reduce(
                state,
                Action::Notify {
                    severity: ToastSeverity::Warning,
                    message,
                },
            );
        }
    };
    let mut effects = reduce(state, Action::SelectWorkspace(Workspace::Markets));
    state.notify(
        ToastSeverity::Info,
        &format!(
            "Chart: {symbol} · {} · {bars} bars",
            markets::timeframe_label(timeframe)
        ),
    );
    effects.extend(reduce(state, Action::LoadCandles(Box::new(query))));
    effects
}

/// Reloads the chart at `timeframe` (`1`–`5`), keeping the symbol on screen.
fn set_chart_timeframe(state: &mut AppState, timeframe: Timeframe, now: Timestamp) -> Vec<Effect> {
    let Some(symbol) = chart_symbol(state) else {
        return no_chart_symbol(state);
    };
    load_chart_timeframe(state, &symbol, timeframe, now)
}

/// Steps the chart timeframe one rung up or down (`Shift+↑` / `Shift+↓`).
fn cycle_chart_timeframe(state: &mut AppState, delta: i8, now: Timestamp) -> Vec<Effect> {
    let Some(symbol) = chart_symbol(state) else {
        return no_chart_symbol(state);
    };
    let current = state
        .data()
        .candles
        .as_ref()
        .map_or(markets::chart_timeframe(state), |response| {
            response.timeframe
        });
    load_chart_timeframe(state, &symbol, step_timeframe(current, delta), now)
}

/// One step along [`TIMEFRAME_LADDER`], wrapping at both ends.
fn step_timeframe(current: Timeframe, delta: i8) -> Timeframe {
    let len = TIMEFRAME_LADDER.len();
    let index = TIMEFRAME_LADDER
        .iter()
        .position(|timeframe| *timeframe == current)
        .or_else(|| {
            TIMEFRAME_LADDER
                .iter()
                .position(|timeframe| *timeframe == markets::DEFAULT_CANDLE_TIMEFRAME)
        })
        .unwrap_or(0);
    let offset = usize::from(delta.unsigned_abs()) % len;
    let next = if delta < 0 {
        (index + len - offset) % len
    } else {
        (index + offset) % len
    };
    TIMEFRAME_LADDER.get(next).copied().unwrap_or(current)
}

/// The warning a timeframe key raises when there is nothing to reload.
fn no_chart_symbol(state: &mut AppState) -> Vec<Effect> {
    reduce(
        state,
        Action::Notify {
            severity: ToastSeverity::Warning,
            message: "No chart symbol yet — press Enter on a watchlist row".to_owned(),
        },
    )
}
