//! The `:` command line.
//!
//! The line accepts the CLI's leading grammar for the actions the TUI can run
//! without a daemon: workspace and focus navigation, tab and layout commands,
//! strategy lookup, a local-only `backtest` with the same flags as
//! `algopal backtest`, and `candles`, which reads stored history with the
//! flags of `algopal candles`. It deliberately does not invent a second
//! grammar for those verbs.
//!
//! Parsing is pure. The shell supplies the current instant when it submits the
//! line, so the reducer never reads a clock.

// The module is named after its central type.
#![allow(clippy::module_name_repetitions)]

use std::collections::HashMap;
use std::fmt;

use ap_api::SqlQueryRequest;
use ap_backtest::BacktestRequest;
use ap_core::enums::{ProviderId, Timeframe};
use ap_strategy::StrategyId;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::action::{Action, ResearchStudy};
use crate::chrome::{RailMode, TelemetryMode};
use crate::preset::LayoutPreset;
use crate::state::{ChartStyle, OverlayPreset, ResearchTab, Workspace};
use crate::theme::ThemeName;
use crate::widgets::chart::ChartScale;
use crate::widgets::clock::MarketVenue;
use crate::workspaces::markets;

/// Reference backtest defaults, matching `algopal backtest`.
const REFERENCE_INITIAL_CAPITAL: f64 = 100_000.0;
const REFERENCE_FEE_BPS: f64 = 4.0;
const REFERENCE_SLIPPAGE_BPS: f64 = 3.0;
const REFERENCE_RISK_PER_TRADE_PCT: f64 = 1.0;
const REFERENCE_STOP_LOSS_ATR_MULT: f64 = 2.0;

/// Default read-only `DuckDB` SQL query run when `:sql` has no arguments.
pub const DEFAULT_SQL_INVENTORY_QUERY: &str = "SELECT symbol, timeframe, COUNT(*) AS bars, MIN(open_time) AS first_bar, MAX(open_time) AS last_bar FROM candles GROUP BY 1, 2 ORDER BY 1, 2";

/// One parsed command.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Command {
    /// Show the keyboard reference.
    Help,
    /// Leave the TUI.
    Quit,
    /// Probe the endpoint again.
    Refresh,
    /// Refresh the built-in strategy registry.
    LoadStrategies,
    /// Switch workspace.
    Workspace(Workspace),
    /// Focus the next pane.
    FocusNext,
    /// Focus the previous pane.
    FocusPrev,
    /// Focus in a direction.
    Focus(crate::layout::Direction),
    /// Focus a pane by title.
    FocusPane(String),
    /// Create a tab.
    NewTab,
    /// Activate the next tab.
    NextTab,
    /// Activate the previous tab.
    PreviousTab,
    /// Toggle pane zoom, or set the chart view scale with an argument.
    Zoom(Option<ChartScale>),
    /// Swap the focused pane with the next one.
    Swap,
    /// Load one strategy's metadata.
    Strategy(StrategyId),
    /// Run one local backtest.
    Backtest {
        /// Built-in strategy id.
        strategy: StrategyId,
        /// Internal symbol.
        symbol: String,
        /// Bar interval.
        timeframe: Timeframe,
        /// Inclusive start instant, parsed from `--from`.
        start: Timestamp,
    },
    /// Open the Research Report tabs, optionally running one study.
    Research(Option<ResearchStudy>),
    /// Load the latest closed candles of one symbol into the Markets chart.
    Candles {
        /// Internal symbol.
        symbol: String,
        /// Bar interval, from `--tf` (default `1h`).
        timeframe: Timeframe,
        /// Number of bars ending now, from `--limit` (default 500).
        limit: u32,
        /// Stored venue to read, from `--provider`; `None` lets the client
        /// pick one venue by the `algopal backtest` rule.
        provider: Option<ProviderId>,
    },
    /// Open the display modal (`:theme` with no argument).
    ThemeModal,
    /// Write the current theme to `tui.toml` (`:theme save`).
    ThemeSave,
    /// Switch the active TUI palette (`None` cycles to the next theme, `:theme next`).
    Theme(Option<ThemeName>),
    /// Switch the Markets chart rendering style (`None` cycles).
    Chart(Option<ChartStyle>),
    /// Switch the Markets chart indicator overlays (`None` cycles).
    Overlay(Option<OverlayPreset>),
    /// Manage built-in and saved `layouts/*.toml` profiles.
    Layout(LayoutCommand),
    /// Run a read-only `DuckDB` `:sql` query (`None` clears the SQL view).
    Sql(Option<String>),
    /// Pair the UTC clock with another venue (`None` cycles).
    Venue(Option<MarketVenue>),
    /// Set the rail width policy (`None` toggles expanded/collapsed).
    Rail(Option<RailMode>),
    /// Set the telemetry strip policy (`None` toggles).
    Telemetry(Option<TelemetryMode>),
    /// Show or hide the block-clock header (`None` toggles).
    HeaderClock(Option<bool>),
    /// Switch strict 7-bit ASCII glyphs on or off (`None` toggles).
    Ascii(Option<bool>),
    /// Toggle the exec-log drawer.
    Logs,
    /// Request the kill switch.
    Kill,
    /// A natural-language question for the AI terminal (`:?<question>`).
    Ask(String),
    /// Toggle or configure the 2×2 MTF chart grid.
    Mtf {
        /// Toggle MTF grid instead of forcing enabled with explicit config.
        toggle: bool,
        /// Optional symbol override.
        symbol: Option<String>,
        /// Optional custom 4 timeframes.
        timeframes: Option<[Timeframe; 4]>,
    },
}

/// Subcommands accepted by `:layout` / `:profile`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LayoutCommand {
    /// Cycle through built-in layout presets (`:layout` or `:layout next`).
    Cycle,
    /// Apply a built-in layout preset (`:layout scalping`, `:layout reset`).
    Preset(LayoutPreset),
    /// Save the current workspace splits under `<name>.toml`.
    Save(String),
    /// Load a named saved layout `<name>.toml` (or built-in preset).
    Load(String),
    /// List built-in and user-saved layout profiles.
    List,
}

impl Command {
    /// Converts the command to reducer actions.
    ///
    /// `now` is the shell-supplied instant; it becomes the exclusive end and
    /// generation time of a backtest.
    ///
    /// # Errors
    ///
    /// Returns a validation error when a backtest's start is not before `now`.
    #[allow(clippy::too_many_lines)]
    pub fn into_actions(self, now: Timestamp) -> Result<Vec<Action>, CommandError> {
        let actions = match self {
            Self::Help => vec![Action::ToggleHelp],
            Self::Quit => vec![Action::Quit],
            Self::Refresh => vec![Action::RefreshHealth],
            Self::LoadStrategies => vec![Action::LoadStrategies],
            Self::Workspace(workspace) => vec![Action::SelectWorkspace(workspace)],
            Self::FocusNext => vec![Action::FocusNextPane],
            Self::FocusPrev => vec![Action::FocusPrevPane],
            Self::Focus(direction) => match direction {
                crate::layout::Direction::Left => vec![Action::FocusLeft],
                crate::layout::Direction::Right => vec![Action::FocusRight],
                crate::layout::Direction::Up => vec![Action::FocusUp],
                crate::layout::Direction::Down => vec![Action::FocusDown],
            },
            Self::FocusPane(title) => vec![Action::FocusPaneNamed(title)],
            Self::NewTab => vec![Action::NewTab],
            Self::NextTab => vec![Action::NextTab],
            Self::PreviousTab => vec![Action::PrevTab],
            Self::Zoom(None) => vec![Action::ToggleZoom],
            Self::Zoom(Some(scale)) => vec![Action::SetChartScale(scale)],
            Self::Swap => vec![Action::SwapPaneNext],
            Self::Strategy(id) => vec![Action::LoadStrategy(id)],
            Self::Backtest {
                strategy,
                symbol,
                timeframe,
                start,
            } => {
                if start >= now {
                    return Err(CommandError::new(
                        "backtest --from must be before the current time",
                    ));
                }
                let request = BacktestRequest {
                    symbol,
                    timeframe,
                    strategy_id: strategy,
                    initial_capital: REFERENCE_INITIAL_CAPITAL,
                    fee_bps: REFERENCE_FEE_BPS,
                    slippage_bps: REFERENCE_SLIPPAGE_BPS,
                    risk_per_trade_pct: REFERENCE_RISK_PER_TRADE_PCT,
                    stop_loss_atr_mult: REFERENCE_STOP_LOSS_ATR_MULT,
                };
                vec![Action::RunBacktest(Box::new(
                    ap_api::BacktestRunRequest::new(request, start, now, now),
                ))]
            }
            Self::Research(study) => {
                let mut actions = vec![
                    Action::SelectWorkspace(Workspace::Research),
                    Action::FocusPaneNamed("Report".to_owned()),
                    Action::SetResearchTab(study.map_or(ResearchTab::Overview, ResearchStudy::tab)),
                ];
                if let Some(study) = study {
                    actions.push(Action::RunResearchStudy(study));
                }
                actions
            }
            Self::Candles {
                symbol,
                timeframe,
                limit,
                provider,
            } => {
                let query = markets::latest_candles_query(&symbol, timeframe, limit, provider, now)
                    .map_err(CommandError::new)?;
                vec![
                    Action::SelectWorkspace(Workspace::Markets),
                    Action::LoadCandles(Box::new(query)),
                ]
            }
            Self::ThemeModal => vec![Action::OpenThemeModal],
            Self::ThemeSave => vec![Action::SaveTheme],
            Self::Theme(Some(name)) => vec![Action::SetTheme(name)],
            Self::Theme(None) => vec![Action::CycleTheme],
            Self::Chart(Some(style)) => vec![Action::SetChartStyle(style)],
            Self::Chart(None) => vec![Action::CycleChartStyle],
            Self::Overlay(Some(preset)) => vec![Action::SetOverlays(preset)],
            Self::Overlay(None) => vec![Action::CycleOverlays],
            Self::Layout(sub) => match sub {
                LayoutCommand::Cycle => vec![Action::CycleLayoutPreset],
                LayoutCommand::Preset(preset) => vec![Action::ApplyLayoutPreset(preset)],
                LayoutCommand::Save(name) => vec![Action::SaveLayoutProfile(name)],
                LayoutCommand::Load(name) => vec![Action::LoadLayoutProfile(name)],
                LayoutCommand::List => vec![Action::ListLayoutProfiles],
            },
            Self::Venue(Some(venue)) => vec![Action::SetVenue(venue)],
            Self::Venue(None) => vec![Action::CycleVenue],
            Self::Rail(Some(mode)) => vec![Action::SetRailMode(mode)],
            Self::Rail(None) => vec![Action::ToggleRail],
            Self::Telemetry(Some(mode)) => vec![Action::SetTelemetryMode(mode)],
            Self::Telemetry(None) => vec![Action::ToggleTelemetry],
            Self::HeaderClock(Some(on)) => vec![Action::SetHeaderClock(on)],
            Self::HeaderClock(None) => vec![Action::ToggleHeaderClock],
            Self::Ascii(Some(on)) => vec![Action::SetAscii(on)],
            Self::Ascii(None) => vec![Action::ToggleAscii],
            Self::Logs => vec![Action::ToggleExecLog],
            Self::Kill => vec![Action::KillSwitchRequested],
            Self::Ask(_) => vec![Action::AiTerminalRequested],
            Self::Sql(None) => vec![Action::ClearSqlResult],
            Self::Sql(Some(query)) => vec![
                Action::SelectWorkspace(Workspace::Research),
                Action::FocusPaneNamed("Report".to_owned()),
                Action::RunSql {
                    query: query.clone(),
                    request: Box::new(SqlQueryRequest::new(query)),
                },
            ],
            Self::Mtf {
                toggle: true,
                symbol: None,
                timeframes: None,
            } => vec![
                Action::SelectWorkspace(Workspace::Markets),
                Action::FocusPaneNamed("Chart".to_owned()),
                Action::ToggleMtfGrid,
            ],
            Self::Mtf {
                symbol, timeframes, ..
            } => vec![
                Action::SelectWorkspace(Workspace::Markets),
                Action::FocusPaneNamed("Chart".to_owned()),
                Action::ConfigureMtfGrid {
                    symbol,
                    timeframes,
                    now,
                },
            ],
        };
        Ok(actions)
    }
}

/// Submitted lines kept for `↑`/`↓` recall, like the reference's 50.
pub const HISTORY_CAPACITY: usize = 50;

/// The command-line edit state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CommandLineState {
    open: bool,
    input: String,
    error: Option<String>,
    history: Vec<String>,
    recall: Option<usize>,
    draft: String,
    suggestion: Option<String>,
}

impl CommandLineState {
    /// Whether the line is on screen.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// The text after the prompt.
    #[must_use]
    pub fn input(&self) -> &str {
        &self.input
    }

    /// The last parse error, if any.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The full line `Tab` would complete to, when one matches.
    #[must_use]
    pub fn suggestion(&self) -> Option<&str> {
        self.suggestion.as_deref()
    }

    /// The muted remainder drawn after the cursor.
    #[must_use]
    pub fn ghost(&self) -> &str {
        self.suggestion
            .as_deref()
            .and_then(|full| full.get(self.input.len()..))
            .unwrap_or("")
    }

    /// Submitted lines, oldest first.
    #[must_use]
    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub(crate) fn open(&mut self) {
        self.open = true;
        self.input.clear();
        self.error = None;
        self.recall = None;
        self.draft.clear();
        self.suggestion = None;
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.input.clear();
        self.error = None;
        self.recall = None;
        self.draft.clear();
        self.suggestion = None;
    }

    pub(crate) fn push_char(&mut self, character: char) {
        if character.is_control() {
            return;
        }
        self.input.push(character);
        self.edited();
    }

    pub(crate) fn backspace(&mut self) {
        self.input.pop();
        self.edited();
    }

    pub(crate) fn set_error(&mut self, error: impl Into<String>) {
        self.error = Some(error.into());
    }

    /// Accepts the ghost completion. Returns whether the input changed.
    pub(crate) fn complete(&mut self) -> bool {
        let Some(full) = self.suggestion.take() else {
            return false;
        };
        self.input = full;
        self.edited();
        true
    }

    /// Steps through history: negative is older, positive is newer. Walking
    /// past the newest entry restores the line being typed.
    pub(crate) fn recall(&mut self, delta: isize) -> bool {
        if self.history.is_empty() || delta == 0 {
            return false;
        }
        let last = self.history.len() - 1;
        let next = match (self.recall, delta < 0) {
            (None, true) => {
                self.draft.clone_from(&self.input);
                Some(last)
            }
            (None, false) => return false,
            (Some(index), true) => Some(index.saturating_sub(delta.unsigned_abs())),
            (Some(index), false) => index
                .checked_add(delta.unsigned_abs())
                .filter(|next| *next <= last),
        };
        self.recall = next;
        self.input = match next {
            Some(index) => self.history[index].clone(),
            None => std::mem::take(&mut self.draft),
        };
        self.error = None;
        self.suggestion = completion_for(&self.input, &self.history);
        true
    }

    /// Records a submitted line for recall; blank lines and an immediate
    /// repeat of the newest entry are skipped.
    pub(crate) fn remember(&mut self, line: &str) {
        let line = line.trim().trim_start_matches(':').trim();
        if line.is_empty() || self.history.last().is_some_and(|last| last == line) {
            return;
        }
        if self.history.len() == HISTORY_CAPACITY {
            self.history.remove(0);
        }
        self.history.push(line.to_owned());
    }

    fn edited(&mut self) {
        self.error = None;
        self.recall = None;
        self.suggestion = completion_for(&self.input, &self.history);
    }
}

/// Commands offered as ghost completions, in preference order after history.
///
/// Every entry parses: `completions_all_parse` keeps this list honest.
pub const COMPLETIONS: &[&str] = &[
    "help",
    "workspace research",
    "workspace markets",
    "workspace execution",
    "workspace intelligence",
    "workspace governance",
    "candles BTC/USD --tf 1h --limit 500",
    "chart candle",
    "chart heikin",
    "chart line",
    "chart area",
    "chart ascii",
    "theme obsidian",
    "theme alabaster",
    "theme amber",
    "theme green",
    "theme mono",
    "theme cyber",
    "theme dos",
    "theme contrast",
    "telemetry on",
    "telemetry off",
    "telemetry auto",
    "venue nyse",
    "venue lse",
    "venue tse",
    "rail expand",
    "rail collapse",
    "rail auto",
    "header clock",
    "header off",
    "ascii on",
    "ascii off",
    "logs",
    "kill",
    "layout default",
    "layout scalping",
    "layout swing",
    "layout quant_lab",
    "layout ops_monitor",
    "layout list",
    "overlay ema",
    "overlay bb",
    "overlay full",
    "overlay clean",
    "mtf",
    "research",
    "research wf",
    "research cpcv",
    "research mc",
    "sql",
    "sql clear",
    "strategies",
    "focus next",
    "focus prev",
    "tab new",
    "tab next",
    "tab prev",
    "zoom",
    "swap",
    "refresh",
    "quit",
];

/// The first history entry (newest first) or [`COMPLETIONS`] entry that
/// extends `input`, keeping the user's own spelling of the typed prefix.
#[must_use]
pub fn completion_for(input: &str, history: &[String]) -> Option<String> {
    let typed = input.trim_start();
    if typed.is_empty() {
        return None;
    }
    let lower = typed.to_ascii_lowercase();
    history
        .iter()
        .rev()
        .map(String::as_str)
        .chain(COMPLETIONS.iter().copied())
        .find(|candidate| {
            candidate.len() > typed.len() && candidate.to_ascii_lowercase().starts_with(&lower)
        })
        .and_then(|candidate| candidate.get(typed.len()..))
        .map(|rest| format!("{input}{rest}"))
}

/// A typed command-line failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandError {
    message: String,
}

impl CommandError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// The human-readable reason.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for CommandError {}

/// Splits the argument text on whitespace, honouring double quotes.
///
/// Quoted runs keep their spaces (`:pane "risk desk"` is one title) and a
/// backslash before a quote inside a quoted run produces a literal quote
/// (`"say \"hi\""` → `say "hi"`). An unclosed quote is an error, not a
/// silently truncated argument, so the user sees the typo (audit P2-5).
///
/// # Errors
///
/// Returns a [`CommandError`] when a quoted run is never closed.
fn tokenize(input: &str) -> Result<Vec<String>, CommandError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = input.chars();
    while let Some(character) = chars.next() {
        match character {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => {
                started = true;
                match chars.next() {
                    Some('"') => current.push('"'),
                    Some(other) => {
                        current.push('\\');
                        current.push(other);
                    }
                    None => current.push('\\'),
                }
            }
            whitespace if whitespace.is_whitespace() && !quoted => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            other => {
                current.push(other);
                started = true;
            }
        }
    }
    if quoted {
        return Err(CommandError::new("unclosed quote; add the closing `\"`"));
    }
    if started {
        tokens.push(current);
    }
    Ok(tokens)
}

/// Parses one command line, with or without the leading `:`.
///
/// # Errors
///
/// Returns a [`CommandError`] naming the bad verb, value, flag, or date.
pub fn parse(input: &str) -> Result<Command, CommandError> {
    let text = input.trim().strip_prefix(':').unwrap_or(input.trim());
    if text.is_empty() {
        return Err(CommandError::new(
            "empty command; type `:help` for examples",
        ));
    }

    if let Some(question) = text.strip_prefix('?')
        && !question.trim().is_empty()
    {
        return Ok(Command::Ask(question.trim().to_owned()));
    }

    let (raw_verb, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let verb = raw_verb.to_ascii_lowercase();
    if verb == "sql" || verb == "query" {
        let trimmed = rest.trim();
        if trimmed.eq_ignore_ascii_case("clear") {
            return Ok(Command::Sql(None));
        }
        let sql = if trimmed.is_empty() {
            DEFAULT_SQL_INVENTORY_QUERY.to_owned()
        } else {
            trimmed.to_owned()
        };
        return Ok(Command::Sql(Some(sql)));
    }
    let tokens = tokenize(rest)?;
    let args: Vec<&str> = tokens.iter().map(String::as_str).collect();

    match verb.as_str() {
        "help" | "?" => Ok(Command::Help),
        "quit" | "q" => Ok(Command::Quit),
        "refresh" | "health" => Ok(Command::Refresh),
        "strategies" | "strategy-list" => Ok(Command::LoadStrategies),
        "workspace" | "ws" => parse_workspace(&args),
        "focus" => parse_focus(&args),
        "pane" => {
            let title = args.join(" ").trim().to_owned();
            if title.is_empty() {
                return Err(CommandError::new("usage: :pane <title>"));
            }
            Ok(Command::FocusPane(title))
        }
        "tab" => match args.as_slice() {
            ["new"] => Ok(Command::NewTab),
            ["next"] => Ok(Command::NextTab),
            ["prev" | "previous"] => Ok(Command::PreviousTab),
            _ => Err(CommandError::new("usage: :tab new|next|prev")),
        },
        "zoom" => match args.first() {
            None => Ok(Command::Zoom(None)),
            Some(raw) => ChartScale::parse(raw)
                .map(|scale| Command::Zoom(Some(scale)))
                .ok_or_else(|| {
                    CommandError::new("usage: :zoom [1|2|5|15|60] (no argument toggles pane zoom)")
                }),
        },
        "swap" => Ok(Command::Swap),
        "strategy" => parse_strategy(&args),
        "backtest" => parse_backtest(&args),
        "research" | "study" => parse_research(&args),
        "candles" => parse_candles(&args),
        "theme" => parse_theme(&args),
        "chart" => parse_chart(&args),
        "overlay" | "overlays" => parse_overlay(&args),
        "layout" | "profile" => parse_layout(&args),
        "mtf" => parse_mtf(&args),
        "venue" | "market" => parse_venue(&args),
        "rail" | "nav" => parse_rail(&args),
        "telemetry" | "tele" => parse_telemetry(&args),
        "header" => parse_header(&args),
        "ascii" => parse_switch(&args, "ascii").map(Command::Ascii),
        "logs" | "log" => Ok(Command::Logs),
        "kill" | "kill-switch" | "halt" => Ok(Command::Kill),
        other => Err(CommandError::new(format!(
            "unknown command `{other}`; try :help, :workspace, :focus, :strategy, :backtest, :research, :candles, :sql, :mtf, :theme, :chart, :overlay, :layout, :venue, :rail, :telemetry or :logs"
        ))),
    }
}

fn parse_workspace(args: &[&str]) -> Result<Command, CommandError> {
    let [name] = args else {
        return Err(CommandError::new(
            "usage: :workspace research|markets|execution|intelligence|governance",
        ));
    };
    match name.to_ascii_lowercase().as_str() {
        "research" | "r" => Ok(Command::Workspace(Workspace::Research)),
        "markets" | "market" | "m" => Ok(Command::Workspace(Workspace::Markets)),
        "execution" | "exec" | "e" => Ok(Command::Workspace(Workspace::Execution)),
        "intelligence" | "intel" | "i" => Ok(Command::Workspace(Workspace::Intelligence)),
        "governance" | "gov" | "g" => Ok(Command::Workspace(Workspace::Governance)),
        other => Err(CommandError::new(format!(
            "unknown workspace `{other}`; expected research, markets, execution, intelligence or governance"
        ))),
    }
}

fn parse_focus(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] | ["next"] => Ok(Command::FocusNext),
        ["prev" | "previous"] => Ok(Command::FocusPrev),
        ["left"] => Ok(Command::Focus(crate::layout::Direction::Left)),
        ["right"] => Ok(Command::Focus(crate::layout::Direction::Right)),
        ["up"] => Ok(Command::Focus(crate::layout::Direction::Up)),
        ["down"] => Ok(Command::Focus(crate::layout::Direction::Down)),
        ["pane", rest @ ..] => {
            let title = rest.join(" ").trim().to_owned();
            if title.is_empty() {
                return Err(CommandError::new("usage: :focus pane <title>"));
            }
            Ok(Command::FocusPane(title))
        }
        _ => Err(CommandError::new(
            "usage: :focus next|prev|left|right|up|down|pane <title>",
        )),
    }
}

fn parse_strategy(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        ["list"] => Ok(Command::LoadStrategies),
        [id] => id
            .parse::<StrategyId>()
            .map(Command::Strategy)
            .map_err(|error| CommandError::new(error.to_string())),
        _ => Err(CommandError::new("usage: :strategy <id>|list")),
    }
}

fn parse_backtest(args: &[&str]) -> Result<Command, CommandError> {
    if args.is_empty() || (args.len() == 1 && matches!(args[0], "-h" | "--help")) {
        return Err(CommandError::new(
            "usage: :backtest --strategy <id> --symbol <symbol> --tf <tf> --from <YYYY-MM-DD>",
        ));
    }

    let mut values = HashMap::<&str, &str>::new();
    let mut index = 0;
    while index < args.len() {
        let token = args[index];
        if !token.starts_with("--") {
            return Err(CommandError::new(format!(
                "unexpected backtest argument `{token}`; flags are --strategy, --symbol, --tf, --from"
            )));
        }
        let (flag, inline) = token
            .split_once('=')
            .map_or((token, None), |(flag, value)| (flag, Some(value)));
        let value = if let Some(value) = inline {
            value
        } else {
            index += 1;
            *args.get(index).ok_or_else(|| {
                CommandError::new(format!("missing value for backtest flag `{flag}`"))
            })?
        };
        if !matches!(flag, "--strategy" | "--symbol" | "--tf" | "--from") {
            return Err(CommandError::new(format!(
                "unknown backtest flag `{flag}`; flags are --strategy, --symbol, --tf, --from"
            )));
        }
        values.insert(&flag[2..], value);
        index += 1;
    }

    let strategy = values
        .get("strategy")
        .ok_or_else(|| CommandError::new("backtest requires --strategy"))?
        .parse::<StrategyId>()
        .map_err(|error| CommandError::new(error.to_string()))?;
    let symbol = *values
        .get("symbol")
        .ok_or_else(|| CommandError::new("backtest requires --symbol"))?;
    if symbol.trim().is_empty() {
        return Err(CommandError::new("backtest --symbol must not be empty"));
    }
    let timeframe = parse_timeframe(values.get("tf").copied().unwrap_or("1h"))?;
    let start = parse_date(
        values
            .get("from")
            .ok_or_else(|| CommandError::new("backtest requires --from YYYY-MM-DD"))?,
    )?;

    Ok(Command::Backtest {
        strategy,
        symbol: symbol.to_owned(),
        timeframe,
        start,
    })
}

/// Largest `--limit` the `:candles` line accepts; the same cap the in-process
/// client applies to one backtest read, so one keystroke cannot load an
/// unbounded series into memory.
const MAX_CANDLE_LIMIT: u32 = 250_000;

const CANDLES_USAGE: &str =
    "usage: :candles <symbol> [--tf <tf>] [--limit <bars>] [--provider <venue>]";

/// Parses `:research [wf|cpcv|mc]`.
fn parse_research(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] | ["overview"] => Ok(Command::Research(None)),
        [raw] => match raw.to_ascii_lowercase().as_str() {
            "wf" | "walk-forward" | "walk_forward" | "walkforward" => {
                Ok(Command::Research(Some(ResearchStudy::WalkForward)))
            }
            "cpcv" => Ok(Command::Research(Some(ResearchStudy::Cpcv))),
            "mc" | "monte-carlo" | "monte_carlo" | "montecarlo" => {
                Ok(Command::Research(Some(ResearchStudy::MonteCarlo)))
            }
            other => Err(CommandError::new(format!(
                "unknown research study `{other}`; usage: :research [wf|cpcv|mc]"
            ))),
        },
        _ => Err(CommandError::new("usage: :research [wf|cpcv|mc]")),
    }
}

/// Parses `:candles <symbol> [--tf] [--limit] [--provider]`.
///
/// The flags mirror `algopal candles`. The TUI reads the local history store
/// only, so `--provider` names a stored venue rather than a venue to fetch
/// from, and the CLI's `--csv` has no meaning here.
fn parse_candles(args: &[&str]) -> Result<Command, CommandError> {
    let mut symbol: Option<&str> = None;
    let mut timeframe = markets::DEFAULT_CANDLE_TIMEFRAME;
    let mut limit = markets::DEFAULT_CANDLE_LIMIT;
    let mut provider = None;

    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if !arg.starts_with("--") {
            if symbol.replace(arg).is_some() {
                return Err(CommandError::new(format!(
                    "unexpected candles argument `{arg}`; {CANDLES_USAGE}"
                )));
            }
            index += 1;
            continue;
        }
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(flag, value)| (flag, Some(value)));
        let value = if let Some(value) = inline {
            value
        } else {
            index += 1;
            *args.get(index).ok_or_else(|| {
                CommandError::new(format!("missing value for candles flag `{flag}`"))
            })?
        };
        match flag {
            "--tf" => timeframe = parse_timeframe(value)?,
            "--limit" => limit = parse_limit(value)?,
            "--provider" => provider = Some(parse_provider(value)?),
            _ => {
                return Err(CommandError::new(format!(
                    "unknown candles flag `{flag}`; flags are --tf, --limit, --provider"
                )));
            }
        }
        index += 1;
    }

    let symbol = symbol.ok_or_else(|| CommandError::new(CANDLES_USAGE))?;
    Ok(Command::Candles {
        symbol: symbol.to_owned(),
        timeframe,
        limit,
        provider,
    })
}

fn parse_limit(text: &str) -> Result<u32, CommandError> {
    match text.parse::<u32>() {
        Ok(limit) if (1..=MAX_CANDLE_LIMIT).contains(&limit) => Ok(limit),
        _ => Err(CommandError::new(format!(
            "candles --limit must be a whole number from 1 to {MAX_CANDLE_LIMIT}, got `{text}`"
        ))),
    }
}

fn parse_provider(text: &str) -> Result<ProviderId, CommandError> {
    match text.to_ascii_lowercase().as_str() {
        "coinbase" => Ok(ProviderId::Coinbase),
        "hyperliquid" => Ok(ProviderId::Hyperliquid),
        "kraken" => Ok(ProviderId::Kraken),
        "yahoo" => Ok(ProviderId::YahooFinance),
        other => Err(CommandError::new(format!(
            "unknown provider `{other}`; expected coinbase, hyperliquid, kraken or yahoo"
        ))),
    }
}

fn parse_timeframe(text: &str) -> Result<Timeframe, CommandError> {
    match text {
        // `1s` is accepted here because the chart reads it from the local
        // history store, never from a venue: the preview builds the interval
        // from its own trade prints (P5c-T06, D-074).
        "1s" => Ok(Timeframe::S1),
        "1m" => Ok(Timeframe::M1),
        "5m" => Ok(Timeframe::M5),
        "15m" => Ok(Timeframe::M15),
        "1h" => Ok(Timeframe::H1),
        "4h" => Ok(Timeframe::H4),
        "1d" => Ok(Timeframe::D1),
        other => Err(CommandError::new(format!(
            "unsupported timeframe `{other}`; expected 1s, 1m, 5m, 15m, 1h, 4h or 1d"
        ))),
    }
}

fn parse_date(text: &str) -> Result<Timestamp, CommandError> {
    let date = text.parse::<Date>().map_err(|error| {
        CommandError::new(format!("expected YYYY-MM-DD, got `{text}`: {error}"))
    })?;
    date.to_zoned(TimeZone::UTC)
        .map(|zoned| zoned.timestamp())
        .map_err(|error| CommandError::new(format!("invalid date `{text}`: {error}")))
}

fn parse_venue(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] | ["next"] => Ok(Command::Venue(None)),
        [name] => MarketVenue::parse_id(name)
            .map(|venue| Command::Venue(Some(venue)))
            .ok_or_else(|| {
                CommandError::new(format!(
                    "unknown venue `{name}`; expected nyse, lse, tse or next"
                ))
            }),
        _ => Err(CommandError::new("usage: :venue [next|nyse|lse|tse]")),
    }
}

fn parse_rail(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] | ["toggle"] => Ok(Command::Rail(None)),
        ["expand" | "expanded" | "open" | "wide"] => Ok(Command::Rail(Some(RailMode::Expanded))),
        ["collapse" | "collapsed" | "compact" | "close"] => {
            Ok(Command::Rail(Some(RailMode::Collapsed)))
        }
        ["auto"] => Ok(Command::Rail(Some(RailMode::Auto))),
        _ => Err(CommandError::new(
            "usage: :rail [toggle|expand|collapse|auto]",
        )),
    }
}

fn parse_telemetry(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] | ["toggle"] => Ok(Command::Telemetry(None)),
        ["on" | "show"] => Ok(Command::Telemetry(Some(TelemetryMode::On))),
        ["off" | "hide"] => Ok(Command::Telemetry(Some(TelemetryMode::Off))),
        ["auto"] => Ok(Command::Telemetry(Some(TelemetryMode::Auto))),
        _ => Err(CommandError::new("usage: :telemetry [on|off|auto]")),
    }
}

fn parse_header(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] | ["toggle"] => Ok(Command::HeaderClock(None)),
        ["clock" | "on"] => Ok(Command::HeaderClock(Some(true))),
        ["off" | "none"] => Ok(Command::HeaderClock(Some(false))),
        _ => Err(CommandError::new("usage: :header [clock|off]")),
    }
}

/// `on`/`off`, or nothing to toggle.
fn parse_switch(args: &[&str], verb: &str) -> Result<Option<bool>, CommandError> {
    match args {
        [] | ["toggle"] => Ok(None),
        ["on" | "true" | "1"] => Ok(Some(true)),
        ["off" | "false" | "0"] => Ok(Some(false)),
        _ => Err(CommandError::new(format!("usage: :{verb} [on|off]"))),
    }
}

fn parse_mtf(args: &[&str]) -> Result<Command, CommandError> {
    if args.is_empty() || matches!(args, ["toggle" | "off"]) {
        return Ok(Command::Mtf {
            toggle: true,
            symbol: None,
            timeframes: None,
        });
    }
    if matches!(args, ["on"]) {
        return Ok(Command::Mtf {
            toggle: false,
            symbol: None,
            timeframes: None,
        });
    }
    let mut symbol: Option<String> = None;
    let mut timeframes: Option<[Timeframe; 4]> = None;
    for arg in args {
        if arg.contains(',') {
            let parts: Vec<&str> = arg.split(',').collect();
            if parts.len() != 4 {
                return Err(CommandError::new(
                    "usage: :mtf [on|off|SYMBOL] [tf1,tf2,tf3,tf4] (must specify 4 timeframes)",
                ));
            }
            let parsed = [
                parse_timeframe(parts[0])?,
                parse_timeframe(parts[1])?,
                parse_timeframe(parts[2])?,
                parse_timeframe(parts[3])?,
            ];
            timeframes = Some(parsed);
        } else if symbol.is_none() {
            symbol = Some((*arg).to_owned());
        } else {
            return Err(CommandError::new(
                "usage: :mtf [on|off|SYMBOL] [tf1,tf2,tf3,tf4]",
            ));
        }
    }
    Ok(Command::Mtf {
        toggle: false,
        symbol,
        timeframes,
    })
}

fn parse_theme(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] => Ok(Command::ThemeModal),
        ["next"] => Ok(Command::Theme(None)),
        ["save"] => Ok(Command::ThemeSave),
        [name] => name
            .parse::<ThemeName>()
            .map(|theme| Command::Theme(Some(theme)))
            .map_err(|error| CommandError::new(error.to_string())),
        _ => Err(CommandError::new(
            "usage: :theme [next|save|obsidian|alabaster|amber|green|mono|dos|cyber|contrast]",
        )),
    }
}

fn parse_chart(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] | ["next"] => Ok(Command::Chart(None)),
        [mode] => match mode.to_ascii_lowercase().as_str() {
            "candle" | "candles" | "hd" => Ok(Command::Chart(Some(ChartStyle::HdCandle))),
            "heikin" | "ha" | "heikin-ashi" => Ok(Command::Chart(Some(ChartStyle::HdHeikinAshi))),
            "line" | "braille" => Ok(Command::Chart(Some(ChartStyle::BrailleLine))),
            "area" => Ok(Command::Chart(Some(ChartStyle::BrailleArea))),
            "ascii" | "classic" => Ok(Command::Chart(Some(ChartStyle::ClassicAscii))),
            other => Err(CommandError::new(format!(
                "unknown chart style `{other}`; expected candle, heikin, line, area, ascii or next"
            ))),
        },
        _ => Err(CommandError::new(
            "usage: :chart [next|candle|heikin|line|area|ascii]",
        )),
    }
}

fn parse_overlay(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] | ["next"] => Ok(Command::Overlay(None)),
        [preset] => match preset.to_ascii_lowercase().as_str() {
            "ema" | "trend" => Ok(Command::Overlay(Some(OverlayPreset::TrendEma))),
            "bb" | "vwap" | "bands" => Ok(Command::Overlay(Some(OverlayPreset::BandsVwap))),
            "all" | "full" => Ok(Command::Overlay(Some(OverlayPreset::FullSuite))),
            "clean" | "off" | "none" => Ok(Command::Overlay(Some(OverlayPreset::Clean))),
            other => Err(CommandError::new(format!(
                "unknown overlay `{other}`; expected ema, bb, full, clean or next"
            ))),
        },
        _ => Err(CommandError::new(
            "usage: :overlay [next|ema|bb|full|clean]",
        )),
    }
}

fn parse_layout(args: &[&str]) -> Result<Command, CommandError> {
    match args {
        [] | ["next"] => Ok(Command::Layout(LayoutCommand::Cycle)),
        ["reset"] => Ok(Command::Layout(LayoutCommand::Preset(
            LayoutPreset::Default,
        ))),
        ["list"] => Ok(Command::Layout(LayoutCommand::List)),
        ["save", name] => {
            crate::preset::validate_profile_name(name)
                .map_err(|err| CommandError::new(err.to_string()))?;
            Ok(Command::Layout(LayoutCommand::Save((*name).to_owned())))
        }
        ["load", name] => {
            if let Ok(preset) = name.parse::<LayoutPreset>() {
                return Ok(Command::Layout(LayoutCommand::Preset(preset)));
            }
            crate::preset::validate_profile_name(name)
                .map_err(|err| CommandError::new(err.to_string()))?;
            Ok(Command::Layout(LayoutCommand::Load((*name).to_owned())))
        }
        [name] if !matches!(*name, "save" | "load") => {
            if let Ok(preset) = name.parse::<LayoutPreset>() {
                return Ok(Command::Layout(LayoutCommand::Preset(preset)));
            }
            crate::preset::validate_profile_name(name)
                .map_err(|err| CommandError::new(err.to_string()))?;
            Ok(Command::Layout(LayoutCommand::Load((*name).to_owned())))
        }
        _ => Err(CommandError::new(
            "usage: :layout [next|reset|list|save <name>|load <name>|<preset>]",
        )),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{Command, parse};
    use crate::action::{Action, ResearchStudy};
    use crate::state::{ResearchTab, Workspace};

    #[test]
    fn navigation_verbs_parse() {
        assert_eq!(
            parse(":workspace markets").unwrap(),
            Command::Workspace(Workspace::Markets)
        );
        assert_eq!(
            parse("ws r").unwrap(),
            Command::Workspace(Workspace::Research)
        );
        assert_eq!(
            parse("focus left").unwrap(),
            Command::Focus(crate::layout::Direction::Left)
        );
        assert_eq!(parse("tab next").unwrap(), Command::NextTab);
        assert_eq!(
            parse("pane Order Book").unwrap(),
            Command::FocusPane("Order Book".into())
        );
    }

    #[test]
    fn zoom_takes_an_optional_view_scale() {
        let now = "2026-01-01T00:00:00Z".parse::<jiff::Timestamp>().unwrap();
        assert_eq!(
            parse(":zoom").unwrap().into_actions(now).unwrap(),
            vec![Action::ToggleZoom]
        );
        assert_eq!(
            parse(":zoom 15").unwrap(),
            Command::Zoom(Some(crate::widgets::chart::ChartScale::snap(15)))
        );
        assert_eq!(
            parse(":zoom 15").unwrap().into_actions(now).unwrap(),
            vec![Action::SetChartScale(
                crate::widgets::chart::ChartScale::snap(15)
            )]
        );
        assert!(parse(":zoom 3").is_err(), "3 is not on the ladder");
        assert!(parse(":zoom wide").is_err());
    }

    #[test]
    fn all_fourteen_strategies_parse() {
        for id in ap_strategy::StrategyId::ALL {
            assert_eq!(
                parse(&format!(":strategy {}", id.as_str())).unwrap(),
                Command::Strategy(id)
            );
        }
    }

    #[test]
    fn backtest_uses_the_cli_flags() {
        let command =
            parse(":backtest --strategy ema_crossover --symbol BTC/USD --tf 1h --from 2024-01-01")
                .unwrap();
        let Command::Backtest {
            strategy,
            symbol,
            timeframe,
            start,
        } = command
        else {
            panic!("expected backtest");
        };
        assert_eq!(strategy.as_str(), "ema_crossover");
        assert_eq!(symbol, "BTC/USD");
        assert_eq!(timeframe, ap_core::enums::Timeframe::H1);
        assert_eq!(start.to_string(), "2024-01-01T00:00:00Z");
    }

    #[test]
    fn research_commands_select_tabs_and_optional_studies() {
        assert_eq!(parse(":research").unwrap(), Command::Research(None));
        assert_eq!(
            parse(":study cpcv").unwrap(),
            Command::Research(Some(ResearchStudy::Cpcv))
        );
        assert_eq!(
            parse("research monte-carlo").unwrap(),
            Command::Research(Some(ResearchStudy::MonteCarlo))
        );
        assert_eq!(
            parse(":research wf").unwrap(),
            Command::Research(Some(ResearchStudy::WalkForward))
        );
        assert!(parse(":research nope").is_err());
        assert!(parse(":research wf cpcv").is_err());

        let now = "2026-01-01T00:00:00Z".parse::<jiff::Timestamp>().unwrap();
        let actions = parse(":research cpcv").unwrap().into_actions(now).unwrap();
        assert!(matches!(
            actions.first(),
            Some(Action::SelectWorkspace(Workspace::Research))
        ));
        assert!(matches!(
            actions.get(2),
            Some(Action::SetResearchTab(ResearchTab::Cpcv))
        ));
        assert!(matches!(
            actions.get(3),
            Some(Action::RunResearchStudy(ResearchStudy::Cpcv))
        ));
    }

    #[test]
    fn invalid_commands_are_typed_errors() {
        assert!(parse("").is_err());
        assert!(parse(":workspace nowhere").is_err());
        assert!(parse(":backtest --strategy nope --symbol BTC/USD --from 2024-01-01").is_err());
        assert!(parse(":backtest --strategy ema_crossover --symbol BTC/USD").is_err());
    }

    #[test]
    fn backtest_becomes_a_run_action_with_the_injected_clock() {
        let command =
            parse(":backtest --strategy ema_crossover --symbol BTC/USD --from 2024-01-01").unwrap();
        let now = "2026-01-01T00:00:00Z".parse::<jiff::Timestamp>().unwrap();
        let actions = command.into_actions(now).unwrap();
        assert!(matches!(
            actions.as_slice(),
            [crate::Action::RunBacktest(_)]
        ));
    }

    #[test]
    fn candles_uses_the_cli_flags_and_defaults() {
        assert_eq!(
            parse(":candles BTC/USD").unwrap(),
            Command::Candles {
                symbol: "BTC/USD".into(),
                timeframe: ap_core::enums::Timeframe::H1,
                limit: 500,
                provider: None,
            }
        );
        assert_eq!(
            parse(":candles --tf 15m ETH/USD --limit=96 --provider coinbase").unwrap(),
            Command::Candles {
                symbol: "ETH/USD".into(),
                timeframe: ap_core::enums::Timeframe::M15,
                limit: 96,
                provider: Some(ap_core::enums::ProviderId::Coinbase),
            }
        );
    }

    #[test]
    fn invalid_candles_commands_are_typed_errors() {
        for input in [
            ":candles",
            ":candles BTC/USD ETH/USD",
            ":candles BTC/USD --tf 2h",
            ":candles BTC/USD --limit 0",
            ":candles BTC/USD --limit 250001",
            ":candles BTC/USD --limit many",
            ":candles BTC/USD --provider binance",
            ":candles BTC/USD --csv",
            ":candles BTC/USD --tf",
        ] {
            assert!(parse(input).is_err(), "{input} should be rejected");
        }
    }

    #[test]
    fn candles_opens_markets_and_loads_the_window_ending_now() {
        let now = "2026-01-01T00:00:00Z".parse::<jiff::Timestamp>().unwrap();
        let actions = parse(":candles BTC/USD --limit 24 --provider hyperliquid")
            .unwrap()
            .into_actions(now)
            .unwrap();
        let [
            crate::Action::SelectWorkspace(Workspace::Markets),
            crate::Action::LoadCandles(query),
        ] = actions.as_slice()
        else {
            panic!("expected a Markets switch and one candle load, got {actions:?}");
        };
        assert_eq!(query.symbol, "BTC/USD");
        assert_eq!(query.timeframe, ap_core::enums::Timeframe::H1);
        assert_eq!(query.end, now);
        assert_eq!(query.start.to_string(), "2025-12-31T00:00:00Z");
        assert_eq!(query.venue, Some(ap_core::enums::ProviderId::Hyperliquid));
        assert_eq!(query.limit, None);
    }

    #[test]
    fn candles_accepts_one_second_because_the_store_serves_it() {
        let now = "2026-01-01T00:00:00Z".parse::<jiff::Timestamp>().unwrap();
        let actions = parse(":candles BTC/USD --tf 1s --limit 120")
            .unwrap()
            .into_actions(now)
            .unwrap();
        let [
            crate::Action::SelectWorkspace(Workspace::Markets),
            crate::Action::LoadCandles(query),
        ] = actions.as_slice()
        else {
            panic!("expected a Markets switch and one candle load, got {actions:?}");
        };
        assert_eq!(query.timeframe, ap_core::enums::Timeframe::S1);
        assert_eq!(query.start.to_string(), "2025-12-31T23:58:00Z");
    }

    #[test]
    fn chrome_commands_parse() {
        use crate::chrome::{RailMode, TelemetryMode};
        use crate::widgets::clock::MarketVenue;

        assert_eq!(
            parse(":venue ldn"),
            Ok(Command::Venue(Some(MarketVenue::Lse)))
        );
        assert_eq!(parse("venue"), Ok(Command::Venue(None)));
        assert!(parse("venue paris").is_err());
        assert_eq!(
            parse("rail expand"),
            Ok(Command::Rail(Some(RailMode::Expanded)))
        );
        assert_eq!(parse("rail"), Ok(Command::Rail(None)));
        assert_eq!(
            parse("telemetry off"),
            Ok(Command::Telemetry(Some(TelemetryMode::Off)))
        );
        assert_eq!(parse("header clock"), Ok(Command::HeaderClock(Some(true))));
        assert_eq!(parse("ascii on"), Ok(Command::Ascii(Some(true))));
        assert_eq!(parse("ascii"), Ok(Command::Ascii(None)));
        assert_eq!(parse("logs"), Ok(Command::Logs));
        assert_eq!(parse("kill"), Ok(Command::Kill));
        assert_eq!(parse("?"), Ok(Command::Help));
        assert_eq!(
            parse("?why is BTC up"),
            Ok(Command::Ask("why is BTC up".to_owned()))
        );
    }

    #[test]
    fn completions_all_parse() {
        for line in super::COMPLETIONS {
            assert!(parse(line).is_ok(), "completion `{line}` must parse");
        }
    }

    #[test]
    fn ghost_completion_prefers_history_and_keeps_the_typed_prefix() {
        use super::{CommandLineState, completion_for};

        assert_eq!(completion_for("", &[]), None);
        assert_eq!(completion_for("th", &[]), Some("theme obsidian".to_owned()));
        assert_eq!(completion_for("TH", &[]), Some("THeme obsidian".to_owned()));
        let history = vec!["theme cyber".to_owned()];
        assert_eq!(
            completion_for("th", &history),
            Some("theme cyber".to_owned())
        );
        assert_eq!(completion_for("theme cyber", &history), None);
        assert_eq!(completion_for("zzz", &history), None);

        let mut line = CommandLineState::default();
        line.open();
        for character in "tel".chars() {
            line.push_char(character);
        }
        assert_eq!(line.ghost(), "emetry on");
        assert!(line.complete());
        assert_eq!(line.input(), "telemetry on");
        assert_eq!(line.ghost(), "");
        assert!(!line.complete(), "nothing left to complete");
    }

    #[test]
    fn history_recall_walks_back_and_restores_the_draft() {
        use super::{CommandLineState, HISTORY_CAPACITY};

        let mut line = CommandLineState::default();
        assert!(!line.recall(-1), "empty history");
        line.remember(":theme dos");
        line.remember("zoom");
        line.remember("zoom");
        line.remember("   ");
        assert_eq!(line.history(), ["theme dos", "zoom"]);

        line.open();
        line.push_char('x');
        assert!(line.recall(-1));
        assert_eq!(line.input(), "zoom");
        assert!(line.recall(-1));
        assert_eq!(line.input(), "theme dos");
        assert!(line.recall(-1), "stays on the oldest entry");
        assert_eq!(line.input(), "theme dos");
        assert!(line.recall(1));
        assert_eq!(line.input(), "zoom");
        assert!(line.recall(1));
        assert_eq!(line.input(), "x", "the draft comes back");
        assert!(!line.recall(1));

        for index in 0..(HISTORY_CAPACITY + 7) {
            line.remember(&format!("pane {index}"));
        }
        assert_eq!(line.history().len(), HISTORY_CAPACITY);
        assert_eq!(line.history()[0], "pane 7");
    }

    #[test]
    fn a_quoted_argument_keeps_its_spaces() {
        use super::{Command, parse, tokenize};

        assert_eq!(
            tokenize("pane \"risk desk\"").unwrap(),
            ["pane".to_owned(), "risk desk".to_owned()]
        );
        // An empty quoted run is still an argument, not nothing at all.
        assert_eq!(
            tokenize("pane \"\"").unwrap(),
            ["pane".to_owned(), String::new()]
        );
        assert_eq!(
            parse(":focus pane \"risk desk\"").unwrap(),
            Command::FocusPane("risk desk".to_owned())
        );
    }

    #[test]
    fn an_escaped_quote_inside_quotes_survives() {
        use super::tokenize;

        assert_eq!(
            tokenize("pane \"say \\\"hi\\\"\"").unwrap(),
            ["pane".to_owned(), "say \"hi\"".to_owned()]
        );
        // A backslash that does not precede a quote stays a literal backslash.
        assert_eq!(
            tokenize("a \"b\\c\"").unwrap(),
            ["a".to_owned(), "b\\c".to_owned()]
        );
    }

    #[test]
    fn an_unclosed_quote_is_an_error_the_user_sees() {
        use super::{parse, tokenize};

        let error = tokenize("pane \"risk desk").unwrap_err();
        assert!(error.to_string().contains("unclosed quote"), "{error}");

        let error = parse(":focus pane \"risk desk").unwrap_err();
        assert!(error.to_string().contains("unclosed quote"), "{error}");
    }
}
