//! Validation of loaded configuration values.
//!
//! Parsing proves that a value has the right type; this module proves that it
//! is safe to run with. Every violation is reported as a [`ValidationError`]
//! carrying the dotted field path (for example `risk.max_gross_leverage`) and a
//! message that never contains a secret value.
//!
//! Rules enforced in Phase 1:
//!
//! - `mode` is `paper` or `testnet`; `live` is always rejected.
//! - `reporting_currency` is one of USD, EUR, GBP, GHS (enforced by the type).
//! - `timezone` is an IANA identifier (`UTC`, `America/New_York`,
//!   `Europe/London`, ...); the trading-day roll resolves it at runtime.
//! - risk percentages are finite and within `0..=100`, leverage within
//!   `1..=10`, and the order notional is positive.
//! - the loss that raises the first alert is above 0 and up to 100 percent of
//!   its limit.
//! - the AI monthly budget is not negative, and provider keys are references
//!   (`keyring:<name>` or `env:<VAR>`), never inline values.
//! - an enabled MCP HTTP transport binds a loopback address; `0.0.0.0` and
//!   `::` are rejected even when the transport is disabled.
//! - `data.*` provider chains name at least one provider and no provider
//!   twice, globally and in every per-symbol override. An unknown provider
//!   name is rejected at parse time, because [`ProviderId`] is an enum.
//! - `data.sql` caps stay inside the range the SQL console can honour: memory
//!   between 16 and 65536 MiB, 1 to 64 threads, and a 100 ms to 600 s budget.

use std::net::SocketAddr;

use ap_core::enums::ProviderId;

use crate::config::{
    AiConfig, AlertsConfig, AppConfig, Currency, DataConfig, McpConfig, Mode, RiskConfig,
};
use crate::policy::to_policy_for;
use crate::timezone::is_iana_time_zone;

/// Currencies accepted for reporting and risk limits.
const SUPPORTED_CURRENCIES: [Currency; 4] =
    [Currency::Usd, Currency::Eur, Currency::Gbp, Currency::Ghs];

/// A single configuration rule violation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{field}`: {message}")]
pub struct ValidationError {
    field: String,
    message: String,
}

impl ValidationError {
    /// Create an error for `field` (a dotted path such as `risk.max_daily_loss_pct`).
    #[must_use]
    pub fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }

    /// Dotted path of the offending setting.
    #[must_use]
    pub fn field(&self) -> &str {
        &self.field
    }

    /// Human-readable explanation; never contains a secret value.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Validate a fully resolved configuration.
///
/// # Errors
///
/// Returns the first [`ValidationError`] encountered, naming its field path.
pub fn validate(config: &AppConfig) -> Result<(), ValidationError> {
    check_mode(config.mode)?;
    check_timezone(&config.timezone)?;
    check_currency(config.reporting_currency)?;
    check_risk(&config.risk)?;
    check_alerts(&config.alerts)?;
    check_data(&config.data)?;
    check_policy(config)?;
    check_ai(&config.ai)?;
    check_mcp(&config.mcp)?;
    Ok(())
}

/// The mapped [`ap_core::types::RiskPolicy`] must pass its own validator, so
/// every limit the evaluator will read is checked at load time (B-27).
///
/// The mapping uses [`to_policy_for`], so the policy carries the configured
/// trading-day zone rather than the UTC default.
fn check_policy(config: &AppConfig) -> Result<(), ValidationError> {
    to_policy_for(config)
        .validate()
        .map_err(|error| ValidationError::new(format!("risk.{}", error.field()), error.reason()))
}

/// `live` is never allowed: it needs the `live` Cargo feature and explicit
/// confirmation, neither of which exists in Phase 1.
fn check_mode(mode: Mode) -> Result<(), ValidationError> {
    match mode {
        Mode::Paper | Mode::Testnet => Ok(()),
        Mode::Live => Err(ValidationError::new(
            "mode",
            "live trading is not supported; use `paper` or `testnet`",
        )),
    }
}

/// The zone must be an IANA identifier the trading-day roll can resolve.
///
/// The message quotes the offending value (a zone name is not a secret) so a
/// typo in `config.toml` can be corrected without re-reading the file.
fn check_timezone(timezone: &str) -> Result<(), ValidationError> {
    if is_iana_time_zone(timezone) {
        Ok(())
    } else {
        Err(ValidationError::new(
            "timezone",
            format!(
                "`{timezone}` is not an IANA time-zone identifier; use a name such as \
                 `UTC`, `America/New_York`, or `Europe/London`"
            ),
        ))
    }
}

/// The currency type already restricts the set; this keeps a single place for
/// future non-enumerated currencies and documents the contract.
fn check_currency(currency: Currency) -> Result<(), ValidationError> {
    if SUPPORTED_CURRENCIES.contains(&currency) {
        Ok(())
    } else {
        Err(ValidationError::new(
            "reporting_currency",
            "must be one of `USD`, `EUR`, `GBP`, or `GHS`",
        ))
    }
}

fn check_risk(risk: &RiskConfig) -> Result<(), ValidationError> {
    check_percentage("risk.max_daily_loss_pct", risk.max_daily_loss_pct)?;
    check_percentage("risk.max_drawdown_pct", risk.max_drawdown_pct)?;

    let leverage = risk.max_gross_leverage;
    if !leverage.is_finite() || !(1.0..=10.0).contains(&leverage) {
        return Err(ValidationError::new(
            "risk.max_gross_leverage",
            "must be a finite number between 1 and 10",
        ));
    }

    if risk.max_order_notional_usd <= 0 {
        return Err(ValidationError::new(
            "risk.max_order_notional_usd",
            "must be greater than zero",
        ));
    }

    Ok(())
}

/// Zero would be an alert for every loss, however small.
fn check_alerts(alerts: &AlertsConfig) -> Result<(), ValidationError> {
    let warning = alerts.loss_warning_pct;
    if !warning.is_finite() || warning <= 0.0 || warning > 100.0 {
        return Err(ValidationError::new(
            "alerts.loss_warning_pct",
            "must be a finite percentage above 0 and up to 100",
        ));
    }
    Ok(())
}

fn check_percentage(field: &str, value: f64) -> Result<(), ValidationError> {
    if !value.is_finite() || !(0.0..=100.0).contains(&value) {
        return Err(ValidationError::new(
            field,
            "must be a finite percentage between 0 and 100",
        ));
    }
    Ok(())
}

/// Provider chains must name at least one provider and no provider twice.
///
/// An unknown provider name never reaches this function: `ProviderId` is an
/// enum, so deserialization rejects it and the loader reports the key path.
/// What is left is the shape of the chain itself, which is what a supervisor
/// would otherwise discover at runtime as "no member to promote to".
fn check_data(data: &DataConfig) -> Result<(), ValidationError> {
    check_chain("data.streaming", &data.streaming)?;
    check_chain("data.history", &data.history)?;
    for (symbol, entry) in &data.symbols {
        if let Some(chain) = &entry.streaming {
            check_chain(&format!("data.symbols.{symbol}.streaming"), chain)?;
        }
        if let Some(chain) = &entry.history {
            check_chain(&format!("data.symbols.{symbol}.history"), chain)?;
        }
    }
    check_sql_limits(&data.sql)
}

/// The SQL console's caps must stay inside the range the runtime can honour.
///
/// A zero value would disable a safeguard (`DuckDB` reads `threads = 0` as
/// "every core", and a zero budget would interrupt every query), so each field
/// has an explicit floor and ceiling.
fn check_sql_limits(sql: &crate::config::SqlLimitsConfig) -> Result<(), ValidationError> {
    if !(16..=65_536).contains(&sql.max_memory_mb) {
        return Err(ValidationError::new(
            "data.sql.max_memory_mb",
            "must be between 16 and 65536 MiB",
        ));
    }
    if !(1..=64).contains(&sql.threads) {
        return Err(ValidationError::new(
            "data.sql.threads",
            "must be between 1 and 64",
        ));
    }
    if !(100..=600_000).contains(&sql.timeout_ms) {
        return Err(ValidationError::new(
            "data.sql.timeout_ms",
            "must be between 100 and 600000 milliseconds",
        ));
    }
    Ok(())
}

fn check_chain(field: &str, chain: &[ProviderId]) -> Result<(), ValidationError> {
    if chain.is_empty() {
        return Err(ValidationError::new(
            field,
            "must name at least one provider; an empty chain has nothing to fall back to",
        ));
    }
    for (index, provider) in chain.iter().enumerate() {
        if chain[..index].contains(provider) {
            return Err(ValidationError::new(
                field,
                format!("lists `{provider:?}` more than once"),
            ));
        }
    }
    Ok(())
}

fn check_ai(ai: &AiConfig) -> Result<(), ValidationError> {
    if ai.monthly_budget_usd < 0 {
        return Err(ValidationError::new(
            "ai.monthly_budget_usd",
            "must not be negative",
        ));
    }

    for (name, provider) in &ai.providers {
        let Some(key) = &provider.key else {
            continue;
        };
        let is_keyring = key
            .strip_prefix("keyring:")
            .is_some_and(|reference| !reference.is_empty());
        let is_env = key
            .strip_prefix("env:")
            .is_some_and(|reference| !reference.is_empty());
        if !is_keyring && !is_env {
            return Err(ValidationError::new(
                format!("ai.providers.{name}.key"),
                "must be a `keyring:<name>` or `env:<VAR>` reference; inline values are not allowed",
            ));
        }
    }

    Ok(())
}

fn check_mcp(mcp: &McpConfig) -> Result<(), ValidationError> {
    let bind = mcp.http.bind.trim();
    let Ok(address) = bind.parse::<SocketAddr>() else {
        return Err(ValidationError::new(
            "mcp.http.bind",
            "must be a socket address such as `127.0.0.1:7878`",
        ));
    };

    if address.ip().is_unspecified() {
        return Err(ValidationError::new(
            "mcp.http.bind",
            "must not bind an unspecified address (`0.0.0.0` or `::`)",
        ));
    }

    if mcp.http.enabled && !address.ip().is_loopback() {
        return Err(ValidationError::new(
            "mcp.http.bind",
            "must bind a loopback address (`127.0.0.1` or `::1`)",
        ));
    }

    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use crate::config::{
        AiProviderConfig, AppConfig, Currency, DataConfig, McpHttpConfig, Mode, RiskConfig,
        SqlLimitsConfig, SymbolProviders,
    };

    use super::validate;

    fn assert_field(config: &AppConfig, expected: &str) {
        let error = validate(config).unwrap_err();
        assert_eq!(error.field(), expected, "{error}");
    }

    #[test]
    fn default_config_is_valid() {
        validate(&AppConfig::default()).unwrap();
    }

    #[test]
    fn rejects_an_empty_streaming_chain() {
        let base = AppConfig::default();
        let config = AppConfig {
            data: DataConfig {
                streaming: Vec::new(),
                ..base.data
            },
            ..base
        };
        assert_field(&config, "data.streaming");
    }

    #[test]
    fn rejects_an_empty_history_chain() {
        let base = AppConfig::default();
        let config = AppConfig {
            data: DataConfig {
                history: Vec::new(),
                ..base.data
            },
            ..base
        };
        assert_field(&config, "data.history");
    }

    #[test]
    fn rejects_a_provider_listed_twice() {
        let base = AppConfig::default();
        let config = AppConfig {
            data: DataConfig {
                streaming: vec![
                    ap_core::enums::ProviderId::Hyperliquid,
                    ap_core::enums::ProviderId::Kraken,
                    ap_core::enums::ProviderId::Hyperliquid,
                ],
                ..base.data
            },
            ..base
        };
        assert_field(&config, "data.streaming");
    }

    #[test]
    fn rejects_an_empty_symbol_override() {
        let base = AppConfig::default();
        let mut symbols = std::collections::BTreeMap::new();
        symbols.insert(
            "SPY".to_owned(),
            SymbolProviders {
                streaming: Some(Vec::new()),
                history: None,
            },
        );
        let config = AppConfig {
            data: DataConfig {
                symbols,
                ..base.data
            },
            ..base
        };
        assert_field(&config, "data.symbols.SPY.streaming");
    }

    #[test]
    fn accepts_paper_and_testnet() {
        for mode in [Mode::Paper, Mode::Testnet] {
            let config = AppConfig {
                mode,
                ..AppConfig::default()
            };
            validate(&config).unwrap();
        }
    }

    #[test]
    fn rejects_live_mode() {
        let config = AppConfig {
            mode: Mode::Live,
            ..AppConfig::default()
        };

        assert_field(&config, "mode");
    }

    #[test]
    fn accepts_iana_timezones() {
        for timezone in ["UTC", "America/New_York", "Europe/London", "Asia/Tokyo"] {
            let config = AppConfig {
                timezone: timezone.to_owned(),
                ..AppConfig::default()
            };

            validate(&config).unwrap();
        }
    }

    #[test]
    fn rejects_unknown_timezone_naming_field_and_value() {
        let config = AppConfig {
            timezone: "Mars/Olympus".to_owned(),
            ..AppConfig::default()
        };

        let error = validate(&config).unwrap_err();

        assert_eq!(error.field(), "timezone");
        assert!(
            error.message().contains("Mars/Olympus"),
            "the message must quote the rejected zone: {error}"
        );
    }

    #[test]
    fn accepts_every_supported_currency() {
        for currency in [Currency::Usd, Currency::Eur, Currency::Gbp, Currency::Ghs] {
            let config = AppConfig {
                reporting_currency: currency,
                ..AppConfig::default()
            };
            validate(&config).unwrap();
        }
    }

    #[test]
    fn rejects_negative_monthly_budget() {
        let mut config = AppConfig::default();
        config.ai.monthly_budget_usd = -1;

        assert_field(&config, "ai.monthly_budget_usd");
    }

    #[test]
    fn rejects_out_of_range_daily_loss() {
        for value in [-0.1, 100.1, f64::NAN, f64::INFINITY] {
            let config = AppConfig {
                risk: RiskConfig {
                    max_daily_loss_pct: value,
                    ..RiskConfig::default()
                },
                ..AppConfig::default()
            };
            assert_field(&config, "risk.max_daily_loss_pct");
        }
    }

    #[test]
    fn rejects_out_of_range_drawdown() {
        for value in [-1.0, 101.0, f64::NAN] {
            let config = AppConfig {
                risk: RiskConfig {
                    max_drawdown_pct: value,
                    ..RiskConfig::default()
                },
                ..AppConfig::default()
            };
            assert_field(&config, "risk.max_drawdown_pct");
        }
    }

    #[test]
    fn rejects_leverage_outside_one_to_ten() {
        for value in [0.5, 0.0, 10.1, f64::NAN, f64::INFINITY] {
            let config = AppConfig {
                risk: RiskConfig {
                    max_gross_leverage: value,
                    ..RiskConfig::default()
                },
                ..AppConfig::default()
            };
            assert_field(&config, "risk.max_gross_leverage");
        }
    }

    #[test]
    fn accepts_leverage_bounds() {
        for value in [1.0, 10.0] {
            let config = AppConfig {
                risk: RiskConfig {
                    max_gross_leverage: value,
                    ..RiskConfig::default()
                },
                ..AppConfig::default()
            };
            validate(&config).unwrap();
        }
    }

    #[test]
    fn rejects_non_positive_order_notional() {
        for value in [0, -1] {
            let config = AppConfig {
                risk: RiskConfig {
                    max_order_notional_usd: value,
                    ..RiskConfig::default()
                },
                ..AppConfig::default()
            };
            assert_field(&config, "risk.max_order_notional_usd");
        }
    }

    #[test]
    fn accepts_loopback_mcp_binds() {
        for bind in ["127.0.0.1:7878", "[::1]:7878"] {
            let mut config = AppConfig::default();
            config.mcp.http = McpHttpConfig {
                enabled: true,
                bind: bind.to_owned(),
            };
            validate(&config).unwrap();
        }
    }

    #[test]
    fn rejects_unspecified_mcp_binds_even_when_disabled() {
        for bind in ["0.0.0.0:7878", "[::]:7878"] {
            let mut config = AppConfig::default();
            config.mcp.http = McpHttpConfig {
                enabled: false,
                bind: bind.to_owned(),
            };
            assert_field(&config, "mcp.http.bind");
        }
    }

    #[test]
    fn rejects_public_bind_when_http_enabled() {
        let mut config = AppConfig::default();
        config.mcp.http = McpHttpConfig {
            enabled: true,
            bind: "192.168.1.10:7878".to_owned(),
        };

        assert_field(&config, "mcp.http.bind");
    }

    #[test]
    fn rejects_non_ip_bind() {
        let mut config = AppConfig::default();
        config.mcp.http = McpHttpConfig {
            enabled: true,
            bind: "localhost:7878".to_owned(),
        };

        assert_field(&config, "mcp.http.bind");
    }

    #[test]
    fn rejects_inline_provider_value_without_echoing_it() {
        const INLINE: &str = "plain-value-not-a-reference";
        let mut config = AppConfig::default();
        config.ai.providers.insert(
            "anthropic".to_owned(),
            AiProviderConfig {
                key: Some(INLINE.to_owned()),
                base_url: None,
            },
        );

        let error = validate(&config).unwrap_err();

        assert_eq!(error.field(), "ai.providers.anthropic.key");
        assert!(!error.to_string().contains(INLINE));
    }

    #[test]
    fn rejects_empty_reference() {
        let mut config = AppConfig::default();
        config.ai.providers.insert(
            "anthropic".to_owned(),
            AiProviderConfig {
                key: Some("keyring:".to_owned()),
                base_url: None,
            },
        );

        assert_field(&config, "ai.providers.anthropic.key");
    }

    #[test]
    fn accepts_keyring_and_env_references() {
        let mut config = AppConfig::default();
        config.ai.providers.insert(
            "anthropic".to_owned(),
            AiProviderConfig {
                key: Some("keyring:anthropic".to_owned()),
                base_url: None,
            },
        );
        config.ai.providers.insert(
            "openrouter".to_owned(),
            AiProviderConfig {
                key: Some("env:OPENROUTER_API_KEY".to_owned()),
                base_url: None,
            },
        );

        validate(&config).unwrap();
    }

    #[test]
    fn rejects_out_of_range_sql_limits() {
        let base = AppConfig::default();
        for (sql, field) in [
            (
                SqlLimitsConfig {
                    max_memory_mb: 15,
                    ..base.data.sql
                },
                "data.sql.max_memory_mb",
            ),
            (
                SqlLimitsConfig {
                    max_memory_mb: 65_537,
                    ..base.data.sql
                },
                "data.sql.max_memory_mb",
            ),
            (
                SqlLimitsConfig {
                    threads: 0,
                    ..base.data.sql
                },
                "data.sql.threads",
            ),
            (
                SqlLimitsConfig {
                    threads: 65,
                    ..base.data.sql
                },
                "data.sql.threads",
            ),
            (
                SqlLimitsConfig {
                    timeout_ms: 99,
                    ..base.data.sql
                },
                "data.sql.timeout_ms",
            ),
            (
                SqlLimitsConfig {
                    timeout_ms: 600_001,
                    ..base.data.sql
                },
                "data.sql.timeout_ms",
            ),
        ] {
            let config = AppConfig {
                data: DataConfig {
                    sql,
                    ..base.data.clone()
                },
                ..base.clone()
            };
            assert_field(&config, field);
        }
    }

    #[test]
    fn accepts_tightened_sql_limits() {
        let mut config = AppConfig::default();
        config.data.sql = SqlLimitsConfig {
            max_memory_mb: 16,
            threads: 1,
            timeout_ms: 100,
        };
        validate(&config).unwrap();
    }
}
