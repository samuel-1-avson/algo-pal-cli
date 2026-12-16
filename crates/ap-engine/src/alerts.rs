//! Price alert evaluation and SSRF-safe webhook destination checks (`O-03`).
//!
//! Rules watch marked prices, a rolling daemon-side RSI, and portfolio drawdown.
//! They never place orders: a trigger only records an event and, when webhooks
//! are explicitly enabled in configuration, asks the caller to POST one message
//! to an allowlisted public chat host.
//!
//! Boundaries:
//!
//! - Webhook destinations live in secrets, never in rules. A rule stores only a
//!   secret reference (`env:NAME` or `keyring:name`), so the rules file and every
//!   JSON reply stay free of URLs.
//! - [`validate_webhook_destination`] refuses plain HTTP, credentials in the
//!   URL, non-443 ports, loopback/private hosts and every host not on
//!   [`ALLOWED_WEBHOOK_HOSTS`] before any request is made.
//! - RSI and drawdown conditions are edge-triggered (`previous_*` fields), so
//!   repeated ticks while a reading stays above the threshold fire once; price
//!   conditions deduplicate with the rule's cooldown.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use ap_core::enums::{AlertConditionType, AlertSeverity};
use ap_core::types::AlertRule;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Number of recent minute changes used for the daemon-side RSI.
pub const RSI_PERIOD: usize = 14;

/// Oldest minute changes kept per symbol before discarding.
const RSI_KEEP: usize = 64;

/// Public chat hosts accepted as webhook destinations.
pub const ALLOWED_WEBHOOK_HOSTS: [&str; 4] = [
    "api.telegram.org",
    "discord.com",
    "discordapp.com",
    "hooks.slack.com",
];

/// Parses a human CLI condition name (`price_above`, `rsi_below`, ...).
#[must_use]
pub fn condition_from_str(raw: &str) -> Option<AlertConditionType> {
    let name = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    match name.as_str() {
        "price_above" | "above" => Some(AlertConditionType::PriceAbove),
        "price_below" | "below" => Some(AlertConditionType::PriceBelow),
        "rsi_above" => Some(AlertConditionType::RsiAbove),
        "rsi_below" => Some(AlertConditionType::RsiBelow),
        "drawdown_above" => Some(AlertConditionType::DrawdownAbove),
        _ => None,
    }
}

/// Wire name of a condition, as written in JSON and event records.
#[must_use]
pub fn condition_wire(condition: AlertConditionType) -> &'static str {
    match condition {
        AlertConditionType::PriceAbove => "PRICE_ABOVE",
        AlertConditionType::PriceBelow => "PRICE_BELOW",
        AlertConditionType::RsiAbove => "RSI_ABOVE",
        AlertConditionType::RsiBelow => "RSI_BELOW",
        AlertConditionType::DrawdownAbove => "DRAWDOWN_ABOVE",
        _ => "UNKNOWN",
    }
}

/// Parses a CLI severity (`info`, `warn`, `critical`).
#[must_use]
pub fn severity_from_str(raw: &str) -> Option<AlertSeverity> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "info" => Some(AlertSeverity::Info),
        "warn" => Some(AlertSeverity::Warn),
        "critical" => Some(AlertSeverity::Critical),
        _ => None,
    }
}

/// Wire name of a severity.
#[must_use]
pub fn severity_wire(severity: AlertSeverity) -> &'static str {
    match severity {
        AlertSeverity::Info => "INFO",
        AlertSeverity::Warn => "WARN",
        AlertSeverity::Critical => "CRITICAL",
        _ => "UNKNOWN",
    }
}

/// Rolling per-symbol RSI observations built from marked prices.
#[derive(Debug, Default)]
pub struct RsiTracker {
    buckets: BTreeMap<String, RsiBucket>,
}

#[derive(Debug)]
struct RsiBucket {
    minute: i64,
    last_price: Option<f64>,
    changes: VecDeque<f64>,
}

impl RsiTracker {
    /// Records one mark for `symbol`. Only the first mark in each new minute
    /// adds a price change, so intra-minute ticks do not distort the series.
    pub fn observe(&mut self, symbol: &str, price: f64, now_ms: i64) {
        if !price.is_finite() || price <= 0.0 {
            return;
        }
        let minute = now_ms.div_euclid(60_000);
        let bucket = self
            .buckets
            .entry(symbol.to_owned())
            .or_insert_with(|| RsiBucket {
                minute,
                last_price: Some(price),
                changes: VecDeque::new(),
            });
        if minute > bucket.minute {
            if let Some(previous) = bucket.last_price {
                let change = price - previous;
                if change.is_finite() {
                    bucket.changes.push_back(change);
                    while bucket.changes.len() > RSI_KEEP {
                        bucket.changes.pop_front();
                    }
                }
            }
            bucket.minute = minute;
        }
        bucket.last_price = Some(price);
    }

    /// Simple-average RSI over the most recent [`RSI_PERIOD`] minute changes.
    #[must_use]
    pub fn rsi(&self, symbol: &str) -> Option<f64> {
        let bucket = self.buckets.get(symbol)?;
        if bucket.changes.is_empty() {
            return None;
        }
        rsi_from_changes(&bucket.changes)
    }
}

/// RSI from a deque of price changes (oldest first).
fn rsi_from_changes(changes: &VecDeque<f64>) -> Option<f64> {
    let window: Vec<f64> = changes.iter().rev().take(RSI_PERIOD).copied().collect();
    if window.is_empty() {
        return None;
    }
    let mut gains = 0.0;
    let mut losses = 0.0;
    for change in &window {
        if *change > 0.0 {
            gains += change;
        } else {
            losses -= change;
        }
    }
    let count = u32::try_from(window.len()).map_or(f64::NAN, f64::from);
    let average_gain = gains / count;
    let average_loss = losses / count;
    if average_loss == 0.0 {
        return Some(if average_gain == 0.0 { 50.0 } else { 100.0 });
    }
    let strength = average_gain / average_loss;
    Some(100.0 - 100.0 / (1.0 + strength))
}

/// One evaluation snapshot for the currently marked symbol.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Observation {
    /// Latest mark, if any.
    pub price: Option<Decimal>,
    /// Current daemon-side RSI, if enough observations exist.
    pub rsi: Option<f64>,
    /// RSI from the previous evaluation (for edge detection).
    pub previous_rsi: Option<f64>,
    /// Current portfolio drawdown percent, if the account is readable.
    pub drawdown_pct: Option<f64>,
    /// Drawdown from the previous evaluation (for edge detection).
    pub previous_drawdown_pct: Option<f64>,
}

/// Outcome of evaluating one rule against one observation.
#[derive(Debug, Clone, PartialEq)]
pub enum Evaluation {
    /// The rule is disabled.
    Disabled,
    /// The condition is not met, or its reading is unavailable.
    Quiet,
    /// The condition is met but the rule is inside its cooldown.
    CoolingDown,
    /// The rule fires: observed value and the human message.
    Triggered {
        /// Numeric observed value (price, RSI, or drawdown percent).
        observed_value: f64,
        /// Reference-format alert message.
        message: String,
    },
}

/// Evaluates one rule at `now_ms`.
///
/// Price conditions are inclusive (`>=` / `<=`, matching the web reference) and
/// deduplicate with `cooldown_sec`. RSI and drawdown conditions are
/// edge-triggered: they fire on the first true reading or when crossing from
/// false to true, and stay quiet while the reading remains true.
#[must_use]
pub fn evaluate_periodic(rule: &AlertRule, observation: &Observation, now_ms: i64) -> Evaluation {
    if !rule.enabled {
        return Evaluation::Disabled;
    }
    if let Some(last) = rule.last_triggered_at {
        let elapsed = now_ms.saturating_sub(last.as_millisecond());
        let cooldown = i64::from(rule.cooldown_sec).saturating_mul(1000);
        if elapsed < cooldown {
            return Evaluation::CoolingDown;
        }
    }
    let threshold = decimal_to_f64(rule.threshold);
    let fired = match rule.condition {
        AlertConditionType::PriceAbove => observation
            .price
            .and_then(|price| (price >= rule.threshold).then(|| decimal_to_f64(price))),
        AlertConditionType::PriceBelow => observation
            .price
            .and_then(|price| (price <= rule.threshold).then(|| decimal_to_f64(price))),
        AlertConditionType::RsiAbove => observation.rsi.and_then(|value| {
            let rising = observation
                .previous_rsi
                .is_none_or(|previous| previous < threshold);
            (value >= threshold && rising).then_some(value)
        }),
        AlertConditionType::RsiBelow => observation.rsi.and_then(|value| {
            let falling = observation
                .previous_rsi
                .is_none_or(|previous| previous > threshold);
            (value <= threshold && falling).then_some(value)
        }),
        AlertConditionType::DrawdownAbove => observation.drawdown_pct.and_then(|value| {
            let rising = observation
                .previous_drawdown_pct
                .is_none_or(|previous| previous < threshold);
            (value >= threshold && rising).then_some(value)
        }),
        _ => None,
    };
    match fired {
        Some(observed_value) => Evaluation::Triggered {
            observed_value,
            message: alert_message(rule, observed_value),
        },
        None => Evaluation::Quiet,
    }
}

/// Builds the reference-format alert message, e.g.
/// `BTC/USD PRICE ABOVE 65000 (observed 66000.0000)`.
#[must_use]
pub fn alert_message(rule: &AlertRule, observed_value: f64) -> String {
    format!(
        "{} {} {} (observed {:.4})",
        rule.symbol,
        condition_wire(rule.condition).replace('_', " "),
        rule.threshold,
        observed_value
    )
}

/// Converts a threshold decimal to `f64` for indicator comparisons.
fn decimal_to_f64(value: Decimal) -> f64 {
    value.to_string().parse::<f64>().unwrap_or(f64::NAN)
}

/// Why a webhook destination was refused. Messages never echo the URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebhookRejection {
    /// The destination is not a syntactically valid absolute URL.
    Malformed,
    /// The destination is not HTTPS.
    InsecureScheme,
    /// The destination embeds credentials.
    Credentials,
    /// The destination names a port other than 443.
    Port,
    /// The destination host is not on the allowlist.
    Host,
}

impl WebhookRejection {
    /// Fixed, URL-free operator message.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Malformed => "webhook destination is malformed",
            Self::InsecureScheme => "webhook destination must use HTTPS",
            Self::Credentials => "webhook destination must not embed credentials",
            Self::Port => "webhook destination must use the default HTTPS port",
            Self::Host => "webhook host is not on the notification allowlist",
        }
    }
}

impl fmt::Display for WebhookRejection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

/// Validates a resolved webhook destination without echoing it in errors.
///
/// Only `https://` on a host listed in [`ALLOWED_WEBHOOK_HOSTS`] (optionally
/// with explicit `:443`) is accepted. Loopback, private, IP-literal and
/// lookalike hosts are refused. Returns the lowercase host on success.
///
/// # Errors
///
/// Returns a [`WebhookRejection`] naming why the destination is refused.
pub fn validate_webhook_destination(raw: &str) -> Result<&'static str, WebhookRejection> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(WebhookRejection::Malformed);
    }
    if trimmed
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        return Err(WebhookRejection::InsecureScheme);
    }
    let Some(rest) = trimmed
        .get(..8)
        .filter(|prefix| prefix.eq_ignore_ascii_case("https://"))
        .map(|_| &trimmed[8..])
    else {
        return Err(WebhookRejection::Malformed);
    };
    if rest.is_empty() {
        return Err(WebhookRejection::Malformed);
    }
    if rest.contains('#') {
        return Err(WebhookRejection::Malformed);
    }
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(WebhookRejection::Malformed);
    }
    if authority.contains('@') {
        return Err(WebhookRejection::Credentials);
    }
    if authority.starts_with('[') {
        return Err(WebhookRejection::Host);
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if let Some(port) = port
        && port != "443"
    {
        return Err(WebhookRejection::Port);
    }
    if host.is_empty() || host.starts_with('[') || host.contains('%') {
        return Err(WebhookRejection::Host);
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
    {
        return Err(WebhookRejection::Malformed);
    }
    if host == "localhost" || host.parse::<std::net::IpAddr>().is_ok() {
        return Err(WebhookRejection::Host);
    }
    ALLOWED_WEBHOOK_HOSTS
        .iter()
        .find(|allowed| **allowed == host)
        .copied()
        .ok_or(WebhookRejection::Host)
}

/// Payload for an allowed host: `text` for Telegram and Slack, `content` for
/// Discord, each prefixed with `[QUANT//OS] ` like the web reference.
#[must_use]
pub fn payload_for_host(host: &str, message: &str) -> Value {
    let text = format!("[QUANT//OS] {message}");
    if host.eq_ignore_ascii_case("api.telegram.org") || host.eq_ignore_ascii_case("hooks.slack.com")
    {
        json!({ "text": text })
    } else {
        json!({ "content": text })
    }
}

/// Maps an HTTP result onto the stored `webhookStatus` value.
#[must_use]
pub fn delivery_status(success: bool, status: u16) -> String {
    if success {
        format!("SENT_{status}")
    } else {
        format!("HTTP_{status}")
    }
}

/// One persisted trigger of a price alert rule, also the shape printed by
/// `algopal alerts events --json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertEvent {
    /// Stable event identifier.
    pub id: String,
    /// Rule that fired.
    pub rule_id: String,
    /// Watched symbol.
    pub symbol: String,
    /// Condition wire name.
    pub condition: String,
    /// Severity wire name.
    pub severity: String,
    /// Rule threshold rendered as text.
    pub threshold: String,
    /// Numeric observed value.
    pub observed_value: f64,
    /// Human message.
    pub message: String,
    /// Trigger time, Unix milliseconds.
    pub triggered_at: i64,
    /// Webhook result status (`DISABLED`, `PENDING`, `SENT_204`, ...), absent
    /// when the rule has no webhook destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_status: Option<String>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use ap_core::enums::{AlertConditionType, AlertSeverity};
    use ap_core::{AlertRuleId, types::AlertRule};
    use jiff::Timestamp as JiffTimestamp;
    use rust_decimal::Decimal;
    use serde_json::json;

    use super::*;

    fn rule(
        condition: AlertConditionType,
        threshold: Decimal,
        cooldown_sec: u32,
        enabled: bool,
    ) -> AlertRule {
        AlertRule {
            id: AlertRuleId::from_ulid(ulid::Ulid::new()),
            symbol: "BTC/USD".to_owned(),
            condition,
            threshold,
            severity: AlertSeverity::Warn,
            cooldown_sec,
            webhook_url: None,
            enabled,
            last_triggered_at: None,
            trigger_count: 0,
            created_at: JiffTimestamp::from_millisecond(1_000).unwrap(),
        }
    }

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn price(value: &str) -> Decimal {
        dec(value)
    }

    #[test]
    fn condition_and_severity_names_round_trip() {
        assert_eq!(
            condition_from_str("price_above"),
            Some(AlertConditionType::PriceAbove)
        );
        assert_eq!(
            condition_from_str("Price-Below"),
            Some(AlertConditionType::PriceBelow)
        );
        assert_eq!(
            condition_from_str("RSI_ABOVE"),
            Some(AlertConditionType::RsiAbove)
        );
        assert_eq!(
            condition_from_str("drawdown above"),
            Some(AlertConditionType::DrawdownAbove)
        );
        assert_eq!(condition_from_str("crosses"), None);
        for condition in [
            AlertConditionType::PriceAbove,
            AlertConditionType::PriceBelow,
            AlertConditionType::RsiAbove,
            AlertConditionType::RsiBelow,
            AlertConditionType::DrawdownAbove,
        ] {
            assert_eq!(
                condition_from_str(condition_wire(condition)),
                Some(condition)
            );
        }
        assert_eq!(severity_from_str("warn"), Some(AlertSeverity::Warn));
        assert_eq!(severity_from_str("CRITICAL"), Some(AlertSeverity::Critical));
        assert_eq!(severity_from_str("loud"), None);
        assert_eq!(severity_wire(AlertSeverity::Info), "INFO");
        assert_eq!(severity_wire(AlertSeverity::Critical), "CRITICAL");
    }

    #[test]
    fn price_conditions_are_inclusive_and_respect_disabled_cooldown() {
        let above = rule(AlertConditionType::PriceAbove, dec("100"), 30, true);
        let at = Observation {
            price: Some(price("100")),
            ..Observation::default()
        };
        assert!(matches!(
            evaluate_periodic(&above, &at, 1_000),
            Evaluation::Triggered { observed_value, .. } if (observed_value - 100.0).abs() < 1e-9
        ));
        let quiet = Observation {
            price: Some(price("99.99")),
            ..Observation::default()
        };
        assert_eq!(evaluate_periodic(&above, &quiet, 1_000), Evaluation::Quiet);
        let absent = Observation::default();
        assert_eq!(evaluate_periodic(&above, &absent, 1_000), Evaluation::Quiet);

        let below = rule(AlertConditionType::PriceBelow, dec("100"), 30, true);
        assert!(matches!(
            evaluate_periodic(&below, &at, 1_000),
            Evaluation::Triggered { observed_value, .. } if (observed_value - 100.0).abs() < 1e-9
        ));

        let disabled = rule(AlertConditionType::PriceAbove, dec("100"), 30, false);
        assert_eq!(
            evaluate_periodic(&disabled, &at, 1_000),
            Evaluation::Disabled
        );

        let mut cooling = rule(AlertConditionType::PriceAbove, dec("100"), 30, true);
        cooling.last_triggered_at = Some(JiffTimestamp::from_millisecond(10_000).unwrap());
        assert_eq!(
            evaluate_periodic(&cooling, &at, 39_999),
            Evaluation::CoolingDown
        );
        assert_eq!(
            evaluate_periodic(&cooling, &at, 39_000),
            Evaluation::CoolingDown
        );
        assert!(matches!(
            evaluate_periodic(&cooling, &at, 40_000),
            Evaluation::Triggered { .. }
        ));
        assert_eq!(
            evaluate_periodic(&cooling, &at, 5_000),
            Evaluation::CoolingDown
        );
    }

    #[test]
    fn rsi_and_drawdown_are_edge_triggered() {
        let rsi = rule(AlertConditionType::RsiAbove, dec("70"), 0, true);
        let cold = Observation {
            rsi: Some(65.0),
            previous_rsi: Some(60.0),
            ..Observation::default()
        };
        assert_eq!(evaluate_periodic(&rsi, &cold, 1_000), Evaluation::Quiet);
        let first = Observation {
            rsi: Some(75.0),
            previous_rsi: None,
            ..Observation::default()
        };
        assert!(matches!(
            evaluate_periodic(&rsi, &first, 1_000),
            Evaluation::Triggered { observed_value, .. } if (observed_value - 75.0).abs() < 1e-9
        ));
        let repeated = Observation {
            rsi: Some(76.0),
            previous_rsi: Some(75.0),
            ..Observation::default()
        };
        assert_eq!(evaluate_periodic(&rsi, &repeated, 1_000), Evaluation::Quiet);
        let recross = Observation {
            rsi: Some(72.0),
            previous_rsi: Some(68.0),
            ..Observation::default()
        };
        assert!(matches!(
            evaluate_periodic(&rsi, &recross, 1_000),
            Evaluation::Triggered { .. }
        ));

        let below = rule(AlertConditionType::RsiBelow, dec("30"), 0, true);
        let falling = Observation {
            rsi: Some(25.0),
            previous_rsi: None,
            ..Observation::default()
        };
        assert!(matches!(
            evaluate_periodic(&below, &falling, 1_000),
            Evaluation::Triggered { .. }
        ));
        let stays = Observation {
            rsi: Some(20.0),
            previous_rsi: Some(25.0),
            ..Observation::default()
        };
        assert_eq!(evaluate_periodic(&below, &stays, 1_000), Evaluation::Quiet);

        let drawdown = rule(AlertConditionType::DrawdownAbove, dec("5"), 0, true);
        let quiet = Observation {
            drawdown_pct: Some(4.0),
            ..Observation::default()
        };
        assert_eq!(
            evaluate_periodic(&drawdown, &quiet, 1_000),
            Evaluation::Quiet
        );
        let crossed = Observation {
            drawdown_pct: Some(5.5),
            previous_drawdown_pct: Some(4.0),
            ..Observation::default()
        };
        assert!(matches!(
            evaluate_periodic(&drawdown, &crossed, 1_000),
            Evaluation::Triggered { observed_value, .. } if (observed_value - 5.5).abs() < 1e-9
        ));
        let still = Observation {
            drawdown_pct: Some(6.0),
            previous_drawdown_pct: Some(5.5),
            ..Observation::default()
        };
        assert_eq!(
            evaluate_periodic(&drawdown, &still, 1_000),
            Evaluation::Quiet
        );
        let no_account = Observation::default();
        assert_eq!(
            evaluate_periodic(&drawdown, &no_account, 1_000),
            Evaluation::Quiet
        );
    }

    #[test]
    fn message_matches_reference_format() {
        let above = rule(AlertConditionType::PriceAbove, dec("65000"), 300, true);
        assert_eq!(
            alert_message(&above, 66_000.0),
            "BTC/USD PRICE ABOVE 65000 (observed 66000.0000)"
        );
        let rsi = rule(AlertConditionType::RsiAbove, dec("70"), 300, true);
        assert_eq!(
            alert_message(&rsi, 74.25),
            "BTC/USD RSI ABOVE 70 (observed 74.2500)"
        );
    }

    #[test]
    fn rsi_tracker_builds_minute_changes_and_bounds() {
        let mut tracker = RsiTracker::default();
        tracker.observe("BTC/USD", 100.0, 0);
        tracker.observe("BTC/USD", 101.0, 30_000); // same minute: no change yet
        assert_eq!(tracker.rsi("BTC/USD"), None);
        tracker.observe("BTC/USD", 102.0, 60_000); // minute rollover: +2
        assert_eq!(tracker.rsi("BTC/USD"), Some(100.0));
        tracker.observe("BTC/USD", 99.0, 120_000); // change -2 -> mixed
        let mixed = tracker.rsi("BTC/USD").unwrap();
        assert!(mixed > 0.0 && mixed < 100.0, "{mixed}");
        tracker.observe("BTC/USD", 0.0, 180_000); // ignored, no change recorded
        tracker.observe("BTC/USD", f64::NAN, 240_000);
        assert_eq!(tracker.rsi("BTC/USD"), Some(mixed));
        assert_eq!(tracker.rsi("ETH/USD"), None);

        let mut flat = RsiTracker::default();
        flat.observe("SOL/USD", 10.0, 0);
        flat.observe("SOL/USD", 10.0, 60_000);
        assert_eq!(flat.rsi("SOL/USD"), Some(50.0));
    }

    #[test]
    fn price_alerts_webhook_allowlist_is_strict() {
        for host in ALLOWED_WEBHOOK_HOSTS {
            let good = format!("https://{host}/api/hook/abc");
            assert_eq!(validate_webhook_destination(&good), Ok(host));
        }
        assert_eq!(
            validate_webhook_destination("https://DISCORD.com:443/api/hooks/1/x"),
            Ok("discord.com")
        );
        assert_eq!(
            validate_webhook_destination("  https://discord.com./api  "),
            Ok("discord.com")
        );

        let with_credentials =
            ["https://", "user", ":", "pass", "@", "discord.com", "/api"].concat();
        let bad = [
            ("http://discord.com/api", WebhookRejection::InsecureScheme),
            ("ftp://discord.com/api", WebhookRejection::Malformed),
            (with_credentials.as_str(), WebhookRejection::Credentials),
            ("https://discord.com:8443/api", WebhookRejection::Port),
            ("https://discord.com.evil./api", WebhookRejection::Host),
            ("https://localhost/api", WebhookRejection::Host),
            ("https://127.0.0.1/api", WebhookRejection::Host),
            ("https://10.0.0.5/api", WebhookRejection::Host),
            ("https://169.254.169.254/latest", WebhookRejection::Host),
            ("https://[::1]/api", WebhookRejection::Host),
            ("https://evil-discord.com/api", WebhookRejection::Host),
            ("https://discord.com/api#frag", WebhookRejection::Malformed),
            ("https://discord.com/api path", WebhookRejection::Malformed),
            ("", WebhookRejection::Malformed),
            ("not a url", WebhookRejection::Malformed),
        ];
        for (raw, reason) in bad {
            assert_eq!(validate_webhook_destination(raw), Err(reason), "{raw}");
        }
    }

    #[test]
    fn payloads_and_status_mapping_follow_reference() {
        assert_eq!(
            payload_for_host("discord.com", "BTC/USD PRICE ABOVE 1"),
            json!({ "content": "[QUANT//OS] BTC/USD PRICE ABOVE 1" })
        );
        assert_eq!(
            payload_for_host("api.telegram.org", "msg"),
            json!({ "text": "[QUANT//OS] msg" })
        );
        assert_eq!(
            payload_for_host("hooks.slack.com", "msg"),
            json!({ "text": "[QUANT//OS] msg" })
        );
        assert_eq!(delivery_status(true, 204), "SENT_204");
        assert_eq!(delivery_status(false, 429), "HTTP_429");
        assert_eq!(
            WebhookRejection::Host.message(),
            "webhook host is not on the notification allowlist"
        );
    }
}
