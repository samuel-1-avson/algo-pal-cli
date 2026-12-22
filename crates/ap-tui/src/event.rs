//! The async event loop: crossterm events in, API effects out.
//!
//! One tokio current-thread runtime drives three inputs with `select!`:
//!
//! - the crossterm [`EventStream`] (keys, mouse, resize),
//! - a frame tick, and
//! - a bounded channel of [`Action`] results produced by API effects.
//!
//! The reducer stays synchronous and pure. Effects are executed on
//! `spawn_blocking` workers, so a slow history read never stalls input or the
//! render path. Rendering happens only after an event, never inside one, and a
//! [`FrameLimiter`] caps redraws at the configured frame rate.
//!
//! # Terminal safety
//!
//! The loop draws through [`crate::app::TerminalSession`], which restores the
//! terminal on normal quit, on drop, and from the panic hook. `SIGINT` and
//! `Ctrl+C` both become [`Action::Quit`].

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ap_api::ApiClient;
use ap_core::enums::Timeframe;
use crossterm::event::{
    Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use futures::StreamExt;
use jiff::Timestamp;
use tokio::sync::{mpsc, watch};

use crate::TuiError;
use crate::action::{Action, RequestKind, ResearchResult, ResearchStudy};
use crate::app::TerminalSession;
use crate::daemon::spawn_daemon_watch;
use crate::keymap::Keymap;
use crate::layout::Viewport;
use crate::live::{StartupOptions, spawn_live_feed};
use crate::preset;
use crate::reduce::{Effect, IndicatorsJob, reduce, run_indicators_job, run_tearsheet_export};
use crate::saved_theme;
use crate::state::{AppState, Workspace};
use crate::theme::{THEME_ENV, ThemeName};
use crate::widgets::clipboard;
use crate::widgets::clock::MarketVenue;
use crate::widgets::status::UtcClock;
use crate::workspaces::markets;

/// The shared, thread-safe client handle the shell dispatches effects through.
///
/// `Send + Sync` is what lets an effect run on a blocking worker while the
/// event loop keeps drawing.
pub type SharedClient = Arc<dyn ApiClient + Send + Sync>;

/// Capacity of the effect-result channel.
///
/// Bounded so a burst of effects applies backpressure instead of growing
/// without limit; the shell drains one result per loop iteration.
const RESULT_CHANNEL_CAPACITY: usize = 64;

/// Event-loop tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopOptions {
    /// Maximum redraws per second. Values below one are treated as one.
    pub max_fps: u32,
    /// How often the loop wakes to check for pending state changes.
    ///
    /// Keep this at or below the frame interval so a dirty frame is not held
    /// back longer than the frame cap allows.
    pub tick: Duration,
}

impl Default for LoopOptions {
    fn default() -> Self {
        Self {
            max_fps: 30,
            tick: Duration::from_millis(16),
        }
    }
}

/// The dirty-frame gate: draws at most `max_fps` frames per second.
///
/// The limiter is deliberately clock-free; the caller passes an [`Instant`], so
/// the frame-cap rules are unit-tested without sleeping.
#[derive(Debug, Clone, Copy)]
pub struct FrameLimiter {
    min_interval: Duration,
    last_draw: Option<Instant>,
}

impl FrameLimiter {
    /// Creates a limiter capped at `max_fps` frames per second.
    ///
    /// A zero rate is clamped to one frame per second instead of dividing by
    /// zero.
    #[must_use]
    pub fn new(max_fps: u32) -> Self {
        let frames_per_second = u64::from(max_fps.max(1));
        Self {
            min_interval: Duration::from_nanos(1_000_000_000 / frames_per_second),
            last_draw: None,
        }
    }

    /// Whether a frame should be drawn now.
    ///
    /// A clean state never draws. A dirty state draws when no frame has been
    /// drawn yet or the frame interval has elapsed.
    #[must_use]
    pub fn should_draw(&self, dirty: bool, now: Instant) -> bool {
        dirty
            && self
                .last_draw
                .is_none_or(|last| now.saturating_duration_since(last) >= self.min_interval)
    }

    /// Records that a frame was drawn at `now`.
    pub fn mark_drawn(&mut self, now: Instant) {
        self.last_draw = Some(now);
    }
}

/// Translates one crossterm event into an action, or `None` when the event
/// carries no intent the reducer models yet.
///
/// This is the foundation translation kept for callers that predate the
/// tiling layout: wheel events move focus through the legacy `ScrollUp`/
/// `ScrollDown` actions and clicks are dropped. The shell uses
/// [`action_for_input_event`], which surfaces clicks, drags, wheel positions,
/// and resize dimensions.
#[must_use]
pub fn action_for_event(event: &Event, keymap: &Keymap) -> Option<Action> {
    match event {
        Event::Key(key) => keymap.action_for(*key),
        Event::Mouse(mouse) => match mouse.kind {
            MouseEventKind::ScrollUp => Some(Action::ScrollUp),
            MouseEventKind::ScrollDown => Some(Action::ScrollDown),
            _ => None,
        },
        Event::Resize(_, _) => Some(Action::Resize),
        _ => None,
    }
}

/// Rows moved by one wheel notch.
pub const WHEEL_ROWS: i16 = 3;

/// Full-fidelity event translation used by the event loop.
///
/// Unlike [`action_for_event`], clicks and drags carry their cell so the
/// reducer can hit-test against the solved layout, the wheel scrolls the pane
/// under the cursor, and a resize carries its new dimensions so geometry can
/// be re-solved before the next frame.
#[must_use]
pub fn action_for_input_event(event: &Event, keymap: &Keymap) -> Option<Action> {
    match event {
        Event::Key(key) => keymap.action_for(*key),
        Event::Mouse(mouse) => match mouse.kind {
            MouseEventKind::ScrollUp => Some(Action::ScrollAt {
                column: mouse.column,
                row: mouse.row,
                delta: -WHEEL_ROWS,
            }),
            MouseEventKind::ScrollDown => Some(Action::ScrollAt {
                column: mouse.column,
                row: mouse.row,
                delta: WHEEL_ROWS,
            }),
            MouseEventKind::Down(MouseButton::Left) => Some(Action::MouseDown {
                column: mouse.column,
                row: mouse.row,
            }),
            MouseEventKind::Drag(MouseButton::Left) => Some(Action::MouseDrag {
                column: mouse.column,
                row: mouse.row,
            }),
            MouseEventKind::Up(MouseButton::Left) => Some(Action::MouseUp),
            _ => None,
        },
        Event::Resize(width, height) => Some(Action::ResizeTo {
            width: *width,
            height: *height,
        }),
        _ => None,
    }
}

/// Normal-mode translation used by the shell.
///
/// The keymap decides first, so a `keymap.toml` binding for `Enter` or a digit
/// wins. Unbound keys with a clock in them are filled in here: `Enter` opens
/// the focused pane's selected row, `1`–`5` reload the chart at 1m / 5m / 15m /
/// 1h / 1d, and `Shift+↑` / `Shift+↓` step the chart timeframe up or down. The
/// reducer itself never reads a clock.
#[must_use]
pub fn normal_mode_action(event: &Event, keymap: &Keymap, now: Timestamp) -> Option<Action> {
    if let Some(action) = action_for_input_event(event, keymap) {
        return Some(action);
    }
    match event {
        Event::Key(key) if key.kind == KeyEventKind::Press && key.modifiers.is_empty() => {
            match key.code {
                KeyCode::Enter => Some(Action::ActivateSelection { now }),
                KeyCode::Char('1') => Some(Action::SetChartTimeframe {
                    timeframe: Timeframe::M1,
                    now,
                }),
                KeyCode::Char('2') => Some(Action::SetChartTimeframe {
                    timeframe: Timeframe::M5,
                    now,
                }),
                KeyCode::Char('3') => Some(Action::SetChartTimeframe {
                    timeframe: Timeframe::M15,
                    now,
                }),
                KeyCode::Char('4') => Some(Action::SetChartTimeframe {
                    timeframe: Timeframe::H1,
                    now,
                }),
                KeyCode::Char('5') => Some(Action::SetChartTimeframe {
                    timeframe: Timeframe::D1,
                    now,
                }),
                _ => None,
            }
        }
        Event::Key(key)
            if key.kind == KeyEventKind::Press
                && key.modifiers.contains(KeyModifiers::SHIFT)
                && !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
        {
            match key.code {
                KeyCode::Up => Some(Action::CycleChartTimeframe { delta: 1, now }),
                KeyCode::Down => Some(Action::CycleChartTimeframe { delta: -1, now }),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The once-per-second actions for the wall-clock instant `now`.
///
/// Returns the status-bar clock reading, the venue-clock instant (floored to
/// the second, so the session evaluation is reproducible), and one toast
/// [`Action::Tick`] the first time `now` falls in a new UTC second, and
/// nothing otherwise. Toast lifetimes and telemetry windows are counted in
/// these ticks, so they must arrive once per second, not once per loop
/// wake-up.
#[must_use]
pub fn clock_actions(last_second: &mut Option<i64>, now: Timestamp) -> Vec<Action> {
    let second = now.as_second();
    if *last_second == Some(second) {
        return Vec::new();
    }
    *last_second = Some(second);

    let mut actions = Vec::with_capacity(3);
    let of_day = u32::try_from(second.rem_euclid(86_400)).ok();
    if let Some(clock) = of_day.and_then(UtcClock::from_seconds_of_day) {
        actions.push(Action::SetClock(clock));
    }
    if let Ok(floored) = Timestamp::from_second(second) {
        actions.push(Action::SetMarketClock(floored));
    }
    actions.push(Action::Tick);
    actions
}

/// Performs one API effect and returns the action that reports its outcome.
///
/// This is the whole effect-to-`ApiClient` mapping in one pure-of-runtime
/// place: it takes a client, makes exactly one call, and returns exactly one
/// action. An [`Effect::Request`] gets its answer back under its own name, and
/// [`Effect::Quit`] has no API call and returns `None`.
#[must_use]
pub fn execute_effect(client: &dyn ApiClient, effect: &Effect) -> Option<Action> {
    match effect {
        // Clipboard writes go straight to the terminal in `dispatch_effect`.
        Effect::Quit
        | Effect::Clipboard(_)
        | Effect::HaltTrading(_)
        | Effect::OrderPreview { .. }
        | Effect::OrderConfirm { .. }
        | Effect::OrderCancel { .. } => None,
        Effect::Request { id, call } => {
            execute_effect(client, call).map(|answer| Action::Answered {
                request: *id,
                answer: Box::new(answer),
            })
        }
        Effect::Health => Some(match client.health() {
            Ok(health) => Action::HealthLoaded(Box::new(health)),
            Err(error) => request_failed(RequestKind::Health, &error),
        }),
        Effect::Strategies => Some(match client.strategies() {
            Ok(strategies) => Action::StrategiesLoaded(Box::new(strategies)),
            Err(error) => request_failed(RequestKind::Strategies, &error),
        }),
        Effect::Strategy(id) => Some(match client.strategy(*id) {
            Ok(detail) => Action::StrategyLoaded(Box::new(detail)),
            Err(error) => request_failed(RequestKind::Strategy, &error),
        }),
        Effect::Candles(query) => Some(match client.candles(query) {
            Ok(candles) => Action::CandlesLoaded(Box::new(candles)),
            Err(ap_api::ApiError::NoData { .. }) => empty_candles(query),
            Err(error) => request_failed(RequestKind::Candles, &error),
        }),
        Effect::MtfCandles(query) => Some(match client.candles(query) {
            Ok(candles) => Action::MtfCandlesLoaded(Box::new(candles)),
            Err(ap_api::ApiError::NoData { .. }) => {
                Action::MtfCandlesLoaded(Box::new(empty_candles_response(query)))
            }
            Err(error) => request_failed(RequestKind::MtfCandles, &error),
        }),
        Effect::Indicators(job) => Some(run_indicators_job(job)),
        Effect::ExportTearsheet(job) => Some(run_tearsheet_export(job)),
        Effect::Sql { query, request } => Some(match client.sql_query(request) {
            Ok(response) => Action::SqlLoaded {
                query: query.clone(),
                response: Box::new(response),
            },
            Err(error) => request_failed(RequestKind::Sql, &error),
        }),
        Effect::Backtest(request) => Some(match client.run_backtest_with_bars(request) {
            Ok((result, candles)) => Action::BacktestFinished {
                result: Box::new(result),
                candles: candles.into(),
            },
            Err(error) => request_failed(RequestKind::Backtest, &error),
        }),
        Effect::Research { study, request } => {
            let outcome = match *study {
                ResearchStudy::WalkForward => client
                    .walk_forward(request)
                    .map(|result| ResearchResult::WalkForward(Box::new(result))),
                ResearchStudy::Cpcv => client
                    .cpcv(request)
                    .map(|result| ResearchResult::Cpcv(Box::new(result))),
                ResearchStudy::MonteCarlo => client
                    .monte_carlo(
                        request,
                        ap_backtest::DEFAULT_MONTE_CARLO_ITERATIONS,
                        ap_backtest::DEFAULT_MONTE_CARLO_BLOCK_SIZE,
                    )
                    .map(|result| ResearchResult::MonteCarlo(Box::new(result))),
            };
            Some(match outcome {
                Ok(result) => Action::ResearchFinished {
                    study: *study,
                    result: Box::new(result),
                },
                Err(error) => request_failed(RequestKind::Research, &error),
            })
        }
        Effect::SaveTheme(theme) => Some(match saved_theme::default_saved_theme_path() {
            Some(path) => match saved_theme::write_saved_theme(&path, *theme) {
                Ok(()) => Action::ThemeSaved(path.display().to_string()),
                Err(error) => Action::ThemeSaveFailed(error.to_string()),
            },
            None => Action::ThemeSaveFailed("no configuration directory is available".to_owned()),
        }),
        Effect::SaveLayoutProfile(_)
        | Effect::LoadLayoutProfile(_)
        | Effect::ListLayoutProfiles => match preset::default_layouts_dir() {
            Some(dir) => execute_layout_effect_in_dir(&dir, effect),
            None => Some(Action::LayoutProfileFailed {
                action: match effect {
                    Effect::SaveLayoutProfile(_) => "save",
                    Effect::LoadLayoutProfile(_) => "load",
                    Effect::ListLayoutProfiles => "list",
                    _ => "unknown",
                }
                .to_owned(),
                reason: preset::PresetError::NoConfigDir.to_string(),
            }),
        },
    }
}

/// Runs a layout-profile effect against an explicit directory.
///
/// Exposed so integration tests can verify disk round-trips in a temporary
/// directory without mutating the caller's environment or home directory.
#[must_use]
pub fn execute_layout_effect_in_dir(dir: &Path, effect: &Effect) -> Option<Action> {
    match effect {
        Effect::SaveLayoutProfile(profile) => {
            Some(match preset::save_profile_to_dir(dir, profile) {
                Ok(path) => Action::LayoutProfileSaved {
                    name: profile.name.clone(),
                    path: path.display().to_string(),
                },
                Err(error) => Action::LayoutProfileFailed {
                    action: "save".to_owned(),
                    reason: error.to_string(),
                },
            })
        }
        Effect::LoadLayoutProfile(name) => Some(match preset::load_profile_from_dir(dir, name) {
            Ok(profile) => Action::LayoutProfileLoaded(Box::new(profile)),
            Err(error) => Action::LayoutProfileFailed {
                action: "load".to_owned(),
                reason: error.to_string(),
            },
        }),
        Effect::ListLayoutProfiles => Some(match preset::list_profiles_in_dir(dir) {
            Ok(names) => Action::LayoutProfilesListed(names),
            Err(error) => Action::LayoutProfileFailed {
                action: "list".to_owned(),
                reason: error.to_string(),
            },
        }),
        _ => None,
    }
}

/// Builds the failure action for one request.
fn request_failed(request: RequestKind, error: &ap_api::ApiError) -> Action {
    Action::RequestFailed {
        request,
        reason: error.to_string().into_boxed_str(),
    }
}

/// A candle window the store holds no closed bars for.
///
/// `ApiClient::candles` reports an empty range as [`ap_api::ApiError::NoData`],
/// which is the right answer for a request: nothing matched. For a *pane* it is
/// not an error. A live startup asks for a window of stored bars the moment the
/// feed opens, and the venue's own series in the store may begin at that very
/// instant, so the honest thing to draw is an empty chart that fills itself one
/// closed bar at a time — not a red `candles failed` chip over a chart that is
/// about to work.
fn empty_candles(query: &ap_api::CandlesQuery) -> Action {
    Action::CandlesLoaded(Box::new(empty_candles_response(query)))
}

/// The empty series a [`ap_api::CandlesQuery`] answers with when nothing is stored.
fn empty_candles_response(query: &ap_api::CandlesQuery) -> ap_api::CandlesResponse {
    ap_api::CandlesResponse {
        symbol: query.symbol.clone(),
        timeframe: query.timeframe,
        venue: query.venue,
        candles: Vec::new(),
    }
}

/// Turns a key into an action while the command palette is modal.
///
/// Printable keys edit the query instead of reaching the global keymap, so a
/// workspace letter cannot fire behind the palette.
#[must_use]
pub fn palette_action(key: KeyEvent) -> Option<Action> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Esc => Some(Action::ClosePalette),
        KeyCode::Enter => Some(Action::PaletteAccept),
        KeyCode::Up => Some(Action::PalettePrev),
        KeyCode::Down => Some(Action::PaletteNext),
        KeyCode::Backspace => Some(Action::PaletteBackspace),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Char('k') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ClosePalette)
        }
        KeyCode::Char(character)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            Some(Action::PaletteInput(character))
        }
        _ => None,
    }
}

/// Turns a key into an action while the `F4` display modal is open.
///
/// Every key is consumed here, so workspace and pane keys cannot fire behind the
/// modal. Only `Ctrl+C` quits. Theme moves are resolved against the modal's
/// cursor, which keeps [`Action::PreviewTheme`] an explicit theme name.
#[must_use]
pub fn theme_modal_action(state: &AppState, key: KeyEvent) -> Option<Action> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    let cursor = state.theme_modal()?.cursor;
    let count = ThemeName::ALL.len();
    let index = cursor.index();
    let next = ThemeName::ALL[(index + 1) % count];
    let previous = ThemeName::ALL[(index + count - 1) % count];
    match key.code {
        KeyCode::Esc => Some(Action::CancelTheme),
        KeyCode::Enter => Some(Action::CommitTheme),
        KeyCode::Left | KeyCode::Up | KeyCode::BackTab => Some(Action::PreviewTheme(previous)),
        KeyCode::Right | KeyCode::Down | KeyCode::Tab => Some(Action::PreviewTheme(next)),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Char(character)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            match character.to_ascii_lowercase() {
                'a' => Some(Action::ToggleAscii),
                'g' => Some(Action::ToggleTelemetry),
                'h' => Some(Action::ToggleHeaderClock),
                'v' => Some(Action::CycleVenue),
                '1' => Some(Action::SetVenue(MarketVenue::Nyse)),
                '2' => Some(Action::SetVenue(MarketVenue::Lse)),
                '3' => Some(Action::SetVenue(MarketVenue::Tse)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Turns a key into an action while the `:` command line is modal.
///
/// The shell injects the submit instant; the reducer itself never reads a
/// clock.
#[must_use]
pub fn command_line_action(state: &AppState, key: KeyEvent) -> Option<Action> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Esc => Some(Action::CloseCommandLine),
        KeyCode::Enter => Some(Action::CommandLineSubmit {
            input: state.command_line().input().to_owned(),
            now: Timestamp::now(),
        }),
        KeyCode::Backspace => Some(Action::CommandLineBackspace),
        KeyCode::Tab => Some(Action::CommandLineComplete),
        KeyCode::Up => Some(Action::CommandLineHistory(-1)),
        KeyCode::Down => Some(Action::CommandLineHistory(1)),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Char(character)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            Some(Action::CommandLineInput(character))
        }
        _ => None,
    }
}

/// Runs the TUI on a fresh current-thread runtime with the given keymap and
/// loop options.
///
/// # Errors
///
/// Returns [`TuiError::Io`] when the runtime cannot be built or the terminal
/// cannot be entered, drawn, or read.
pub fn run_with(
    client: SharedClient,
    keymap: Keymap,
    options: LoopOptions,
) -> Result<(), TuiError> {
    run_with_startup(client, keymap, options, StartupOptions::default())
}

/// Runs the TUI with explicit CLI startup options (`--live`, `--mtf`, `--preset`, `-s`).
///
/// # Errors
///
/// Returns [`TuiError::Io`] when the runtime cannot be built or the terminal
/// cannot be entered, drawn, or read.
pub fn run_with_startup(
    client: SharedClient,
    keymap: Keymap,
    options: LoopOptions,
    startup: StartupOptions,
) -> Result<(), TuiError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    let outcome = runtime.block_on(run_async(client, keymap, options, startup));
    // A quit must not wait for a long backtest that is still on a blocking
    // worker; anything unfinished is abandoned with the process.
    runtime.shutdown_timeout(Duration::from_millis(100));
    outcome
}

/// The async body of [`run_with_startup`].
#[allow(clippy::too_many_lines)]
async fn run_async(
    client: SharedClient,
    keymap: Keymap,
    options: LoopOptions,
    startup: StartupOptions,
) -> Result<(), TuiError> {
    let mut state = AppState::new();
    apply_startup_to_state(&mut state, &startup);
    // A theme saved with `:theme save` applies unless the command line or the
    // environment picks one.
    if startup.theme.is_none()
        && std::env::var_os(THEME_ENV).is_none()
        && let Some(path) = saved_theme::default_saved_theme_path()
        && let Some(theme) = saved_theme::read_saved_theme(&path)
    {
        state.set_theme_override(theme);
    }
    let mut session = TerminalSession::enter()?;
    if let Ok(size) = session.size() {
        state.set_viewport(Viewport::new(size.width, size.height));
    }
    let (results, mut actions) = mpsc::channel::<Action>(RESULT_CHANNEL_CAPACITY);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let daemon_handle = startup
        .daemon
        .as_ref()
        .map(|ledger| spawn_daemon_watch(ledger, results.clone(), shutdown_rx.clone()));
    let live_handle = startup
        .live
        .clone()
        .map(|cfg| spawn_live_feed(cfg, results.clone(), shutdown_rx));

    // Dispatch startup effects (health probe + optional candles / MTF grid).
    for action in startup_initial_actions(&startup, Timestamp::now()) {
        for effect in reduce(&mut state, action) {
            dispatch_effect(&client, effect, &results);
        }
    }

    let mut events = EventStream::new();
    let mut ticker = tokio::time::interval(options.tick.max(Duration::from_millis(1)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut frames = FrameLimiter::new(options.max_fps);

    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    let terminate = termination_requested();
    tokio::pin!(terminate);

    let now = Instant::now();
    if frames.should_draw(state.is_dirty(), now) {
        session.draw(&state)?;
        let _ = reduce(&mut state, Action::FrameRendered(now.elapsed()));
        state.mark_clean();
        frames.mark_drawn(now);
    }

    let mut last_second = None;
    loop {
        let action = tokio::select! {
            biased;
            _ = &mut ctrl_c => Some(Action::Quit),
            () = &mut terminate => Some(Action::Quit),
            event = events.next() => match event {
                Some(Ok(event)) => match &event {
                    // The kill confirmation takes every key and every click,
                    // so nothing acts behind it; a resize still lays it out.
                    Event::Key(key) if state.kill_confirm_visible() => {
                        crate::kill::kill_confirm_action(*key)
                    }
                    Event::Resize(..) => normal_mode_action(&event, &keymap, Timestamp::now()),
                    _ if state.kill_confirm_visible() => None,
                    Event::Key(key) if state.order_ticket_visible() => {
                        crate::ticket::ticket_action(state.ticket(), *key)
                    }
                    _ if state.order_ticket_visible() => None,
                    Event::Key(key) if state.theme_modal_visible() => {
                        theme_modal_action(&state, *key)
                    }
                    Event::Key(key) if state.palette_visible() => palette_action(*key),
                    Event::Key(key) if state.command_line_visible() => {
                        command_line_action(&state, *key)
                    }
                    _ => normal_mode_action(&event, &keymap, Timestamp::now()),
                },
                Some(Err(error)) => return Err(TuiError::Io(error)),
                None => Some(Action::Quit),
            },
            Some(action) = actions.recv() => Some(action),
            _ = ticker.tick() => None,
        };

        // The status-bar clock and toast expiry advance once per wall-clock
        // second, whatever woke the loop.
        for clock_action in clock_actions(&mut last_second, Timestamp::now()) {
            for effect in reduce(&mut state, clock_action) {
                dispatch_effect(&client, effect, &results);
            }
        }

        if let Some(action) = action {
            let effects = reduce(&mut state, action);
            if effects.iter().any(|effect| matches!(effect, Effect::Quit)) {
                let _ = shutdown_tx.send(true);
                for handle in live_handle.iter().chain(&daemon_handle) {
                    handle.abort();
                }
                session.restore()?;
                return Ok(());
            }
            for effect in effects {
                dispatch_effect(&client, effect, &results);
            }
        }

        let now = Instant::now();
        if frames.should_draw(state.is_dirty(), now) {
            session.draw(&state)?;
            // The measured draw feeds the telemetry strip's FR/p99 readout;
            // it is published on the next clock tick, never forcing a redraw.
            let _ = reduce(&mut state, Action::FrameRendered(now.elapsed()));
            state.mark_clean();
            frames.mark_drawn(now);
        }
    }
}

/// Applies pure initial UI configuration (`StartupOptions`) onto `state` before first draw.
///
/// Exposed so CLI `--plain` rendering matches the configured workspace/preset/MTF state.
pub fn apply_startup_to_state(state: &mut AppState, startup: &StartupOptions) {
    if let Some(preset) = startup.preset {
        let _ = reduce(state, Action::ApplyLayoutPreset(preset));
    }
    if let Some(theme) = startup.theme {
        let _ = reduce(state, Action::SetTheme(theme));
    }
    if let Some(workspace) = startup.workspace {
        let _ = reduce(state, Action::SelectWorkspace(workspace));
    } else if startup.mtf || startup.live.is_some() || startup.symbol.is_some() {
        let _ = reduce(state, Action::SelectWorkspace(Workspace::Markets));
    }
    if let Some(symbol) = &startup.symbol {
        state.configure_mtf(Some(symbol.clone()), None);
        if !startup.mtf {
            state.set_mtf_enabled(false);
        }
    }
    if startup.mtf {
        state.set_mtf_enabled(true);
    }
    if let Some(live) = &startup.live {
        let _ = reduce(state, Action::EnableLiveFeed(live.venue.provider_id()));
    }
    if startup.ascii {
        let _ = reduce(state, Action::SetAscii(true));
    }
    if let Some(ledger) = &startup.daemon {
        let _ = reduce(state, Action::WatchDaemon(ledger.clone()));
    }
}

fn startup_initial_actions(startup: &StartupOptions, now: Timestamp) -> Vec<Action> {
    let mut actions = vec![Action::RefreshHealth];
    if startup.mtf {
        actions.push(Action::ConfigureMtfGrid {
            symbol: startup.symbol.clone(),
            timeframes: None,
            now,
        });
    } else if let Some(symbol) = &startup.symbol {
        // A live feed streams one candle interval from one venue. Open the chart
        // on that same interval and venue, so the closed bars it appends land in
        // the series the pane already holds instead of being dropped by the
        // symbol/timeframe/venue guards in `append_live_bar`.
        let (timeframe, venue) = startup
            .live
            .as_ref()
            .map_or((markets::DEFAULT_CANDLE_TIMEFRAME, None), |live| {
                (live.candle_timeframe, Some(live.venue.provider_id()))
            });
        if let Ok(query) = markets::latest_candles_query(
            symbol,
            timeframe,
            markets::timeframe_bars(timeframe),
            venue,
            now,
        ) {
            actions.push(Action::LoadCandles(Box::new(query)));
        }
    }
    actions
}

/// Resolves when the process receives `SIGTERM` on Unix.
///
/// Windows has no `SIGTERM`; the future stays pending there. Handling the
/// signal at all matters because a default `SIGTERM` exit skips `Drop` and the
/// panic hook, which would leave the terminal in raw mode.
#[cfg(unix)]
async fn termination_requested() {
    use tokio::signal::unix::{SignalKind, signal};

    match signal(SignalKind::terminate()) {
        Ok(mut stream) => {
            stream.recv().await;
        }
        Err(_) => std::future::pending::<()>().await,
    }
}

/// Never resolves on platforms without `SIGTERM`.
#[cfg(not(unix))]
async fn termination_requested() {
    std::future::pending::<()>().await;
}

/// Runs one effect on a blocking worker and feeds its action back to the loop.
///
/// `spawn_blocking` keeps the synchronous [`ApiClient`] trait off the event
/// task. The bounded send applies backpressure when the loop is behind.
fn dispatch_effect(client: &SharedClient, effect: Effect, results: &mpsc::Sender<Action>) {
    if matches!(effect, Effect::Quit) {
        return;
    }
    if let Effect::Clipboard(text) = &effect {
        // The escape is tiny and must reach the terminal before the next frame, so it
        // is written here rather than on a worker.
        let _ = clipboard::write_osc52(text);
        return;
    }
    if let Effect::Indicators(job) = effect {
        dispatch_indicators(*job, results);
        return;
    }
    if let Effect::HaltTrading(ledger) = effect {
        // A network wait, not work: it runs on the runtime and answers once.
        let results = results.clone();
        drop(tokio::spawn(async move {
            let answer = ap_api::halt_trading(&ledger, crate::kill::ANSWER_WITHIN).await;
            let _ = results.send(Action::KillSwitchAnswered(answer)).await;
        }));
        return;
    }
    if let Effect::OrderPreview { ledger, params } = &effect {
        let ledger = ledger.clone();
        let params = params.clone();
        let results = results.clone();
        drop(tokio::spawn(async move {
            let answer = ap_api::preview_order(&ledger, params, crate::ticket::ANSWER_WITHIN).await;
            let _ = results.send(Action::OrderPreviewAnswered(answer)).await;
        }));
        return;
    }
    if let Effect::OrderConfirm { ledger, intent_id } = &effect {
        let ledger = ledger.clone();
        let intent_id = intent_id.clone();
        let results = results.clone();
        drop(tokio::spawn(async move {
            let answer =
                ap_api::confirm_order(&ledger, &intent_id, crate::ticket::ANSWER_WITHIN).await;
            let _ = results.send(Action::OrderConfirmAnswered(answer)).await;
        }));
        return;
    }
    if let Effect::OrderCancel { ledger, order_id } = &effect {
        let ledger = ledger.clone();
        let order_id = order_id.clone();
        let results = results.clone();
        drop(tokio::spawn(async move {
            let answer =
                ap_api::cancel_order(&ledger, &order_id, crate::ticket::ANSWER_WITHIN).await;
            let _ = results.send(Action::OrderCancelAnswered(answer)).await;
        }));
        return;
    }
    let client = Arc::clone(client);
    let results = results.clone();
    drop(tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        let action = execute_effect(client.as_ref(), &effect);
        if matches!(effect.call(), Effect::Health) {
            // The health probe is the round trip the NET readout reports.
            let _ = results.blocking_send(Action::ApiLatency(started.elapsed()));
        }
        if let Some(action) = action {
            let _ = results.blocking_send(action);
        }
    }));
}

/// Runs one indicator job on a blocking worker and feeds its answer back.
///
/// The job is pure CPU work over the whole candle window, which is exactly what
/// must not happen on the event task. Unlike the API effects, the join result
/// is inspected: a worker that panicked must answer with
/// [`Action::IndicatorsFailed`] so the reducer clears its loading flag and says
/// so, because a spinner over a dead thread is worse than the freeze it
/// replaced.
fn dispatch_indicators(job: IndicatorsJob, results: &mpsc::Sender<Action>) {
    let generation = job.generation;
    let results = results.clone();
    drop(tokio::spawn(async move {
        let action = match tokio::task::spawn_blocking(move || run_indicators_job(&job)).await {
            Ok(action) => action,
            Err(error) => Action::IndicatorsFailed {
                generation,
                reason: format!("indicator worker stopped: {error}").into_boxed_str(),
            },
        };
        // The bounded send applies backpressure when the loop is behind; a
        // closed channel means the session is gone, so there is nobody to tell.
        let _ = results.send(action).await;
    }));
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ap_api::CandlesQuery;
    use ap_core::enums::ProviderId;

    use crate::live::{LiveFeedConfig, LiveVenue};

    /// `2026-01-01T00:00:00Z`, the frozen test epoch.
    const NOW_MS: i64 = 1_767_225_600_000;

    fn loads_candles(actions: &[Action]) -> &CandlesQuery {
        actions
            .iter()
            .find_map(|action| match action {
                Action::LoadCandles(query) => Some(query.as_ref()),
                _ => None,
            })
            .expect("a chart load")
    }

    #[test]
    fn a_live_startup_opens_the_chart_at_the_feed_interval_and_venue() {
        let startup = StartupOptions {
            symbol: Some("BTC/USD".to_owned()),
            live: Some(LiveFeedConfig::for_venue(
                LiveVenue::Hyperliquid,
                Vec::new(),
            )),
            ..StartupOptions::default()
        };

        let actions =
            startup_initial_actions(&startup, Timestamp::from_millisecond(NOW_MS).unwrap());
        let query = loads_candles(&actions);
        assert_eq!(query.symbol, "BTC/USD");
        assert_eq!(
            query.timeframe,
            Timeframe::M1,
            "the feed streams 1m bars; another interval would drop every one"
        );
        assert_eq!(
            query.venue,
            Some(ProviderId::Hyperliquid),
            "history follows the streaming venue"
        );
    }

    #[test]
    fn an_offline_startup_opens_the_chart_on_stored_history() {
        let startup = StartupOptions {
            symbol: Some("BTC/USD".to_owned()),
            ..StartupOptions::default()
        };

        let actions =
            startup_initial_actions(&startup, Timestamp::from_millisecond(NOW_MS).unwrap());
        let query = loads_candles(&actions);
        assert_eq!(query.timeframe, markets::DEFAULT_CANDLE_TIMEFRAME);
        assert_eq!(query.venue, None, "offline reads pick a venue per symbol");
    }
}
