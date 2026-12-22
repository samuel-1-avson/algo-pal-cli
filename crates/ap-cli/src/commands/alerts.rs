//! `algopal alerts ...`: price alert rules, triggered events and their storage.
//!
//! Rules live in `<data dir>/alerts/rules.json` as `AlertRule` records; events
//! live beside them in `<data dir>/alerts/events.json`. The daemon owns
//! evaluation and webhook delivery (it holds a lock per data directory), while
//! these commands edit rules and read events. No command here places an order.
//!
//! A rule stores only a webhook *secret reference* (`env:NAME` or
//! `keyring:name`), never a URL and never a secret value. Outputs therefore
//! carry `webhookConfigured` and never the destination.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ap_api::AlertView;
use ap_core::AlertRuleId;
use ap_core::enums::AlertConditionType;
use ap_core::types::AlertRule;
use ap_engine::alerts::{
    AlertEvent, Evaluation, Observation, RsiTracker, condition_from_str, condition_wire,
    delivery_status, evaluate_periodic, payload_for_host, severity_from_str, severity_wire,
    validate_webhook_destination,
};
use jiff::Timestamp;
use rust_decimal::Decimal;
use secrecy::ExposeSecret;
use serde_json::{Value, json};

use crate::cli::{AlertCommand, AlertsAddArgs, AlertsArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Outcome;
use super::ledger::{LedgerContext, now_ms, path_text};

/// Default cooldown for a new rule, in seconds.
const DEFAULT_COOLDOWN_SEC: u32 = 300;
/// Smallest allowed cooldown, in seconds.
const MIN_COOLDOWN_SEC: u32 = 30;
/// Largest allowed cooldown, in seconds (one day).
const MAX_COOLDOWN_SEC: u32 = 86_400;
/// Largest number of events a single query returns.
const MAX_EVENT_LIMIT: usize = 1_000;

/// Run an `alerts` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] for invalid input, an unknown rule id, or unreadable
/// or corrupt alert files.
pub fn run(args: &AlertsArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let directory = alerts_dir(&context);
    let outcome = match &args.command {
        AlertCommand::List => list(&directory, out)?,
        AlertCommand::Add(args) => add(&directory, args, out)?,
        AlertCommand::Enable(args) => set_enabled(&directory, &args.id, true, out)?,
        AlertCommand::Disable(args) => set_enabled(&directory, &args.id, false, out)?,
        AlertCommand::Remove(args) => remove(&directory, &args.id, out)?,
        AlertCommand::Events(args) => events(&directory, args.limit, out)?,
    };
    Ok(outcome)
}

/// Directory that holds `rules.json` and `events.json`, beside the ledger.
pub(super) fn alerts_dir(context: &LedgerContext) -> PathBuf {
    alerts_beside(&context.store_path)
}

/// The alert directory of the ledger at `store`.
pub(super) fn alerts_beside(store: &Path) -> PathBuf {
    store
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("alerts")
}

/// Loads persisted rules, treating a missing file as no rules.
pub(super) fn load_rules(directory: &Path) -> Result<Vec<AlertRule>, CliError> {
    let path = directory.join("rules.json");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let body = std::fs::read_to_string(&path).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("could not read alert rules {}: {error}", path_text(&path)),
        )
    })?;
    let mut values: Value = serde_json::from_str(&body).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("could not parse alert rules {}: {error}", path_text(&path)),
        )
    })?;
    if let Some(rules) = values.as_array_mut() {
        for rule in rules {
            if let Some(object) = rule.as_object_mut()
                && let Some(reference) = object.remove("webhookRef")
            {
                object.insert("webhookUrl".to_owned(), reference);
            }
        }
    }
    serde_json::from_value(values).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("could not parse alert rules {}: {error}", path_text(&path)),
        )
    })
}

/// Writes `rules.json` through a temporary file and rename.
///
/// The stored document names the destination field `webhookRef` so the file
/// makes clear that the value is a secret reference rather than a URL.
pub(super) fn write_rules(directory: &Path, rules: &[AlertRule]) -> Result<(), CliError> {
    let mut values = serde_json::to_value(rules).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("could not serialize alert rules: {error}"),
        )
    })?;
    if let Some(entries) = values.as_array_mut() {
        for entry in entries {
            if let Some(object) = entry.as_object_mut()
                && let Some(reference) = object.remove("webhookUrl")
            {
                object.insert("webhookRef".to_owned(), reference);
            }
        }
    }
    write_json_atomic(&directory.join("rules.json"), &values)
}

/// Loads persisted events, treating a missing file as no events.
pub(super) fn load_events(directory: &Path) -> Result<Vec<AlertEvent>, CliError> {
    let path = directory.join("events.json");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let body = std::fs::read_to_string(&path).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("could not read alert events {}: {error}", path_text(&path)),
        )
    })?;
    serde_json::from_str(&body).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("could not parse alert events {}: {error}", path_text(&path)),
        )
    })
}

/// Writes `events.json` through a temporary file and rename.
pub(super) fn write_events(directory: &Path, events: &[AlertEvent]) -> Result<(), CliError> {
    write_json_atomic(&directory.join("events.json"), &json!(events))
}

/// Serializes `value` to `path` via a sibling temporary file and rename.
fn write_json_atomic(path: &Path, value: &Value) -> Result<(), CliError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            CliError::new(
                ErrorKind::Config,
                format!("could not create {}: {error}", path_text(parent)),
            )
        })?;
    }
    let body = serde_json::to_string_pretty(value).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("could not serialize {}: {error}", path_text(path)),
        )
    })?;
    let temporary = path.with_extension(format!("json.{}.tmp", ulid::Ulid::new()));
    std::fs::write(&temporary, body).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("could not write {}: {error}", path_text(&temporary)),
        )
    })?;
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        CliError::new(
            ErrorKind::Config,
            format!("could not replace {}: {error}", path_text(path)),
        )
    })
}

/// Public JSON shape of a rule; never includes the webhook destination.
pub(super) fn rule_view(rule: &AlertRule) -> Value {
    json!({
        "id": rule.id.to_string(),
        "symbol": rule.symbol,
        "condition": condition_wire(rule.condition),
        "threshold": rule.threshold.to_string(),
        "severity": severity_wire(rule.severity),
        "cooldownSec": rule.cooldown_sec,
        "enabled": rule.enabled,
        "webhookConfigured": rule.webhook_url.as_deref().is_some_and(|reference| !reference.trim().is_empty()),
        "triggerCount": rule.trigger_count,
        "lastTriggeredAt": rule.last_triggered_at.map(Timestamp::as_millisecond),
        "createdAt": rule.created_at.as_millisecond(),
    })
}

/// Lists all rules.
fn list(directory: &Path, out: &mut Output) -> Result<Outcome, CliError> {
    let rules = load_rules(directory)?;
    let views: Vec<Value> = rules.iter().map(rule_view).collect();
    if out.is_json() {
        return Ok(Outcome::Done {
            data: json!({ "rules": views }),
        });
    }
    if rules.is_empty() {
        out.text(
            "No alert rules. Add one with `algopal alerts add <SYMBOL> <CONDITION> <THRESHOLD>`.",
        )
        .map_err(|error| output_error(&error))?;
        return Ok(Outcome::Done {
            data: json!({ "rules": views }),
        });
    }
    let header = [
        "ID",
        "SYMBOL",
        "CONDITION",
        "THRESHOLD",
        "SEVERITY",
        "STATE",
        "COOLDOWN",
        "TRIGGERS",
    ];
    let rows: Vec<[String; 8]> = rules
        .iter()
        .map(|rule| {
            [
                rule.id.to_string(),
                rule.symbol.clone(),
                condition_wire(rule.condition).to_owned(),
                rule.threshold.to_string(),
                severity_wire(rule.severity).to_owned(),
                if rule.enabled { "enabled" } else { "disabled" }.to_owned(),
                format!("{}s", rule.cooldown_sec),
                rule.trigger_count.to_string(),
            ]
        })
        .collect();
    write_table(out, &header, &rows)?;
    Ok(Outcome::Done {
        data: json!({ "rules": views }),
    })
}

/// Builds, validates and stores a new rule.
fn add(directory: &Path, args: &AlertsAddArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let symbol = normalize_symbol(&args.symbol)?;
    let condition = condition_from_str(&args.condition).ok_or_else(|| {
        CliError::validation(
            "condition",
            format!(
                "unknown alert condition `{}` (expected price_above, price_below, rsi_above, rsi_below or drawdown_above)",
                args.condition.trim()
            ),
        )
    })?;
    let threshold = parse_threshold(condition, &args.threshold)?;
    let severity = severity_from_str(&args.severity).ok_or_else(|| {
        CliError::validation(
            "severity",
            format!(
                "unknown severity `{}` (expected info, warn or critical)",
                args.severity.trim()
            ),
        )
    })?;
    let cooldown_sec = match args.cooldown {
        Some(seconds) => seconds.clamp(MIN_COOLDOWN_SEC, MAX_COOLDOWN_SEC),
        None => DEFAULT_COOLDOWN_SEC,
    };
    let webhook_url = match &args.webhook_ref {
        Some(reference) => Some(validate_secret_ref(reference)?),
        None => None,
    };
    let created_at = now_ms();
    let rule = AlertRule {
        id: AlertRuleId::from_ulid(ulid::Ulid::new()),
        symbol,
        condition,
        threshold,
        severity,
        cooldown_sec,
        webhook_url,
        enabled: true,
        last_triggered_at: None,
        trigger_count: 0,
        created_at,
    };
    let mut rules = load_rules(directory)?;
    if rules.len() >= 1_000 {
        return Err(CliError::validation(
            "rules",
            "at most 1000 alert rules are allowed",
        ));
    }
    rules.push(rule.clone());
    write_rules(directory, &rules)?;
    let view = rule_view(&rule);
    if !out.is_json() {
        out.text(&format!(
            "Added alert rule {}: {} {} {} (severity {}, cooldown {}s, webhook {})",
            rule.id,
            rule.symbol,
            condition_wire(rule.condition),
            rule.threshold,
            severity_wire(rule.severity),
            rule.cooldown_sec,
            if view["webhookConfigured"] == Value::Bool(true) {
                "configured"
            } else {
                "not configured"
            }
        ))
        .map_err(|error| output_error(&error))?;
    }
    Ok(Outcome::Done {
        data: json!({ "rule": view }),
    })
}

/// Enables or disables one rule by id.
fn set_enabled(
    directory: &Path,
    id: &str,
    enabled: bool,
    out: &mut Output,
) -> Result<Outcome, CliError> {
    let mut rules = load_rules(directory)?;
    let rule = rules
        .iter_mut()
        .find(|rule| rule.id.to_string() == id.trim())
        .ok_or_else(|| unknown_rule(id))?;
    rule.enabled = enabled;
    let view = rule_view(rule);
    let id_text = rule.id.to_string();
    write_rules(directory, &rules)?;
    if !out.is_json() {
        out.text(&format!(
            "Alert rule {id_text} {}",
            if enabled { "enabled" } else { "disabled" }
        ))
        .map_err(|error| output_error(&error))?;
    }
    Ok(Outcome::Done {
        data: json!({ "rule": view }),
    })
}

/// Deletes one rule by id; recorded events stay.
fn remove(directory: &Path, id: &str, out: &mut Output) -> Result<Outcome, CliError> {
    let mut rules = load_rules(directory)?;
    let index = rules
        .iter()
        .position(|rule| rule.id.to_string() == id.trim())
        .ok_or_else(|| unknown_rule(id))?;
    let removed = rules.remove(index);
    write_rules(directory, &rules)?;
    let view = rule_view(&removed);
    if !out.is_json() {
        out.text(&format!("Removed alert rule {}", removed.id))
            .map_err(|error| output_error(&error))?;
    }
    Ok(Outcome::Done {
        data: json!({ "removed": view }),
    })
}

/// Prints recorded trigger events, newest first.
fn events(directory: &Path, limit: usize, out: &mut Output) -> Result<Outcome, CliError> {
    if limit == 0 {
        return Err(CliError::validation("limit", "limit must be at least 1"));
    }
    if limit > MAX_EVENT_LIMIT {
        return Err(CliError::validation(
            "limit",
            format!("limit must be at most {MAX_EVENT_LIMIT}"),
        ));
    }
    let mut events = load_events(directory)?;
    events.reverse();
    events.truncate(limit);
    let views: Vec<Value> = events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap_or(Value::Null))
        .collect();
    if !out.is_json() {
        if events.is_empty() {
            out.text("No alert events.")
                .map_err(|error| output_error(&error))?;
        } else {
            for event in &events {
                let when = Timestamp::from_millisecond(event.triggered_at)
                    .map_or_else(|_| event.triggered_at.to_string(), |at| at.to_string());
                let webhook = event
                    .webhook_status
                    .as_deref()
                    .map_or_else(String::new, |status| format!(" [webhook {status}]"));
                out.text(&format!(
                    "{when} [{}] {} (rule {}){webhook}",
                    event.severity, event.message, event.rule_id
                ))
                .map_err(|error| output_error(&error))?;
            }
        }
    }
    Ok(Outcome::Done {
        data: json!({ "events": views }),
    })
}

/// Normalizes `BTC` to `BTC/USD` and rejects malformed symbols.
fn normalize_symbol(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim().to_ascii_uppercase();
    let (base, quote) = match trimmed.split_once('/') {
        Some((base, quote)) => (base, quote),
        None => (trimmed.as_str(), "USD"),
    };
    let valid = |part: &str| {
        !part.is_empty() && part.len() <= 12 && part.chars().all(|c| c.is_ascii_alphanumeric())
    };
    if !valid(base) || !valid(quote) {
        return Err(CliError::validation(
            "symbol",
            format!("`{raw}` is not a valid symbol (expected BASE or BASE/QUOTE)"),
        ));
    }
    Ok(format!("{base}/{quote}"))
}

/// Parses and bounds a threshold for the chosen condition.
fn parse_threshold(condition: AlertConditionType, raw: &str) -> Result<Decimal, CliError> {
    let threshold = Decimal::from_str(raw.trim()).map_err(|_| {
        CliError::validation(
            "threshold",
            format!("`{raw}` is not a valid decimal threshold"),
        )
    })?;
    if !threshold.is_sign_positive() || threshold.is_zero() {
        return Err(CliError::validation(
            "threshold",
            "threshold must be a positive number",
        ));
    }
    let hundred = Decimal::from(100);
    match condition {
        AlertConditionType::PriceAbove | AlertConditionType::PriceBelow => {}
        AlertConditionType::RsiAbove | AlertConditionType::RsiBelow => {
            if threshold > hundred {
                return Err(CliError::validation(
                    "threshold",
                    "RSI thresholds must be between 0 and 100",
                ));
            }
        }
        AlertConditionType::DrawdownAbove => {
            if threshold > hundred {
                return Err(CliError::validation(
                    "threshold",
                    "drawdown thresholds must be between 0 and 100 percent",
                ));
            }
        }
        _ => {
            return Err(CliError::validation(
                "condition",
                "unsupported alert condition",
            ));
        }
    }
    Ok(threshold)
}

/// Accepts only secret references for webhook destinations, never raw URLs.
fn validate_secret_ref(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    for prefix in ["env:", "keyring:"] {
        if let Some(name) = trimmed.strip_prefix(prefix)
            && !name.is_empty()
            && name.len() <= 128
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Ok(trimmed.to_owned());
        }
    }
    Err(CliError::validation(
        "webhook-ref",
        "webhook destination must be a secret reference (env:NAME or keyring:name); raw URLs are refused",
    ))
}

/// Unknown-id failure.
fn unknown_rule(id: &str) -> CliError {
    CliError::validation("id", format!("no alert rule with id `{}`", id.trim()))
}

/// Price alert evaluation state owned by one running daemon.
///
/// The hub reads rules from disk on each evaluation so rules added through
/// `algopal alerts add` while the daemon runs take effect without a restart.
/// All writes to `rules.json` and `events.json` made by the daemon (including
/// background webhook result updates) are serialized through `files`.
#[derive(Debug)]
pub(super) struct AlertHub {
    directory: PathBuf,
    webhooks_enabled: bool,
    tracker: RsiTracker,
    previous_rsi: BTreeMap<String, f64>,
    previous_drawdown_pct: Option<f64>,
    last_evaluated_at: Option<i64>,
    recent: Vec<AlertView>,
    files: Arc<Mutex<()>>,
}

/// Minimum time between evaluations, in milliseconds.
const EVAL_INTERVAL_MS: i64 = 1_000;
/// Most recent triggered alerts kept for `daemon health`.
const RECENT_VISIBLE: usize = 32;

/// A webhook delivery queued for a background thread.
struct DispatchJob {
    event_id: String,
    reference: String,
    message: String,
}

impl AlertHub {
    /// Creates a hub for `directory`; `webhooks_enabled` mirrors config.
    pub(super) fn new(directory: PathBuf, webhooks_enabled: bool) -> Self {
        Self {
            directory,
            webhooks_enabled,
            tracker: RsiTracker::default(),
            previous_rsi: BTreeMap::new(),
            previous_drawdown_pct: None,
            last_evaluated_at: None,
            recent: Vec::new(),
            files: Arc::new(Mutex::new(())),
        }
    }

    /// Triggered alerts shown in `daemon health`, newest last.
    pub(super) fn recent_alerts(&self) -> Vec<AlertView> {
        self.recent.clone()
    }

    /// Evaluates every persisted rule at most once per [`EVAL_INTERVAL_MS`].
    ///
    /// `quote` returns the latest marked price for a symbol; `drawdown_pct` is
    /// the account drawdown when the ledger was readable. Triggers update the
    /// rules and events files, refresh the recent view, and spawn one detached
    /// delivery thread per rule that has a webhook secret reference.
    #[allow(clippy::too_many_lines)]
    pub(super) fn evaluate(
        &mut self,
        now_ms: i64,
        quote: impl Fn(&str) -> Option<Decimal>,
        drawdown_pct: Option<f64>,
    ) {
        if self
            .last_evaluated_at
            .is_some_and(|last| now_ms.saturating_sub(last) < EVAL_INTERVAL_MS)
        {
            return;
        }
        self.last_evaluated_at = Some(now_ms);
        let guard = self
            .files
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut rules = match load_rules(&self.directory) {
            Ok(rules) => rules,
            Err(error) => {
                tracing::warn!(%error, "price alert rules are unreadable");
                return;
            }
        };
        if rules.is_empty() {
            return;
        }
        let mut events = match load_events(&self.directory) {
            Ok(events) => events,
            Err(error) => {
                tracing::warn!(%error, "price alert events are unreadable");
                return;
            }
        };
        let mut changed = false;
        let mut views = Vec::new();
        let mut jobs = Vec::new();
        let previous_drawdown = self.previous_drawdown_pct;
        let symbols: std::collections::BTreeSet<String> =
            rules.iter().map(|rule| rule.symbol.clone()).collect();
        for symbol in symbols {
            let price = quote(&symbol);
            if let Some(amount) = price
                && let Ok(amount_f64) = amount.to_string().parse::<f64>()
            {
                self.tracker.observe(&symbol, amount_f64, now_ms);
            }
            let rsi = self.tracker.rsi(&symbol);
            let observation = Observation {
                price,
                rsi,
                previous_rsi: if rsi.is_some() {
                    self.previous_rsi.get(&symbol).copied()
                } else {
                    None
                },
                drawdown_pct,
                previous_drawdown_pct: previous_drawdown,
            };
            let indices: Vec<usize> = rules
                .iter()
                .enumerate()
                .filter(|(_, rule)| rule.symbol == symbol)
                .map(|(index, _)| index)
                .collect();
            for index in indices {
                let Evaluation::Triggered {
                    observed_value,
                    message,
                } = evaluate_periodic(&rules[index], &observation, now_ms)
                else {
                    continue;
                };
                let rule = &mut rules[index];
                rule.trigger_count = rule.trigger_count.saturating_add(1);
                rule.last_triggered_at = Timestamp::from_millisecond(now_ms).ok();
                let event_id = format!("AEV-{}", ulid::Ulid::new());
                let webhook_status = rule.webhook_url.as_ref().map(|_| "PENDING".to_owned());
                events.push(AlertEvent {
                    id: event_id.clone(),
                    rule_id: rule.id.to_string(),
                    symbol: rule.symbol.clone(),
                    condition: condition_wire(rule.condition).to_owned(),
                    severity: severity_wire(rule.severity).to_owned(),
                    threshold: rule.threshold.to_string(),
                    observed_value,
                    message: message.clone(),
                    triggered_at: now_ms,
                    webhook_status,
                });
                views.push(AlertView {
                    id: format!("price-alert:{}", rule.id),
                    critical: severity_wire(rule.severity) == "CRITICAL",
                    title: format!("Price alert: {}", rule.symbol),
                    message: message.clone(),
                    since: now_ms,
                });
                if let Some(reference) = rule.webhook_url.clone() {
                    jobs.push(DispatchJob {
                        event_id,
                        reference,
                        message,
                    });
                }
                changed = true;
            }
            if let Some(value) = rsi {
                self.previous_rsi.insert(symbol, value);
            }
        }
        if let Some(value) = drawdown_pct {
            self.previous_drawdown_pct = Some(value);
        }
        if changed {
            if let Err(error) = write_rules(&self.directory, &rules) {
                tracing::warn!(%error, "could not save price alert rules");
            }
            if let Err(error) = write_events(&self.directory, &events) {
                tracing::warn!(%error, "could not save price alert events");
            }
            self.recent.extend(views);
            if self.recent.len() > RECENT_VISIBLE {
                let excess = self.recent.len() - RECENT_VISIBLE;
                self.recent.drain(..excess);
            }
        }
        drop(guard);
        for job in jobs {
            spawn_webhook(
                job,
                self.directory.clone(),
                self.webhooks_enabled,
                Arc::clone(&self.files),
            );
        }
    }
}

/// Resolves `env:NAME` or `keyring:name` into a secret, without logging it.
fn resolve_secret_reference(reference: &str) -> Option<secrecy::SecretString> {
    if let Some(name) = reference.strip_prefix("env:") {
        let value = std::env::var(name).ok()?;
        if value.trim().is_empty() {
            return None;
        }
        return Some(secrecy::SecretString::from(value));
    }
    if let Some(name) = reference.strip_prefix("keyring:") {
        let store = ap_config::secrets::SecretStore::os();
        return store.get(name).ok().flatten();
    }
    None
}

/// Delivers one webhook on a detached thread and records its outcome.
fn spawn_webhook(
    job: DispatchJob,
    directory: PathBuf,
    webhooks_enabled: bool,
    files: Arc<Mutex<()>>,
) {
    std::thread::spawn(move || {
        let status = if webhooks_enabled {
            match resolve_secret_reference(&job.reference) {
                None => "SECRET_UNAVAILABLE".to_owned(),
                Some(secret) => {
                    let raw = secret.expose_secret();
                    match validate_webhook_destination(raw) {
                        Err(_) => "BLOCKED_INVALID_HOST".to_owned(),
                        Ok(host) => post_webhook(raw, host, &job.message),
                    }
                }
            }
        } else {
            "DISABLED".to_owned()
        };
        let guard = files
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(error) = update_event_status(&directory, &job.event_id, &status) {
            tracing::warn!(%error, "could not record price alert webhook result");
        }
        drop(guard);
    });
}

/// Sends one HTTPS POST with a strict timeout and no redirects or proxies.
fn post_webhook(url: &str, host: &str, message: &str) -> String {
    let payload = payload_for_host(host, message);
    deliver_webhook(url, &payload)
}

/// Posts a prepared JSON payload and maps the HTTP result to an event status.
fn deliver_webhook(url: &str, payload: &Value) -> String {
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(4))
        .connect_timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
    else {
        return "DELIVERY_FAILED".to_owned();
    };
    match client.post(url).json(payload).send() {
        Ok(response) => {
            let code = response.status().as_u16();
            delivery_status(response.status().is_success(), code)
        }
        Err(_) => "DELIVERY_FAILED".to_owned(),
    }
}

/// Rewrites one event's `webhookStatus` in place.
fn update_event_status(directory: &Path, event_id: &str, status: &str) -> Result<(), CliError> {
    let mut events = load_events(directory)?;
    let Some(event) = events.iter_mut().rev().find(|event| event.id == event_id) else {
        return Ok(());
    };
    event.webhook_status = Some(status.to_owned());
    write_events(directory, &events)
}

/// Renders aligned plain columns for human output.
fn write_table<const N: usize>(
    out: &mut Output,
    header: &[&str; N],
    rows: &[[String; N]],
) -> Result<(), CliError> {
    let mut widths = [0_usize; N];
    for (index, cell) in header.iter().enumerate() {
        widths[index] = cell.len();
    }
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(cell.len());
        }
    }
    let header_line = header
        .iter()
        .enumerate()
        .map(|(index, cell)| format!("{cell:<width$}", width = widths[index]))
        .collect::<Vec<_>>()
        .join("  ");
    out.text(header_line.trim_end())
        .map_err(|error| output_error(&error))?;
    for row in rows {
        let line = row
            .iter()
            .enumerate()
            .map(|(index, cell)| format!("{cell:<width$}", width = widths[index]))
            .collect::<Vec<_>>()
            .join("  ");
        out.text(line.trim_end())
            .map_err(|error| output_error(&error))?;
    }
    Ok(())
}

/// Maps an output I/O failure into a typed CLI failure.
fn output_error(error: &std::io::Error) -> CliError {
    CliError::new(ErrorKind::Output, error.to_string())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Starts a one-shot local HTTP server and returns its URL plus the
    /// captured request text once the handler thread finishes.
    fn mock_webhook_server(status: u16) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock webhook");
        let address = listener.local_addr().expect("mock address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept mock webhook");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let read = stream.read(&mut buffer).expect("read mock request");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if let Some(header_end) =
                    request.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let header_text =
                        String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
                    let content_length = header_text
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if request.len() >= header_end + 4 + content_length {
                        break;
                    }
                }
            }
            let response =
                format!("HTTP/1.1 {status} MOCK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            stream
                .write_all(response.as_bytes())
                .expect("write mock response");
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{address}/webhook"), handle)
    }

    #[test]
    fn price_alerts_webhook_mock_delivers_payload_and_maps_statuses() {
        let payload = payload_for_host("discord.com", "BTC/USD above 65000");
        let (url, server) = mock_webhook_server(200);
        assert_eq!(deliver_webhook(&url, &payload), "SENT_200");
        let request = server.join().expect("mock server");
        assert!(request.contains("application/json"), "{request}");
        assert!(request.contains("BTC/USD above 65000"), "{request}");

        let (url, server) = mock_webhook_server(500);
        assert_eq!(deliver_webhook(&url, &payload), "HTTP_500");
        server.join().expect("mock server");

        let closed = TcpListener::bind("127.0.0.1:0").expect("bind closed port");
        let address = closed.local_addr().expect("closed address");
        drop(closed);
        assert_eq!(
            deliver_webhook(&format!("http://{address}/webhook"), &payload),
            "DELIVERY_FAILED"
        );
    }
}
