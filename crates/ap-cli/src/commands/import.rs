//! `algopal import web-sqlite`: migrate custom strategies and alert rules from
//! the Quant//OS web reference's SQLite database.
//!
//! The source is opened read-only. Everything is read and checked before anything is
//! written, and an import that fails takes back what it wrote (D-187). One that is
//! killed can be repeated: it goes on where the last one ended. `--dry-run` gives
//! the same report and writes nothing.
//!
//! - **Custom strategies** are validated with the current YAML DSL parser and copied
//!   to `<data dir>/strategies/<id>.yaml`. One that is not valid refuses the import.
//! - **Alert rules** become rules of one ledger, see [`super::alert_file`]. They are
//!   off until their owner turns them on, so an import never makes a rule fire. A
//!   rule that cannot be used is quarantined with the reason.
//! - `webhookUrl` values are **never** imported or printed. They are credentials.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use ap_config::AppPaths;
use ap_core::AlertRuleId;
use ap_core::types::AlertRule;
use ap_store::backup::sha256_bytes;
use ap_store::switch::occupied;
use ap_strategy::parse_and_validate_yaml_strategy;
use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::cli::{ImportArgs, ImportCommand, ImportWebSqliteArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::alert_file::{AlertBook, AlertFile, MAX_RULES, Quarantined};
use super::alerts::{
    clamp_cooldown, normalize_symbol, parse_condition, parse_severity, parse_threshold,
    too_many_rules,
};
use super::ledger::{path_text, resolve_store_path};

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
    target: PathBuf,
    skip: bool,
}

struct AlertRow {
    id: String,
    /// The rule it becomes, or why it cannot be one.
    rule: Result<AlertRule, String>,
    had_webhook: bool,
}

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

    let ledger = resolve_store_path(args.store.as_deref())?;
    let strategies_dir = AppPaths::discover()?.data_dir.join("strategies");
    let strategies = read_strategies(&connection, source, &strategies_dir)?;
    let alerts = read_alerts(&connection, source)?;
    let file = AlertFile::beside_ledger(&ledger);
    let mut note = None;
    let counts = if args.dry_run {
        merge(&mut file.read()?, &alerts)?
    } else {
        // Nobody else changes the rules until the import is complete.
        let mut edit = file.change()?;
        let before = edit.book.clone();
        let counts = merge(&mut edit.book, &alerts)?;
        let mut placed = Placed::default();
        for row in strategies.iter().filter(|row| !row.skip) {
            placed.add(row)?;
        }
        if edit.book != before {
            note = edit.save()?;
        }
        placed.complete = true;
        counts
    };

    let skipped = strategies.iter().filter(|row| row.skip).count();
    let imported = strategies.len() - skipped;
    let warnings = warnings(&alerts);
    out.text(&format!(
        "{} {imported} custom strateg{} ({skipped} already present) and {} alert rule{} ({} already present) from {}",
        if args.dry_run { "would import" } else { "imported" },
        if imported == 1 { "y" } else { "ies" },
        counts.imported,
        if counts.imported == 1 { "" } else { "s" },
        counts.skipped,
        path_text(source)
    ))?;
    out.text(&format!(
        "alert rules: {} in the web app, {} usable, {} quarantined, {} on in {}",
        alerts.len(),
        counts.validated,
        counts.quarantined,
        counts.active,
        path_text(&ledger)
    ))?;
    if counts.imported > 0 {
        out.text(
            "imported alert rules are off; see them with `algopal alerts list` and turn one on \
             with `algopal alerts enable <ID>`",
        )?;
    }
    for warning in &warnings {
        out.text(&format!("warning: {warning}"))?;
    }
    if let Some(note) = note {
        out.text(&format!("note: {note}"))?;
    }
    let had_webhook = |row: &&AlertRow| row.rule.is_ok() && row.had_webhook;
    Ok(Dispatched::done(json!({
        "source": path_text(source),
        "dryRun": args.dry_run,
        "strategiesDir": path_text(&strategies_dir),
        "alertsFile": path_text(file.path()),
        "strategies": {
            "total": strategies.len(),
            "imported": imported,
            "skipped": skipped,
            "ids": strategies.iter().map(|row| &row.id).collect::<Vec<_>>(),
            "names": strategies.iter().map(|row| &row.name).collect::<Vec<_>>(),
            "files": strategies.iter().map(|row| path_text(&row.target)).collect::<Vec<_>>(),
        },
        "alertRules": {
            "total": alerts.len(),
            "validated": counts.validated,
            "imported": counts.imported,
            "skipped": counts.skipped,
            "quarantined": counts.quarantined,
            "active": counts.active,
            "stored": counts.stored,
            "withStrippedWebhook": alerts.iter().filter(had_webhook).count(),
        },
        "warnings": warnings,
    })))
}

/// Reads and validates every strategy, and compares it with what is there.
fn read_strategies(
    connection: &Connection,
    source: &Path,
    folder: &Path,
) -> Result<Vec<StrategyRow>, CliError> {
    let mut strategies = Vec::new();
    let mut seen_targets = BTreeSet::new();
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
        let target = folder.join(format!("{stem}.yaml"));
        let skip = match fs::read(&target) {
            Ok(existing) if existing == yaml.as_bytes() => true,
            Ok(_) => return Err(occupied_target(&target, &id)),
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
    Ok(strategies)
}

fn read_alerts(connection: &Connection, source: &Path) -> Result<Vec<AlertRow>, CliError> {
    let mut statement = connection
        .prepare("SELECT id, payload_json FROM alert_rules ORDER BY id")
        .map_err(|error| source_error(source, &error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| source_error(source, &error))?;
    let mut alerts = Vec::new();
    for row in rows {
        let (id, payload) = row.map_err(|error| source_error(source, &error))?;
        let payload: Option<Value> = serde_json::from_str(&payload).ok();
        let webhook = payload.as_ref().and_then(|it| it.get("webhookUrl"));
        alerts.push(AlertRow {
            had_webhook: webhook.is_some_and(|url| !url.is_null()),
            rule: rule_from_web(&id, payload.as_ref()),
            id,
        });
    }
    Ok(alerts)
}

/// The rule that a row of the web app becomes: the same condition, but off, without
/// its webhook, and as if it had never fired.
///
/// # Errors
///
/// Says what cannot be used. That never repeats the content, which can hold a
/// webhook URL anywhere.
fn rule_from_web(id: &str, payload: Option<&Value>) -> Result<AlertRule, String> {
    let payload = payload.ok_or("it cannot be read as JSON")?;
    let fields = payload.as_object().ok_or("it is not a JSON object")?;
    let unusable = |name: &str| format!("its {name} cannot be used");
    let text = |name: &str| fields.get(name).and_then(Value::as_str).unwrap_or_default();

    let condition = parse_condition(text("condition")).map_err(|_| unusable("condition"))?;
    let threshold = fields
        .get("threshold")
        .and_then(Value::as_number)
        .and_then(|number| exact(&number.to_string()))
        .and_then(|number| parse_threshold(condition, &number.to_string()).ok())
        .ok_or_else(|| unusable("threshold"))?;
    let created_at = fields
        .get("createdAt")
        .and_then(Value::as_i64)
        .and_then(|at| Timestamp::from_millisecond(at).ok())
        .ok_or_else(|| unusable("createdAt"))?;
    let cooldown_sec = fields
        .get("cooldownSec")
        .and_then(Value::as_u64)
        .and_then(|seconds| u32::try_from(seconds).ok())
        .ok_or_else(|| unusable("cooldownSec"))?;
    Ok(AlertRule {
        id: rule_id(id, created_at).ok_or_else(|| unusable("createdAt"))?,
        symbol: normalize_symbol(text("symbol")).map_err(|_| unusable("symbol"))?,
        condition,
        threshold,
        severity: parse_severity(text("severity")).map_err(|_| unusable("severity"))?,
        cooldown_sec: clamp_cooldown(cooldown_sec),
        webhook_url: None,
        enabled: false,
        last_triggered_at: None,
        trigger_count: 0,
        created_at,
    })
}

/// A number as JSON writes it, `65000.0` or `1e-5`, without its trailing zeros.
fn exact(number: &str) -> Option<Decimal> {
    let decimal = number
        .parse()
        .or_else(|_| Decimal::from_scientific(number))
        .ok()?;
    Some(decimal.normalize())
}

/// The identifier of an imported rule. It is always the same for the same rule of the
/// web app, which is how a later import knows it again.
fn rule_id(web_id: &str, created_at: Timestamp) -> Option<AlertRuleId> {
    let digest = sha256_bytes(format!("web-sqlite:{web_id}").as_bytes());
    // 80 bits are 20 digits.
    let random = u128::from_str_radix(digest.get(..20)?, 16).ok()?;
    AlertRuleId::from_timestamp(created_at, random).ok()
}

/// What an import does to the alert rules of a ledger.
#[derive(Debug, Default)]
struct Counts {
    /// Rules of the web app that can be used.
    validated: usize,
    /// Those that are new here.
    imported: usize,
    /// Those that were here before.
    skipped: usize,
    /// Rules of the web app that cannot be used.
    quarantined: usize,
    /// Rules of the web app that are on here. Only the owner can have done that.
    active: usize,
    /// Rules that the ledger has now, wherever they come from.
    stored: usize,
}

/// Adds the rules to `book`. One that is there already stays as it is.
fn merge(book: &mut AlertBook, alerts: &[AlertRow]) -> Result<Counts, CliError> {
    let mut counts = Counts::default();
    for row in alerts {
        let known = book.quarantined.iter().position(|it| it.id == row.id);
        match &row.rule {
            Ok(rule) => {
                counts.validated += 1;
                if let Some(index) = known {
                    book.quarantined.remove(index);
                }
                if let Some(present) = book.rules.iter().find(|it| it.id == rule.id) {
                    counts.skipped += 1;
                    counts.active += usize::from(present.enabled);
                } else {
                    counts.imported += 1;
                    book.rules.push(rule.clone());
                }
            }
            Err(reason) => {
                counts.quarantined += 1;
                let entry = Quarantined {
                    id: row.id.clone(),
                    reason: reason.clone(),
                };
                match known {
                    Some(index) => book.quarantined[index] = entry,
                    None => book.quarantined.push(entry),
                }
            }
        }
    }
    if book.rules.len().max(book.quarantined.len()) > MAX_RULES {
        return Err(too_many_rules());
    }
    counts.stored = book.rules.len();
    Ok(counts)
}

/// The strategy files that an import has written. They go again when it is dropped
/// before it is complete.
#[derive(Debug, Default)]
struct Placed {
    files: Vec<PathBuf>,
    complete: bool,
}

impl Placed {
    /// Writes one strategy. Its name only ever shows a whole file.
    fn add(&mut self, row: &StrategyRow) -> Result<(), CliError> {
        let folder = row.target.parent().unwrap_or(&row.target);
        fs::create_dir_all(folder).map_err(|error| io_error(folder, &error))?;
        let temporary = row.target.with_extension("yaml.importing");
        let written = File::create(&temporary)
            .and_then(|mut file| {
                file.write_all(row.yaml.as_bytes())?;
                file.sync_all()
            })
            .map_err(|error| io_error(&temporary, &error))
            .and_then(|()| {
                // Another program can have made one since it was compared.
                if occupied(&row.target) {
                    return Err(occupied_target(&row.target, &row.id));
                }
                fs::rename(&temporary, &row.target).map_err(|error| io_error(&row.target, &error))
            });
        if written.is_ok() {
            self.files.push(row.target.clone());
        } else {
            let _ = fs::remove_file(&temporary);
        }
        written
    }
}

impl Drop for Placed {
    fn drop(&mut self) {
        if !self.complete {
            for path in &self.files {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// What the owner has to know about the rules, or to do for them.
fn warnings(alerts: &[AlertRow]) -> Vec<String> {
    let mut warnings = Vec::new();
    let without: Vec<&str> = alerts
        .iter()
        .filter(|row| row.rule.is_ok() && row.had_webhook)
        .map(|row| row.id.as_str())
        .collect();
    if !without.is_empty() {
        warnings.push(format!(
            "webhook URLs were not imported for alert rule(s) {}; store the URL in the OS keyring \
             and add the rule again with `algopal alerts add ... --webhook-ref keyring:<name>`",
            without.join(", ")
        ));
    }
    for row in alerts {
        if let Err(reason) = &row.rule {
            warnings.push(format!("alert rule {} is quarantined: {reason}", row.id));
        }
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

fn occupied_target(target: &Path, id: &str) -> CliError {
    CliError::validation(
        "strategies",
        format!(
            "{} already exists with different content; move it aside before importing strategy {id}",
            path_text(target)
        ),
    )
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
