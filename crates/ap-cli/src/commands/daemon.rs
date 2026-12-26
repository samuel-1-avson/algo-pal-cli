//! `algopal daemon run|status|stop`: the process that owns the ledger (P5b).
//! `daemon start` runs the same process in the background and `daemon logs` reads
//! what it wrote; see [`super::daemon_start`] and [`super::daemon_logs`].
//!
//! `daemon run` binds the store's endpoint, opens the one [`OmsService`] for the
//! store with its paper venue, and advances the venue on a fixed cadence. While
//! it runs it owns the ledger **and the kill switch**: `mark set`,
//! `order preview|confirm|cancel`, `positions`, `orders`, `fills`,
//! `kill halt|flatten|off|status` and `daemon stop` are routed to it over IPC
//! and run the same bodies the direct commands run, so both paths write the same
//! events. A direct writer that was not routed refuses rather than writing beside
//! it (see `super::ledger`).
//!
//! The kill switch stays account-wide while the daemon owns it (D-REM-2):
//! `--book` labels the report and never narrows what the level does. The reason
//! a caller passes is recorded with the level (AP-021).
//!
//! # Shutdown
//!
//! `daemon stop` answers [`DaemonStopResponse`] and then raises a stop flag; the
//! venue pump honours the flag one interval later. That interval is deliberate:
//! the reply is written by the connection task, so the listener must outlive it
//! by at least one pump tick before the process exits and releases the endpoint.
//!
//! # Durability
//!
//! Every acknowledged write is an appended event, so a `SIGKILL` loses no event
//! that a reply reported. The paper venue is in memory, so the next start hands
//! it the orders the ledger still calls open: a resting one rests again, one that
//! was on its way is submitted at the time of the start, and one that cannot come
//! back, or had a cancel pending, is recorded as canceled with the reason.
//!
//! The bots are in their own file beside the ledger, not in the ledger. A start is
//! saved there before it takes effect. A stop takes effect first, and if it cannot
//! be saved the daemon leaves a note that the next start honours, raises an alert
//! and tries again on every tick; see `Core::save_bots` and D-181.
//!
//! A bot's window is in memory too. With `--live`, a running bot gets the closed
//! bars from before the daemon (or the bot) started, from the history store and
//! the feed's venue, see `super::windows`. It does not trade on them: a signal
//! from a bar that closed while the daemon was off is not acted on (B-66). The
//! same goes for the bars it misses while the computer sleeps or the feed is down
//! (B-68).
//!
//! # Log
//!
//! A running daemon writes a daily log under the configured log directory
//! (`algopal config path`), through the redacting subscriber of
//! [`ap_config::logging`]. It records the start, the stop, faults, recoveries,
//! alerts, halted bots, feed changes and kill-switch changes: a paper run that dies
//! overnight has to leave a reason (AP-011). One-shot commands do not log.
//!
//! # Alerts
//!
//! Once a second the daemon looks for what needs a person: a halted bot, a loss
//! near its limit, a trading loop or a feed that does not work. What it finds is
//! logged, in the health reply and, unless `[alerts] desktop` is off, shown as a
//! desktop notification; see `super::daemon_alerts`. That the daemon itself is
//! gone is for `daemon check` to say, from the record in `super::daemon_record`.
//!
//! # MCP clients
//!
//! An MCP client has a key only while it is on the list that `algopal mcp clients`
//! keeps beside the ledger. The daemon follows that list once a second; see
//! `super::mcp_file`. Every request of such a client is logged, also one that only
//! reads: the owner has to be able to see what a language model asked for.
//!
//! # Wire contract
//!
//! The routed methods reply with an envelope rather than a JSON-RPC error for
//! every outcome the command itself reports: `outcome` (`done`, `blocked` or
//! `failure`), `exit`, `text` (the lines a direct command would print), `data`
//! and `error`. A domain refusal is that envelope with a non-zero `exit`, so the
//! CLI exits the way the direct path would; a JSON-RPC error means the request
//! itself was malformed.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ap_api::ipc::{self, Client, Endpoint, Handler, IpcError, RpcError};
use ap_api::{Access, DAEMON_METHODS, method_access};
use ap_api::{
    AccountListParams, AlertView, BotControlParams, BotCreateParams, BotInfoParams, BotResponse,
    BotView, BotsListResponse, DaemonStopResponse, EngineControlParams, EngineControlResponse,
    EngineStatusResponse, KillSetParams, KillStatusParams, METHOD_ACCOUNT_FILLS,
    METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS, METHOD_AUDIT_QUERY, METHOD_BOTS_CONTROL,
    METHOD_BOTS_CREATE, METHOD_BOTS_INFO, METHOD_BOTS_LIST, METHOD_DAEMON_STOP,
    METHOD_ENGINE_CONTROL, METHOD_ENGINE_STATUS, METHOD_KILL_SET, METHOD_KILL_STATUS,
    METHOD_MARK_SET, METHOD_MARKET_CANDLES, METHOD_MARKET_QUOTE, METHOD_ORDER_CANCEL,
    METHOD_ORDER_CONFIRM, METHOD_ORDER_PREVIEW, METHOD_RESEARCH_BACKTEST, METHOD_RESEARCH_CPCV,
    METHOD_RESEARCH_REALITY_CHECK, METHOD_RESEARCH_WALK_FORWARD, METHOD_RISK_STATUS,
    METHOD_SYSTEM_HEALTH, OrderCancelParams, SeriesView,
};
use ap_config::AppPaths;
use ap_config::logging::{LoggingConfig, LoggingGuard, init_logging};
use ap_core::BotId;
use ap_core::instruments::InstrumentRegistry;
use ap_core::money::{Price, Qty};
use ap_data::{BookDelta, BookSnapshot};
use ap_engine::{
    BotControl, BotRecord, BotSize, BotSpec, BotState, Engine, EngineError, EngineStatus,
    PersistedBot, RegistryError, RegistryFile,
};
use ap_oms::{OmsService, QuoteSource, TradePrint};
use ap_strategy::StrategyId;
use jiff::Timestamp;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};

use crate::cli::{DaemonArgs, DaemonCommand, DaemonRunArgs, DaemonStoreArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::{Outcome, Output};

use super::Dispatched;
use super::account::{Filter, Listing, show_in};
use super::daemon_alerts::{Alerts, Look, News, blackout, halted_bots, limits, message, trouble};
use super::daemon_health::Health;
use super::daemon_record::{Ending, Record};
use super::desktop::Messenger;
use super::feed;
use super::kill::{parse_level, set_in, status_in};
use super::ledger::{
    EXIT_STATE, LedgerContext, StoreQuotes, big_qty, ensure_parent, now_ms,
    open_service_with_quotes, parse_book, path_text,
};
use super::mark::mark_set_in;
use super::mcp_file::Follower;
use super::order::{
    PreviewInput, cancel_in, confirm_in, parse_intent_id, parse_order_id, parse_price, preview_in,
};
use super::risk;
use super::sql::sql_limits;
use super::windows::Windows;
use super::{BACKFILL_PAGE_SPACING, timeframe_name};
use super::{daemon_audit, daemon_check, daemon_logs, daemon_market, daemon_start};

/// How often the venue advances when no request is in flight.
const PUMP_INTERVAL: Duration = Duration::from_millis(250);

/// How often the daemon looks for a bot that lacks bars.
const WINDOW_INTERVAL: Duration = Duration::from_secs(1);

/// How often the daemon looks for what needs a person.
const LOOK_INTERVAL: Duration = Duration::from_secs(1);
/// How often the daemon looks who may use it over MCP.
const MCP_INTERVAL: Duration = Duration::from_secs(1);
/// Delay before the first scheduled governance run, then every 24 hours.
const GOVERNANCE_FIRST_DELAY: Duration = Duration::from_secs(1);
const GOVERNANCE_INTERVAL: Duration = Duration::from_hours(24);

/// How often a starting daemon tries to save its bot list, and the wait between.
/// Another program that reads the file can block it for a moment.
const START_SAVES: u32 = 5;
const START_SAVE_WAIT: Duration = Duration::from_millis(200);

/// Wait after bars could not be loaded.
const WINDOW_RETRY: Duration = Duration::from_secs(30);

/// How many daily log files a daemon keeps.
const LOG_FILES: usize = 14;

/// Run a `daemon` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the endpoint cannot be claimed, the ledger cannot
/// be opened, or the configuration does not load.
pub async fn run(args: &DaemonArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        DaemonCommand::Run(args) => serve_store(args, out).await,
        DaemonCommand::Status(args) => status(args, out),
        DaemonCommand::Health(args) => health(args, out),
        DaemonCommand::RotateAuth(args) => rotate_auth(args, out).await,
        DaemonCommand::Stop(args) => stop(args, out),
        DaemonCommand::Start(args) => daemon_start::start(args, out).await,
        DaemonCommand::Logs(args) => daemon_logs::logs(args, out),
        DaemonCommand::Check(args) => daemon_check::check(args, out).await,
    }
}

/// Whether a daemon currently listens on `context`'s store.
#[must_use]
pub fn is_running(context: &LedgerContext) -> bool {
    ipc::is_live(&endpoint_for(context))
}

/// Send one routed command to the daemon and replay what it printed here.
///
/// # Errors
///
/// Returns a [`CliError`] when the daemon cannot be reached or answers with a
/// malformed envelope, or when a printed line cannot be written.
pub fn route(
    context: &LedgerContext,
    method: &str,
    params: &Value,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    route_to(&endpoint_for(context), method, params, out)
}

/// Send one routed command to `endpoint` and replay what the daemon printed.
///
/// `kill status` uses this directly: it derives the endpoint from the store
/// path, so it does not have to load the configuration to ask a daemon.
///
/// # Errors
///
/// The same errors as [`route`].
pub(crate) fn route_to(
    endpoint: &Endpoint,
    method: &str,
    params: &Value,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let reply = ipc::call_blocking(endpoint, method, params).map_err(transport)?;
    replay(&reply, out)
}

/// The endpoint of the daemon that owns `context`'s store.
fn endpoint_for(context: &LedgerContext) -> Endpoint {
    Endpoint::for_store(&context.store_path)
}

/// Own the store until the process ends: claim the endpoint, open the ledger,
/// pump the venue, and serve requests.
/// Opens the daemon's service with its own writes attributed to `engine`;
/// authenticated RPC handlers switch the caller per request.
fn open_daemon_service(
    context: &LedgerContext,
) -> Result<(OmsService, Arc<crate::commands::ledger::StoreQuotes>), CliError> {
    let (mut service, quotes) = open_service_with_quotes(context, None)?;
    service.set_caller_client(Some("engine"));
    Ok((service, quotes))
}

async fn serve_store(args: &DaemonRunArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.store.as_deref())?;
    ensure_parent(&context.store_path)?;
    let _logging = start_logging(out, !args.background)?;
    let endpoint = endpoint_for(&context);

    // Claim the endpoint before the ledger is opened. Once it is ours, a CLI that
    // probes it sees a daemon and routes to it instead of writing beside us.
    let listener = ipc::bind(&endpoint).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("the daemon cannot take its endpoint: {error}"),
        )
    })?;
    // A restore can have replaced the settings since they were read. One that runs
    // now stops this daemon here, and one that begins later finds the endpoint.
    let context = LedgerContext::resolve(args.store.store.as_deref())?;
    let (mut service, quotes) = open_daemon_service(&context)?;
    let (engine, bots) = open_engine(&context.store_path, out)?;
    let registry = InstrumentRegistry::load().map_err(|error| {
        CliError::new(ErrorKind::Config, format!("instrument registry: {error}"))
    })?;

    out.text(&format!(
        "algopal daemon listening on {} for {}",
        endpoint.as_str(),
        path_text(&context.store_path)
    ))?;
    tracing::info!(
        store = %path_text(&context.store_path),
        pid = std::process::id(),
        version = env!("CARGO_PKG_VERSION"),
        live = args.live,
        "daemon started"
    );
    let record = begin_record(&context.store_path, out)?;
    settle_startup_orders(&mut service, out)?;
    // Before the first request is answered: who was let in has a key by then.
    let mut mcp_clients = Follower::new(&context.store_path, listener.mcp_keys());
    mcp_clients.look();
    let shutdown = Arc::new(Shutdown::default());
    let core = Arc::new(Core::new(Parts {
        service,
        engine,
        bots,
        quotes,
        registry,
        context,
        endpoint,
        history_root: resolve_daemon_history_root(args),
        shutdown: Arc::clone(&shutdown),
        live: args.live,
    }));
    tokio::spawn(pump(Arc::clone(&core)));
    tokio::spawn(watch_over(Arc::clone(&core), Arc::clone(&record)));
    tokio::spawn(governance(Arc::clone(&core)));
    tokio::spawn(follow(mcp_clients));

    // A live feed is optional: without it the daemon prices only what an
    // operator tells it (`mark set`), which is what every pre-E07 test expects.
    let feed_spec = feed_spec_of(args)?;
    let feed_label = feed_spec.as_ref().map(|spec| {
        format!(
            "daemon streaming {} from {}",
            spec.symbols.join(", "),
            spec.venue.label()
        )
    });
    let windows_task = feed_spec
        .as_ref()
        .map(|spec| start_windows(&core, spec.venue, out))
        .transpose()?
        .flatten();
    let (feed_tx, feed_rx) = watch::channel(false);
    let feed_task = feed_spec.map(|spec| {
        let ingest: Arc<dyn feed::Ingest> = core.clone();
        feed::spawn(ingest, spec, feed_rx)
    });
    if let Some(label) = feed_label {
        out.text(&label)?;
    }

    // The pump raises `reached` one interval after a `daemon.stop` reply, so the
    // listener is only dropped once that reply has left the socket.
    let stopped = shutdown.reached.notified();
    tokio::pin!(stopped);
    tokio::select! {
        served = listener.run(Arc::clone(&core)) => {
            served.map_err(|error| {
                tracing::error!(%error, "daemon stopped: the endpoint failed");
                CliError::new(ErrorKind::Config, format!("the daemon stopped: {error}"))
            })?;
        }
        () = &mut stopped => {
            record.stopped(now_ms());
            tracing::info!("daemon stopped");
            out.text("daemon stopped")?;
        }
    }
    if let Some(task) = windows_task {
        task.abort();
    }
    // The feed thread holds no ledger state, but it does hold a socket: give it
    // a moment to close, then stop waiting.
    let _ = feed_tx.send(true);
    if let Some(task) = feed_task {
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }
    Ok(Dispatched::done(json!({ "stopped": true })))
}

/// Starts the record of this daemon, and says so when the last one just ended.
fn begin_record(store: &Path, out: &mut Output) -> Result<Arc<Record>, CliError> {
    let last = Ending::of(store);
    let record = Arc::new(Record::begin(store, now_ms()));
    if let (Ending::Broke(_), Some(words)) = (last, last.words()) {
        tracing::warn!("{words}");
        out.text(&format!("note: {words}"))?;
    }
    Ok(record)
}

/// Installs the daily log, and says where it is. With `console` it also goes to
/// stderr, for the person who runs the daemon in a terminal.
///
/// A log that cannot be opened is reported and the daemon runs without it: the
/// ledger, the exits and the kill switch matter more than the trace.
fn start_logging(out: &mut Output, console: bool) -> Result<Option<LoggingGuard>, CliError> {
    let directory = AppPaths::discover()?.log_dir;
    let config = LoggingConfig {
        console,
        log_dir: Some(directory.clone()),
        max_files: Some(LOG_FILES),
        ..LoggingConfig::default()
    };
    match init_logging(&config) {
        Ok(guard) => {
            out.text(&format!("logging to {}", path_text(&directory)))?;
            Ok(Some(guard))
        }
        Err(error) => {
            out.text(&format!("logging is off: {error}"))?;
            Ok(None)
        }
    }
}

/// Builds the feed spec from the run flags, or `None` when `--live` is absent.
///
/// The query is only for the log line; an unknown venue is refused before the
/// daemon binds anything, so a typo cannot leave a half-open endpoint.
pub(super) fn feed_spec_of(args: &DaemonRunArgs) -> Result<Option<feed::FeedSpec>, CliError> {
    if !args.live {
        return Ok(None);
    }
    let venue = feed::FeedVenue::parse(&args.venue)
        .map_err(|reason| CliError::validation("venue", reason))?;
    let mut symbols: Vec<String> = Vec::with_capacity(args.symbols.len());
    for symbol in &args.symbols {
        let canonical = super::canonical_symbol(symbol);
        if !symbols.contains(&canonical) {
            symbols.push(canonical);
        }
    }
    if symbols.is_empty() {
        return Err(CliError::validation(
            "symbols",
            "a live feed needs at least one symbol",
        ));
    }
    Ok(Some(feed::FeedSpec { venue, symbols }))
}

/// The one-way stop signal that `daemon.stop` raises and the pump observes.
///
/// A handler only sets [`requested`](Self::requested); the pump turns that into
/// [`reached`](Self::reached) one pump interval later. Splitting the two is what
/// keeps the stop reply on the wire: the handler returns before the reply is
/// written, so tearing the listener down at request time could cut it off.
#[derive(Debug, Default)]
struct Shutdown {
    requested: AtomicBool,
    reached: Notify,
}

impl Shutdown {
    /// Record that a clean shutdown was asked for.
    fn request(&self) {
        self.requested.store(true, Ordering::SeqCst);
    }

    /// Whether a clean shutdown was asked for.
    fn requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }
}

/// Advance the venue on a fixed cadence until a `daemon.stop` request lands.
async fn pump(core: Arc<Core>) {
    let mut ticker = tokio::time::interval(PUMP_INTERVAL);
    loop {
        ticker.tick().await;
        if core.shutdown.requested() {
            // Grace for the reply that asked to stop, then release the endpoint.
            tokio::time::sleep(PUMP_INTERVAL).await;
            core.shutdown.reached.notify_one();
            return;
        }
        let worker = Arc::clone(&core);
        // A panicked tick surfaces as a join error; the next tick still runs.
        let _ = tokio::task::spawn_blocking(move || worker.tick_once(now_ms())).await;
    }
}

/// Looks once a second for what needs a person and passes on what is news, for as
/// long as the daemon runs.
///
/// It is a task of its own: the pump cannot report that the pump hangs.
async fn watch_over(core: Arc<Core>, record: Arc<Record>) {
    let messenger = if core.context.config.alerts.desktop {
        Messenger::start()
            .inspect_err(|error| tracing::warn!(%error, "alerts are not shown on the desktop"))
            .ok()
    } else {
        None
    };
    let ledger = path_text(&core.context.store_path);
    loop {
        // Not an interval: after the computer slept that would make up for every
        // look it missed, and those count as seconds.
        tokio::time::sleep(LOOK_INTERVAL).await;
        let (worker, record) = (Arc::clone(&core), Arc::clone(&record));
        let looked = tokio::task::spawn_blocking(move || {
            let now = now_ms();
            record.alive(now);
            worker.look(now)
        });
        let Ok(news) = looked.await else {
            continue;
        };
        for alert in &news.ended {
            tracing::info!(alert = %alert.title, "alert is over");
        }
        for alert in &news.told {
            let (title, reason) = (&alert.title, &alert.message);
            if alert.critical {
                tracing::error!(alert = %title, %reason, "alert");
            } else {
                tracing::warn!(alert = %title, %reason, "alert");
            }
        }
        if let (Some(messenger), Some(message)) = (&messenger, message(&news.told, &ledger)) {
            messenger.send(message);
        }
    }
}

/// Gives and takes the keys of MCP clients for as long as the daemon runs.
async fn follow(mut clients: Follower) {
    loop {
        tokio::time::sleep(MCP_INTERVAL).await;
        let looked = tokio::task::spawn_blocking(move || {
            clients.look();
            clients
        });
        match looked.await {
            Ok(back) => clients = back,
            Err(error) => {
                // Who has a key keeps it, so this must not go unseen.
                tracing::error!(%error, "changes of the MCP clients have no effect until a restart");
                return;
            }
        }
    }
}

/// Runs the scheduled governance jobs once shortly after start and then once
/// every 24 hours: venue reconciliation, snapshot retention/compaction and WAL
/// checkpointing. Each job logs `governance.job_completed` with its outcome;
/// the append histogram (`store.append_ms`) and projection memory gauge
/// (`projection.memory_bytes`) are emitted on every run.
async fn governance(core: Arc<Core>) {
    tokio::time::sleep(GOVERNANCE_FIRST_DELAY).await;
    loop {
        if core.shutdown.requested() {
            return;
        }
        let worker = Arc::clone(&core);
        let _ = tokio::task::spawn_blocking(move || run_governance(&worker)).await;
        if core.shutdown.requested() {
            return;
        }
        tokio::time::sleep(GOVERNANCE_INTERVAL).await;
    }
}

/// Execute one cycle of the governance jobs and emit their metrics.
fn run_governance(core: &Core) {
    run_governance_job(core, "daily_reconciliation", |core| {
        let mut service = core
            .service
            .lock()
            .map_err(|_| "the ledger lock is poisoned".to_owned())?;
        service.reconcile_now().map_err(|error| error.to_string())?;
        Ok("venue and ledger reconciled".to_owned())
    });
    run_governance_job(core, "retention_compaction", |core| {
        let mut service = core
            .service
            .lock()
            .map_err(|_| "the ledger lock is poisoned".to_owned())?;
        let snapshot = service.snapshot_now().map_err(|error| error.to_string())?;
        let retention = service
            .compact_snapshots(ap_store::SNAPSHOT_KEEP)
            .map_err(|error| error.to_string())?;
        Ok(format!(
            "snapshot={}, removedSnapshots={}, keptSnapshots={}",
            snapshot.map_or_else(|| "current".to_owned(), |meta| meta.seq.to_string()),
            retention.removed,
            retention.kept
        ))
    });
    run_governance_job(core, "wal_checkpoint", |core| {
        let service = core
            .service
            .lock()
            .map_err(|_| "the ledger lock is poisoned".to_owned())?;
        let checkpoint = service
            .checkpoint_wal()
            .map_err(|error| error.to_string())?;
        Ok(format!(
            "busy={}, checkpointedFrames={}, logFrames={}",
            checkpoint.busy, checkpoint.checkpointed_frames, checkpoint.log_frames
        ))
    });
    if let Some(history_root) = core.history_root.clone() {
        run_governance_job(core, "history_compaction", move |_| {
            let options = ap_data::CompactionOptions::new(now_ms());
            let report = ap_data::HistoryStore::new(history_root)
                .compact(&options)
                .map_err(|error| error.to_string())?;
            Ok(format!(
                "partitionsCompacted={}, filesMerged={}, filesWritten={}, skippedYoung={}, skippedOpenDay={}",
                report.partitions_compacted,
                report.files_merged,
                report.files_written,
                report.skipped_young,
                report.skipped_open_day
            ))
        });
    }
    if let Ok(service) = core.service.lock() {
        let bytes = service.projection_memory_bytes();
        let seq = service.projection().last_seq();
        tracing::info!(
            metric = "projection.memory_bytes",
            bytes,
            seq,
            "projection.memory_bytes"
        );
        let metrics = service.append_metrics();
        let buckets = serde_json::to_string(&metrics.buckets).unwrap_or_default();
        tracing::info!(
            metric = "store.append_ms",
            count = metrics.count,
            sum_ms = metrics.sum_ms,
            max_ms = metrics.max_ms,
            p95_upper_ms = metrics.p95_upper_ms,
            overflow = metrics.overflow,
            buckets = %buckets,
            "store.append_ms"
        );
    }
}

/// Time one governance job and log its completion (or failure) under a stable
/// event name for log-based monitoring.
fn run_governance_job<F>(core: &Core, job: &str, work: F)
where
    F: FnOnce(&Core) -> Result<String, String>,
{
    let started = Instant::now();
    match work(core) {
        Ok(detail) => tracing::info!(
            job,
            duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            outcome = "ok",
            %detail,
            "governance.job_completed"
        ),
        Err(error) => tracing::warn!(
            job,
            duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            outcome = "failed",
            %error,
            "governance.job_completed"
        ),
    }
}

/// Starts [`fill_windows`], or says why the bots on this feed go without.
fn start_windows(
    core: &Arc<Core>,
    venue: feed::FeedVenue,
    out: &mut Output,
) -> Result<Option<tokio::task::JoinHandle<()>>, CliError> {
    match Windows::for_feed(venue) {
        Ok(windows) => Ok(Some(tokio::spawn(fill_windows(Arc::clone(core), windows)))),
        Err(error) => {
            tracing::warn!(%error, "bots start without the bars from before");
            out.text(&format!("bots start without the bars from before: {error}"))?;
            Ok(None)
        }
    }
}

/// Gives every bot the bars it lacks, for as long as the daemon runs.
///
/// After a failure the bots go on, on the bars they have seen.
async fn fill_windows(core: Arc<Core>, windows: Windows) {
    loop {
        let wait = if core.fill_windows(&windows).await {
            WINDOW_INTERVAL
        } else {
            WINDOW_RETRY
        };
        tokio::time::sleep(wait).await;
    }
}

/// The state a running daemon shares between the pump and the connections.
#[derive(Debug)]
pub struct Core {
    service: Mutex<OmsService>,
    engine: Mutex<Engine>,
    bots: RegistryFile,
    quotes: Arc<StoreQuotes>,
    registry: InstrumentRegistry,
    context: LedgerContext,
    endpoint: Endpoint,
    history_root: Option<std::path::PathBuf>,
    research: super::daemon_research::ResearchLimiter,
    mcp_limits: super::mcp_limits::McpLimiter,
    started_at: Timestamp,
    health: Mutex<Health>,
    alerts: Mutex<Alerts>,
    price_alerts: Mutex<super::alerts::AlertHub>,
    /// When the feed last brought anything, Unix milliseconds.
    heard_at: AtomicI64,
    shutdown: Arc<Shutdown>,
    /// Whether a venue feed supplies the trades; see [`Core::mark_set`].
    live: bool,
}

/// Closes any orders from a previous run that the venue cannot resume.
fn settle_startup_orders(service: &mut OmsService, out: &mut Output) -> Result<(), CliError> {
    match service.settle_skipped_orders(now_ms()) {
        Ok(settled) => {
            for order in settled {
                tracing::warn!(order = %order.order_id, reason = %order.reason, "order canceled at startup");
                out.text(&format!(
                    "order {} canceled at startup: {}",
                    order.order_id, order.reason
                ))?;
            }
        }
        Err(error) => tracing::error!(%error, "orders from the last run could not be settled"),
    }
    Ok(())
}

/// Resolves the Parquet history root for startup/daily daemon compaction,
/// skipping it when running an isolated `--store <path>` without history env.
fn resolve_daemon_history_root(args: &DaemonRunArgs) -> Option<std::path::PathBuf> {
    if args.store.store.is_none()
        || std::env::var_os("ALGOPAL_HISTORY_DIR").is_some()
        || std::env::var_os("ALGOPAL_DATA_DIR").is_some()
    {
        ap_config::AppPaths::discover()
            .ok()
            .map(|paths| paths.history_dir)
    } else {
        None
    }
}

/// The pieces `serve_store` opens before the daemon starts serving.
struct Parts {
    service: OmsService,
    engine: Engine,
    bots: RegistryFile,
    quotes: Arc<StoreQuotes>,
    registry: InstrumentRegistry,
    context: LedgerContext,
    endpoint: Endpoint,
    history_root: Option<std::path::PathBuf>,
    shutdown: Arc<Shutdown>,
    live: bool,
}

impl Core {
    fn new(mut parts: Parts) -> Self {
        let started_at = now_ms();
        let bar_source = parts.context.config.data.bar_source;
        if parts.live {
            parts.engine.set_started_at(started_at);
        }
        tracing::info!(
            event = "data.bar_source",
            bar_source = bar_source.as_str(),
            live = parts.live,
            "configured live bar source"
        );
        let price_alerts = super::alerts::AlertHub::new(
            &parts.context.store_path,
            parts.context.config.alerts.webhooks_enabled,
        );
        let core = Self {
            service: Mutex::new(parts.service),
            engine: Mutex::new(parts.engine),
            bots: parts.bots,
            quotes: parts.quotes,
            registry: parts.registry,
            context: parts.context,
            endpoint: parts.endpoint,
            history_root: parts.history_root,
            research: super::daemon_research::ResearchLimiter::default(),
            mcp_limits: super::mcp_limits::McpLimiter::new(),
            started_at,
            health: Mutex::new(Health::default()),
            alerts: Mutex::default(),
            price_alerts: Mutex::new(price_alerts),
            heard_at: AtomicI64::new(started_at.as_millisecond()),
            shutdown: parts.shutdown,
            live: parts.live,
        };
        core.check_bot_list();
        core
    }

    /// Saves the bot list once before a bot trades on it.
    ///
    /// A list that cannot be saved may lack the last stop and cannot take the
    /// next one, so nothing runs on it until a person says so.
    fn check_bot_list(&self) {
        // A poisoned lock is the pump's to report.
        let Ok(mut engine) = self.lock_engine() else {
            return;
        };
        let running: Vec<BotId> = engine
            .list()
            .into_iter()
            .filter(|bot| bot.state() == BotState::Running)
            .map(|bot| bot.spec().id)
            .collect();
        if running.is_empty() && !self.bots.has_note() {
            return;
        }
        let mut saved = self.bots.save(&engine.snapshot());
        for _ in 1..START_SAVES {
            if saved.is_ok() {
                break;
            }
            std::thread::sleep(START_SAVE_WAIT);
            saved = self.bots.save(&engine.snapshot());
        }
        let Err(error) = saved else {
            return;
        };
        let halt = BotControl::Halt {
            reason: format!(
                "the bot list could not be saved when the daemon started, so it may lack a stop: \
                 {error}"
            ),
        };
        for bot in running {
            tracing::error!(%bot, %error, "bot halted at startup: its list cannot be saved");
            let _ = engine.control(bot, &halt);
        }
        // The failure is an alert from here on.
        let _ = self.save_bots(&engine);
    }

    /// The service, or a refusal when its lock was poisoned by a panic.
    fn lock_service(&self) -> Result<MutexGuard<'_, OmsService>, RpcError> {
        self.service.lock().map_err(|_| {
            RpcError::domain("the daemon's ledger lock is poisoned; restart the daemon")
        })
    }

    /// Advance the venue once, drain what it produced, and count the outcome.
    ///
    /// Bars also close on this tick, so a quiet minute still delivers the last
    /// bar of the series to the bots: a mark is not what closes a bar, the
    /// clock is.
    fn tick_once(&self, now: Timestamp) {
        let (result, drained) = match self.service.lock() {
            Ok(mut service) => {
                service.set_caller_client(Some("engine"));
                let result = service.tick(now).map_err(|error| error.to_string());
                // Drain so the service's buffer does not grow for the life of the process.
                let drained = service.drain_events().len();
                (result, drained)
            }
            Err(_) => (Err("the ledger lock is poisoned".to_owned()), 0),
        };
        let bars = self.close_bars(now);
        let routed = self.route_bars(&bars, now).map_err(|error| error.message);
        let protected = self.protect_positions(now);
        self.retry_save();
        let fault = result.err().or(routed.err()).or(protected.err());
        lock_health(&self.health).tick(drained, fault, now);
        self.evaluate_price_alerts(now);
    }

    /// Saves the bot list again for as long as the last attempt failed.
    fn retry_save(&self) {
        let unsaved = lock_health(&self.health).unsaved.is_some();
        if unsaved && let Ok(engine) = self.lock_engine() {
            let _ = self.save_bots(&engine);
        }
    }

    /// Evaluates persisted price alert rules against current marks and drawdown.
    fn evaluate_price_alerts(&self, now: Timestamp) {
        let quote = |symbol: &str| {
            self.quotes
                .quote(symbol)
                .ok()
                .flatten()
                .and_then(|quote| quote.price)
                .map(Price::amount)
        };
        let drawdown_pct = self.service.try_lock().ok().and_then(|service| {
            let account = *service.account();
            let projection = service.projection();
            projection
                .to_portfolio_state(&account)
                .ok()
                .map(|portfolio| portfolio.drawdown_pct)
        });
        if let Ok(mut hub) = self.price_alerts.lock() {
            hub.evaluate(now.as_millisecond(), quote, drawdown_pct);
            lock_health(&self.health).price_alerts(hub.problem());
        }
    }

    /// Looks for what needs a person, and returns what is news.
    ///
    /// Nothing here waits for the ledger or the bots: when the trading loop holds
    /// them, this look goes without, see [`super::daemon_alerts`].
    fn look(&self, now: Timestamp) -> News {
        let mut look = Look::default();
        if let Ok(engine) = self.engine.try_lock() {
            look.found.extend(halted_bots(&engine));
            look.bots_seen = true;
        }
        let account = self
            .service
            .try_lock()
            .ok()
            .map(|service| risk::status(&service));
        if let Some(Ok(account)) = account {
            let warning = self.context.config.alerts.loss_warning_pct;
            look.found.extend(limits(&account, warning));
            look.found.extend(blackout(&account));
            look.account_seen = true;
        }
        let heard = Timestamp::from_millisecond(self.heard_at.load(Ordering::Relaxed));
        let mut alerts = lock_alerts(&self.alerts);
        {
            let health = lock_health(&self.health);
            let stands_still = alerts.stands_still(health.pumps);
            let heard = heard.unwrap_or(self.started_at);
            look.found
                .extend(trouble(&health, stands_still, heard, now));
        }
        alerts.look(look, now)
    }

    /// Records that the feed brought something.
    fn heard(&self) {
        self.heard_at
            .store(now_ms().as_millisecond(), Ordering::Relaxed);
    }

    /// Places the stop of every bot position that lacks one (AP-014).
    ///
    /// It runs on every tick, right after the tick recorded the venue's fills, so
    /// a new position waits for its stop for one tick and the venue's latency.
    fn protect_positions(&self, now: Timestamp) -> Result<(), String> {
        let mut engine = self.lock_engine().map_err(|error| error.message)?;
        let mut service = self.lock_service().map_err(|error| error.message)?;
        // A request may have written since the tick that began this look.
        service.set_caller_client(Some("engine"));
        let mut fault = None;
        for (bot, placed) in engine.protect(&mut service, now) {
            match placed {
                Ok(order) => tracing::info!(%bot, %order, "stop placed"),
                Err(reason) => {
                    tracing::error!(%bot, %reason, "a bot's position has no stop");
                    fault.get_or_insert(format!(
                        "bot {bot} has an open position without a stop: {reason}"
                    ));
                }
            }
        }
        fault.map_or(Ok(()), Err)
    }

    /// Loads the closed bars that running bots have not seen, one series at a
    /// time, and puts them in the bots' windows (B-66).
    ///
    /// The engine is not locked while bars are loaded. One series that fails does
    /// not keep the others waiting. Its reason stays in the health reply until the
    /// bots have their bars or no longer run, and the answer is `false`.
    async fn fill_windows(&self, windows: &Windows) -> bool {
        // A poisoned lock is the pump's to report.
        let Ok(unfilled) = self.lock_engine().map(|engine| engine.unfilled()) else {
            return false;
        };
        let mut failed = None;
        for (index, series) in unfilled.iter().enumerate() {
            if index > 0 {
                // Kraken's public limit is one call a second.
                tokio::time::sleep(BACKFILL_PAGE_SPACING).await;
            }
            let loaded = windows
                .closed_before(series)
                .await
                .map_err(|error| error.to_string())
                .and_then(|history| {
                    let mut engine = self.lock_engine().map_err(|error| error.message)?;
                    engine
                        .fill(series, &history)
                        .map_err(|error| error.to_string())
                });
            let timeframe = timeframe_name(series.timeframe);
            match loaded {
                Ok(filled) => {
                    for (bot, bars) in filled {
                        tracing::info!(%bot, symbol = %series.symbol, timeframe, bars, "window filled");
                    }
                }
                Err(reason) => {
                    failed.get_or_insert(format!(
                        "bots on {} {timeframe} lack earlier bars: {reason}",
                        series.symbol
                    ));
                }
            }
        }
        let failing = failed.is_some();
        let waiting = self
            .lock_engine()
            .is_ok_and(|engine| engine.needs_history());
        if failing || !waiting {
            lock_health(&self.health).history(failed);
        }
        !failing
    }

    /// The engine, or a refusal when its lock was poisoned.
    fn lock_engine(&self) -> Result<MutexGuard<'_, Engine>, RpcError> {
        self.engine.lock().map_err(|_| {
            RpcError::domain("the daemon's bot engine lock is poisoned; restart the daemon")
        })
    }

    /// Closes every bar whose bucket ended by `now`.
    fn close_bars(&self, now: Timestamp) -> Vec<ap_engine::BarClose> {
        match self.lock_engine() {
            Ok(mut engine) => engine.close_due(now),
            Err(_) => Vec::new(),
        }
    }

    /// Folds one venue quote into the in-memory quote source, and only into the
    /// bar builder when `data.bar_source = "mid"` rollback is enabled (`T-05` /
    /// `B-65`). In default `"trades"` mode live bot bars are built solely from
    /// venue trade prints so bar closes match venue candles.
    fn ingest_mark(&self, symbol: &str, price: Price, at: Timestamp) {
        if let Some(instrument) = self.registry.get(symbol) {
            self.quotes.record_mark(instrument, price, at);
        }
        if self.context.config.data.bar_source == ap_config::BarSource::Mid {
            self.observe_mark(symbol, price, at);
        }
    }

    /// Folds one venue trade like [`ingest_mark`](Self::ingest_mark), then offers
    /// it to the orders resting at the paper venue (AP-004).
    ///
    /// The venue buffers the fills and the next tick records them. The quote goes
    /// first, so a stop that this trade triggers executes against the market
    /// that triggered it.
    fn ingest_trade(&self, symbol: &str, price: Price, qty: Qty, at: Timestamp) {
        if let Some(instrument) = self.registry.get(symbol) {
            self.quotes.record_mark(instrument, price, at);
        }
        self.observe(symbol, price, Some(qty), at);
        let offered = self.lock_service().and_then(|mut service| {
            service.set_caller_client(Some("engine"));
            service
                .on_trade(&TradePrint {
                    symbol: symbol.to_owned(),
                    price,
                    qty,
                    at,
                })
                .map_err(|error| RpcError::domain(error.to_string()))
        });
        if let Err(error) = offered {
            lock_health(&self.health).fault(error.message, at);
        }
    }

    /// Folds one mark into the builder, then routes whatever closed.
    ///
    /// A failure here is engine trouble, not a trade refusal: the mark itself
    /// was written, so it is reported through the health counters instead of
    /// changing the reply the caller gets for the write.
    fn observe_mark(&self, symbol: &str, price: Price, now: Timestamp) {
        self.observe(symbol, price, None, now);
    }

    /// Folds a mark, or a trade of `traded`, like [`observe_mark`](Self::observe_mark).
    fn observe(&self, symbol: &str, price: Price, traded: Option<Qty>, now: Timestamp) {
        let folded = self.lock_engine().map(|mut engine| match traded {
            Some(qty) => engine.observe_trade(symbol, price, qty, now),
            None => engine.observe_mark(symbol, price, now),
        });
        let bars = match folded {
            Ok(bars) => bars,
            Err(error) => {
                lock_health(&self.health).fault(error.message, now);
                return;
            }
        };
        if let Err(error) = self.route_bars(&bars, now) {
            lock_health(&self.health).fault(error.message, now);
        }
    }

    /// Evaluates every running bot on each bar, in order.
    ///
    /// The engine is locked before the service, the order every path uses, so a
    /// control handler and a tick cannot deadlock against each other. A bot the
    /// bridge could not execute is halted by the engine; that is a registry
    /// change, so the document is rewritten here.
    fn route_bars(&self, bars: &[ap_engine::BarClose], now: Timestamp) -> Result<usize, RpcError> {
        if bars.is_empty() {
            return Ok(0);
        }
        let mut engine = self.lock_engine()?;
        let mut service = self.lock_service()?;
        service.set_caller_client(Some("engine"));
        let mut outcomes = 0;
        let mut halted = false;
        for bar in bars {
            if bar.partial {
                tracing::info!(
                    event = "data.partial_bar_skipped",
                    symbol = %bar.symbol,
                    timeframe = timeframe_name(bar.timeframe),
                    opened = %bar.candle.time,
                    "first bar after start is partial; skipping mark and bot evaluation"
                );
                continue;
            }
            if ap_engine::closed_late(bar, now) {
                tracing::warn!(
                    symbol = %bar.symbol,
                    timeframe = timeframe_name(bar.timeframe),
                    opened = %bar.candle.time,
                    "bar closed late, no bot acts on it"
                );
            }
            // One audited mark per symbol per closed bar, written before any
            // bot can trade on that bar: the projection refuses to value an
            // unmarked position, and the feed's prints stay in memory (D-077,
            // D-086). A stored mark newer than this bar's close is not a fault;
            // anything else is reported like any other pump failure.
            match ap_engine::record_bar_mark(&mut service, bar, now) {
                Ok(())
                | Err(ap_oms::OmsError::Ledger {
                    source: ap_store::projection::ProjectionError::StaleMark { .. },
                    ..
                }) => {}
                Err(error) => {
                    lock_health(&self.health).fault(error.to_string(), now);
                }
            }
            for outcome in engine.on_bar(bar, &mut service, now) {
                outcomes += 1;
                if let Some(scoreboard) = engine.shadow_scoreboard(outcome.bot)
                    && scoreboard.bar_time_ms == Some(bar.candle.time.as_millisecond())
                {
                    for candidate in &scoreboard.candidates {
                        tracing::info!(
                            event = "engine.shadow_divergence_bps",
                            bot = %outcome.bot,
                            candidate = %candidate.strategy,
                            bar_open = %bar.candle.time,
                            divergence_bps = candidate.divergence_bps.map(tracing::field::display),
                        );
                    }
                }
                if let Err(reason) = &outcome.executed {
                    halted = true;
                    tracing::error!(bot = %outcome.bot, %reason, "bot halted");
                }
            }
        }
        drop(service);
        if halted {
            // The halt holds either way. A failure is an alert, not a fault of
            // this tick, and the next one tries again.
            let _ = self.save_bots(&engine);
        }
        Ok(outcomes)
    }

    /// Saves the bots as they are now. The outcome is kept: a failure is an alert,
    /// and [`retry_save`](Self::retry_save) tries again until it works.
    ///
    /// Returns a warning when the list could not be saved but a note of it could.
    /// The next start honours the stops in that note.
    ///
    /// # Errors
    ///
    /// Returns what is wrong when the bots are nowhere on disk as they are now.
    fn save_bots(&self, engine: &Engine) -> Result<Option<String>, String> {
        let bots = engine.snapshot();
        let saved = match self.bots.save(&bots) {
            Ok(()) => Ok(None),
            Err(error) => match self.bots.note_unsaved(&bots) {
                Ok(()) => Ok(Some(format!(
                    "the bot list could not be saved: {error}. A note beside it keeps every stop \
                     over a restart, and the daemon tries again"
                ))),
                Err(note) => Err(format!(
                    "the bot list could not be saved: {error}, and neither could a note of it: \
                     {note}. A restart could bring a stopped bot back to trading: do not restart \
                     the daemon until this ends. It tries again"
                )),
            },
        };
        let problem = saved
            .as_ref()
            .map_or_else(|it| Some(it.clone()), Clone::clone);
        lock_health(&self.health).unsaved(problem);
        saved
    }

    /// Saves the bots as a change that leads to trading would leave them. The
    /// caller makes the change after this, and never without it.
    ///
    /// # Errors
    ///
    /// Returns the refusal, which begins with `refused`.
    fn save_first(
        &self,
        engine: &Engine,
        after: &[PersistedBot],
        refused: &str,
    ) -> Result<(), CliError> {
        let Err(error) = self.bots.save(after) else {
            lock_health(&self.health).unsaved(None);
            return Ok(());
        };
        // The save can fail when the list already has the change. Take it back.
        let _ = self.save_bots(engine);
        Err(CliError::new(
            ErrorKind::Config,
            format!(
                "{refused}, because the bot list could not be saved: {error}; nothing changed, \
                 so it is safe to try again"
            ),
        ))
    }

    fn health_json(&self) -> Value {
        let mut alerts = lock_alerts(&self.alerts).active();
        if let Ok(hub) = self.price_alerts.lock() {
            alerts.extend(hub.recent_alerts());
        }
        let health = lock_health(&self.health);
        let now = now_ms().as_millisecond();
        let started_at = self.started_at.as_millisecond();
        let heartbeat_at = health
            .last_tick_at
            .as_ref()
            .map_or(started_at, |at| at.as_millisecond());
        let uptime_ms = (now - started_at).max(0);
        let wal_bytes = store_wal_bytes(&self.context.store_path);
        let heard = self.heard_at.load(Ordering::Relaxed);
        let feed_lag_s = self.live.then(|| lag_seconds((now - heard).max(0)));
        let appends = ap_store::append_metrics();
        let books: Vec<Value> = self
            .quotes
            .book_states()
            .into_iter()
            .map(|book| {
                let age = |at: Timestamp| (now - at.as_millisecond()).max(0);
                json!({
                    "symbol": book.symbol,
                    "assumed": book.assumed,
                    "ageMs": book.published_at.map(age),
                })
            })
            .collect();
        json!({
            "schemaVersion": 1,
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "endpoint": self.endpoint.as_str(),
            "store": path_text(&self.context.store_path),
            "account": self.context.account.to_string(),
            "barSource": self.context.config.data.bar_source.as_str(),
            "startedAt": started_at,
            "uptimeMs": uptime_ms,
            "heartbeatAt": heartbeat_at,
            "walBytes": wal_bytes,
            "feedLagS": feed_lag_s,
            "http429Count": ap_data::pacing::http_429_count(),
            "ledger": {
                "appendCount": appends.count,
                "appendP95UpperMs": appends.p95_upper_ms,
                "appendMaxMs": appends.max_ms,
            },
            "pumps": health.pumps,
            "events": health.events,
            "lastPumpError": health.last_fault.as_ref().map(|fault| fault.message.as_str()),
            "lastPumpErrorAt": health.last_fault.as_ref().map(|fault| fault.at.as_millisecond()),
            "pumpErrors": health.faults,
            "pumpFailing": health.failing,
            "feed": health.feed,
            "books": books,
            "history": health.history,
            "alerts": alerts,
        })
    }

    /// Records an operator's mark.
    ///
    /// Without a live feed this is the only market the daemon has, so the mark
    /// also trades: a resting order it reaches fills. With a feed it does not.
    /// The venue's own trades decide there, and a mark typed by hand must not
    /// fill an order at a price nobody traded (AP-004).
    fn mark_set(&self, params: &Value, caller: &str) -> Result<Value, RpcError> {
        let symbol = super::canonical_symbol(wire_text(params, "symbol")?);
        let price = parse_price(wire_text(params, "price")?)
            .map_err(|error| RpcError::invalid_params(error.to_string()))?;
        let now = now_ms();
        let capture = Capture::default();
        let result = {
            let mut service = self.lock_service()?;
            service.set_caller_client(Some(caller));
            let mut out = capture.output();
            let result = mark_set_in(&mut service, &self.context, &symbol, price, now, &mut out);
            // Only a written mark reaches the quote source, so a refused write
            // leaves prices alone.
            if matches!(
                result,
                Ok(Dispatched {
                    outcome: Outcome::Done { .. },
                    ..
                })
            ) && let Some(instrument) = self.registry.get(&symbol)
            {
                self.quotes.record_mark(instrument, price, now);
                if !self.live {
                    let offered = service.on_trade(&TradePrint {
                        symbol: symbol.clone(),
                        price,
                        qty: big_qty(),
                        at: now,
                    });
                    if let Err(error) = offered {
                        lock_health(&self.health).fault(error.to_string(), now);
                    }
                }
            }
            result
        };
        let written = matches!(
            result,
            Ok(Dispatched {
                outcome: Outcome::Done { .. },
                ..
            })
        );
        if written
            && (!self.live || self.context.config.data.bar_source == ap_config::BarSource::Mid)
        {
            // The ledger lock is released: the engine takes it again through
            // the OMS bridge, and it must never be nested under this one.
            self.observe_mark(&symbol, price, now);
        }
        Ok(envelope(&capture, result))
    }

    fn order_preview(&self, params: &Value, caller: &str) -> Result<Value, RpcError> {
        let input = PreviewInput::from_wire(params)
            .map_err(|error| RpcError::invalid_params(error.to_string()))?;
        let mut service = self.lock_service()?;
        service.set_caller_client(Some(caller));
        let capture = Capture::default();
        let mut out = capture.output();
        // `--price` replaces the quote for this preview only. Set it under the
        // lock and clear it afterwards, so no other request sees it.
        let overridden = match (input.price, self.registry.get(&input.symbol)) {
            (Some(price), Some(instrument)) => {
                self.quotes.set_override(instrument, price, now_ms());
                true
            }
            _ => false,
        };
        let result = preview_in(&mut service, &self.context, &input, &mut out);
        if overridden {
            self.quotes.clear_override(&input.symbol);
        }
        Ok(envelope(&capture, result))
    }

    fn order_confirm(&self, params: &Value, caller: &str) -> Result<Value, RpcError> {
        let intent_id = parse_intent_id(wire_text(params, "intentId")?)
            .map_err(|error| RpcError::invalid_params(error.to_string()))?;
        let mut service = self.lock_service()?;
        service.set_caller_client(Some(caller));
        let capture = Capture::default();
        let mut out = capture.output();
        let result = confirm_in(&mut service, &self.context, intent_id, &mut out);
        Ok(envelope(&capture, result))
    }

    /// Cancel one working order.
    fn order_cancel(&self, params: &Value, caller: &str) -> Result<Value, RpcError> {
        let request: OrderCancelParams = serde_json::from_value(params.clone())
            .map_err(|error| RpcError::invalid_params(error.to_string()))?;
        let order_id = parse_order_id(&request.order_id)
            .map_err(|error| RpcError::invalid_params(error.to_string()))?;
        let mut service = self.lock_service()?;
        service.set_caller_client(Some(caller));
        let capture = Capture::default();
        let mut out = capture.output();
        let result = cancel_in(&mut service, &self.context, order_id, &mut out);
        Ok(envelope(&capture, result))
    }

    /// List positions, orders or fills from the projection this daemon holds.
    fn account_list(&self, listing: Listing, params: &Value) -> Result<Value, RpcError> {
        let request: AccountListParams = serde_json::from_value(params.clone())
            .map_err(|error| RpcError::invalid_params(error.to_string()))?;
        let filter =
            Filter::parse(&request).map_err(|error| RpcError::invalid_params(error.to_string()))?;
        let service = self.lock_service()?;
        let capture = Capture::default();
        let mut out = capture.output();
        let result = show_in(&service, &self.context, listing, &filter, &mut out);
        Ok(envelope(&capture, result))
    }

    /// Change the kill switch through the same body `kill halt` runs.
    ///
    /// The level is account-wide (D-REM-2): `book` only labels the report, and
    /// the OMS closes every book on `flatten` regardless of it.
    fn kill_set(&self, params: &Value, caller: &str) -> Result<Value, RpcError> {
        let request: KillSetParams = serde_json::from_value(params.clone())
            .map_err(|error| RpcError::invalid_params(error.to_string()))?;
        let Some(raw_level) = request.level.as_deref() else {
            return Err(RpcError::invalid_params(
                "missing string parameter `level`: expected `halt`, `flatten` or `off`",
            ));
        };
        let level =
            parse_level(raw_level).map_err(|error| RpcError::invalid_params(error.to_string()))?;
        // The CLI always sends both; a raw caller that omits them gets the CLI's
        // own defaults so the report reads the same as the direct path's.
        let reason = request.reason.unwrap_or_else(|| "cli".to_owned());
        let book = parse_book(request.book.as_deref().unwrap_or("manual"))
            .map_err(|error| RpcError::invalid_params(error.to_string()))?;

        let mut service = self.lock_service()?;
        service.set_caller_client(Some(caller));
        let capture = Capture::default();
        let mut out = capture.output();
        let result = set_in(&mut service, &self.context, level, &reason, book, &mut out);
        let reply = envelope(&capture, result);
        tracing::warn!(
            level = raw_level,
            %reason,
            outcome = %reply["outcome"],
            "kill switch"
        );
        Ok(reply)
    }

    /// Report the kill switch from the ledger this daemon owns.
    fn kill_status(&self, params: &Value) -> Result<Value, RpcError> {
        // Accepted for forward compatibility; the level is account-wide (D-REM-2).
        serde_json::from_value::<KillStatusParams>(params.clone())
            .map_err(|error| RpcError::invalid_params(error.to_string()))?;
        let service = self.lock_service()?;
        let capture = Capture::default();
        let mut out = capture.output();
        let result = status_in(service.store(), &self.context.store_path, &mut out);
        Ok(envelope(&capture, result))
    }

    /// Report the account and the limits in force.
    fn risk_status(&self) -> Result<Value, RpcError> {
        let service = self.lock_service()?;
        let status = risk::status(&service).map_err(|error| RpcError::domain(error.to_string()))?;
        serde_json::to_value(status).map_err(|error| RpcError::internal(error.to_string()))
    }

    /// Create a bot and persist the registry.
    fn bots_create(&self, params: &Value) -> Value {
        let capture = Capture::default();
        let mut out = capture.output();
        let result = self.create_bot(params, &mut out);
        envelope(&capture, result)
    }

    fn create_bot(&self, params: &Value, out: &mut Output) -> Result<Dispatched, CliError> {
        let request: BotCreateParams = serde_json::from_value(params.clone())
            .map_err(|error| CliError::validation("params", error.to_string()))?;
        let timeframe = super::parse_timeframe(&request.timeframe)?;
        let strategy: StrategyId = request.strategy.parse().map_err(|error| {
            CliError::validation("strategy", format!("{:?}: {error}", request.strategy))
        })?;
        let qty: Qty = wire_number("qty", request.qty.as_deref().unwrap_or(DEFAULT_BOT_QTY))?;
        // A bot that could never trade its size would be halted by its first
        // signal; say so now instead.
        if request.capital_usd.is_none()
            && let Some(instrument) = self.registry.get(&super::canonical_symbol(&request.symbol))
            && !instrument.is_whole_lots(qty)
        {
            return Err(CliError::validation(
                "qty",
                format!(
                    "{qty} is not a whole number of lots: {} trades in steps of {}",
                    instrument.symbol, instrument.lot_size
                ),
            ));
        }
        let id = BotId::from_timestamp(now_ms(), ulid::Ulid::new().random())
            .map_err(|error| CliError::validation("id", error.to_string()))?;
        let mut spec = BotSpec::new(
            id,
            request.name,
            super::canonical_symbol(&request.symbol),
            timeframe,
            strategy,
            qty,
        );
        if let Some(capital) = &request.capital_usd {
            spec.size = BotSize::Risk {
                capital_usd: wire_number("capital", capital)?,
                risk_pct: wire_number(
                    "risk-pct",
                    request.risk_pct.as_deref().unwrap_or(DEFAULT_BOT_RISK_PCT),
                )?,
            };
        }
        if let Some(stop) = &request.stop_atr {
            spec.stop_atr_mult = wire_number("stop-atr", stop)?;
        }
        if let Some(window) = request.window_bars {
            spec.window_bars = window;
        }
        ap_engine::validate_shadow_count(request.shadow.len())
            .map_err(|error| CliError::validation("shadow", error.to_string()))?;
        spec.shadow = request
            .shadow
            .iter()
            .map(|reference| super::strategy::shadow_strategy(reference))
            .collect::<Result<_, _>>()?;
        let mut engine = self.lock_engine().map_err(rpc_cli_error)?;
        let after = engine.after_create(&spec).map_err(bot_error)?;
        self.save_first(&engine, &after, &format!("bot {} not created", spec.name))?;
        let record = engine.create(spec).map_err(bot_error)?;
        let view = bot_view(&record);
        out.text(&format!(
            "bot {} created  {}  {} {}  {}  {}  stop {} ATR",
            view.id,
            view.name,
            view.symbol,
            view.timeframe,
            view.strategy,
            record.spec().size,
            view.stop_atr
        ))?;
        bot_reply(view, None)
    }

    /// Every bot, in id order.
    fn bots_list(&self) -> Value {
        let capture = Capture::default();
        let mut out = capture.output();
        let result = self.list_bots(&mut out);
        envelope(&capture, result)
    }

    fn list_bots(&self, out: &mut Output) -> Result<Dispatched, CliError> {
        let engine = self.lock_engine().map_err(rpc_cli_error)?;
        let records = engine.list();
        if records.is_empty() {
            out.text("no bots")?;
        }
        let mut bots = Vec::with_capacity(records.len());
        for record in records {
            let view = bot_view(record);
            out.text(&format!(
                "{}  {}  {} {}  {}  {}  {}",
                view.id,
                view.name,
                view.symbol,
                view.timeframe,
                view.strategy,
                view.state,
                record.spec().size
            ))?;
            bots.push(view);
        }
        data(&BotsListResponse { bots })
    }

    /// One bot.
    fn bots_info(&self, params: &Value) -> Value {
        let capture = Capture::default();
        let mut out = capture.output();
        let result = self.info_bot(params, &mut out);
        envelope(&capture, result)
    }

    fn info_bot(&self, params: &Value, out: &mut Output) -> Result<Dispatched, CliError> {
        let request: BotInfoParams = serde_json::from_value(params.clone())
            .map_err(|error| CliError::validation("params", error.to_string()))?;
        let id = parse_bot_id(&request.id)?;
        let engine = self.lock_engine().map_err(rpc_cli_error)?;
        let Some(record) = engine.info(id) else {
            return Err(CliError::validation("id", format!("unknown bot {id}")));
        };
        let view = bot_view(record);
        out.text(&format!("bot {}  {}", view.id, view.state))?;
        out.text(&format!(
            "{}  {} {}  {}  {}  stop {} ATR  window {}",
            view.name,
            view.symbol,
            view.timeframe,
            view.strategy,
            record.spec().size,
            view.stop_atr,
            view.window_bars
        ))?;
        out.text(&format!(
            "bars {} evaluated  last bar {}",
            view.bars_seen,
            view.last_bar_at.as_deref().unwrap_or("never")
        ))?;
        // A bot keeps its reason after the halt is cleared.
        if let Some(reason) = &view.halt_reason {
            let halted = record.state() == BotState::Halted;
            let when = if halted { "halted" } else { "last halt" };
            out.text(&format!("{when}: {reason}"))?;
        }
        if let Some(shadow) = engine.shadow_scoreboard(id) {
            out.text(&format!(
                "shadow arena: {} bars compared",
                shadow.bars_compared
            ))?;
            for candidate in &shadow.candidates {
                let change = candidate
                    .divergence_bps
                    .map_or_else(|| "pending".to_owned(), |bps| format!("{bps:+.2} bps"));
                out.text(&format!(
                    "  {}  {} matching signals  equity difference {change}",
                    candidate.strategy, candidate.matching_signals
                ))?;
            }
            return Ok(Dispatched::done(json!({ "bot": view, "shadow": shadow })));
        }
        bot_reply(view, None)
    }

    /// Apply one control to one bot and persist the registry.
    ///
    /// A bot that is already where the control leads is left alone, and the reply
    /// says so: whoever lost the first reply may ask again.
    fn bots_control(&self, params: &Value) -> Value {
        let capture = Capture::default();
        let mut out = capture.output();
        let result = self.control_bot(params, &mut out);
        envelope(&capture, result)
    }

    fn control_bot(&self, params: &Value, out: &mut Output) -> Result<Dispatched, CliError> {
        let request: BotControlParams = serde_json::from_value(params.clone())
            .map_err(|error| CliError::validation("params", error.to_string()))?;
        let id = parse_bot_id(&request.id)?;
        let control = match request.control.as_str() {
            "start" => BotControl::Start,
            "pause" => BotControl::Pause,
            "resume" => BotControl::Resume,
            "stop" => BotControl::Stop,
            "halt" => BotControl::Halt {
                reason: request.reason.unwrap_or_else(|| "operator".to_owned()),
            },
            "clear_halt" => BotControl::ClearHalt,
            other => {
                return Err(CliError::validation(
                    "control",
                    format!(
                        "unknown control {other:?}: expected start, pause, resume, stop, halt or clear_halt"
                    ),
                ));
            }
        };
        let mut engine = self.lock_engine().map_err(rpc_cli_error)?;
        let there = engine
            .info(id)
            .filter(|bot| bot.state() == control.target())
            .cloned();
        let already = there.is_some();
        let record = if let Some(record) = there {
            record
        } else {
            if !control.stops_trading() {
                let after = engine.after(id, &control).map_err(bot_error)?;
                let refused = format!("bot {id}: {} refused", request.control);
                self.save_first(&engine, &after, &refused)?;
            }
            engine.control(id, &control).map_err(bot_error)?
        };
        let view = bot_view(&record);
        let warning = if control.stops_trading() {
            self.save_bots(&engine).map_err(|problem| {
                CliError::new(
                    ErrorKind::Config,
                    format!("bot {id} is {}, but {problem}", view.state),
                )
            })?
        } else {
            None
        };
        let arrow = if already { "is already" } else { "->" };
        out.text(&format!("bot {} {arrow} {}", view.id, view.state))?;
        warn(warning.as_deref(), out)?;
        bot_reply(view, warning)
    }

    /// Counts and series.
    fn engine_status(&self) -> Value {
        let capture = Capture::default();
        let mut out = capture.output();
        let result = self.report_status(&mut out);
        envelope(&capture, result)
    }

    fn report_status(&self, out: &mut Output) -> Result<Dispatched, CliError> {
        let engine = self.lock_engine().map_err(rpc_cli_error)?;
        let status = engine_status(&engine.status());
        out.text(&format!(
            "bots {}  running {}  paused {}  halted {}  stopped {}  created {}",
            status.total,
            status.running,
            status.paused,
            status.halted,
            status.stopped,
            status.created
        ))?;
        for series in &status.series {
            out.text(&format!(
                "series {} {} {} bars",
                series.symbol, series.timeframe, series.bars
            ))?;
        }
        data(&status)
    }

    /// Pause or resume every bot the table accepts it for.
    fn engine_control(&self, params: &Value) -> Value {
        let capture = Capture::default();
        let mut out = capture.output();
        let result = self.control_engine(params, &mut out);
        envelope(&capture, result)
    }

    fn control_engine(&self, params: &Value, out: &mut Output) -> Result<Dispatched, CliError> {
        let request: EngineControlParams = serde_json::from_value(params.clone())
            .map_err(|error| CliError::validation("params", error.to_string()))?;
        let control = match request.control.as_str() {
            "pause" => BotControl::Pause,
            "resume" => BotControl::Resume,
            other => {
                return Err(CliError::validation(
                    "control",
                    format!("unknown control {other:?}: expected pause or resume"),
                ));
            }
        };
        let mut engine = self.lock_engine().map_err(rpc_cli_error)?;
        if !control.stops_trading() {
            let after = engine.after_all(&control);
            self.save_first(&engine, &after, "no bot resumed")?;
        }
        let changed: Vec<String> = engine
            .control_all(&control)
            .into_iter()
            .map(|id| id.to_string())
            .collect();
        let warning = if control.stops_trading() {
            self.save_bots(&engine).map_err(|problem| {
                CliError::new(
                    ErrorKind::Config,
                    format!("{} bots are paused now, but {problem}", changed.len()),
                )
            })?
        } else {
            None
        };
        out.text(&format!("{} bots changed", changed.len()))?;
        warn(warning.as_deref(), out)?;
        data(&EngineControlResponse { changed, warning })
    }

    /// Accept a clean shutdown. The pump drops the listener one interval later.
    fn daemon_stop(&self) -> Result<Value, RpcError> {
        self.shutdown.request();
        serde_json::to_value(DaemonStopResponse {
            stopping: true,
            pid: std::process::id(),
        })
        .map_err(|error| RpcError::domain(format!("cannot encode the stop reply: {error}")))
    }
}

/// Rehydrates the bot registry that lives beside `store` at its per-ledger
/// name (`<store file name>.bots.json`).
///
/// Before loading, a legacy shared `bots.json` in the same folder is moved to
/// the per-ledger name when the per-ledger registry does not exist yet. Once
/// the per-ledger registry exists, any legacy `bots.json` is left alone. An
/// adopted file is printed and logged.
///
/// A registry this build cannot parse or understand must not keep the ledger
/// daemon down: it is moved aside as `<registry>.json.bad` and the engine
/// starts empty, with the reason printed and logged. Losing bot definitions is
/// visible at once (`bots list`); a daemon that will not start hides the
/// ledger as well.
///
/// An I/O error is different: when the registry exists but cannot be read (or
/// the legacy file cannot be adopted), the daemon cannot tell whether bots were
/// configured, so it refuses to start instead of abandoning or overwriting
/// them (AP-028).
///
/// Stops that the last daemon could not save are honoured, and printed and logged
/// as such (D-181).
fn open_engine(store: &Path, out: &mut Output) -> Result<(Engine, RegistryFile), CliError> {
    let file = RegistryFile::beside_ledger(store);
    match file.adopt_legacy() {
        Ok(Some(legacy)) => {
            out.text(&format!(
                "bot registry {} adopted from legacy {}",
                path_text(file.path()),
                path_text(&legacy)
            ))?;
            tracing::warn!(
                registry = %path_text(file.path()),
                legacy = %path_text(&legacy),
                "legacy bot registry moved to the per-ledger name"
            );
        }
        Ok(None) => {}
        Err(error) => {
            tracing::error!(
                registry = %path_text(file.path()),
                %error,
                "bot registry could not be migrated; refusing to start"
            );
            return Err(CliError::new(ErrorKind::Config, error.to_string()));
        }
    }
    if file.has_note() {
        let note = path_text(&file.note_path());
        out.text(&format!(
            "the last daemon could not save every change to its bots; stopped bots stay stopped, \
             and bots in doubt are halted (from {note})"
        ))?;
        tracing::warn!(%note, "bot registry lacks a change; using the note of it");
    }
    let bots = match file.load() {
        Ok(bots) => bots,
        Err(error @ RegistryError::Io { .. }) => {
            tracing::error!(
                registry = %path_text(file.path()),
                %error,
                "bot registry could not be read; refusing to start"
            );
            return Err(CliError::new(ErrorKind::Config, error.to_string()));
        }
        Err(error) => {
            let aside = file.path().with_extension("json.bad");
            let _ = std::fs::rename(file.path(), &aside);
            out.text(&format!(
                "bot registry moved aside to {}: {error}",
                path_text(&aside)
            ))?;
            tracing::warn!(
                registry = %path_text(file.path()),
                aside = %path_text(&aside),
                %error,
                "bot registry moved aside; starting empty"
            );
            // Empty but for the bots of a note, none of which runs.
            file.load().unwrap_or_default()
        }
    };
    let mut engine = Engine::new();
    engine.restore(bots).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("bot registry {}: {error}", path_text(file.path())),
        )
    })?;
    Ok((engine, file))
}

/// A bot id as the wire spells it.
fn parse_bot_id(raw: &str) -> Result<BotId, CliError> {
    raw.parse()
        .map_err(|error| CliError::validation("id", format!("{raw:?} is not a bot id: {error}")))
}

/// A poisoned lock as a command failure (it needs a restart, not a retry).
fn rpc_cli_error(error: RpcError) -> CliError {
    CliError::new(ErrorKind::Config, error.message)
}

/// A change to a bot that the engine refuses.
#[allow(clippy::needless_pass_by_value)]
fn bot_error(error: EngineError) -> CliError {
    CliError::validation("bot", error.to_string())
}

/// Prints what the caller has to know about a request that worked.
fn warn(warning: Option<&str>, out: &mut Output) -> Result<(), CliError> {
    if let Some(warning) = warning {
        out.text(&format!("warning: {warning}"))?;
    }
    Ok(())
}

/// One bot as the command's data.
fn bot_reply(bot: BotView, warning: Option<String>) -> Result<Dispatched, CliError> {
    data(&BotResponse { bot, warning })
}

/// A reply document as the command's data.
fn data<T: serde::Serialize>(value: &T) -> Result<Dispatched, CliError> {
    serde_json::to_value(value)
        .map(Dispatched::done)
        .map_err(|error| CliError::new(ErrorKind::Config, format!("cannot encode reply: {error}")))
}

/// The quantity of a bot created without a size.
const DEFAULT_BOT_QTY: &str = "0.01";

/// What a bot sized by risk may lose in one trade unless told otherwise, the
/// backtester's default.
const DEFAULT_BOT_RISK_PCT: &str = "1";

/// Parses one exact number of a bot's definition, naming the field it came from.
fn wire_number<T>(field: &'static str, text: &str) -> Result<T, CliError>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    text.trim()
        .parse()
        .map_err(|error| CliError::validation(field, format!("{text:?}: {error}")))
}

/// The wire view of one bot.
fn bot_view(record: &BotRecord) -> BotView {
    let spec = record.spec();
    let (qty, capital_usd, risk_pct) = match spec.size {
        BotSize::Fixed { qty } => (Some(qty.to_string()), None, None),
        BotSize::Risk {
            capital_usd,
            risk_pct,
        } => (
            None,
            Some(capital_usd.to_string()),
            Some(risk_pct.to_string()),
        ),
    };
    BotView {
        id: spec.id.to_string(),
        name: spec.name.clone(),
        symbol: spec.symbol.clone(),
        timeframe: super::timeframe_name(spec.timeframe).to_owned(),
        strategy: spec.strategy.to_string(),
        qty,
        capital_usd,
        risk_pct,
        stop_atr: spec.stop_atr_mult.to_string(),
        window_bars: spec.window_bars,
        state: record.state().as_str().to_ascii_lowercase(),
        bars_seen: record.bars_seen(),
        last_bar_at: record.last_bar_at().map(|at| at.to_string()),
        halt_reason: record.halt_reason().map(str::to_owned),
    }
}

/// The wire view of the engine's counters.
fn engine_status(status: &EngineStatus) -> EngineStatusResponse {
    EngineStatusResponse {
        total: status.total,
        created: status.created,
        running: status.running,
        paused: status.paused,
        halted: status.halted,
        stopped: status.stopped,
        series: status
            .series
            .iter()
            .map(|series| SeriesView {
                symbol: series.symbol.clone(),
                timeframe: super::timeframe_name(series.timeframe).to_owned(),
                bars: series.bars,
            })
            .collect(),
    }
}

impl feed::Ingest for Core {
    fn trade(&self, symbol: &str, price: Price, qty: Qty, at: Timestamp) {
        self.heard();
        self.ingest_trade(symbol, price, qty, at);
    }

    fn mark(&self, symbol: &str, price: Price, at: Timestamp) {
        self.heard();
        self.ingest_mark(symbol, price, at);
    }

    fn book(&self, image: &BookSnapshot) {
        self.heard();
        self.quotes.record_depth(image);
    }

    fn book_change(&self, change: &BookDelta) {
        self.heard();
        self.quotes.change_depth(change);
    }

    fn status(&self, text: String) {
        lock_health(&self.health).feed(text);
    }
}

impl Handler for Core {
    fn handle(&self, caller: Client, method: &str, params: Value) -> Result<Value, RpcError> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.handle_cancellable(caller, method, params, &cancel)
    }

    fn handle_cancellable(
        &self,
        caller: Client,
        method: &str,
        params: Value,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Value, RpcError> {
        let Client::Mcp(client) = caller else {
            return self.answer(caller, method, &params, cancel);
        };
        let began = Instant::now();
        let safe_method = DAEMON_METHODS
            .iter()
            .find(|it| **it == method)
            .unwrap_or(&"unknown");
        let class = super::mcp_limits::Class::of(method);
        let (answer, retry_after_ms) = match self.mcp_limits.acquire(client.name, class) {
            Ok(permit) => {
                let answer = self.answer(caller, method, &params, cancel);
                drop(permit);
                (answer, None)
            }
            Err(retry_after_ms) => (
                Err(RpcError::rate_limited(retry_after_ms)),
                Some(retry_after_ms),
            ),
        };
        if let Some(retry_after_ms) = retry_after_ms {
            tracing::warn!(
                event = "mcp.rate_limited",
                mcp_client = %client.name,
                actor = %caller.actor(),
                method = safe_method,
                tier = ?caller.tier(),
                retry_after_ms,
                "mcp.rate_limited"
            );
        }
        if let Err(error) = &answer {
            tracing::warn!(
                event = "mcp.error_code",
                mcp_client = %client.name,
                actor = %caller.actor(),
                method = safe_method,
                code = error.code,
                error_code = ipc_code_name(error.code),
                "mcp.error_code"
            );
        }
        let status = match &answer {
            Ok(reply) => reply["outcome"].as_str().unwrap_or("ok").to_owned(),
            Err(error) => error.code.to_string(),
        };
        tracing::info!(
            mcp_client = %client.name,
            actor = %caller.actor(),
            // One that there is not can be as long as a whole message.
            method = safe_method,
            tier = ?caller.tier(),
            duration_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            status,
            "mcp request"
        );
        answer
    }
}

/// The name of an IPC error code, for the `mcp.error_code` log event.
fn ipc_code_name(code: i64) -> &'static str {
    match code {
        ipc::PARSE_ERROR => "PARSE_ERROR",
        ipc::INVALID_REQUEST => "INVALID_REQUEST",
        ipc::METHOD_NOT_FOUND => "METHOD_NOT_FOUND",
        ipc::INVALID_PARAMS => "INVALID_PARAMS",
        ipc::INTERNAL_ERROR => "INTERNAL_ERROR",
        ipc::DOMAIN_ERROR => "DOMAIN_ERROR",
        ipc::UNAUTHORIZED => "UNAUTHORIZED",
        ipc::FORBIDDEN => "FORBIDDEN",
        ipc::BUSY => "BUSY",
        ipc::RATE_LIMITED => "RATE_LIMITED",
        _ => "UNKNOWN",
    }
}

impl Core {
    /// Does what `caller` asks for, if it may.
    fn answer(
        &self,
        caller: Client,
        method: &str,
        params: &Value,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Value, RpcError> {
        // Who may call what is decided here, before any method runs (AP-023).
        let Some(access) = method_access(method, params) else {
            return Err(RpcError::method_not_found(method));
        };
        if !caller.tier().permits(access) {
            let scope = caller.tier().scope();
            tracing::warn!(client = %caller, method, scope, "refused: beyond the caller's key");
            return Err(RpcError::forbidden(caller, method));
        }
        if access != Access::Read {
            tracing::info!(client = %caller, actor = %caller.actor(), method, "change requested");
        }
        match method {
            METHOD_SYSTEM_HEALTH => Ok(self.health_json()),
            METHOD_MARK_SET => self.mark_set(params, &caller.to_string()),
            METHOD_ORDER_PREVIEW => self.order_preview(params, &caller.to_string()),
            METHOD_ORDER_CONFIRM => self.order_confirm(params, &caller.to_string()),
            METHOD_ORDER_CANCEL => self.order_cancel(params, &caller.to_string()),
            METHOD_ACCOUNT_POSITIONS => self.account_list(Listing::Positions, params),
            METHOD_ACCOUNT_ORDERS => self.account_list(Listing::Orders, params),
            METHOD_ACCOUNT_FILLS => self.account_list(Listing::Fills, params),
            METHOD_KILL_SET => self.kill_set(params, &caller.to_string()),
            METHOD_KILL_STATUS => self.kill_status(params),
            METHOD_RISK_STATUS => self.risk_status(),
            METHOD_AUDIT_QUERY => daemon_audit::answer(&self.context.store_path, params),
            METHOD_MARKET_QUOTE => daemon_market::quote(&self.quotes, params),
            METHOD_MARKET_CANDLES => {
                let limits = sql_limits(&self.context.config);
                daemon_market::candles(self.history_root.as_deref(), limits, params)
            }
            METHOD_RESEARCH_BACKTEST => {
                let limits = sql_limits(&self.context.config);
                super::daemon_research::backtest(
                    self.history_root.as_deref(),
                    limits,
                    &self.research,
                    params,
                    cancel,
                )
            }
            METHOD_RESEARCH_WALK_FORWARD => {
                let limits = sql_limits(&self.context.config);
                super::daemon_research::walk_forward(
                    self.history_root.as_deref(),
                    limits,
                    &self.research,
                    params,
                    cancel,
                )
            }
            METHOD_RESEARCH_CPCV => {
                let limits = sql_limits(&self.context.config);
                super::daemon_research::cpcv(
                    self.history_root.as_deref(),
                    limits,
                    &self.research,
                    params,
                    cancel,
                )
            }
            METHOD_RESEARCH_REALITY_CHECK => {
                let limits = sql_limits(&self.context.config);
                super::daemon_research::reality_check(
                    self.history_root.as_deref(),
                    limits,
                    &self.research,
                    params,
                    cancel,
                )
            }
            METHOD_BOTS_CREATE => Ok(self.bots_create(params)),
            METHOD_BOTS_LIST => Ok(self.bots_list()),
            METHOD_BOTS_INFO => Ok(self.bots_info(params)),
            METHOD_BOTS_CONTROL => Ok(self.bots_control(params)),
            METHOD_ENGINE_STATUS => Ok(self.engine_status()),
            METHOD_ENGINE_CONTROL => Ok(self.engine_control(params)),
            METHOD_DAEMON_STOP => self.daemon_stop(),
            other => Err(RpcError::method_not_found(other)),
        }
    }
}

/// Report whether the daemon is up, with its health counters.
fn status(args: &DaemonStoreArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let endpoint = endpoint_for(&context);
    if !ipc::is_live(&endpoint) {
        let ending = Ending::of(&context.store_path).words();
        let ending = ending.map_or_else(String::new, |words| format!("; {words}"));
        return Ok(Dispatched::failure(
            CliError::new(
                ErrorKind::Config,
                format!("no daemon owns {}{ending}", path_text(&context.store_path)),
            ),
            EXIT_STATE,
        ));
    }
    let health = ipc::call_blocking(&endpoint, "system.health", &json!({})).map_err(transport)?;
    out.text(&format!(
        "daemon running on {}  pid {}",
        endpoint.as_str(),
        health["pid"]
    ))?;
    out.text(&format!(
        "pumps {}  events {}",
        health["pumps"], health["events"]
    ))?;
    match serde_json::from_value::<Vec<AlertView>>(health["alerts"].clone()) {
        Ok(alerts) => {
            for alert in alerts {
                let since = Timestamp::from_millisecond(alert.since)
                    .map_or_else(|_| String::new(), |at| format!("  (since {at})"));
                out.text(&format!("ALERT {}: {}{since}", alert.title, alert.message))?;
            }
        }
        Err(_) => out.text("alerts unknown: this daemon is from an older version")?,
    }
    if let Some(feed) = health["feed"].as_str() {
        out.text(&format!("feed {feed}"))?;
    }
    if let Some(problem) = health["history"].as_str() {
        out.text(&format!("history {problem}"))?;
    }
    if let Some(error) = health["lastPumpError"].as_str() {
        let at = health["lastPumpErrorAt"]
            .as_i64()
            .and_then(|millis| Timestamp::from_millisecond(millis).ok())
            .map_or_else(|| "an unknown time".to_owned(), |at| at.to_string());
        let state = if health["pumpFailing"].as_bool() == Some(true) {
            "still failing"
        } else {
            "recovered"
        };
        out.text(&format!(
            "last pump error ({state}, {} since start, at {at}): {error}",
            health["pumpErrors"]
        ))?;
    }
    Ok(Dispatched::done(health))
}

/// Report daemon health for monitoring.
///
/// Composes the daemon's own health reply with the risk state and the resting
/// order count, so one document answers whether the daemon is alive, how fresh
/// its pump heartbeat is and what the kill switch is set to. Every field is
/// read-only; this never changes the ledger or the engine.
fn health(args: &DaemonStoreArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let endpoint = endpoint_for(&context);
    if !ipc::is_live(&endpoint) {
        let ending = Ending::of(&context.store_path).words();
        let ending = ending.map_or_else(String::new, |words| format!("; {words}"));
        return Ok(Dispatched::failure(
            CliError::new(
                ErrorKind::Config,
                format!("no daemon owns {}{ending}", path_text(&context.store_path)),
            ),
            EXIT_STATE,
        ));
    }
    let health = ipc::call_blocking(&endpoint, "system.health", &json!({})).map_err(transport)?;
    let risk = ipc::call_blocking(&endpoint, "risk.status", &json!({})).map_err(transport)?;
    let every = json!({ "all": false });
    let orders = ipc::call_blocking(&endpoint, "account.orders", &every).map_err(transport)?;
    let now = now_ms().as_millisecond();
    let started_at = health["startedAt"].as_i64();
    let heartbeat_at = health["heartbeatAt"].as_i64().or(started_at);
    let uptime_ms = started_at.map_or(0, |at| now.saturating_sub(at));
    let heartbeat_age_ms = heartbeat_at.map_or(0, |at| now.saturating_sub(at));
    let kill_switch = risk["killSwitch"].as_str().unwrap_or("unknown");
    let open_orders = orders["data"]["orders"].as_array().map_or(0, Vec::len);
    let alert_count = health["alerts"].as_array().map_or(0, Vec::len);
    let data = json!({
        "schemaVersion": 1,
        "ok": health["ok"],
        "running": true,
        "pid": health["pid"],
        "endpoint": health["endpoint"],
        "store": health["store"],
        "account": health["account"],
        "version": health["version"],
        "startedAt": health["startedAt"],
        "uptimeMs": uptime_ms,
        "heartbeatAt": heartbeat_at,
        "heartbeatAgeMs": heartbeat_age_ms,
        "pumps": health["pumps"],
        "events": health["events"],
        "pumpErrors": health["pumpErrors"],
        "pumpFailing": health["pumpFailing"],
        "lastPumpError": health["lastPumpError"],
        "lastPumpErrorAt": health["lastPumpErrorAt"],
        "feed": health["feed"],
        "feedLagS": health["feedLagS"],
        "books": health["books"],
        "history": health["history"],
        "barSource": health["barSource"],
        "http429Count": health["http429Count"],
        "ledger": health["ledger"],
        "killSwitch": kill_switch,
        "openOrders": open_orders,
        "walBytes": health["walBytes"],
        "alerts": health["alerts"],
    });
    out.text(&format!(
        "daemon running on {}  pid {}  uptime {}",
        endpoint.as_str(),
        health["pid"],
        uptime_text(uptime_ms)
    ))?;
    out.text(&format!(
        "heartbeat {heartbeat_age_ms} ms ago  kill switch {kill_switch}  open orders {open_orders}  alerts {alert_count}"
    ))?;
    for book in health["books"].as_array().into_iter().flatten() {
        out.text(&book_text(book))?;
    }
    Ok(Dispatched::done(data))
}

/// What an order in one instrument trades against, in words.
fn book_text(book: &Value) -> String {
    let symbol = book["symbol"].as_str().unwrap_or("?");
    let age = book["ageMs"].as_i64().map(lag_seconds);
    match (book["assumed"].as_bool(), age) {
        (Some(false), Some(age)) => format!("book {symbol} published {age} s ago"),
        (_, Some(age)) => {
            format!("book {symbol} assumed from the price; the last published one is {age} s old")
        }
        (_, None) => format!("book {symbol} assumed from the price; none was published"),
    }
}

/// Seconds from a non-negative millisecond count.
#[allow(clippy::cast_precision_loss)]
fn lag_seconds(millis: i64) -> f64 {
    (millis as f64 / 1_000.0 * 1_000.0).round() / 1_000.0
}

/// Size of the SQLite write-ahead log next to a ledger, or zero when none exists.
fn store_wal_bytes(store: &Path) -> u64 {
    let mut wal = store.as_os_str().to_os_string();
    wal.push("-wal");
    std::fs::metadata(wal).map_or(0, |meta| meta.len())
}

/// Compact duration for health lines, such as `42s` or `2m 05s`.
fn uptime_text(millis: i64) -> String {
    let seconds = u64::try_from(millis.max(0)).unwrap_or(0) / 1_000;
    let (hours, minutes, secs) = (seconds / 3_600, (seconds / 60) % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

/// Rotate the IPC keys of the daemon owning `args`. The daemon swaps the token
/// files atomically and keeps accepting the previous keys for a grace period so
/// live callers drain instead of failing mid-request.
async fn rotate_auth(args: &DaemonStoreArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let endpoint = endpoint_for(&context);
    if !ipc::is_live(&endpoint) {
        return Ok(Dispatched::failure(
            CliError::new(
                ErrorKind::Config,
                format!("no daemon owns {}", path_text(&context.store_path)),
            ),
            EXIT_STATE,
        ));
    }
    ipc::request_rotation(&endpoint).await.map_err(transport)?;
    out.text(&format!(
        "daemon auth keys rotated on {}; previous callers drain for {}s",
        endpoint.as_str(),
        ipc::AUTH_ROTATION_GRACE.as_secs()
    ))?;
    Ok(Dispatched::done(json!({
        "rotated": true,
        "graceSeconds": ipc::AUTH_ROTATION_GRACE.as_secs(),
    })))
}

/// Ask a live daemon to exit, and report the process that will.
///
/// The reply is the daemon's acknowledgement, not its death: the daemon drops
/// its listener one pump interval later, which is why the message says it is
/// stopping rather than stopped.
fn stop(args: &DaemonStoreArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let endpoint = endpoint_for(&context);
    if !ipc::is_live(&endpoint) {
        return Ok(Dispatched::failure(
            CliError::new(
                ErrorKind::Config,
                format!("no daemon owns {}", path_text(&context.store_path)),
            ),
            EXIT_STATE,
        ));
    }
    let reply = ipc::call_blocking(&endpoint, METHOD_DAEMON_STOP, &json!({})).map_err(transport)?;
    let response: DaemonStopResponse = serde_json::from_value(reply).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("the daemon answered with a malformed stop reply: {error}"),
        )
    })?;
    out.text(&format!(
        "daemon stopping on {}  pid {}",
        endpoint.as_str(),
        response.pid
    ))?;
    Ok(Dispatched::done(json!({
        "stopping": response.stopping,
        "pid": response.pid,
    })))
}

/// Lock the health counters. They are plain numbers, so a poisoned lock is still
/// readable.
fn lock_health(lock: &Mutex<Health>) -> MutexGuard<'_, Health> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lock the alerts. Like the health counters they stay readable after a panic.
fn lock_alerts(lock: &Mutex<Alerts>) -> MutexGuard<'_, Alerts> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Collects what a direct command would print, so the daemon can return it.
#[derive(Clone, Debug, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Capture {
    /// An output sink that writes into this capture, in human mode.
    fn output(&self) -> Output {
        Output::new(false, Box::new(self.clone()))
    }

    /// The printed lines so far.
    fn lines(&self) -> Vec<String> {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        text.lines().map(str::to_owned).collect()
    }
}

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The reply to a routed command: the lines it printed and its outcome.
fn envelope(capture: &Capture, result: Result<Dispatched, CliError>) -> Value {
    let dispatched = result.unwrap_or_else(|error| Dispatched::failure(error, 1));
    let exit = dispatched.exit;
    let (name, data, error) = match dispatched.outcome {
        Outcome::Done { data } => ("done", data, Value::Null),
        Outcome::Blocked { data } => ("blocked", data, Value::Null),
        Outcome::Failure { error } => ("failure", Value::Null, error.to_json()),
        Outcome::Stub { .. } => (
            "failure",
            Value::Null,
            CliError::new(
                ErrorKind::Config,
                "internal: the daemon ran a command that is only planned",
            )
            .to_json(),
        ),
    };
    json!({
        "outcome": name,
        "exit": exit,
        "text": capture.lines(),
        "data": data,
        "error": error,
    })
}

/// Replay a routed reply: print its lines, then return its outcome.
pub(crate) fn replay(reply: &Value, out: &mut Output) -> Result<Dispatched, CliError> {
    for line in reply
        .get("text")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(text) = line.as_str() {
            out.text(text)?;
        }
    }
    let exit = reply
        .get("exit")
        .and_then(Value::as_u64)
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(1);
    let data = reply.get("data").cloned().unwrap_or(Value::Null);
    let dispatched = match reply.get("outcome").and_then(Value::as_str) {
        Some("done") => Dispatched::done(data),
        Some("blocked") => Dispatched::blocked(data),
        Some("failure") => Dispatched::failure(error_from_wire(reply.get("error")), exit),
        _ => {
            return Err(CliError::new(
                ErrorKind::Config,
                "the daemon answered with an unknown outcome",
            ));
        }
    };
    Ok(dispatched.with_exit(exit))
}

/// Rebuild a [`CliError`] from its wire form.
fn error_from_wire(value: Option<&Value>) -> CliError {
    let kind = value
        .and_then(|value| value.get("kind"))
        .and_then(Value::as_str)
        .map_or(ErrorKind::Config, kind_from_wire);
    let message = value
        .and_then(|value| value.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("the daemon refused the command")
        .to_owned();
    match value
        .and_then(|value| value.get("field"))
        .and_then(Value::as_str)
    {
        Some(field) => CliError::validation(field, message),
        None => CliError::new(kind, message),
    }
}

/// The error kind named by its wire form.
fn kind_from_wire(name: &str) -> ErrorKind {
    match name {
        "validation" => ErrorKind::Validation,
        "paths" => ErrorKind::Paths,
        "output" => ErrorKind::Output,
        _ => ErrorKind::Config,
    }
}

/// A transport failure, phrased for the person who ran the command.
pub(crate) fn transport(error: IpcError) -> CliError {
    match error {
        IpcError::Rpc(error) => CliError::new(ErrorKind::Config, error.message),
        IpcError::NotRunning { .. } => CliError::new(
            ErrorKind::Config,
            "the daemon stopped before the command reached it; run the command again",
        ),
        other => CliError::new(ErrorKind::Config, other.to_string()),
    }
}

/// A string parameter of a request, or an invalid-params refusal.
fn wire_text<'a>(params: &'a Value, key: &str) -> Result<&'a str, RpcError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params(format!("missing string parameter `{key}`")))
}

#[cfg(test)]
#[path = "daemon_tests.rs"]
mod tests;
