//! `algopal doctor`: system, configuration, ledger, token, daemon and clock checks.
//!
//! One read-only pass over what an operator needs before trusting a machine to
//! run a paper-trading daemon: free disk and memory, the ledger's schema and
//! audit hash chain, orphaned IPC key files, the live daemon's own health, and
//! (with `--online`) the system clock against an exchange time endpoint.
//!
//! The command never prints secret material: environment overrides appear as
//! variable names without values, IPC key files are listed by path only and
//! their contents are never read, and the clock probe sends no credentials.
//! `--json` follows the stable `algopal.cli.v1` envelope; its `data` object
//! carries a golden key set that monitoring may rely on.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ap_api::ipc::{self, Endpoint};
use ap_config::{AppPaths, load};
use ap_store::{EventStore, SCHEMA_VERSION};
use serde_json::{Value, json};

use crate::PHASE;
use crate::cli::DoctorArgs;
use crate::error::CliError;
use crate::output::{Outcome, Output};

use super::ledger::{now_ms, path_text, resolve_store_path};
use super::sysinfo;

/// Public exchange time endpoint used by `--online` when `--time-url` is absent.
pub const DEFAULT_TIME_URL: &str = "https://api.exchange.coinbase.com/time";

/// Free disk below this warns; below [`DISK_FAIL_BYTES`] fails.
const DISK_WARN_BYTES: u64 = 1 << 30;

/// Free disk below this fails a check.
const DISK_FAIL_BYTES: u64 = 100 << 20;

/// Available memory below this warns; below [`MEMORY_FAIL_BYTES`] fails.
const MEMORY_WARN_BYTES: u64 = 256 << 20;

/// Available memory below this fails a check.
const MEMORY_FAIL_BYTES: u64 = 64 << 20;

/// Clock skew beyond this many milliseconds warns.
const CLOCK_WARN_MS: i64 = 5_000;

/// How many orphaned key paths the document lists; the count covers the rest.
const ORPHAN_SAMPLE: usize = 8;

/// Network patience for one online clock probe.
const CLOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// Run the doctor and print either a checklist or the JSON document.
///
/// # Errors
///
/// Returns a configuration error when the OS cannot name the app directories
/// or when `--store` is not a usable ledger path.
#[allow(clippy::too_many_lines)]
pub async fn run(args: &DoctorArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let paths = AppPaths::discover()?;
    let config_file = paths.config_file();
    let config = load(&paths);
    let config_valid = config.is_ok();
    let config_error = config.err().map(|error| error.to_string());
    let store_path = resolve_store_path(args.store.as_deref())?;
    let endpoint = Endpoint::for_store(&store_path);
    let live = ipc::is_live(&endpoint);

    let mut checks: Vec<Value> = Vec::new();
    let note = |checks: &mut Vec<Value>, name: &str, status: &'static str, detail: String| {
        checks.push(json!({ "name": name, "status": status, "detail": detail }));
    };

    // Configuration.
    if config_valid {
        note(
            &mut checks,
            "config",
            "ok",
            format!("{} is valid", path_text(&config_file)),
        );
    } else {
        note(
            &mut checks,
            "config",
            "fail",
            format!(
                "{} is not valid: {}",
                path_text(&config_file),
                config_error.as_deref().unwrap_or("unknown error")
            ),
        );
    }

    // Ledger: size, schema version and audit hash chain.
    let exists = store_path.is_file();
    let database_bytes = file_size(&store_path);
    let wal_bytes = file_size(&sibling(&store_path, "-wal"));
    let mut schema_version = None;
    let mut chain_checked = None;
    let mut chain_intact = None;
    let (store_status, store_detail) = if exists {
        match ap_store::schema_version(&store_path) {
            Ok(version) => {
                schema_version = Some(version);
                if version == SCHEMA_VERSION {
                    scan_ledger(&store_path, &mut chain_checked, &mut chain_intact)
                } else {
                    (
                        "fail",
                        format!(
                            "ledger schema v{version}, expected v{SCHEMA_VERSION}; run `algopal store migrate`"
                        ),
                    )
                }
            }
            Err(error) => ("fail", format!("ledger is unreadable: {error}")),
        }
    } else {
        ("ok", format!("no ledger yet at {}", path_text(&store_path)))
    };
    note(&mut checks, "store", store_status, store_detail);

    // Free disk where the ledger lives.
    let (disk_free, disk_total) = match probe_disk(&store_path) {
        Some((free, total)) => (Some(free), Some(total)),
        None => (None, None),
    };
    match disk_free {
        Some(free) if free < DISK_FAIL_BYTES => note(
            &mut checks,
            "disk",
            "fail",
            format!("only {} free where the ledger lives", size_text(free)),
        ),
        Some(free) if free < DISK_WARN_BYTES => note(
            &mut checks,
            "disk",
            "warn",
            format!(
                "{} free (want at least {})",
                size_text(free),
                size_text(DISK_WARN_BYTES)
            ),
        ),
        Some(free) => note(
            &mut checks,
            "disk",
            "ok",
            format!(
                "{} free of {}",
                size_text(free),
                disk_total.map_or_else(|| "?".to_owned(), size_text)
            ),
        ),
        None => note(
            &mut checks,
            "disk",
            "ok",
            "free disk space is not available on this host".to_owned(),
        ),
    }

    // Available physical memory.
    let (memory_total, memory_available) = match sysinfo::memory() {
        Some((total, available)) => (Some(total), Some(available)),
        None => (None, None),
    };
    match memory_available {
        Some(available) if available < MEMORY_FAIL_BYTES => note(
            &mut checks,
            "memory",
            "fail",
            format!("only {} memory available", size_text(available)),
        ),
        Some(available) if available < MEMORY_WARN_BYTES => note(
            &mut checks,
            "memory",
            "warn",
            format!(
                "{} memory available (want at least {})",
                size_text(available),
                size_text(MEMORY_WARN_BYTES)
            ),
        ),
        Some(available) => note(
            &mut checks,
            "memory",
            "ok",
            format!(
                "{} available of {}",
                size_text(available),
                memory_total.map_or_else(|| "?".to_owned(), size_text)
            ),
        ),
        None => note(
            &mut checks,
            "memory",
            "ok",
            "available memory is not reported on this host".to_owned(),
        ),
    }

    // Orphaned IPC key files: listed by path (bounded), never read.
    let removed_tokens = if args.clean_tokens {
        ipc::remove_orphaned_app_tokens(&endpoint)
    } else {
        0
    };
    let orphaned_all = ipc::orphaned_app_tokens(&endpoint);
    let orphaned_count = orphaned_all.len();
    let orphaned: Vec<String> = orphaned_all
        .iter()
        .take(ORPHAN_SAMPLE)
        .map(|path| path_text(path))
        .collect();
    if orphaned_count == 0 {
        if removed_tokens > 0 {
            note(
                &mut checks,
                "tokens",
                "ok",
                format!("removed {removed_tokens} orphaned .app.token file(s)"),
            );
        } else {
            note(
                &mut checks,
                "tokens",
                "ok",
                "no orphaned .app.token files".to_owned(),
            );
        }
    } else {
        let listed = if orphaned_count > ORPHAN_SAMPLE {
            format!(" (first {ORPHAN_SAMPLE} listed in --json)")
        } else {
            String::new()
        };
        let verb = if args.clean_tokens {
            format!(
                "removed {removed_tokens} orphaned .app.token file(s); {orphaned_count} still present"
            )
        } else {
            format!(
                "{orphaned_count} orphaned .app.token file(s) with no live daemon; safe to remove with `algopal doctor --clean-tokens`"
            )
        };
        note(&mut checks, "tokens", "warn", format!("{verb}{listed}"));
    }

    // The daemon owning this ledger, if any.
    let daemon = if live {
        let view = daemon_view(&endpoint);
        if view.is_some() {
            note(
                &mut checks,
                "daemon",
                "ok",
                format!("a daemon is answering on {}", endpoint.as_str()),
            );
        } else {
            note(
                &mut checks,
                "daemon",
                "warn",
                format!(
                    "a process owns {} but did not answer a health request",
                    endpoint.as_str()
                ),
            );
        }
        view
    } else {
        note(
            &mut checks,
            "daemon",
            "ok",
            "no daemon is running for this ledger".to_owned(),
        );
        None
    };
    let feed_lag_s = daemon.as_ref().and_then(|view| view["feedLagS"].as_f64());
    let http_429_count = daemon
        .as_ref()
        .and_then(|view| view["http429Count"].as_u64())
        .unwrap_or(0);

    // The system clock, when asked to go online.
    let (clock_skew_ms, clock_source) = if args.online {
        let url = args.time_url.as_deref().unwrap_or(DEFAULT_TIME_URL);
        match clock_skew(url).await {
            Ok(skew) => {
                let status = if skew.abs() > CLOCK_WARN_MS {
                    "warn"
                } else {
                    "ok"
                };
                note(
                    &mut checks,
                    "clock",
                    status,
                    format!("clock differs from {url} by {skew} ms"),
                );
                (Some(skew), url.to_owned())
            }
            Err(error) => {
                note(
                    &mut checks,
                    "clock",
                    "warn",
                    format!("clock check against {url} failed: {error}"),
                );
                (None, url.to_owned())
            }
        }
    } else {
        note(
            &mut checks,
            "clock",
            "ok",
            "not checked (pass --online to compare with an exchange clock)".to_owned(),
        );
        (None, "offline".to_owned())
    };

    let ok = !checks
        .iter()
        .any(|entry| entry["status"].as_str() == Some("fail"));
    let data = json!({
        "schemaVersion": 1,
        "ok": ok,
        "version": env!("CARGO_PKG_VERSION"),
        "phase": PHASE,
        "config": {
            "path": path_text(&config_file),
            "valid": config_valid,
            "error": config_error,
        },
        "store": {
            "path": path_text(&store_path),
            "exists": exists,
            "databaseBytes": database_bytes,
            "walBytes": wal_bytes,
            "schemaVersion": schema_version,
            "chainChecked": chain_checked,
            "chainIntact": chain_intact,
        },
        "disk": { "freeBytes": disk_free, "totalBytes": disk_total },
        "memory": { "availableBytes": memory_available, "totalBytes": memory_total },
        "rssBytes": sysinfo::own_rss_bytes(),
        "clockSkewMs": clock_skew_ms,
        "clockSource": clock_source,
        "feedLagS": feed_lag_s,
        "http429Count": http_429_count,
        "tokens": {
            "orphanedCount": orphaned_count,
            "orphaned": orphaned,
            "removed": removed_tokens,
        },
        "envOverrides": env_overrides(),
        "daemon": daemon,
        "checks": checks,
    });

    out.text(&format!(
        "algopal doctor {}  phase {}",
        env!("CARGO_PKG_VERSION"),
        PHASE
    ))?;
    for entry in data["checks"].as_array().into_iter().flatten() {
        out.text(&format!(
            "{:<4} {:<7} {}",
            entry["status"].as_str().unwrap_or("?"),
            entry["name"].as_str().unwrap_or("?"),
            entry["detail"].as_str().unwrap_or("")
        ))?;
    }
    let failing = checks
        .iter()
        .filter(|entry| entry["status"].as_str() == Some("fail"))
        .count();
    if ok {
        out.text("everything checked is healthy")?;
    } else {
        out.text(&format!("{failing} check(s) failed"))?;
    }
    Ok(Outcome::Done { data })
}

/// Scans the hash chain of a schema-v3 ledger, filling the chain fields.
fn scan_ledger(
    store_path: &Path,
    chain_checked: &mut Option<u64>,
    chain_intact: &mut Option<bool>,
) -> (&'static str, String) {
    let store = match EventStore::open(store_path) {
        Ok(store) => store,
        Err(error) => return ("fail", format!("ledger cannot be opened: {error}")),
    };
    match store.verify() {
        Ok(report) => {
            *chain_checked = Some(report.checked);
            *chain_intact = Some(report.is_intact());
            if let Some(broken) = report.first_break {
                (
                    "fail",
                    format!(
                        "audit chain breaks at seq {}; run `algopal audit verify`",
                        broken.seq
                    ),
                )
            } else {
                (
                    "ok",
                    format!(
                        "ledger intact: schema v{}, {} event(s) verified",
                        SCHEMA_VERSION, report.checked
                    ),
                )
            }
        }
        Err(error) => ("fail", format!("audit chain cannot be verified: {error}")),
    }
}

/// Reads the live daemon's health, risk state and resting orders into one view.
fn daemon_view(endpoint: &Endpoint) -> Option<Value> {
    let health = ipc::call_blocking(endpoint, "system.health", &json!({})).ok()?;
    let risk = ipc::call_blocking(endpoint, "risk.status", &json!({})).ok()?;
    let orders = ipc::call_blocking(endpoint, "account.orders", &json!({ "all": false })).ok()?;
    let now = now_ms().as_millisecond();
    let pid = health["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok());
    let started_at = health["startedAt"].as_i64();
    let heartbeat_at = health["heartbeatAt"].as_i64().or(started_at).unwrap_or(now);
    Some(json!({
        "pid": pid,
        "uptimeMs": started_at.map_or(0, |at| now.saturating_sub(at)),
        "heartbeatAgeMs": now.saturating_sub(heartbeat_at),
        "killSwitch": risk["killSwitch"].as_str().unwrap_or("unknown"),
        "openOrders": orders["data"]["orders"].as_array().map_or(0, Vec::len),
        "rssBytes": pid.and_then(sysinfo::rss_bytes),
        "pumps": health["pumps"],
        "feed": health["feed"],
        "feedLagS": health["feedLagS"],
        "http429Count": health["http429Count"],
    }))
}

/// Compares the local clock to a JSON time endpoint; positive means local is ahead.
///
/// The endpoint answers `{"epoch": seconds}` (Coinbase exchange time) or
/// `{"serverTimeMs": milliseconds}`. No credentials are sent.
async fn clock_skew(url: &str) -> Result<i64, String> {
    let client = reqwest::Client::builder()
        .timeout(CLOCK_TIMEOUT)
        .build()
        .map_err(|error| error.to_string())?;
    let response = client
        .get(url)
        .header("User-Agent", concat!("algopal/", env!("CARGO_PKG_VERSION")))
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    let body: Value = response.json().await.map_err(|error| error.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    let server_ms = if let Some(epoch) = body["epoch"].as_f64() {
        #[allow(clippy::cast_possible_truncation)]
        let millis = (epoch * 1_000.0).round() as i64;
        millis
    } else if let Some(millis) = body["serverTimeMs"].as_i64() {
        millis
    } else {
        return Err("reply has neither `epoch` nor `serverTimeMs`".to_owned());
    };
    Ok(now_ms().as_millisecond().saturating_sub(server_ms))
}

/// Names of `ALGOPAL_*` environment variables set for this process, sorted.
///
/// Values are deliberately left out: environment overrides can carry API keys
/// and the doctor's output is meant to be pasted into issues and runbooks.
fn env_overrides() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _value)| name.into_string().ok())
        .filter(|name| name.starts_with("ALGOPAL_"))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Probes the filesystem holding `path`, walking up to the nearest existing ancestor.
/// A disk is found by its full path, so a relative one is completed first.
fn probe_disk(path: &Path) -> Option<(u64, u64)> {
    let path = std::path::absolute(path).ok()?;
    let mut probe = path.parent().unwrap_or(&path);
    loop {
        if probe.exists() {
            return sysinfo::disk_space(probe);
        }
        probe = probe.parent()?;
    }
}

/// Size of a file in bytes, or zero when it is missing.
fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

/// `path` with `suffix` appended to its file name, such as a `-wal` sibling.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Human byte size with one decimal, such as `1.5 GiB`.
fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut unit = 0_usize;
    let mut scale = 1_u128;
    while unit + 1 < UNITS.len() && u128::from(bytes) >= scale * 1024 {
        scale *= 1024;
        unit += 1;
    }
    if unit == 0 {
        return format!("{bytes} B");
    }
    let tenths = (u128::from(bytes) * 10 + scale / 2) / scale;
    format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[unit])
}
