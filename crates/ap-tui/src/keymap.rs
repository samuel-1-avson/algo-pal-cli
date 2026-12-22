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

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use ap_core::enums::Timeframe;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde::Deserialize;

use crate::action::Action;
use crate::layout::Direction;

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
        let mut seen: HashMap<Chord, &'static str> = HashMap::with_capacity(bindings.len());
        for binding in &bindings {
            if let Some(first) = seen.insert(binding.chord, action_label(&binding.action)) {
                return Err(KeymapError::Conflict {
                    chord: binding.chord.to_string(),
                    first,
                    second: action_label(&binding.action),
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
        let mut seen: HashMap<Chord, &'static str> = HashMap::with_capacity(file.binding.len());
        for raw in file.binding {
            let chord = Chord::parse(&raw.key)?;
            let action = Action::from_name(&raw.action)
                .ok_or_else(|| KeymapError::UnknownAction(raw.action.clone()))?;
            if let Some(first) = seen.insert(chord, action_label(&action)) {
                return Err(KeymapError::Conflict {
                    chord: chord.to_string(),
                    first,
                    second: action_label(&action),
                });
            }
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
    let mut bindings = vec![
        Binding::new(KeyCode::Char('q'), none, Action::Quit),
        Binding::new(KeyCode::Char('c'), KeyModifiers::CONTROL, Action::Quit),
        Binding::new(KeyCode::Char('h'), none, Action::FocusLeft),
        Binding::new(KeyCode::Char('j'), none, Action::FocusDown),
        Binding::new(KeyCode::Char('k'), none, Action::FocusUp),
        Binding::new(KeyCode::Char('l'), none, Action::FocusRight),
        Binding::new(KeyCode::Tab, none, Action::FocusNextPane),
        Binding::new(KeyCode::BackTab, none, Action::FocusPrevPane),
        Binding::new(KeyCode::Char('?'), none, Action::ToggleHelp),
        Binding::new(KeyCode::F(1), none, Action::ToggleHelp),
        Binding::new(KeyCode::Char(':'), none, Action::OpenCommandLine),
        Binding::new(
            KeyCode::Char('k'),
            KeyModifiers::CONTROL,
            Action::OpenPalette,
        ),
        Binding::new(KeyCode::Esc, none, Action::Dismiss),
        Binding::new(KeyCode::F(5), none, Action::RefreshHealth),
        Binding::new(KeyCode::F(6), none, Action::CycleResearchTab),
        Binding::new(KeyCode::F(7), none, Action::ExportTearsheet),
        Binding::new(KeyCode::F(8), none, Action::OrderTicketRequested),
        Binding::new(KeyCode::Char('z'), none, Action::ToggleZoom),
        Binding::new(KeyCode::Char('s'), none, Action::SwapPaneNext),
        Binding::new(KeyCode::PageUp, none, Action::ScrollFocused(-3)),
        Binding::new(KeyCode::PageDown, none, Action::ScrollFocused(3)),
        Binding::new(KeyCode::Up, none, Action::SelectRow(-1)),
        Binding::new(KeyCode::Down, none, Action::SelectRow(1)),
        Binding::new(KeyCode::Left, none, Action::FocusLeft),
        Binding::new(KeyCode::Right, none, Action::FocusRight),
        Binding::new(KeyCode::Char('t'), KeyModifiers::CONTROL, Action::NewTab),
        Binding::new(KeyCode::PageDown, KeyModifiers::CONTROL, Action::NextTab),
        Binding::new(KeyCode::PageUp, KeyModifiers::CONTROL, Action::PrevTab),
        Binding::new(KeyCode::Char('t'), none, Action::CycleTheme),
        Binding::new(KeyCode::Char('c'), none, Action::CycleChartStyle),
        Binding::new(KeyCode::Char('+'), none, Action::StepChartScale(1)),
        Binding::new(KeyCode::Char('='), none, Action::StepChartScale(1)),
        Binding::new(KeyCode::Char('-'), none, Action::StepChartScale(-1)),
        Binding::new(KeyCode::Char('o'), none, Action::CycleOverlays),
        Binding::new(KeyCode::Char('p'), none, Action::CycleLayoutPreset),
        Binding::new(KeyCode::Char('f'), none, Action::ToggleMtfGrid),
        Binding::new(KeyCode::Char(','), none, Action::StepCrosshair(-1)),
        Binding::new(KeyCode::Char('.'), none, Action::StepCrosshair(1)),
        Binding::new(KeyCode::Char('b'), none, Action::ToggleRail),
        Binding::new(KeyCode::Char('w'), none, Action::CycleMatrixWindow),
        Binding::new(KeyCode::Char('u'), none, Action::ToggleMatrixVolume),
        Binding::new(
            KeyCode::Char('g'),
            KeyModifiers::ALT,
            Action::CycleWatchFilter,
        ),
        Binding::new(
            KeyCode::Char('f'),
            KeyModifiers::ALT,
            Action::CycleStrategyFilter,
        ),
        Binding::new(
            KeyCode::Char('o'),
            KeyModifiers::ALT,
            Action::CycleStrategySort,
        ),
        Binding::new(
            KeyCode::Char('b'),
            KeyModifiers::ALT,
            Action::ToggleStrategyBars,
        ),
        Binding::new(KeyCode::Char('n'), none, Action::ToggleWatchStar),
        Binding::new(KeyCode::Char('d'), none, Action::ToggleWatchStarsOnly),
        Binding::new(KeyCode::Char('v'), none, Action::CycleVenue),
        Binding::new(KeyCode::F(2), none, Action::ToggleTelemetry),
        Binding::new(KeyCode::F(4), none, Action::OpenThemeModal),
        Binding::new(KeyCode::Char('y'), none, Action::CopyFocused),
        Binding::new(
            KeyCode::Char('o'),
            KeyModifiers::CONTROL,
            Action::ToggleExecLog,
        ),
        Binding::new(
            KeyCode::Char('j'),
            KeyModifiers::CONTROL,
            Action::AiTerminalRequested,
        ),
    ];
    bindings.extend(workspace_and_tiling_bindings());
    bindings
}

fn workspace_and_tiling_bindings() -> Vec<Binding> {
    let none = KeyModifiers::NONE;
    vec![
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
        Binding::new(
            KeyCode::Char('h'),
            KeyModifiers::ALT,
            Action::MovePane(Direction::Left),
        ),
        Binding::new(
            KeyCode::Char('j'),
            KeyModifiers::ALT,
            Action::MovePane(Direction::Down),
        ),
        Binding::new(
            KeyCode::Char('k'),
            KeyModifiers::ALT,
            Action::MovePane(Direction::Up),
        ),
        Binding::new(
            KeyCode::Char('l'),
            KeyModifiers::ALT,
            Action::MovePane(Direction::Right),
        ),
        Binding::new(
            KeyCode::Left,
            KeyModifiers::CONTROL,
            Action::ResizePane(Direction::Left),
        ),
        Binding::new(
            KeyCode::Right,
            KeyModifiers::CONTROL,
            Action::ResizePane(Direction::Right),
        ),
        Binding::new(
            KeyCode::Up,
            KeyModifiers::CONTROL,
            Action::ResizePane(Direction::Up),
        ),
        Binding::new(
            KeyCode::Down,
            KeyModifiers::CONTROL,
            Action::ResizePane(Direction::Down),
        ),
    ]
}

/// The `keymap.toml` action name for a bound action, used in conflict errors.
///
/// One arm per action; splitting the exhaustive match would only hide it.
#[allow(clippy::too_many_lines)]
fn action_label(action: &Action) -> &'static str {
    match action {
        Action::Quit => "quit",
        Action::NextWorkspace => "next_workspace",
        Action::PrevWorkspace => "prev_workspace",
        Action::SelectWorkspace(workspace) => match workspace {
            crate::state::Workspace::Research => "workspace_research",
            crate::state::Workspace::Markets => "workspace_markets",
            crate::state::Workspace::Execution => "workspace_execution",
            crate::state::Workspace::Intelligence => "workspace_intelligence",
            crate::state::Workspace::Governance => "workspace_governance",
        },
        Action::FocusNextPane => "focus_next_pane",
        Action::FocusPrevPane => "focus_prev_pane",
        Action::FocusLeft => "focus_left",
        Action::FocusRight => "focus_right",
        Action::FocusUp => "focus_up",
        Action::FocusDown => "focus_down",
        Action::ToggleHelp => "toggle_help",
        Action::OpenPalette => "open_palette",
        Action::ClosePalette => "close_palette",
        Action::PaletteInput(_) => "palette_input",
        Action::PaletteBackspace => "palette_backspace",
        Action::PaletteNext => "palette_next",
        Action::PalettePrev => "palette_prev",
        Action::PaletteAccept => "palette_accept",
        Action::OpenCommandLine => "open_command_line",
        Action::CloseCommandLine => "close_command_line",
        Action::CommandLineInput(_) => "command_line_input",
        Action::CommandLineBackspace => "command_line_backspace",
        Action::CommandLineSubmit { .. } => "command_line_submit",
        Action::OpenStrategy(_) => "open_strategy",
        Action::ActivateSelection { .. } => "activate_selection",
        Action::FocusPaneNamed(_) => "focus_pane_named",
        Action::Dismiss => "dismiss",
        Action::Notify { .. } => "notify",
        Action::Tick => "tick",
        Action::SetClock(_) => "set_clock",
        Action::SetFeedHealth { .. } => "set_feed_health",
        Action::SetFeedFailover { .. } => "set_feed_failover",
        Action::Resize | Action::ResizeTo { .. } => "resize",
        Action::ScrollUp => "scroll_up",
        Action::ScrollDown => "scroll_down",
        Action::FocusPane(_) => "focus_pane",
        Action::ToggleZoom => "toggle_zoom",
        Action::SwapPaneNext => "swap_pane_next",
        Action::MovePane(direction) => match direction {
            Direction::Left => "move_pane_left",
            Direction::Right => "move_pane_right",
            Direction::Up => "move_pane_up",
            Direction::Down => "move_pane_down",
        },
        Action::ResizePane(direction) => match direction {
            Direction::Left => "resize_pane_left",
            Direction::Right => "resize_pane_right",
            Direction::Up => "resize_pane_up",
            Direction::Down => "resize_pane_down",
        },
        Action::NextTab => "next_tab",
        Action::PrevTab => "prev_tab",
        Action::NewTab => "new_tab",
        Action::ScrollFocused(_) | Action::ScrollAt { .. } => "scroll_focused",
        Action::SelectRow(_) => "select_row",
        Action::MouseDown { .. } | Action::MouseDrag { .. } | Action::MouseUp => "mouse",
        Action::RefreshHealth => "refresh_health",
        Action::LoadStrategies => "load_strategies",
        Action::LoadStrategy(_) => "load_strategy",
        Action::LoadCandles(_) => "load_candles",
        Action::SetChartTimeframe { timeframe, .. } => match timeframe {
            Timeframe::M1 => "chart_1m",
            Timeframe::M5 => "chart_5m",
            Timeframe::M15 => "chart_15m",
            Timeframe::H1 => "chart_1h",
            Timeframe::H4 => "chart_4h",
            Timeframe::D1 => "chart_1d",
            _ => "chart_timeframe",
        },
        Action::CycleChartTimeframe { delta, .. } if *delta < 0 => "chart_timeframe_shorter",
        Action::CycleChartTimeframe { .. } => "chart_timeframe_longer",
        Action::RunBacktest(_) => "run_backtest",
        Action::RunResearchStudy(_) => "run_research_study",
        Action::CycleResearchTab => "cycle_research_tab",
        Action::SetResearchTab(_) => "set_research_tab",
        Action::ResearchFinished { .. } => "research_finished",
        Action::Answered { .. } => "answered",
        Action::HealthLoaded(_) => "health_loaded",
        Action::StrategiesLoaded(_) => "strategies_loaded",
        Action::StrategyLoaded(_) => "strategy_loaded",
        Action::CandlesLoaded(_) => "candles_loaded",
        Action::IndicatorsReady(_) => "indicators_ready",
        Action::IndicatorsFailed { .. } => "indicators_failed",
        Action::BacktestFinished { .. } => "backtest_finished",
        Action::RequestFailed { .. } => "request_failed",
        Action::SetTheme(_) => "set_theme",
        Action::CycleTheme => "cycle_theme",
        Action::SetChartStyle(_) => "set_chart_style",
        Action::CycleChartStyle => "cycle_chart_style",
        Action::StepChartScale(_) => "step_chart_scale",
        Action::SetChartScale(_) => "set_chart_scale",
        Action::CycleMatrixWindow => "cycle_matrix_window",
        Action::ToggleMatrixVolume => "toggle_matrix_volume",
        Action::CycleWatchFilter => "cycle_watch_filter",
        Action::ToggleWatchStar => "toggle_watch_star",
        Action::ToggleWatchStarsOnly => "toggle_watch_stars_only",
        Action::OpenThemeModal => "open_theme_modal",
        Action::PreviewTheme(_) => "preview_theme",
        Action::CommitTheme => "commit_theme",
        Action::CancelTheme => "cancel_theme",
        Action::CopyFocused => "copy_focused",
        Action::ExportTearsheet => "export_tearsheet",
        Action::TearsheetExported { .. } => "tearsheet_exported",
        Action::TearsheetExportFailed(_) => "tearsheet_export_failed",
        Action::SaveTheme => "save_theme",
        Action::ThemeSaved(_) => "theme_saved",
        Action::ThemeSaveFailed(_) => "theme_save_failed",
        Action::SetOverlays(_) => "set_overlays",
        Action::CycleOverlays => "cycle_overlays",
        Action::ApplyLayoutPreset(_) => "apply_layout_preset",
        Action::CycleLayoutPreset => "cycle_layout_preset",
        Action::SaveLayoutProfile(_) => "save_layout_profile",
        Action::LoadLayoutProfile(_) => "load_layout_profile",
        Action::ListLayoutProfiles => "list_layout_profiles",
        Action::LayoutProfileLoaded(_) => "layout_profile_loaded",
        Action::LayoutProfileSaved { .. } => "layout_profile_saved",
        Action::LayoutProfilesListed(_) => "layout_profiles_listed",
        Action::LayoutProfileFailed { .. } => "layout_profile_failed",
        Action::RunSql { .. } => "run_sql",
        Action::ClearSqlResult => "clear_sql_result",
        Action::SqlLoaded { .. } => "sql_loaded",
        Action::ToggleMtfGrid | Action::ConfigureMtfGrid { .. } => "toggle_mtf_grid",
        Action::CycleStrategyFilter => "cycle_strategy_filter",
        Action::CycleStrategySort => "cycle_strategy_sort",
        Action::ToggleStrategyBars => "toggle_strategy_bars",
        Action::MtfCandlesLoaded(_) => "mtf_candles_loaded",
        Action::StepCrosshair(delta) if *delta < 0 => "crosshair_left",
        Action::StepCrosshair(_) => "crosshair_right",
        Action::ClearCrosshair => "clear_crosshair",
        Action::EnableLiveFeed(_) | Action::EnableTapeFeed | Action::LiveMarketEvent(_) => {
            "live_market_event"
        }
        Action::SetMarketClock(_) => "set_market_clock",
        Action::SetVenue(_) => "set_venue",
        Action::CycleVenue => "cycle_venue",
        Action::ToggleRail => "toggle_rail",
        Action::SetRailMode(_) => "set_rail_mode",
        Action::ToggleTelemetry => "toggle_telemetry",
        Action::SetTelemetryMode(_) => "set_telemetry_mode",
        Action::ToggleHeaderClock => "toggle_header_clock",
        Action::SetHeaderClock(_) => "set_header_clock",
        Action::ToggleAscii => "toggle_ascii",
        Action::SetAscii(_) => "set_ascii",
        Action::ToggleExecLog => "toggle_exec_log",
        Action::KillSwitchRequested => "kill_switch",
        Action::KillConfirmInput(_) => "kill_confirm_input",
        Action::KillConfirmBackspace => "kill_confirm_backspace",
        Action::KillConfirmSubmit => "kill_confirm_submit",
        Action::KillConfirmCancel => "kill_confirm_cancel",
        Action::KillSwitchAnswered(_) => "kill_switch_answered",
        Action::OrderTicketRequested => "open_order_ticket",
        Action::OrderTicketInput(_) => "order_ticket_input",
        Action::OrderTicketBackspace => "order_ticket_backspace",
        Action::OrderTicketUp => "order_ticket_up",
        Action::OrderTicketDown => "order_ticket_down",
        Action::OrderTicketLeft => "order_ticket_left",
        Action::OrderTicketRight => "order_ticket_right",
        Action::OrderTicketSubmit => "order_ticket_submit",
        Action::OrderTicketProceed => "order_ticket_proceed",
        Action::OrderTicketConfirmSubmit => "order_ticket_confirm_submit",
        Action::OrderTicketCancelMode => "order_ticket_cancel_mode",
        Action::OrderTicketClose => "order_ticket_close",
        Action::OrderPreviewAnswered(_) => "order_preview_answered",
        Action::OrderConfirmAnswered(_) => "order_confirm_answered",
        Action::OrderCancelAnswered(_) => "order_cancel_answered",
        Action::AiTerminalRequested => "ai_terminal",
        Action::SetKillSwitch(_) => "set_kill_switch",
        Action::SetRailCounts(_) => "set_rail_counts",
        Action::WatchDaemon(_) => "watch_daemon",
        Action::DaemonHeard(_) => "daemon_heard",
        Action::DaemonMissed(_) => "daemon_missed",
        Action::ApiLatency(_) => "api_latency",
        Action::FrameRendered(_) => "frame_rendered",
        Action::CommandLineComplete => "command_line_complete",
        Action::CommandLineHistory(_) => "command_line_history",
    }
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
    #[error("key {chord:?} is bound to both {first} and {second}")]
    Conflict {
        /// The duplicated chord, formatted as it appears in the file.
        chord: String,
        /// The action that claimed the chord first.
        first: &'static str,
        /// The action that tried to claim it again.
        second: &'static str,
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

#[cfg(test)]
mod tests {
    use super::action_for_key;
    use crate::action::Action;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)
    }

    #[test]
    fn plus_and_minus_step_the_chart_scale() {
        assert!(matches!(
            action_for_key(key('+')),
            Some(Action::StepChartScale(1))
        ));
        assert!(matches!(
            action_for_key(key('=')),
            Some(Action::StepChartScale(1))
        ));
        assert!(matches!(
            action_for_key(key('-')),
            Some(Action::StepChartScale(-1))
        ));
    }
}
