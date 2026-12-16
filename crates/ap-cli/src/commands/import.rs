//! `algopal import web-sqlite`: migrate custom strategies and alert rules from
//! the Quant//OS web reference's SQLite database.
//!
//! The source is opened read-only. Custom strategies are validated with the
//! current YAML DSL parser before anything is written, then copied to
//! `<data dir>/strategies/<id>.yaml`. Alert rules are merged into
//! `<data dir>/alerts/imported.json`; `webhookUrl` values are **never**
//! imported or printed — they belong in the OS keyring.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use ap_config::AppPaths;
use ap_strategy::parse_and_validate_yaml_strategy;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

use crate::cli::{ImportArgs, ImportCommand, ImportWebSqliteArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::ledger::path_text;

/// Run `import web-sqlite`.
///
/// # Errors
///
/// Returns a [`CliError`] when the source is unreadable or lacks the expected
/// tables, a custom strategy fails DSL validation, or a destination cannot be
/// written.
pub fn run(args: &ImportArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        ImportCommand::WebSqlite(args) => web_sqlite(args, out),
    }
}

struct StrategyRow {
    id: String,
    name: String,
    yaml: String,
    target: std::path::PathBuf,
    skip: bool,
}

struct AlertRow {
    id: String,
    payload: Value,
    stripped_webhook: bool,
    unreadable_payload: bool,
}

#[allow(clippy::too_many_lines)]
fn web_sqlite(args: &ImportWebSqliteArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let source = &args.path;
    if !source.is_file() {
        return Err(CliError::validation(
            "path",
            format!("{} is not a file", path_text(source)),
        ));
    }
    let connection = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| source_error(source, &error))?;
    ensure_table(&connection, source, "custom_strategies")?;
    ensure_table(&connection, source, "alert_rules")?;

    let paths = AppPaths::discover()?;
    let strategies_dir = paths.data_dir.join("strategies");
    let alerts_file = paths.data_dir.join("alerts").join("imported.json");

    // ---- Preflight: read, validate, compare, and plan everything before
    // any destination file is touched. ------------------------------------
    let mut strategies = Vec::new();
    let mut seen_targets = BTreeSet::new();
    {
        let mut statement = connection
            .prepare("SELECT id, name, yaml_source FROM custom_strategies ORDER BY id")
            .map_err(|error| source_error(source, &error))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| source_error(source, &error))?;
        for row in rows {
            let (id, name, yaml) = row.map_err(|error| source_error(source, &error))?;
            let parsed = parse_and_validate_yaml_strategy(&yaml);
            if !parsed.valid {
                let details = parsed
                    .errors
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(CliError::validation(
                    "strategies",
                    format!("custom strategy {id} is not valid DSL: {details}"),
                ));
            }
            let stem = safe_stem(&id).ok_or_else(|| {
                CliError::validation(
                    "strategies",
                    format!("custom strategy id {id:?} is unusable"),
                )
            })?;
            if !seen_targets.insert(stem.clone()) {
                return Err(CliError::validation(
                    "strategies",
                    format!("two custom strategies map to the same file name {stem:?}"),
                ));
            }
            let target = strategies_dir.join(format!("{stem}.yaml"));
            let skip = match fs::read(&target) {
                Ok(existing) => {
                    if existing == yaml.as_bytes() {
                        true
                    } else {
                        return Err(CliError::validation(
                            "strategies",
                            format!(
                                "{} already exists with different content; move it aside before importing strategy {id}",
                                path_text(&target)
                            ),
                        ));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => {
                    return Err(CliError::new(
                        ErrorKind::Config,
                        format!("cannot read {}: {error}", path_text(&target)),
                    ));
                }
            };
            strategies.push(StrategyRow {
                id,
                name,
                yaml,
                target,
                skip,
            });
        }
    }

    let mut alerts = Vec::new();
    {
        let mut statement = connection
            .prepare("SELECT id, payload_json FROM alert_rules ORDER BY id")
            .map_err(|error| source_error(source, &error))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| source_error(source, &error))?;
        for row in rows {
            let (id, raw_payload) = row.map_err(|error| source_error(source, &error))?;
            match serde_json::from_str::<Value>(&raw_payload) {
                Ok(Value::Object(mut object)) => {
                    let stripped_webhook = object.remove("webhookUrl").is_some();
                    if stripped_webhook {
                        let _ = object.insert("webhookNeedsKeyring".to_owned(), Value::Bool(true));
                    }
                    let _ = object
                        .entry("id".to_owned())
                        .or_insert_with(|| Value::String(id.clone()));
                    alerts.push(AlertRow {
                        id,
                        payload: Value::Object(object),
                        stripped_webhook,
                        unreadable_payload: false,
                    });
                }
                _ => {
                    alerts.push(AlertRow {
                        id: id.clone(),
                        payload: json!({
                            "id": id,
                            "importedFrom": "web-sqlite",
                            "webhookNeedsKeyring": true,
                        }),
                        stripped_webhook: false,
                        unreadable_payload: true,
                    });
                }
            }
        }
    }

    // ---- Commit: write only after every row passed preflight. -------------
    fs::create_dir_all(&strategies_dir).map_err(|error| io_error(&strategies_dir, &error))?;
    let mut strategies_imported = 0_usize;
    let mut strategies_skipped = 0_usize;
    for row in &strategies {
        if row.skip {
            strategies_skipped += 1;
        } else {
            fs::write(&row.target, row.yaml.as_bytes())
                .map_err(|error| io_error(&row.target, &error))?;
            strategies_imported += 1;
        }
    }

    let mut existing_alerts: Vec<Value> = match fs::read(&alerts_file) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            CliError::validation(
                "alerts",
                format!("{} is not a JSON array: {error}", path_text(&alerts_file)),
            )
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(io_error(&alerts_file, &error)),
    };
    if !existing_alerts.is_empty() && !existing_alerts.iter().all(Value::is_object) {
        return Err(CliError::validation(
            "alerts",
            format!(
                "{} must contain alert rule objects",
                path_text(&alerts_file)
            ),
        ));
    }
    let warnings = build_warnings(&alerts, &alerts_file);
    let stripped_webhooks = alerts.iter().filter(|row| row.stripped_webhook).count();
    let alert_total = alerts.len();
    let mut existing_ids: BTreeSet<String> = existing_alerts
        .iter()
        .filter_map(|value| value.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let mut alerts_imported = 0_usize;
    let mut alerts_skipped = 0_usize;
    for row in alerts {
        if existing_ids.insert(row.id.clone()) {
            existing_alerts.push(row.payload);
            alerts_imported += 1;
        } else {
            alerts_skipped += 1;
        }
    }
    if alerts_imported > 0 || !alerts_file.exists() {
        if let Some(parent) = alerts_file.parent() {
            fs::create_dir_all(parent).map_err(|error| io_error(parent, &error))?;
        }
        let bytes = serde_json::to_vec_pretty(&existing_alerts)
            .map_err(|error| CliError::new(ErrorKind::Config, error.to_string()))?;
        fs::write(&alerts_file, bytes).map_err(|error| io_error(&alerts_file, &error))?;
    }

    let strategy_files: Vec<String> = strategies
        .iter()
        .map(|row| path_text(&row.target))
        .collect();
    out.text(&format!(
        "imported {} custom strateg{} ({} already present) and {} alert rule{} ({} already present) from {}",
        strategies_imported,
        if strategies_imported == 1 { "y" } else { "ies" },
        strategies_skipped,
        alerts_imported,
        if alerts_imported == 1 { "" } else { "s" },
        alerts_skipped,
        path_text(source)
    ))?;
    for warning in &warnings {
        out.text(&format!("warning: {warning}"))?;
    }
    Ok(Dispatched::done(json!({
        "source": path_text(source),
        "strategiesDir": path_text(&strategies_dir),
        "alertsFile": path_text(&alerts_file),
        "strategies": {
            "total": strategies.len(),
            "imported": strategies_imported,
            "skipped": strategies_skipped,
            "ids": strategies.iter().map(|row| &row.id).collect::<Vec<_>>(),
            "names": strategies.iter().map(|row| &row.name).collect::<Vec<_>>(),
            "files": strategy_files,
        },
        "alertRules": {
            "total": alert_total,
            "imported": alerts_imported,
            "skipped": alerts_skipped,
            "stored": existing_alerts.len(),
            "withStrippedWebhook": stripped_webhooks,
        },
        "warnings": warnings,
    })))
}

/// Report alerts whose payloads needed repair instead of silently dropping the
/// facts. Never includes payload text, because payloads may hold webhook URLs.
fn build_warnings(alerts: &[AlertRow], alerts_file: &Path) -> Vec<String> {
    let mut warnings = Vec::new();
    let stripped: Vec<&str> = alerts
        .iter()
        .filter(|row| row.stripped_webhook)
        .map(|row| row.id.as_str())
        .collect();
    if !stripped.is_empty() {
        warnings.push(format!(
            "webhook URLs were not imported for alert rule(s) {}; re-enter them in the OS keyring",
            stripped.join(", ")
        ));
    }
    let unreadable: Vec<&str> = alerts
        .iter()
        .filter(|row| row.unreadable_payload)
        .map(|row| row.id.as_str())
        .collect();
    if !unreadable.is_empty() {
        warnings.push(format!(
            "alert rule(s) {} had unreadable payloads; only their ids were kept in {}",
            unreadable.join(", "),
            path_text(alerts_file)
        ));
    }
    warnings
}

fn ensure_table(connection: &Connection, source: &Path, table: &str) -> Result<(), CliError> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [table],
            |row| row.get(0),
        )
        .map_err(|error| source_error(source, &error))?;
    if exists {
        return Ok(());
    }
    Err(CliError::validation(
        "path",
        format!(
            "{} has no {table} table; it does not look like a Quant//OS web SQLite database",
            path_text(source)
        ),
    ))
}

fn safe_stem(id: &str) -> Option<String> {
    if id.is_empty() || id.len() > 96 {
        return None;
    }
    if id
        .chars()
        .any(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-')))
    {
        return None;
    }
    Some(id.to_owned())
}

fn source_error(source: &Path, error: &impl std::fmt::Display) -> CliError {
    CliError::validation(
        "path",
        format!("cannot read {}: {error}", path_text(source)),
    )
}

fn io_error(path: &Path, error: &std::io::Error) -> CliError {
    CliError::new(
        ErrorKind::Config,
        format!("cannot write {}: {error}", path_text(path)),
    )
}
