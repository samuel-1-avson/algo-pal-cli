//! `algopal alerts ...`: price alert rules, triggered events and webhook delivery.
//!
//! The rules and events of a ledger are in the [`AlertFile`] beside it. The daemon
//! owns evaluation and webhook delivery, while these commands edit rules and read
//! events. No command here places an order.
//!
//! A rule stores only a webhook *secret reference* (`env:NAME` or
//! `keyring:name`), never a URL and never a secret value. Outputs therefore
//! carry `webhookConfigured` and never the destination.
//!
//! # Delivery
//!
//! A trigger is saved before its message is sent, and it is sent at most once
//! (D-186). One thread sends the messages one after the other, so a slow receiver
//! delays other messages and nothing else. At most [`MAX_WAITING`] messages wait;
//! more are recorded as [`NOT_SENT`]. A message whose result was unknown when the
//! daemon ended is recorded as [`INTERRUPTED`] by the next one, which does not
//! repeat it: it may have arrived, and by then the price is an old one.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use ap_api::AlertView;
use ap_core::AlertRuleId;
use ap_core::enums::{AlertConditionType, AlertSeverity};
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
use super::alert_file::{AlertBook, AlertFile, Edit, KEPT_EVENTS, MAX_RULES};
use super::ledger::{LedgerContext, now_ms, path_text};

/// Default cooldown for a new rule, in seconds.
const DEFAULT_COOLDOWN_SEC: u32 = 300;
/// Smallest allowed cooldown, in seconds.
const MIN_COOLDOWN_SEC: u32 = 30;
/// Largest allowed cooldown, in seconds (one day).
const MAX_COOLDOWN_SEC: u32 = 86_400;

/// Run an `alerts` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] for invalid input, an unknown rule id, or unreadable
/// or corrupt alert files.
pub fn run(args: &AlertsArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let file = AlertFile::beside_ledger(&context.store_path);
    match &args.command {
        AlertCommand::List => list(&file, &context.store_path, out),
        AlertCommand::Add(args) => add(&file, args, out),
        AlertCommand::Enable(args) => set_enabled(&file, &args.id, true, out),
        AlertCommand::Disable(args) => set_enabled(&file, &args.id, false, out),
        AlertCommand::Remove(args) => remove(&file, &args.id, out),
        AlertCommand::Events(args) => events(&file, args.limit, out),
    }
}

/// Saves the change of a command, and says where an earlier build's files went.
fn save(edit: &mut Edit, out: &mut Output) -> Result<(), CliError> {
    if let Some(note) = edit.save()? {
        out.text(&format!("note: {note}"))
            .map_err(|error| output_error(&error))?;
    }
    Ok(())
}

/// Public JSON shape of a rule; never includes the webhook destination.
fn rule_view(rule: &AlertRule) -> Value {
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

/// Lists all rules, and what an import could not use.
fn list(file: &AlertFile, ledger: &Path, out: &mut Output) -> Result<Outcome, CliError> {
    let AlertBook {
        rules, quarantined, ..
    } = file.read()?;
    let views: Vec<Value> = rules.iter().map(rule_view).collect();
    let data = json!({
        "ledger": path_text(ledger),
        "file": path_text(file.path()),
        "rules": views,
        "quarantined": quarantined,
    });
    if out.is_json() {
        return Ok(Outcome::Done { data });
    }
    if rules.is_empty() {
        out.text(&format!(
            "No alert rules for {}. Add one with `algopal alerts add <SYMBOL> <CONDITION> <THRESHOLD>`.",
            path_text(ledger)
        ))
        .map_err(|error| output_error(&error))?;
    } else {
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
    }
    for rule in &quarantined {
        out.text(&format!(
            "not usable since an import: {} ({})",
            rule.id, rule.reason
        ))
        .map_err(|error| output_error(&error))?;
    }
    Ok(Outcome::Done { data })
}

/// Builds, validates and stores a new rule.
fn add(file: &AlertFile, args: &AlertsAddArgs, out: &mut Output) -> Result<Outcome, CliError> {
    let symbol = normalize_symbol(&args.symbol)?;
    let condition = parse_condition(&args.condition)?;
    let threshold = parse_threshold(condition, &args.threshold)?;
    let severity = parse_severity(&args.severity)?;
    let webhook_url = match &args.webhook_ref {
        Some(reference) => Some(validate_secret_ref(reference)?),
        None => None,
    };
    let rule = AlertRule {
        id: AlertRuleId::from_ulid(ulid::Ulid::new()),
        symbol,
        condition,
        threshold,
        severity,
        cooldown_sec: args.cooldown.map_or(DEFAULT_COOLDOWN_SEC, clamp_cooldown),
        webhook_url,
        enabled: true,
        last_triggered_at: None,
        trigger_count: 0,
        created_at: now_ms(),
    };
    let mut edit = file.change()?;
    if edit.book.rules.len() >= MAX_RULES {
        return Err(too_many_rules());
    }
    edit.book.rules.push(rule.clone());
    save(&mut edit, out)?;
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
    file: &AlertFile,
    id: &str,
    enabled: bool,
    out: &mut Output,
) -> Result<Outcome, CliError> {
    let mut edit = file.change()?;
    let rule = edit
        .book
        .rules
        .iter_mut()
        .find(|rule| rule.id.to_string() == id.trim())
        .ok_or_else(|| unknown_rule(id))?;
    rule.enabled = enabled;
    let view = rule_view(rule);
    save(&mut edit, out)?;
    if !out.is_json() {
        out.text(&format!(
            "Alert rule {} {}",
            id.trim(),
            if enabled { "enabled" } else { "disabled" }
        ))
        .map_err(|error| output_error(&error))?;
    }
    Ok(Outcome::Done {
        data: json!({ "rule": view }),
    })
}

/// Deletes one rule by id, or one that an import could not use; recorded events
/// stay.
fn remove(file: &AlertFile, id: &str, out: &mut Output) -> Result<Outcome, CliError> {
    let id = id.trim();
    let mut edit = file.change()?;
    let AlertBook {
        rules, quarantined, ..
    } = &mut edit.book;
    let view = if let Some(index) = rules.iter().position(|rule| rule.id.to_string() == id) {
        rule_view(&rules.remove(index))
    } else if let Some(index) = quarantined.iter().position(|rule| rule.id == id) {
        json!(quarantined.remove(index))
    } else {
        return Err(unknown_rule(id));
    };
    save(&mut edit, out)?;
    if !out.is_json() {
        out.text(&format!("Removed alert rule {id}"))
            .map_err(|error| output_error(&error))?;
    }
    Ok(Outcome::Done {
        data: json!({ "removed": view }),
    })
}

/// Prints recorded trigger events, newest first.
fn events(file: &AlertFile, limit: usize, out: &mut Output) -> Result<Outcome, CliError> {
    if limit == 0 {
        return Err(CliError::validation("limit", "limit must be at least 1"));
    }
    if limit > KEPT_EVENTS {
        return Err(CliError::validation(
            "limit",
            format!("limit must be at most {KEPT_EVENTS}"),
        ));
    }
    let mut events = file.read()?.events;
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

/// The refusal of a rule that would be one too many.
pub(super) fn too_many_rules() -> CliError {
    CliError::validation(
        "rules",
        format!("at most {MAX_RULES} alert rules are allowed"),
    )
}

/// Parses a condition by its command or its wire name.
pub(super) fn parse_condition(raw: &str) -> Result<AlertConditionType, CliError> {
    condition_from_str(raw).ok_or_else(|| {
        CliError::validation(
            "condition",
            format!(
                "unknown alert condition `{}` (expected price_above, price_below, rsi_above, rsi_below or drawdown_above)",
                raw.trim()
            ),
        )
    })
}

/// Parses a severity by its command or its wire name.
pub(super) fn parse_severity(raw: &str) -> Result<AlertSeverity, CliError> {
    severity_from_str(raw).ok_or_else(|| {
        CliError::validation(
            "severity",
            format!(
                "unknown severity `{}` (expected info, warn or critical)",
                raw.trim()
            ),
        )
    })
}

/// The nearest cooldown that a rule can have.
pub(super) fn clamp_cooldown(seconds: u32) -> u32 {
    seconds.clamp(MIN_COOLDOWN_SEC, MAX_COOLDOWN_SEC)
}

/// Normalizes `BTC` to `BTC/USD` and rejects malformed symbols.
pub(super) fn normalize_symbol(raw: &str) -> Result<String, CliError> {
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
pub(super) fn parse_threshold(
    condition: AlertConditionType,
    raw: &str,
) -> Result<Decimal, CliError> {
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
/// The hub reads the rules from disk on each evaluation, so rules added through
/// `algopal alerts add` while the daemon runs take effect without a restart. It is
/// the only one in the daemon that writes the file: the thread that sends webhooks
/// hands its results back.
#[derive(Debug)]
pub(super) struct AlertHub {
    file: AlertFile,
    webhooks_enabled: bool,
    post: Post,
    tracker: RsiTracker,
    previous_rsi: BTreeMap<String, f64>,
    previous_drawdown_pct: Option<f64>,
    last_evaluated_at: Option<i64>,
    /// Since when another program is changing the file.
    busy_since: Option<i64>,
    recent: Vec<AlertView>,
    /// Triggers that the file lacks because it could not be saved.
    unsaved: Vec<AlertEvent>,
    /// Webhook results that the file lacks, by event.
    results: BTreeMap<String, String>,
    problem: Option<String>,
}

/// Minimum time between evaluations, in milliseconds.
const EVAL_INTERVAL_MS: i64 = 1_000;
/// How long another program may keep the file before that is a problem.
const BUSY_MS: i64 = 5_000;
/// Most recent triggered alerts kept for `daemon health`.
const RECENT_VISIBLE: usize = 32;

/// The status of a message that is on its way.
const PENDING: &str = "PENDING";
/// The status of a message that was left out, because too many others wait.
const NOT_SENT: &str = "NOT_SENT";
/// The status of a message whose result the daemon did not learn before it ended.
const INTERRUPTED: &str = "INTERRUPTED";
/// The status of a message that did not reach its receiver.
const DELIVERY_FAILED: &str = "DELIVERY_FAILED";

/// A rule that fired, and where its message goes.
struct Fired {
    event: AlertEvent,
    reference: Option<String>,
}

impl AlertHub {
    /// Creates a hub for `ledger`; `webhooks_enabled` mirrors config.
    pub(super) fn new(ledger: &Path, webhooks_enabled: bool) -> Self {
        Self {
            file: AlertFile::beside_ledger(ledger),
            webhooks_enabled,
            post: Post::new(deliver),
            tracker: RsiTracker::default(),
            previous_rsi: BTreeMap::new(),
            previous_drawdown_pct: None,
            last_evaluated_at: None,
            busy_since: None,
            recent: Vec::new(),
            unsaved: Vec::new(),
            results: BTreeMap::new(),
            problem: None,
        }
    }

    /// Triggered alerts shown in `daemon health`, newest last.
    pub(super) fn recent_alerts(&self) -> Vec<AlertView> {
        self.recent.clone()
    }

    /// Why price alerts do not work as they should, for as long as they do not.
    pub(super) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Evaluates every persisted rule at most once per [`EVAL_INTERVAL_MS`].
    ///
    /// `quote` returns the latest marked price for a symbol; `drawdown_pct` is
    /// the account drawdown when the ledger was readable. Triggers are saved,
    /// shown in the recent view, and sent when their rule has a webhook.
    ///
    /// The trading loop calls this, so it waits for nobody: when another program
    /// is changing the rules, the next call looks again.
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
        self.results.extend(self.post.results());
        let busy_since = self.busy_since.take();
        if self.file.in_use().is_empty() {
            // Nobody has rules here, or somebody took them away.
            self.unsaved.clear();
            self.results.clear();
            self.problem = None;
            return;
        }
        let mut edit = match self.file.edit(Duration::ZERO) {
            Ok(Some(edit)) => edit,
            Ok(None) => {
                let since = *self.busy_since.insert(busy_since.unwrap_or(now_ms));
                if now_ms.saturating_sub(since) >= BUSY_MS {
                    self.problem = Some(format!(
                        "no price alert is checked, because another program is changing {}",
                        path_text(self.file.path())
                    ));
                }
                return;
            }
            Err(error) => {
                self.last_evaluated_at = Some(now_ms);
                self.problem = Some(format!("no price alert is checked: {error}"));
                return;
            }
        };
        self.last_evaluated_at = Some(now_ms);
        let mut changed = self.catch_up(&mut edit.book) || edit.takes_over();
        let fired = self.fire(&edit.book.rules, now_ms, quote, drawdown_pct);
        for Fired { event, .. } in &fired {
            edit.book.record(event);
            changed = true;
        }
        // Without a change this only ends the last problem.
        let saved = if changed { edit.save() } else { Ok(None) };
        drop(edit);
        match saved {
            Ok(note) => {
                if let Some(note) = note {
                    tracing::warn!("{note}");
                }
                self.unsaved.clear();
                self.results.clear();
                self.problem = None;
            }
            Err(error) => {
                self.problem = Some(format!(
                    "price alerts go on, but what they did cannot be saved: {error}"
                ));
                self.unsaved.extend(fired.iter().map(|it| it.event.clone()));
                let excess = self.unsaved.len().saturating_sub(KEPT_EVENTS);
                self.unsaved.drain(..excess);
            }
        }
        self.tell(fired);
    }

    /// Adds what the file lacks. Returns whether that changed anything.
    fn catch_up(&self, book: &mut AlertBook) -> bool {
        for event in &self.unsaved {
            book.record(event);
        }
        let mut changed = !(self.unsaved.is_empty() && self.results.is_empty());
        for event in &mut book.events {
            if event.webhook_status.as_deref() != Some(PENDING) {
                continue;
            }
            let status = match self.results.get(&event.id) {
                Some(result) => result.as_str(),
                None if self.post.carries(&event.id) => continue,
                // The daemon that had it is gone.
                None => INTERRUPTED,
            };
            event.webhook_status = Some(status.to_owned());
            changed = true;
        }
        changed
    }

    /// The rules that fire now.
    fn fire(
        &mut self,
        rules: &[AlertRule],
        now_ms: i64,
        quote: impl Fn(&str) -> Option<Decimal>,
        drawdown_pct: Option<f64>,
    ) -> Vec<Fired> {
        let mut fired = Vec::new();
        let previous_drawdown = self.previous_drawdown_pct;
        let symbols: BTreeSet<&str> = rules.iter().map(|rule| rule.symbol.as_str()).collect();
        for symbol in symbols {
            let price = quote(symbol);
            if let Some(amount) = price
                && let Ok(amount_f64) = amount.to_string().parse::<f64>()
            {
                self.tracker.observe(symbol, amount_f64, now_ms);
            }
            let rsi = self.tracker.rsi(symbol);
            let observation = Observation {
                price,
                rsi,
                previous_rsi: if rsi.is_some() {
                    self.previous_rsi.get(symbol).copied()
                } else {
                    None
                },
                drawdown_pct,
                previous_drawdown_pct: previous_drawdown,
            };
            for rule in rules.iter().filter(|rule| rule.symbol == symbol) {
                let Evaluation::Triggered {
                    observed_value,
                    message,
                } = evaluate_periodic(rule, &observation, now_ms)
                else {
                    continue;
                };
                let id = format!("AEV-{}", ulid::Ulid::new());
                let webhook_status = rule.webhook_url.as_ref().map(|_| {
                    let status = if !self.webhooks_enabled {
                        "DISABLED"
                    } else if self.post.reserve(&id) {
                        PENDING
                    } else {
                        NOT_SENT
                    };
                    status.to_owned()
                });
                fired.push(Fired {
                    event: AlertEvent {
                        id,
                        rule_id: rule.id.to_string(),
                        symbol: rule.symbol.clone(),
                        condition: condition_wire(rule.condition).to_owned(),
                        severity: severity_wire(rule.severity).to_owned(),
                        threshold: rule.threshold.to_string(),
                        observed_value,
                        message,
                        triggered_at: now_ms,
                        webhook_status,
                    },
                    reference: rule.webhook_url.clone(),
                });
            }
            if let Some(value) = rsi {
                self.previous_rsi.insert(symbol.to_owned(), value);
            }
        }
        if let Some(value) = drawdown_pct {
            self.previous_drawdown_pct = Some(value);
        }
        fired
    }

    /// Shows what fired in `daemon health`, and sends the messages that have a place.
    fn tell(&mut self, fired: Vec<Fired>) {
        for Fired { event, reference } in fired {
            self.recent.push(AlertView {
                id: format!("price-alert:{}", event.rule_id),
                critical: event.severity == "CRITICAL",
                title: format!("Price alert: {}", event.symbol),
                message: event.message.clone(),
                since: event.triggered_at,
            });
            if let Some(reference) = reference
                && event.webhook_status.as_deref() == Some(PENDING)
            {
                let job = DispatchJob {
                    event_id: event.id,
                    reference,
                    message: event.message,
                };
                if let Err(job) = self.post.send(job) {
                    self.results
                        .insert(job.event_id, DELIVERY_FAILED.to_owned());
                }
            }
        }
        let excess = self.recent.len().saturating_sub(RECENT_VISIBLE);
        self.recent.drain(..excess);
    }
}

/// How many messages can be on their way at once. The last of them waits about two
/// minutes when the receiver of each lets its time run out.
const MAX_WAITING: usize = 32;

/// A webhook message for the thread that sends them.
#[derive(Debug)]
struct DispatchJob {
    event_id: String,
    reference: String,
    message: String,
}

/// Sends a message and returns the status for its event.
type Deliver = fn(&DispatchJob) -> String;

/// Sends webhook messages one after the other, on a thread that starts with the
/// first of them.
#[derive(Debug)]
struct Post {
    deliver: Deliver,
    line: Option<Line>,
    /// The events whose messages have a place in the line.
    waiting: BTreeSet<String>,
}

#[derive(Debug)]
struct Line {
    jobs: mpsc::Sender<DispatchJob>,
    results: mpsc::Receiver<(String, String)>,
    thread: JoinHandle<()>,
}

impl Post {
    const fn new(deliver: Deliver) -> Self {
        Self {
            deliver,
            line: None,
            waiting: BTreeSet::new(),
        }
    }

    /// Takes a place in the line for the message of `event`, if there is one.
    fn reserve(&mut self, event: &str) -> bool {
        self.waiting.len() < MAX_WAITING && self.waiting.insert(event.to_owned())
    }

    fn carries(&self, event: &str) -> bool {
        self.waiting.contains(event)
    }

    /// Hands over a message that has a place, or gives it back when nothing can
    /// send it.
    fn send(&mut self, job: DispatchJob) -> Result<(), DispatchJob> {
        if self.line.is_none() {
            self.line = Line::start(self.deliver)
                .inspect_err(|error| tracing::warn!(%error, "webhooks cannot be sent"))
                .ok();
        }
        let refused = match &self.line {
            Some(line) => line.jobs.send(job).err().map(|error| error.0),
            None => Some(job),
        };
        match refused {
            Some(job) => {
                self.waiting.remove(&job.event_id);
                Err(job)
            }
            None => Ok(()),
        }
    }

    /// The results since the last call, by event. Their places are free again.
    fn results(&mut self) -> Vec<(String, String)> {
        let Some(line) = &self.line else {
            return Vec::new();
        };
        // Asked first: a thread that ends after this has said all it had to.
        let over = line.thread.is_finished();
        let results: Vec<(String, String)> = line.results.try_iter().collect();
        for (event, _) in &results {
            self.waiting.remove(event);
        }
        if over {
            self.line = None;
            self.waiting.clear();
        }
        results
    }
}

impl Line {
    fn start(deliver: Deliver) -> std::io::Result<Self> {
        let (jobs, queue) = mpsc::channel::<DispatchJob>();
        let (done, results) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("alert-webhooks".to_owned())
            .spawn(move || {
                for job in queue {
                    let status = deliver(&job);
                    if done.send((job.event_id, status)).is_err() {
                        return;
                    }
                }
            })?;
        Ok(Self {
            jobs,
            results,
            thread,
        })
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

/// Resolves the destination of one message, checks it, and sends the message.
fn deliver(job: &DispatchJob) -> String {
    let Some(secret) = resolve_secret_reference(&job.reference) else {
        return "SECRET_UNAVAILABLE".to_owned();
    };
    let raw = secret.expose_secret();
    match validate_webhook_destination(raw) {
        Err(_) => "BLOCKED_INVALID_HOST".to_owned(),
        Ok(host) => post_webhook(raw, host, &job.message),
    }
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
        return DELIVERY_FAILED.to_owned();
    };
    match client.post(url).json(payload).send() {
        Ok(response) => {
            let code = response.status().as_u16();
            delivery_status(response.status().is_success(), code)
        }
        Err(_) => DELIVERY_FAILED.to_owned(),
    }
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
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::time::Instant;

    /// A ledger's folder with `rules` rules that fire above 1 and have a webhook.
    struct Place(PathBuf);

    impl Place {
        fn new(tag: &str, rules: usize) -> Self {
            let place = Self(
                std::env::temp_dir()
                    .join(format!("algopal-alert-hub-{tag}-{}", std::process::id())),
            );
            let _ = std::fs::remove_dir_all(&place.0);
            let mut edit = place.file().change().unwrap();
            for _ in 0..rules {
                edit.book.rules.push(AlertRule {
                    id: AlertRuleId::from_ulid(ulid::Ulid::new()),
                    symbol: "BTC/USD".to_owned(),
                    condition: AlertConditionType::PriceAbove,
                    threshold: Decimal::ONE,
                    severity: AlertSeverity::Warn,
                    cooldown_sec: DEFAULT_COOLDOWN_SEC,
                    webhook_url: Some("env:NOT_SET".to_owned()),
                    enabled: true,
                    last_triggered_at: None,
                    trigger_count: 0,
                    created_at: Timestamp::UNIX_EPOCH,
                });
            }
            edit.save().unwrap();
            drop(edit);
            place
        }

        fn file(&self) -> AlertFile {
            AlertFile::beside_ledger(&self.0.join("ledger.sqlite"))
        }

        /// A hub whose messages go to `deliver` and never leave this computer.
        fn hub(&self, deliver: Deliver) -> AlertHub {
            let mut hub = AlertHub::new(&self.0.join("ledger.sqlite"), true);
            hub.post = Post::new(deliver);
            hub
        }

        /// How many events have this webhook status.
        fn with_status(&self, status: &str) -> usize {
            let events = self.file().read().unwrap().events;
            events
                .iter()
                .filter(|event| event.webhook_status.as_deref() == Some(status))
                .count()
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Looks at the rules `second` seconds after the first look, at a price of 2.
    fn look(hub: &mut AlertHub, second: i64) {
        hub.evaluate(second * 1_000, |_| Some(Decimal::TWO), None);
    }

    fn locked(gate: &Mutex<()>) -> MutexGuard<'_, ()> {
        gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Looks once a second until `done`, without waiting that long.
    fn look_until(hub: &mut AlertHub, from: i64, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        for second in from.. {
            look(hub, second);
            if done() {
                return;
            }
            assert!(Instant::now() < deadline, "too late");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// F14: a rule fired again each second, and sent a message each time, for as long
    /// as the files could not be written.
    #[test]
    fn a_trigger_that_cannot_be_saved_is_sent_once_and_saved_later() {
        static SENT: AtomicUsize = AtomicUsize::new(0);
        let place = Place::new("unsaved", 1);
        let mut hub = place.hub(|_| {
            SENT.fetch_add(1, Ordering::SeqCst);
            "SENT_204".to_owned()
        });
        // Nothing can be saved: the temporary file is a folder.
        let blocked = place.file().path().with_extension("json.tmp");
        std::fs::create_dir_all(&blocked).unwrap();
        for second in 0..5 {
            look(&mut hub, second);
        }
        let problem = hub.problem().expect("a problem").to_owned();
        assert!(problem.contains("cannot be saved"), "{problem}");
        assert!(place.file().read().unwrap().events.is_empty());
        assert_eq!(hub.recent_alerts().len(), 1);

        std::fs::remove_dir_all(&blocked).unwrap();
        look_until(&mut hub, 5, || place.with_status("SENT_204") == 1);
        assert_eq!(hub.problem(), None);
        assert_eq!(SENT.load(Ordering::SeqCst), 1, "messages sent");
        let book = place.file().read().unwrap();
        assert_eq!(book.events.len(), 1);
        assert_eq!(book.rules[0].trigger_count, 1);
        assert_eq!(book.rules[0].last_triggered_at, Some(Timestamp::UNIX_EPOCH));
    }

    /// F14: each message had a thread of its own, however many there were.
    #[test]
    fn a_slow_receiver_delays_only_the_messages() {
        static GATE: Mutex<()> = Mutex::new(());
        static UNDER_WAY: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        let place = Place::new("slow", MAX_WAITING + 8);
        let mut hub = place.hub(|_| {
            MOST.fetch_max(
                UNDER_WAY.fetch_add(1, Ordering::SeqCst) + 1,
                Ordering::SeqCst,
            );
            drop(locked(&GATE));
            UNDER_WAY.fetch_sub(1, Ordering::SeqCst);
            "SENT_204".to_owned()
        });
        let receiver = locked(&GATE);
        look(&mut hub, 0);
        look(&mut hub, 1);
        assert_eq!(place.with_status(PENDING), MAX_WAITING);
        assert_eq!(place.with_status(NOT_SENT), 8);
        drop(receiver);
        look_until(&mut hub, 2, || place.with_status("SENT_204") == MAX_WAITING);
        assert_eq!(MOST.load(Ordering::SeqCst), 1, "messages under way at once");
        // Their places are free again.
        assert!(hub.post.waiting.is_empty());
    }

    /// F14: such a message was `PENDING` for ever.
    #[test]
    fn a_message_cut_off_by_a_restart_is_not_pending_for_ever() {
        static GATE: Mutex<()> = Mutex::new(());
        static SENT: AtomicUsize = AtomicUsize::new(0);
        let place = Place::new("restart", 1);
        let receiver = locked(&GATE);
        let mut before = place.hub(|_| {
            drop(locked(&GATE));
            "SENT_204".to_owned()
        });
        look(&mut before, 0);
        assert_eq!(place.with_status(PENDING), 1);
        drop(before);
        let mut after = place.hub(|_| {
            SENT.fetch_add(1, Ordering::SeqCst);
            "SENT_204".to_owned()
        });
        look(&mut after, 1);
        look(&mut after, 2);
        assert_eq!(place.with_status(INTERRUPTED), 1);
        assert_eq!(SENT.load(Ordering::SeqCst), 0, "messages repeated");
        drop(receiver);
    }

    /// The trading loop makes these looks, so none may wait for another program.
    #[test]
    fn a_look_does_not_wait_for_another_program() {
        let place = Place::new("busy", 1);
        let mut hub = place.hub(|_| "SENT_204".to_owned());
        let other = place.file().change().unwrap();
        let began = Instant::now();
        look(&mut hub, 0);
        look(&mut hub, 4);
        assert_eq!(hub.problem(), None);
        look(&mut hub, 5);
        assert!(began.elapsed() < Duration::from_secs(2));
        let problem = hub.problem().expect("a problem").to_owned();
        assert!(problem.contains("another program"), "{problem}");
        drop(other);
        look(&mut hub, 6);
        assert_eq!(hub.problem(), None);
        assert_eq!(place.file().read().unwrap().events.len(), 1);
    }

    /// F14: the daemon wrote back the rules that it had read before the look, so a
    /// rule that was turned off meanwhile was on again.
    #[test]
    fn a_rule_turned_off_during_a_look_stays_off() {
        let place = Place::new("turned-off", 1);
        let mut hub = place.hub(|_| "SENT_204".to_owned());
        let owner = Mutex::new(None);
        let quote = |_: &str| {
            let file = place.file();
            *owner.lock().unwrap() = Some(std::thread::spawn(move || {
                let mut edit = file.change().unwrap();
                edit.book.rules[0].enabled = false;
                edit.save().unwrap();
            }));
            std::thread::sleep(Duration::from_millis(100));
            Some(Decimal::TWO)
        };
        hub.evaluate(0, quote, None);
        owner.into_inner().unwrap().unwrap().join().unwrap();
        let book = place.file().read().unwrap();
        assert!(!book.rules[0].enabled, "it is on again");
        assert_eq!((book.rules[0].trigger_count, book.events.len()), (1, 1));
    }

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
