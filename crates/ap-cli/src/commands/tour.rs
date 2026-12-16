//! `algopal tour`: a guided, isolated walk through the paper-only workflow.
//!
//! The tour is built for a first run with no network and no credentials. It
//! creates a throwaway sandbox, seeds its local history store from the bundled
//! `fixtures/datasets/btc_1h.json` candles (unless online backfill is requested
//! and succeeds), runs a backtest with its Reality Check and HTML tearsheet,
//! starts a paper-only daemon and one paper bot in the sandbox ledger, inspects
//! the audit hash chain, and removes every transient file it created.
//!
//! The ambient Algo Pal installation is never touched: every child process runs
//! with `ALGOPAL_*` variables replaced by sandbox paths, `config.toml` forcing
//! `mode = "paper"`, and the sandbox root as its working directory.

use std::fs::{self, File};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ap_config::paths::{ENV_CACHE_DIR, ENV_CONFIG_DIR, ENV_DATA_DIR, ENV_LOG_DIR};
use ap_core::enums::{ProviderId, Timeframe};
use ap_core::types::Candle;
use ap_data::{Bar, HistoryStore};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::cli::TourArgs;
use crate::commands::Dispatched;
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

/// Frozen hourly BTC/USD candles used for the offline-first tour.
const BUNDLED_DATASET: &[u8] = include_bytes!("../../../../fixtures/datasets/btc_1h.json");

/// Schema marker of the CLI's JSON envelope.
const CLI_SCHEMA: &str = "algopal.cli.v1";

/// Number of steps reported by a full tour (seven steps plus cleanup).
const TOTAL_STEPS: usize = 8;

/// How long a short local child command may run.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);

/// How long the backtest child may run over the sample data.
const BACKTEST_TIMEOUT: Duration = Duration::from_secs(45);

/// How long an online backfill may run before the bundled data is used instead.
const BACKFILL_TIMEOUT: Duration = Duration::from_secs(60);

/// How long the sandbox daemon may take to answer `daemon status`.
const READY_TIMEOUT: Duration = Duration::from_secs(20);

/// How long the sandbox daemon may take to exit after `daemon stop`.
const STOP_TIMEOUT: Duration = Duration::from_secs(20);

/// One parsed fixture containing candles.
#[derive(Debug, Deserialize)]
struct BundledFixture {
    /// Frozen candles in fixture order.
    candles: Vec<Candle>,
}

/// One timed tour step.
#[derive(Debug)]
struct Step {
    /// Stable step name reported in JSON.
    name: &'static str,
    /// Whether the step succeeded.
    ok: bool,
    /// Wall-clock duration in milliseconds.
    elapsed_ms: u64,
    /// Structured step result.
    detail: Value,
    /// Failure message when the step failed.
    error: Option<String>,
}

impl Step {
    /// Serialises the step into the camelCase report shape.
    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "ok": self.ok,
            "elapsedMs": self.elapsed_ms,
            "detail": self.detail,
            "error": self.error,
        })
    }
}

/// The isolated, paper-only workspace used by one tour run.
struct Workspace {
    root: PathBuf,
    exe: PathBuf,
    tearsheet: PathBuf,
    ledger: PathBuf,
    log_path: PathBuf,
}

impl Workspace {
    /// Creates the sandbox directories and its paper-only configuration.
    #[allow(clippy::too_many_lines)]
    fn create(args: &TourArgs) -> Result<Self, CliError> {
        let exe = std::env::current_exe().map_err(|error| {
            CliError::new(
                ErrorKind::Paths,
                format!("could not locate the running algopal binary: {error}"),
            )
        })?;
        let root = match &args.data_dir {
            Some(path) => {
                let absolute = absolute_path(path, "data_dir")?;
                if absolute.exists() {
                    let metadata = fs::metadata(&absolute).map_err(|error| {
                        CliError::new(
                            ErrorKind::Paths,
                            format!(
                                "could not inspect data directory {}: {error}",
                                absolute.display()
                            ),
                        )
                    })?;
                    if !metadata.is_dir() {
                        return Err(CliError::validation(
                            "data_dir",
                            "the tour sandbox path must be a directory",
                        ));
                    }
                    let entries = fs::read_dir(&absolute).map_err(|error| {
                        CliError::new(
                            ErrorKind::Paths,
                            format!(
                                "could not read data directory {}: {error}",
                                absolute.display()
                            ),
                        )
                    })?;
                    for entry in entries {
                        let entry = entry.map_err(|error| {
                            CliError::new(
                                ErrorKind::Paths,
                                format!(
                                    "could not inspect data directory {}: {error}",
                                    absolute.display()
                                ),
                            )
                        })?;
                        let name = entry.file_name();
                        let is_previous_tearsheet = name == "tearsheet.html"
                            && entry.file_type().is_ok_and(|kind| kind.is_file());
                        if !is_previous_tearsheet {
                            return Err(CliError::validation(
                                "data_dir",
                                "the tour sandbox directory must be empty (or hold only a previous tearsheet.html) so it cannot touch an active installation",
                            ));
                        }
                    }
                } else {
                    fs::create_dir_all(&absolute).map_err(|error| {
                        CliError::new(
                            ErrorKind::Paths,
                            format!(
                                "could not create data directory {}: {error}",
                                absolute.display()
                            ),
                        )
                    })?;
                }
                absolute
            }
            None => standalone_temp_root()?,
        };

        let mut guard = CleanupGuard::new(&root, args.keep);
        for name in ["config", "data", "cache", "logs", "run"] {
            let dir = root.join(name);
            fs::create_dir_all(&dir).map_err(|error| {
                CliError::new(
                    ErrorKind::Paths,
                    format!(
                        "could not create sandbox directory {}: {error}",
                        dir.display()
                    ),
                )
            })?;
        }

        let tearsheet = match &args.tearsheet {
            Some(path) => absolute_path(path, "tearsheet")?,
            None => root.join("tearsheet.html"),
        };
        for name in ["config", "data", "cache", "logs", "run"] {
            if tearsheet.starts_with(root.join(name)) {
                return Err(CliError::validation(
                    "tearsheet",
                    "the tearsheet must be written outside the transient sandbox directories",
                ));
            }
        }
        if let Some(parent) = tearsheet.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| {
                CliError::new(
                    ErrorKind::Paths,
                    format!(
                        "could not create tearsheet directory {}: {error}",
                        parent.display()
                    ),
                )
            })?;
        }

        let config_path = root.join("config").join("config.toml");
        fs::write(&config_path, "mode = \"paper\"\n").map_err(|error| {
            CliError::new(
                ErrorKind::Paths,
                format!(
                    "could not write sandbox configuration {}: {error}",
                    config_path.display()
                ),
            )
        })?;

        let ledger = root.join("data").join("ledger.sqlite");
        let log_path = root.join("logs").join("daemon.log");
        guard.disarm();
        Ok(Self {
            root,
            exe,
            tearsheet,
            ledger,
            log_path,
        })
    }

    /// The ledger path as a command-line argument.
    fn ledger_arg(&self) -> String {
        self.ledger.to_string_lossy().into_owned()
    }

    /// The tearsheet path as a command-line argument.
    fn tearsheet_arg(&self) -> String {
        self.tearsheet.to_string_lossy().into_owned()
    }

    /// Builds a child command with a hermetic, paper-only environment.
    fn base_command(&self, arguments: &[String]) -> Command {
        let mut command = Command::new(&self.exe);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("ALGOPAL_")
            {
                command.env_remove(&key);
            }
        }
        command
            .env(ENV_CONFIG_DIR, self.root.join("config"))
            .env(ENV_DATA_DIR, self.root.join("data"))
            .env(ENV_CACHE_DIR, self.root.join("cache"))
            .env(ENV_LOG_DIR, self.root.join("logs"))
            .env("ALGOPAL_ALERTS__DESKTOP", "false");
        #[cfg(windows)]
        command.env("LOCALAPPDATA", self.root.join("run"));
        #[cfg(unix)]
        command.env("XDG_RUNTIME_DIR", self.root.join("run"));
        command
            .current_dir(&self.root)
            .args(arguments)
            .stdin(Stdio::null());
        command
    }

    /// Runs a child command and captures its output with a timeout.
    fn run_raw(&self, arguments: &[String], timeout: Duration) -> Result<ChildResult, String> {
        let label = describe_args(arguments);
        let mut command = self.base_command(arguments);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = command
            .spawn()
            .map_err(|error| format!("could not start `algopal {label}`: {error}"))?;
        collect_output(child, timeout, &label)
    }

    /// Runs a JSON command and returns its `data` object, failing on any error.
    fn run_json(&self, arguments: &[String], timeout: Duration) -> Result<Value, String> {
        let label = describe_args(arguments);
        let result = self.run_raw(arguments, timeout)?;
        expect_json_ok(&result, &label)
    }

    /// Imports the frozen hourly dataset into the sandbox history store.
    fn seed_bundled(&self) -> Result<Value, String> {
        let fixture: BundledFixture = serde_json::from_slice(BUNDLED_DATASET)
            .map_err(|error| format!("could not parse the bundled dataset: {error}"))?;
        let first = fixture
            .candles
            .first()
            .ok_or_else(|| "the bundled dataset contains no candles".to_owned())?;
        let last = fixture
            .candles
            .last()
            .ok_or_else(|| "the bundled dataset contains no candles".to_owned())?;
        let from = date_text(first.time);
        let to = date_text(last.time);
        let mut bars = Vec::with_capacity(fixture.candles.len());
        for candle in &fixture.candles {
            let received_at = candle
                .time
                .checked_add(jiff::SignedDuration::from_hours(1))
                .map_err(|error| format!("a bundled candle timestamp is out of range: {error}"))?;
            bars.push(Bar {
                symbol: "BTC/USD".to_owned(),
                venue: ProviderId::Hyperliquid,
                timeframe: Timeframe::H1,
                open_time: candle.time,
                open: candle.open,
                high: candle.high,
                low: candle.low,
                close: candle.close,
                volume: candle.volume,
                trades: candle.trades,
                received_at,
            });
        }
        let store = HistoryStore::new(self.root.join("data").join("history"));
        let written = store
            .append(&bars)
            .map_err(|error| format!("could not seed the bundled dataset: {error}"))?;
        if written == 0 {
            return Err("the bundled dataset wrote no bars".to_owned());
        }
        Ok(json!({
            "source": "bundled",
            "symbol": "BTC/USD",
            "venue": "HYPERLIQUID",
            "timeframe": "1h",
            "bars": written,
            "from": from,
            "to": to,
            "summary": format!("seeded {written} bundled BTC/USD 1h bars ({from} to {to})"),
        }))
    }

    /// Tries a small online backfill; the caller falls back to bundled data.
    fn backfill_online(&self) -> Result<Value, String> {
        let now = Timestamp::now();
        let start = now
            .checked_sub(jiff::SignedDuration::from_hours(24))
            .map_err(|error| format!("the system clock is out of range: {error}"))?;
        let from = date_text(start);
        let to = date_text(now);
        let arguments = vec![
            "--json".to_owned(),
            "data".to_owned(),
            "backfill".to_owned(),
            "BTC/USD".to_owned(),
            "--tf".to_owned(),
            "5m".to_owned(),
            "--from".to_owned(),
            from.clone(),
            "--provider".to_owned(),
            "hyperliquid".to_owned(),
        ];
        let data = self.run_json(&arguments, BACKFILL_TIMEOUT)?;
        let count = data["count"].as_u64().unwrap_or(0);
        if count == 0 {
            return Err("online backfill returned no bars".to_owned());
        }
        Ok(json!({
            "source": "online-backfill",
            "symbol": "BTC/USD",
            "venue": "HYPERLIQUID",
            "timeframe": "5m",
            "bars": count,
            "from": from,
            "to": to,
            "summary": format!("backfilled {count} BTC/USD 5m bars from Hyperliquid for the last day ({from} to {to})"),
        }))
    }

    /// Prepares the sample data, preferring bundled data for `--offline`.
    fn prepare_dataset(&self, offline: bool) -> Result<Value, String> {
        if offline {
            return self.seed_bundled();
        }
        match self.backfill_online() {
            Ok(detail) => Ok(detail),
            Err(online_error) => {
                let mut detail = self.seed_bundled()?;
                if let Some(object) = detail.as_object_mut() {
                    object.insert("onlineFallback".to_owned(), Value::String(online_error));
                }
                Ok(detail)
            }
        }
    }

    /// Starts the sandbox paper daemon and waits until it answers status.
    fn spawn_daemon(&self) -> Result<DaemonGuard, String> {
        let log = File::create(&self.log_path).map_err(|error| {
            format!(
                "could not create daemon log {}: {error}",
                self.log_path.display()
            )
        })?;
        let errors = log.try_clone().map_err(|error| {
            format!(
                "could not prepare daemon log {}: {error}",
                self.log_path.display()
            )
        })?;
        let run_arguments = vec![
            "daemon".to_owned(),
            "run".to_owned(),
            "--store".to_owned(),
            self.ledger_arg(),
        ];
        let mut command = self.base_command(&run_arguments);
        command.stdout(log).stderr(errors);
        let child = command
            .spawn()
            .map_err(|error| format!("could not start the sandbox daemon: {error}"))?;
        let mut guard = DaemonGuard {
            child: Some(child),
            log_path: self.log_path.clone(),
        };

        let status_arguments = vec![
            "daemon".to_owned(),
            "status".to_owned(),
            "--store".to_owned(),
            self.ledger_arg(),
        ];
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let exited = guard
                .child
                .as_mut()
                .and_then(|child| match child.try_wait() {
                    Ok(Some(status)) => Some(status.to_string()),
                    _ => None,
                });
            if let Some(status) = exited {
                guard.child = None;
                return Err(format!(
                    "the sandbox daemon exited before becoming ready ({status}); log: {}",
                    log_tail(&self.log_path)
                ));
            }
            let ready = self
                .run_raw(&status_arguments, Duration::from_secs(3))
                .is_ok_and(|result| result.status.success());
            if ready {
                return Ok(guard);
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "the sandbox daemon did not become ready within {} seconds; log: {}",
                    READY_TIMEOUT.as_secs(),
                    log_tail(&self.log_path)
                ));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    /// Creates and starts one paper bot, then stops the sandbox daemon.
    fn paper_bot_step(&self) -> Result<Value, String> {
        let mut daemon = self.spawn_daemon()?;
        let create_arguments = vec![
            "--json".to_owned(),
            "bots".to_owned(),
            "create".to_owned(),
            "tour-demo".to_owned(),
            "--symbol".to_owned(),
            "BTC".to_owned(),
            "--timeframe".to_owned(),
            "1m".to_owned(),
            "--qty".to_owned(),
            "0.01".to_owned(),
            "--store".to_owned(),
            self.ledger_arg(),
        ];
        let created = self.run_json(&create_arguments, COMMAND_TIMEOUT)?;
        let id = created["bot"]["id"]
            .as_str()
            .ok_or_else(|| "bots create returned no bot id".to_owned())?
            .to_owned();

        let start_arguments = vec![
            "--json".to_owned(),
            "bots".to_owned(),
            "start".to_owned(),
            id.clone(),
            "--store".to_owned(),
            self.ledger_arg(),
        ];
        let started = self.run_json(&start_arguments, COMMAND_TIMEOUT)?;
        let state = started["bot"]["state"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if state != "running" {
            return Err(format!(
                "paper bot {id} did not enter the running state (got {state})"
            ));
        }

        let stop_arguments = vec![
            "--json".to_owned(),
            "daemon".to_owned(),
            "stop".to_owned(),
            "--store".to_owned(),
            self.ledger_arg(),
        ];
        let _stopped = self.run_json(&stop_arguments, COMMAND_TIMEOUT)?;
        daemon.wait_for_exit(STOP_TIMEOUT)?;
        Ok(json!({
            "botId": id,
            "name": "tour-demo",
            "symbol": "BTC/USD",
            "timeframe": "1m",
            "qty": "0.01",
            "state": state,
            "paperOnly": true,
            "daemonStopped": true,
            "summary": format!("paper bot {id} created and started; sandbox daemon stopped cleanly"),
        }))
    }
}

/// A child process's captured output.
struct ChildResult {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

/// A sandbox daemon child, killed if dropped before it has been reaped.
struct DaemonGuard {
    child: Option<Child>,
    log_path: PathBuf,
}

impl DaemonGuard {
    /// Waits for the child to exit after `daemon stop`.
    fn wait_for_exit(&mut self, timeout: Duration) -> Result<(), String> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return Ok(()),
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "the sandbox daemon did not exit within {} seconds; log: {}",
                        timeout.as_secs(),
                        log_tail(&self.log_path)
                    ));
                }
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("could not wait for the sandbox daemon: {error}"));
                }
            }
        }
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Removes the transient sandbox directories even on an early error return.
struct CleanupGuard {
    root: PathBuf,
    armed: bool,
}

impl CleanupGuard {
    /// Creates a guard that cleans unless the user asked to keep the sandbox.
    fn new(root: &Path, keep: bool) -> Self {
        Self {
            root: root.to_path_buf(),
            armed: !keep,
        }
    }

    /// Disarms the fallback cleanup once the explicit cleanup step has run.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = cleanup_transient(&self.root);
        }
    }
}

/// Runs the complete guided tour.
///
/// # Errors
///
/// Returns [`CliError`] when the sandbox cannot be prepared, when an option is
/// invalid, or when output cannot be written. Step failures are reported in the
/// returned [`Dispatched`] payload with exit code 2 instead of as an error.
#[allow(clippy::too_many_lines)]
pub fn run(args: &TourArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let interactive = !args.non_interactive && !out.is_json();
    let workspace = Workspace::create(args)?;
    let mut cleanup_guard = CleanupGuard::new(&workspace.root, args.keep);
    let total_started = Instant::now();

    if interactive {
        out.text("Algo Pal guided tour")?;
        if args.offline {
            out.text("Mode: offline (bundled BTC/USD 1h sample; no network, no credentials)")?;
        } else {
            out.text(
                "Mode: online backfill with bundled fallback (no credentials; local paper only)",
            )?;
        }
        out.text(&format!(
            "Sandbox: {} (isolated from your active installation)",
            workspace.root.display()
        ))?;
        out.text("Paper trading only. Nothing is sent to an exchange.")?;
    }

    let mut steps = Vec::new();
    let mut handoff = BacktestHandoff::default();
    let mut all_ok = true;

    if all_ok {
        let step = run_step(
            out,
            interactive,
            1,
            TOTAL_STEPS,
            "prepare",
            "Import the sample market data into the sandbox's local history store.",
            || workspace.prepare_dataset(args.offline),
        )?;
        all_ok = step.ok;
        steps.push(step);
    }

    if all_ok {
        let prepare = steps[0].detail.clone();
        let step = run_step(
            out,
            interactive,
            2,
            TOTAL_STEPS,
            "backtest",
            "Backtest the built-in EMA crossover strategy and its Reality Check.",
            || {
                let timeframe = prepare["timeframe"]
                    .as_str()
                    .ok_or_else(|| "prepared dataset has no timeframe".to_owned())?;
                let from = prepare["from"]
                    .as_str()
                    .ok_or_else(|| "prepared dataset has no start date".to_owned())?;
                let arguments = vec![
                    "--json".to_owned(),
                    "backtest".to_owned(),
                    "--strategy".to_owned(),
                    "ema_crossover".to_owned(),
                    "--symbol".to_owned(),
                    "BTC/USD".to_owned(),
                    "--tf".to_owned(),
                    timeframe.to_owned(),
                    "--from".to_owned(),
                    from.to_owned(),
                    "--export-html".to_owned(),
                    workspace.tearsheet_arg(),
                ];
                let data = workspace.run_json(&arguments, BACKTEST_TIMEOUT)?;
                let result = &data["result"];
                let metrics = &result["metrics"];
                let reality = data["realityCheck"].clone();
                if !reality.is_object() {
                    return Err("backtest returned no Reality Check report".to_owned());
                }
                if !data["tearsheet"].is_object() {
                    return Err("backtest did not export the HTML tearsheet".to_owned());
                }
                handoff.reality = Some(reality);
                handoff.tearsheet = Some(data["tearsheet"].clone());
                let trade_count = metrics["totalTrades"].as_u64();
                let trades = trade_count.map_or_else(
                    || metric_text(&metrics["totalTrades"]),
                    |count| count.to_string(),
                );
                let return_pct = metric_text(&metrics["totalReturnPct"]);
                let drawdown = metric_text(&metrics["maxDrawdownPct"]);
                let sharpe = metric_text(&metrics["sharpeRatio"]);
                Ok(json!({
                    "strategy": data["strategy"]["id"],
                    "symbol": data["symbol"],
                    "timeframe": data["timeframe"],
                    "venue": data["venue"],
                    "researchOnly": data["researchOnly"],
                    "candles": result["candleCount"],
                    "finalEquity": result["finalEquity"],
                    "metrics": {
                        "totalTrades": metrics["totalTrades"],
                        "totalReturnPct": metrics["totalReturnPct"],
                        "sharpeRatio": metrics["sharpeRatio"],
                        "maxDrawdownPct": metrics["maxDrawdownPct"],
                        "benchmarkBuyHoldPct": metrics["benchmarkBuyHoldPct"],
                    },
                    "summary": format!(
                        "{trades} trades, return {return_pct}%, max drawdown {drawdown}%, Sharpe {sharpe} (research only)"
                    ),
                }))
            },
        )?;
        all_ok = step.ok;
        steps.push(step);
    }

    if all_ok {
        let step = run_step(
            out,
            interactive,
            3,
            TOTAL_STEPS,
            "realityCheck",
            "Inspect the Reality Check verdict and suggested action.",
            || {
                let report = handoff
                    .reality
                    .as_ref()
                    .ok_or_else(|| "no Reality Check report was produced".to_owned())?;
                let verdict = report["verdict"].as_str().unwrap_or("UNKNOWN");
                let action = report["suggestedAction"].as_str().unwrap_or("UNKNOWN");
                let reasons = report["reasonCodes"].as_array().map_or(0, Vec::len);
                Ok(json!({
                    "verdict": verdict,
                    "suggestedAction": action,
                    "dsr": report["dsr"],
                    "pbo": report["pbo"],
                    "reasonCodes": report["reasonCodes"],
                    "summary": format!(
                        "verdict {verdict}, suggested action {action}, {reasons} flagged criteria"
                    ),
                }))
            },
        )?;
        all_ok = step.ok;
        steps.push(step);
    }

    if all_ok {
        let step = run_step(
            out,
            interactive,
            4,
            TOTAL_STEPS,
            "tearsheet",
            "Verify the exported, self-contained HTML tearsheet exists.",
            || {
                let metadata = fs::metadata(&workspace.tearsheet).map_err(|error| {
                    format!(
                        "tearsheet {} was not created: {error}",
                        workspace.tearsheet.display()
                    )
                })?;
                let size = metadata.len();
                if size == 0 {
                    return Err("the exported tearsheet is empty".to_owned());
                }
                if let Some(reported) = handoff
                    .tearsheet
                    .as_ref()
                    .and_then(|tearsheet| tearsheet["sizeBytes"].as_u64())
                    && reported != size
                {
                    return Err(format!(
                        "tearsheet size {size} does not match the backtest report ({reported})"
                    ));
                }
                let html = fs::read_to_string(&workspace.tearsheet).map_err(|error| {
                    format!(
                        "could not read tearsheet {}: {error}",
                        workspace.tearsheet.display()
                    )
                })?;
                let lower = html.to_ascii_lowercase();
                if !lower.contains("<html") || !lower.contains("</html>") {
                    return Err("the exported tearsheet is not an HTML document".to_owned());
                }
                if !lower.contains("reality") {
                    return Err("the exported tearsheet has no Reality Check section".to_owned());
                }
                Ok(json!({
                    "path": workspace.tearsheet_arg(),
                    "sizeBytes": size,
                    "containsRealityCheck": true,
                    "summary": format!("wrote {} bytes to {}", size, workspace.tearsheet.display()),
                }))
            },
        )?;
        all_ok = step.ok;
        steps.push(step);
    }

    if all_ok {
        let step = run_step(
            out,
            interactive,
            5,
            TOTAL_STEPS,
            "paperBot",
            "Start the sandbox paper daemon, create and start one paper bot, then stop it.",
            || workspace.paper_bot_step(),
        )?;
        all_ok = step.ok;
        steps.push(step);
    }

    if all_ok {
        let step = run_step(
            out,
            interactive,
            6,
            TOTAL_STEPS,
            "auditTail",
            "Read the newest audit-chain events from the sandbox ledger.",
            || {
                let arguments = vec![
                    "--json".to_owned(),
                    "audit".to_owned(),
                    "tail".to_owned(),
                    "--store".to_owned(),
                    workspace.ledger_arg(),
                    "--limit".to_owned(),
                    "5".to_owned(),
                ];
                let data = workspace.run_json(&arguments, COMMAND_TIMEOUT)?;
                let events = data["events"]
                    .as_array()
                    .cloned()
                    .ok_or_else(|| "audit tail returned no events array".to_owned())?;
                if events.is_empty() {
                    return Err("audit tail returned no events".to_owned());
                }
                let newest_kind = events
                    .last()
                    .and_then(|event| event["kind"].as_str())
                    .unwrap_or("UNKNOWN");
                Ok(json!({
                    "present": data["present"],
                    "events": events,
                    "count": events.len(),
                    "newestKind": newest_kind,
                    "summary": format!("{} audit events, newest kind {newest_kind}", events.len()),
                }))
            },
        )?;
        all_ok = step.ok;
        steps.push(step);
    }

    if all_ok {
        let step = run_step(
            out,
            interactive,
            7,
            TOTAL_STEPS,
            "auditVerify",
            "Verify the SHA-256 hash chain of the sandbox ledger.",
            || {
                let arguments = vec![
                    "--json".to_owned(),
                    "audit".to_owned(),
                    "verify".to_owned(),
                    "--store".to_owned(),
                    workspace.ledger_arg(),
                ];
                let data = workspace.run_json(&arguments, COMMAND_TIMEOUT)?;
                let present = data["present"].as_bool().unwrap_or(false);
                let intact = data["intact"].as_bool().unwrap_or(false);
                let checked = data["checked"].as_u64().unwrap_or(0);
                if !present {
                    return Err("audit verify found no ledger to verify".to_owned());
                }
                if !intact {
                    return Err(format!("audit verify found a broken hash chain ({data})"));
                }
                if checked == 0 {
                    return Err("audit verify checked no events".to_owned());
                }
                Ok(json!({
                    "present": present,
                    "intact": intact,
                    "checked": checked,
                    "head": data["head"],
                    "summary": format!("verified {checked} ledger events; hash chain intact"),
                }))
            },
        )?;
        all_ok = step.ok;
        steps.push(step);
    }

    // Cleanup always runs, including after an earlier failed step.
    let cleanup_step = run_step(
        out,
        interactive,
        8,
        TOTAL_STEPS,
        "cleanup",
        "Remove the transient sandbox data, keeping the exported tearsheet.",
        || {
            if args.keep {
                return Ok(json!({
                    "cleaned": false,
                    "kept": true,
                    "removed": [],
                    "summary": format!("sandbox kept at {}", workspace.root.display()),
                }));
            }
            let removed = cleanup_transient(&workspace.root)?;
            Ok(json!({
                "cleaned": true,
                "kept": false,
                "removed": removed,
                "summary": format!(
                    "removed {} transient sandbox directories; tearsheet kept",
                    removed.len()
                ),
            }))
        },
    )?;
    cleanup_guard.disarm();
    let cleanup_ok = cleanup_step.ok;
    steps.push(cleanup_step);

    let passed = all_ok && cleanup_ok;
    let total_ms = u64::try_from(total_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let report = build_report(args, &workspace, interactive, &steps, passed, total_ms);

    if !out.is_json() {
        if passed {
            out.text(&format!("\nTour passed in {total_ms} ms."))?;
            out.text(&format!("Tearsheet: {}", workspace.tearsheet.display()))?;
        } else {
            out.text(&format!("\nTour failed after {total_ms} ms."))?;
            if let Some(error) = report["error"].as_str() {
                out.text(&format!("Reason: {error}"))?;
            }
            if !args.keep {
                out.text(&format!("Sandbox root: {}", workspace.root.display()))?;
            }
        }
    }

    if passed {
        Ok(Dispatched::done(report))
    } else {
        Ok(Dispatched::blocked(report))
    }
}

/// Data carried from the backtest step to the Reality Check and tearsheet steps.
#[derive(Default)]
struct BacktestHandoff {
    reality: Option<Value>,
    tearsheet: Option<Value>,
}

/// Runs one timed step and prints its human summary when appropriate.
fn run_step(
    out: &mut Output,
    interactive: bool,
    index: usize,
    total: usize,
    name: &'static str,
    guide: &str,
    action: impl FnOnce() -> Result<Value, String>,
) -> Result<Step, CliError> {
    if interactive {
        out.text(&format!("\n[{index}/{total}] {name}\n  {guide}"))?;
        if std::io::stdin().is_terminal() {
            out.text("  Press Enter to continue...")?;
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
        }
    }
    let started = Instant::now();
    let result = action();
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (ok, detail, error) = match result {
        Ok(detail) => (true, detail, None),
        Err(message) => (false, Value::Null, Some(message)),
    };
    if !out.is_json() {
        if ok {
            let summary = detail["summary"].as_str().unwrap_or("");
            if summary.is_empty() {
                out.text(&format!("[{index}/{total}] {name}: ok ({elapsed_ms} ms)"))?;
            } else {
                out.text(&format!(
                    "[{index}/{total}] {name}: ok ({elapsed_ms} ms) - {summary}"
                ))?;
            }
        } else {
            let message = error.as_deref().unwrap_or("unknown error");
            out.text(&format!(
                "[{index}/{total}] {name}: FAILED ({elapsed_ms} ms) - {message}"
            ))?;
        }
    }
    Ok(Step {
        name,
        ok,
        elapsed_ms,
        detail,
        error,
    })
}

/// Builds the stable JSON data payload for the tour.
fn build_report(
    args: &TourArgs,
    workspace: &Workspace,
    interactive: bool,
    steps: &[Step],
    passed: bool,
    total_ms: u64,
) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("passed".to_owned(), Value::Bool(passed));
    map.insert(
        "mode".to_owned(),
        json!({
            "offline": args.offline,
            "nonInteractive": args.non_interactive,
            "interactive": interactive,
        }),
    );
    let cleaned = steps
        .iter()
        .find(|step| step.name == "cleanup")
        .and_then(|step| step.detail["cleaned"].as_bool())
        .unwrap_or(false);
    map.insert(
        "sandbox".to_owned(),
        json!({
            "root": workspace.root.to_string_lossy(),
            "kept": args.keep,
            "cleaned": cleaned,
        }),
    );
    let tearsheet_bytes = steps
        .iter()
        .find(|step| step.name == "tearsheet" && step.ok)
        .and_then(|step| step.detail["sizeBytes"].as_u64());
    map.insert(
        "artifacts".to_owned(),
        json!({
            "tearsheet": workspace.tearsheet.to_string_lossy(),
            "tearsheetBytes": tearsheet_bytes,
        }),
    );
    map.insert("totalDurationMs".to_owned(), json!(total_ms));

    for (step_name, key) in [
        ("prepare", "dataset"),
        ("backtest", "backtest"),
        ("realityCheck", "realityCheck"),
        ("tearsheet", "tearsheet"),
        ("paperBot", "paperBot"),
        ("auditTail", "auditTail"),
        ("auditVerify", "auditVerify"),
        ("cleanup", "cleanup"),
    ] {
        if let Some(step) = steps.iter().find(|step| step.name == step_name && step.ok) {
            map.insert(key.to_owned(), step.detail.clone());
        }
    }

    let failed_error = steps
        .iter()
        .find(|step| !step.ok)
        .and_then(|step| step.error.clone());
    map.insert(
        "error".to_owned(),
        failed_error.map_or(Value::Null, Value::String),
    );
    let steps_json: Vec<Value> = steps.iter().map(Step::to_json).collect();
    map.insert("steps".to_owned(), Value::Array(steps_json));
    Value::Object(map)
}

/// Formats a metric value for the concise human summary.
fn metric_text(value: &Value) -> String {
    value
        .as_f64()
        .map_or_else(|| "n/a".to_owned(), |number| format!("{number:.2}"))
}

/// Formats a timestamp's UTC calendar date.
fn date_text(timestamp: Timestamp) -> String {
    timestamp.to_zoned(TimeZone::UTC).date().to_string()
}

/// Returns an absolute path while preserving an already-absolute path verbatim.
fn absolute_path(path: &Path, field: &str) -> Result<PathBuf, CliError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .map_err(|error| {
            CliError::new(
                ErrorKind::Paths,
                format!("could not resolve --{field} {}: {error}", path.display()),
            )
        })
}

/// Creates a unique sandbox root under the system temporary directory.
fn standalone_temp_root() -> Result<PathBuf, CliError> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |duration| duration.as_millis());
    let pid = std::process::id();
    for attempt in 0_u32..100 {
        let name = if attempt == 0 {
            format!("algopal-tour-{pid}-{stamp}")
        } else {
            format!("algopal-tour-{pid}-{stamp}-{attempt}")
        };
        let candidate = std::env::temp_dir().join(name);
        if !candidate.exists() {
            fs::create_dir_all(&candidate).map_err(|error| {
                CliError::new(
                    ErrorKind::Paths,
                    format!(
                        "could not create tour sandbox {}: {error}",
                        candidate.display()
                    ),
                )
            })?;
            return Ok(candidate);
        }
    }
    Err(CliError::new(
        ErrorKind::Paths,
        "could not allocate a unique tour sandbox directory",
    ))
}

/// Removes the transient sandbox directories, retrying briefly on Windows
/// handles that are still closing.
fn cleanup_transient(root: &Path) -> Result<Vec<String>, String> {
    let mut removed = Vec::new();
    for name in ["config", "data", "cache", "logs", "run"] {
        let path = root.join(name);
        if !path.exists() {
            continue;
        }
        let mut last_error = None;
        for _ in 0_u8..10 {
            match fs::remove_dir_all(&path) {
                Ok(()) => {
                    removed.push(name.to_owned());
                    last_error = None;
                    break;
                }
                Err(error) => {
                    if !path.exists() {
                        removed.push(name.to_owned());
                        last_error = None;
                        break;
                    }
                    last_error = Some(error);
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
        if let Some(error) = last_error
            && path.exists()
        {
            return Err(format!("could not remove {}: {error}", path.display()));
        }
    }
    Ok(removed)
}

/// Spawns a child with piped output and enforces a wall-clock timeout.
fn collect_output(mut child: Child, timeout: Duration, label: &str) -> Result<ChildResult, String> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("could not capture stdout of `algopal {label}`"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("could not capture stderr of `algopal {label}`"))?;
    let stdout_reader = thread::spawn(move || read_all(stdout));
    let stderr_reader = thread::spawn(move || read_all(stderr));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(format!(
                        "`algopal {label}` timed out after {} seconds",
                        timeout.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(format!("could not wait for `algopal {label}`: {error}"));
            }
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(ChildResult {
        status,
        stdout,
        stderr,
    })
}

/// Reads a pipe to end, returning an empty string if reading fails.
fn read_all(mut reader: impl std::io::Read) -> String {
    let mut text = String::new();
    let _ = reader.read_to_string(&mut text);
    text
}

/// Parses a child's JSON envelope and returns its `data` object.
fn expect_json_ok(result: &ChildResult, label: &str) -> Result<Value, String> {
    if !result.status.success() {
        return Err(describe_failure(result, label));
    }
    let value: Value = serde_json::from_str(result.stdout.trim())
        .map_err(|error| format!("`algopal {label}` returned invalid JSON: {error}"))?;
    if value["schema"].as_str() != Some(CLI_SCHEMA) {
        return Err(format!(
            "`algopal {label}` returned an unexpected envelope schema"
        ));
    }
    if value["status"].as_str() != Some("ok") {
        let message = value["error"]["message"]
            .as_str()
            .unwrap_or("command did not succeed");
        return Err(format!("`algopal {label}` failed: {message}"));
    }
    Ok(value["data"].clone())
}

/// Turns a failed child result into a short, useful message.
fn describe_failure(result: &ChildResult, label: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(result.stdout.trim())
        && let Some(message) = value["error"]["message"].as_str()
    {
        return format!("`algopal {label}` failed: {message}");
    }
    let detail = if result.stderr.trim().is_empty() {
        result.stdout.trim()
    } else {
        result.stderr.trim()
    };
    let snippet: String = detail.chars().take(500).collect();
    format!("`algopal {label}` exited with {}: {snippet}", result.status)
}

/// Renders child arguments for human messages, hiding the repeated `--json`.
fn describe_args(arguments: &[String]) -> String {
    arguments
        .iter()
        .filter(|argument| argument.as_str() != "--json")
        .cloned()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Returns the last few characters of a daemon log for error messages.
fn log_tail(path: &Path) -> String {
    let Ok(text) = fs::read_to_string(path) else {
        return "(no daemon log)".to_owned();
    };
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= 400 {
        trimmed.to_owned()
    } else {
        trimmed.chars().skip(count - 400).collect()
    }
}
