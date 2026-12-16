//! Layered application configuration and defaults.
//!
//! Values are layered, lowest priority first:
//!
//! 1. built-in defaults ([`AppConfig::default`], mirroring
//!    `TARGET_ARCHITECTURE` section 11),
//! 2. `config.toml` inside [`AppPaths::config_dir`],
//! 3. `ALGOPAL_*` environment variables, with `__` separating nested keys
//!    (for example `ALGOPAL_RISK__MAX_DAILY_LOSS_PCT=1.5`),
//! 4. explicit [`ConfigOverrides`] supplied by CLI flags.
//!
//! Every configuration struct rejects unknown keys, so a typo in `config.toml`
//! is an error instead of a silently ignored setting. Loaded values are
//! validated before they are returned; see [`crate::validate`].

use std::collections::BTreeMap;
use std::path::PathBuf;

use figment::providers::{Format, Serialized, Toml};
use figment::value::{Dict, Map, Value};
use figment::{Error as FigmentError, Figment, Metadata, Profile, Provider};
use serde::{Deserialize, Serialize};

use ap_core::enums::ProviderId;

use crate::paths::AppPaths;
use crate::validate::{ValidationError, validate};

/// Prefix of every configuration environment variable.
const ENV_PREFIX: &str = "ALGOPAL_";

/// Nesting separator for environment variables (`ALGOPAL_RISK__MAX_GROSS_LEVERAGE`).
const ENV_NEST_SEPARATOR: &str = "__";

/// Environment variables consumed by [`AppPaths`], not by the config tree.
///
/// Keep this in step with the `ENV_*_DIR` constants in [`crate::paths`]: every
/// path variable must be listed here or a plain directory override fails the
/// `deny_unknown_fields` deserialisation of [`AppConfig`].
const PATH_ENV_KEYS: [&str; 5] = [
    "config_dir",
    "data_dir",
    "cache_dir",
    "log_dir",
    "history_dir",
];

/// Venue base-URL environment variables read by the market commands, not by
/// the config tree.
///
/// `ALGOPAL_KRAKEN_BASE_URL`, `ALGOPAL_HYPERLIQUID_BASE_URL`, and
/// `ALGOPAL_COINBASE_BASE_URL` choose the endpoint a venue adapter calls
/// (testnet, UAT, wiremock). Keep this in step with the `ENV_*_BASE_URL`
/// constants in `ap-cli`'s command module: each is a single-segment name, so
/// without this list the environment provider would offer it as a top-level
/// setting and the `deny_unknown_fields` deserialisation of [`AppConfig`]
/// would refuse every configuration load while one is set. A variable that is
/// neither a setting nor listed here is still refused.
const VENUE_URL_ENV_KEYS: [&str; 3] = [
    "kraken_base_url",
    "hyperliquid_base_url",
    "coinbase_base_url",
];

/// Operating mode of the engine.
///
/// `live` requires a build with the `live` Cargo feature and is always rejected
/// by [`crate::validate::validate`]; it exists in the type only so that the
/// error explains why, instead of reporting an unknown value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Mode {
    /// Simulated trading against recorded or live market data.
    Paper,
    /// Trading against a venue testnet with test funds.
    Testnet,
    /// Real-money trading. Never valid in builds without the `live` feature.
    Live,
}

/// Currency used for reports and risk limits.
///
/// Re-exported from `ap_core` so the config and trading layers share one type.
pub use ap_core::Currency;

/// Risk limits enforced by the risk engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RiskConfig {
    /// Largest single order notional, in whole US dollars. Must be positive.
    pub max_order_notional_usd: i64,
    /// Maximum loss per trading day, as a percentage of equity.
    pub max_daily_loss_pct: f64,
    /// Maximum peak-to-trough drawdown, as a percentage of equity.
    pub max_drawdown_pct: f64,
    /// Maximum gross leverage (sum of absolute notionals over equity).
    pub max_gross_leverage: f64,
}

impl Default for RiskConfig {
    fn default() -> Self {
        Self {
            max_order_notional_usd: 5_000,
            max_daily_loss_pct: 2.0,
            max_drawdown_pct: 10.0,
            max_gross_leverage: 1.0,
        }
    }
}

/// What the daemon tells the owner of this computer without being asked.
///
/// An alert is always logged and always listed by `daemon status`. Nothing here
/// sends anything to another computer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlertsConfig {
    /// Whether an alert is also shown as a desktop notification.
    pub desktop: bool,
    /// How much of a loss limit may be used up before the first alert, in percent
    /// of that limit. At 100 the first alert says that the limit is reached.
    pub loss_warning_pct: f64,
    /// Whether price alert rules may POST a trigger to their configured webhook
    /// secret reference. Off by default: triggered events are still recorded.
    pub webhooks_enabled: bool,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            desktop: true,
            loss_warning_pct: 80.0,
            webhooks_enabled: false,
        }
    }
}

/// Configuration of a single AI provider.
///
/// Secrets are never stored here: `key` is a reference of the form
/// `keyring:<name>` or `env:<VAR>`, resolved at runtime.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AiProviderConfig {
    /// Secret reference, never an inline key.
    pub key: Option<String>,
    /// Base URL for OpenAI-compatible or local providers.
    pub base_url: Option<String>,
}

/// Embedded AI agent configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AiConfig {
    /// Provider used when a request does not name one.
    pub default_provider: String,
    /// Monthly spend ceiling in whole US dollars. Must not be negative.
    pub monthly_budget_usd: i64,
    /// Per-provider settings, keyed by provider name.
    pub providers: BTreeMap<String, AiProviderConfig>,
}

impl Default for AiConfig {
    fn default() -> Self {
        let mut providers = BTreeMap::new();
        providers.insert(
            "anthropic".to_owned(),
            AiProviderConfig {
                key: Some("keyring:anthropic".to_owned()),
                base_url: None,
            },
        );
        providers.insert(
            "ollama".to_owned(),
            AiProviderConfig {
                key: None,
                base_url: Some("http://127.0.0.1:11434".to_owned()),
            },
        );
        Self {
            default_provider: "anthropic".to_owned(),
            monthly_budget_usd: 25,
            providers,
        }
    }
}

/// MCP server configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    /// Whether the stdio transport is available.
    pub stdio: bool,
    /// Optional HTTP transport, off by default.
    pub http: McpHttpConfig,
    /// Authorized MCP clients.
    pub clients: Vec<McpClientConfig>,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            stdio: true,
            http: McpHttpConfig::default(),
            clients: Vec::new(),
        }
    }
}

/// HTTP transport settings for the MCP server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpHttpConfig {
    /// Whether the HTTP transport is enabled. Off by default.
    pub enabled: bool,
    /// Socket address to bind. Must be loopback when enabled.
    pub bind: String,
}

impl Default for McpHttpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "127.0.0.1:7878".to_owned(),
        }
    }
}

/// A client allowed to call the MCP server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpClientConfig {
    /// Client name, for example `hermes`.
    pub name: String,
    /// Permission tier, `T0` through `T4`.
    pub tier: String,
    /// Expiry date (`YYYY-MM-DD`) after which the grant stops working.
    pub expires: String,
}

/// Market-data provider policy: which source serves which plane.
///
/// A chain is tried in order, so `["HYPERLIQUID", "KRAKEN"]` streams from
/// Hyperliquid and falls back to Kraken. Defaults reproduce the pre-chain
/// behaviour exactly, so an existing `config.toml` keeps working unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DataConfig {
    /// Ordered providers for the live stream: trades, book and candles.
    pub streaming: Vec<ProviderId>,
    /// Ordered providers for REST history seeding. Pinned to one provider by
    /// default: a series must never mix two venues, so a resume is only ever
    /// taken from the venue that seeded the series.
    pub history: Vec<ProviderId>,
    /// Per-symbol overrides, keyed by the internal symbol (`BTC/USD`).
    ///
    /// The key is the internal spelling, not a venue spelling: `BTC/USD` is
    /// Kraken spot or Hyperliquid perp depending on the chain, and the
    /// instrument-family rule refuses a chain that mixes the two.
    pub symbols: BTreeMap<String, SymbolProviders>,
    /// Which live market-data events construct bot bars (`T-05` / `B-65`).
    ///
    /// Defaults to [`BarSource::Trades`] so bot bars match venue candles built
    /// from trade prints; set `"mid"` to roll back to legacy mid-quote folding.
    pub bar_source: BarSource,
    /// Resource limits for the read-only `DuckDB` SQL console (`T-07a`).
    pub sql: SqlLimitsConfig,
}

/// Resource limits for the read-only `DuckDB` SQL console (`[data.sql]`).
///
/// These are rollback and tuning knobs for the caps `HistoryStore::query_sql`
/// applies before caller SQL runs: `max_memory_mb` becomes `DuckDB`'s
/// `memory_limit`, `threads` its worker pool size, and `timeout_ms` the point
/// at which a running query is interrupted. The configuration is locked before
/// caller SQL executes, so SQL itself can never change them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SqlLimitsConfig {
    /// `DuckDB` `memory_limit` in MiB (16 to 65536; default 512).
    pub max_memory_mb: u32,
    /// `DuckDB` worker threads (1 to 64; default 2).
    pub threads: u16,
    /// Per-query time budget in milliseconds (100 to 600000; default 10000).
    pub timeout_ms: u64,
}

impl Default for SqlLimitsConfig {
    fn default() -> Self {
        Self {
            max_memory_mb: 512,
            threads: 2,
            timeout_ms: 10_000,
        }
    }
}

/// Which live market-data events construct bot bars (`T-05` / `B-65`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarSource {
    /// Build live bot bars from venue trade prints only (default).
    #[default]
    Trades,
    /// Legacy rollback mode: also fold live mid/mark ticks into forming bars.
    Mid,
}

impl BarSource {
    /// Stable lowercase identifier for logs and JSON status payloads.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trades => "trades",
            Self::Mid => "mid",
        }
    }
}

impl std::fmt::Display for BarSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl DataConfig {
    /// Streaming chain for `symbol`, honouring a symbol override.
    #[must_use]
    pub fn streaming_for(&self, symbol: &str) -> &[ProviderId] {
        self.symbols
            .get(symbol)
            .and_then(|entry| entry.streaming.as_deref())
            .unwrap_or(&self.streaming)
    }

    /// History chain for `symbol`, honouring a symbol override.
    #[must_use]
    pub fn history_for(&self, symbol: &str) -> &[ProviderId] {
        self.symbols
            .get(symbol)
            .and_then(|entry| entry.history.as_deref())
            .unwrap_or(&self.history)
    }
}

impl Default for DataConfig {
    fn default() -> Self {
        Self {
            // The live feed has always opened on Hyperliquid.
            streaming: vec![ProviderId::Hyperliquid],
            // `ProviderSet::resolve` has always preferred Kraken for symbols it
            // maps, and Hyperliquid otherwise (D-070).
            history: vec![ProviderId::Kraken, ProviderId::Hyperliquid],
            symbols: BTreeMap::new(),
            bar_source: BarSource::Trades,
            sql: SqlLimitsConfig::default(),
        }
    }
}

/// Per-symbol provider override; `None` inherits the global chain.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SymbolProviders {
    /// Override of [`DataConfig::streaming`] for this symbol.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming: Option<Vec<ProviderId>>,
    /// Override of [`DataConfig::history`] for this symbol.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<Vec<ProviderId>>,
}

/// Fully resolved configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    /// Operating mode; `paper` or `testnet`.
    pub mode: Mode,
    /// Timezone of the trading-day boundary, as an IANA name such as `UTC`,
    /// `America/New_York`, or `Europe/London`. Defaults to `UTC`.
    pub timezone: String,
    /// Currency used for reports.
    pub reporting_currency: Currency,
    /// Risk limits.
    pub risk: RiskConfig,
    /// Alerts of the daemon.
    pub alerts: AlertsConfig,
    /// Market-data provider policy.
    pub data: DataConfig,
    /// AI agent settings.
    pub ai: AiConfig,
    /// MCP server settings.
    pub mcp: McpConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            mode: Mode::Paper,
            timezone: "UTC".to_owned(),
            reporting_currency: Currency::Usd,
            risk: RiskConfig::default(),
            alerts: AlertsConfig::default(),
            data: DataConfig::default(),
            ai: AiConfig::default(),
            mcp: McpConfig::default(),
        }
    }
}

/// Highest-priority overrides, typically mapped from CLI flags.
///
/// `None` fields are omitted from the merge, so they never mask lower layers.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ConfigOverrides {
    /// Override of [`AppConfig::mode`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    /// Override of [`AppConfig::timezone`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Override of [`AppConfig::reporting_currency`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reporting_currency: Option<Currency>,
}

/// Errors raised while loading or validating configuration.
///
/// No variant ever carries a secret value; provider keys are only ever
/// validated as references.
#[derive(Debug, thiserror::Error)]
#[allow(clippy::module_name_repetitions)]
#[non_exhaustive]
pub enum ConfigError {
    /// Application directories could not be resolved.
    #[error(transparent)]
    Paths(#[from] crate::paths::PathError),
    /// The configuration file exists but could not be read.
    #[error("could not read configuration file `{path}`: {source}")]
    ReadFile {
        /// File that failed to be read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The configuration file is not valid TOML or does not match the schema.
    #[error("configuration file `{path}` is invalid: {source}")]
    Figment {
        /// File the values came from (or would come from).
        path: PathBuf,
        /// Figment error naming the offending key path.
        #[source]
        source: Box<FigmentError>,
    },
    /// Values parsed correctly but violate a rule.
    #[error("invalid configuration: {0}")]
    Validation(#[from] ValidationError),
}

/// Load the layered configuration, including the `config.toml` file.
///
/// Layering is defaults < file < `ALGOPAL_*` environment < overrides. The file
/// is optional; a missing file is not an error and no directory is created.
///
/// # Errors
///
/// Returns [`ConfigError::ReadFile`] when the file exists but cannot be read,
/// [`ConfigError::Figment`] for malformed TOML or unknown/invalid keys, and
/// [`ConfigError::Validation`] when a value violates a rule.
pub fn load(paths: &AppPaths) -> Result<AppConfig, ConfigError> {
    load_with_overrides(paths, None)
}

/// Load the layered configuration with CLI-level overrides applied on top.
///
/// # Errors
///
/// Same as [`load`].
pub fn load_with_overrides(
    paths: &AppPaths,
    overrides: Option<&ConfigOverrides>,
) -> Result<AppConfig, ConfigError> {
    let file = read_config_file(paths)?;
    let env = process_env();
    load_from_with_overrides(paths, file.as_deref(), &env, overrides)
}

/// Pure loader for hermetic tests: takes the file contents and the environment
/// overrides explicitly instead of touching the filesystem or process
/// environment.
///
/// `file` is `None` when no configuration file is present. `env` is a map of
/// full variable names (`ALGOPAL_*`) to string values, exactly as the process
/// environment would expose them; variables that belong to [`AppPaths`] or that
/// configure venue base URLs (read by the market commands, not the config tree)
/// are ignored here.
///
/// # Errors
///
/// Same as [`load`], except [`ConfigError::ReadFile`] cannot occur because the
/// caller supplies the contents.
pub fn load_from(
    paths: &AppPaths,
    file: Option<&str>,
    env: &BTreeMap<String, String>,
) -> Result<AppConfig, ConfigError> {
    load_from_with_overrides(paths, file, env, None)
}

/// [`load_from`] with explicit overrides as the highest-priority layer.
///
/// # Errors
///
/// Same as [`load_from`].
pub fn load_from_with_overrides(
    paths: &AppPaths,
    file: Option<&str>,
    env: &BTreeMap<String, String>,
    overrides: Option<&ConfigOverrides>,
) -> Result<AppConfig, ConfigError> {
    let mut figment = Figment::new()
        .merge(Serialized::defaults(AppConfig::default()))
        .merge(Toml::string(file.unwrap_or_default()))
        .merge(MapEnv::new(env));

    if let Some(overrides) = overrides {
        figment = figment.merge(Serialized::defaults(overrides));
    }

    let config = figment
        .extract::<AppConfig>()
        .map_err(|source| ConfigError::Figment {
            path: paths.config_file(),
            source: Box::new(source),
        })?;

    validate(&config)?;
    Ok(config)
}

/// Read `config.toml` from the config directory, if it exists.
fn read_config_file(paths: &AppPaths) -> Result<Option<String>, ConfigError> {
    let path = paths.config_file();
    match std::fs::read_to_string(&path) {
        Ok(contents) => Ok(Some(contents)),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigError::ReadFile { path, source }),
    }
}

/// Collect every `ALGOPAL_*` variable from the process environment.
fn process_env() -> BTreeMap<String, String> {
    std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.into_string().ok()?;
            if !key.starts_with(ENV_PREFIX) {
                return None;
            }
            Some((key, value.into_string().ok()?))
        })
        .collect()
}

/// Figment provider over a caller-supplied environment map.
///
/// It mirrors [`figment::providers::Env`]: keys lose the `ALGOPAL_` prefix, are
/// lowercased, and `__` separates nested keys. Values keep figment's TOML-like
/// scalar parsing, so `true`, `2.0`, and `paper` deserialize correctly.
#[derive(Debug)]
struct MapEnv<'a> {
    vars: &'a BTreeMap<String, String>,
}

impl<'a> MapEnv<'a> {
    const fn new(vars: &'a BTreeMap<String, String>) -> Self {
        Self { vars }
    }
}

impl Provider for MapEnv<'_> {
    fn metadata(&self) -> Metadata {
        Metadata::named("`ALGOPAL_` environment overrides")
    }

    fn data(&self) -> Result<Map<Profile, Dict>, FigmentError> {
        let mut dict = Dict::new();

        for (raw_key, raw_value) in self.vars {
            let Some(suffix) = raw_key.strip_prefix(ENV_PREFIX) else {
                continue;
            };
            let key = suffix.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }

            let segments: Vec<&str> = key.split(ENV_NEST_SEPARATOR).collect();
            if segments.iter().any(|segment| segment.is_empty()) {
                continue;
            }
            if segments.len() == 1 && is_env_only_key(segments[0]) {
                continue;
            }

            // `Value`'s `FromStr` is infallible.
            let value = raw_value
                .parse::<Value>()
                .unwrap_or_else(|never| match never {});
            merge_dict(&mut dict, nest(segments.as_slice(), value));
        }

        Ok(Profile::Default.collect(dict))
    }
}

/// Whether a single-segment key names a variable read outside the config tree.
fn is_env_only_key(key: &str) -> bool {
    PATH_ENV_KEYS.contains(&key) || VENUE_URL_ENV_KEYS.contains(&key)
}

/// Wrap `value` in dictionaries for each path segment.
fn nest(segments: &[&str], value: Value) -> Dict {
    let mut dict = Dict::new();
    if let Some((head, rest)) = segments.split_first() {
        let nested = if rest.is_empty() {
            value
        } else {
            Value::from(nest(rest, value))
        };
        dict.insert((*head).to_owned(), nested);
    }
    dict
}

/// Deep-merge `other` into `into`, preserving sibling keys added earlier.
fn merge_dict(into: &mut Dict, other: Dict) {
    for (key, value) in other {
        match (into.remove(&key), value) {
            (Some(Value::Dict(tag, mut left)), Value::Dict(_, right)) => {
                merge_dict(&mut left, right);
                into.insert(key, Value::Dict(tag, left));
            }
            (_, value) => {
                into.insert(key, value);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        AppConfig, ConfigError, ConfigOverrides, Currency, Mode, RiskConfig, load_from,
        load_from_with_overrides, validate,
    };
    use crate::paths::AppPaths;
    use ap_core::enums::ProviderId;

    /// Paths under the system temp directory; never the real user directories.
    fn temp_paths(name: &str) -> AppPaths {
        let root = std::env::temp_dir().join(format!(
            "algopal-ap-config-tests/{name}-{}",
            std::process::id()
        ));
        AppPaths {
            config_dir: root.join("cfg"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            log_dir: root.join("logs"),
            history_dir: root.join("history"),
        }
    }

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn empty_env() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    #[test]
    fn defaults_match_the_target_architecture() {
        let config = AppConfig::default();

        assert_eq!(config.mode, Mode::Paper);
        assert_eq!(config.timezone, "UTC");
        assert_eq!(config.reporting_currency, Currency::Usd);
        assert_eq!(config.risk.max_order_notional_usd, 5_000);
        assert_eq!(config.risk.max_daily_loss_pct, 2.0);
        assert_eq!(config.risk.max_drawdown_pct, 10.0);
        assert_eq!(config.risk.max_gross_leverage, 1.0);
        assert!(config.alerts.desktop);
        assert_eq!(config.alerts.loss_warning_pct, 80.0);
        assert!(!config.alerts.webhooks_enabled);
        assert_eq!(config.ai.default_provider, "anthropic");
        assert_eq!(config.ai.monthly_budget_usd, 25);
        assert_eq!(
            config.ai.providers["anthropic"].key.as_deref(),
            Some("keyring:anthropic")
        );
        assert_eq!(
            config.ai.providers["ollama"].base_url.as_deref(),
            Some("http://127.0.0.1:11434")
        );
        assert!(config.mcp.stdio);
        assert!(!config.mcp.http.enabled);
        assert_eq!(config.mcp.http.bind, "127.0.0.1:7878");
        assert!(config.mcp.clients.is_empty());
    }

    #[test]
    fn load_from_returns_defaults_without_file_or_env() {
        let paths = temp_paths("defaults");

        let config = load_from(&paths, None, &empty_env()).unwrap();

        assert_eq!(config, AppConfig::default());
    }

    #[test]
    fn load_from_applies_file_values_over_defaults() {
        let paths = temp_paths("file");
        let file = r#"
mode = "testnet"
reporting_currency = "EUR"

[risk]
max_order_notional_usd = 750
max_daily_loss_pct = 3.5
max_gross_leverage = 4.0

[ai]
monthly_budget_usd = 0

[mcp]
stdio = false

[[mcp.clients]]
name = "hermes"
tier = "T1"
expires = "2027-03-01"
"#;

        let config = load_from(&paths, Some(file), &empty_env()).unwrap();

        assert_eq!(config.mode, Mode::Testnet);
        assert_eq!(config.reporting_currency, Currency::Eur);
        assert_eq!(config.risk.max_order_notional_usd, 750);
        assert_eq!(config.risk.max_daily_loss_pct, 3.5);
        assert_eq!(config.risk.max_gross_leverage, 4.0);
        assert_eq!(config.ai.monthly_budget_usd, 0);
        // Untouched keys keep their defaults.
        assert_eq!(config.risk.max_drawdown_pct, 10.0);
        assert_eq!(
            config.ai.providers["anthropic"].key.as_deref(),
            Some("keyring:anthropic")
        );
        assert!(!config.mcp.stdio);
        assert_eq!(config.mcp.clients.len(), 1);
        assert_eq!(config.mcp.clients[0].name, "hermes");
    }

    #[test]
    fn environment_overrides_file_values() {
        let paths = temp_paths("env");
        let file = r#"
mode = "testnet"
[risk]
max_daily_loss_pct = 3.5
"#;
        let env = env(&[
            ("ALGOPAL_MODE", "paper"),
            ("ALGOPAL_RISK__MAX_DAILY_LOSS_PCT", "1.5"),
        ]);

        let config = load_from(&paths, Some(file), &env).unwrap();

        assert_eq!(config.mode, Mode::Paper);
        assert_eq!(config.risk.max_daily_loss_pct, 1.5);
    }

    #[test]
    fn alerts_are_set_in_the_file_and_the_environment() {
        let paths = temp_paths("alerts");
        let file = "[alerts]\nloss_warning_pct = 60\n";
        let env = env(&[("ALGOPAL_ALERTS__DESKTOP", "false")]);

        let config = load_from(&paths, Some(file), &env).unwrap();

        assert!(!config.alerts.desktop);
        assert_eq!(config.alerts.loss_warning_pct, 60.0);
    }

    #[test]
    fn a_loss_warning_outside_its_limit_is_refused() {
        for value in ["0", "-5", "100.1", "nan"] {
            let paths = temp_paths("alerts-bad");
            let file = format!("[alerts]\nloss_warning_pct = {value}\n");

            let error = load_from(&paths, Some(&file), &empty_env()).unwrap_err();

            assert!(
                matches!(
                    error,
                    ConfigError::Validation(ref issue) if issue.field() == "alerts.loss_warning_pct"
                ),
                "{value}: {error}"
            );
        }
    }

    #[test]
    fn explicit_overrides_beat_environment_and_file() {
        let paths = temp_paths("overrides");
        let file = r#"
mode = "paper"
reporting_currency = "EUR"
"#;
        let env = env(&[("ALGOPAL_MODE", "testnet")]);
        let overrides = ConfigOverrides {
            mode: Some(Mode::Paper),
            timezone: None,
            reporting_currency: Some(Currency::Ghs),
        };

        let config = load_from_with_overrides(&paths, Some(file), &env, Some(&overrides)).unwrap();

        assert_eq!(config.mode, Mode::Paper);
        assert_eq!(config.reporting_currency, Currency::Ghs);
    }

    #[test]
    fn unknown_top_level_key_is_rejected() {
        let paths = temp_paths("unknown-top");

        let error =
            load_from(&paths, Some("max_daily_loss_pct = 2.0\n"), &empty_env()).unwrap_err();

        assert!(matches!(error, ConfigError::Figment { .. }), "{error}");
    }

    #[test]
    fn unknown_nested_key_is_rejected() {
        let paths = temp_paths("unknown-nested");

        let error =
            load_from(&paths, Some("[risk]\nmax_daily_loss = 2.0\n"), &empty_env()).unwrap_err();

        assert!(matches!(error, ConfigError::Figment { .. }), "{error}");
    }

    #[test]
    fn live_mode_is_rejected() {
        let paths = temp_paths("live");

        let error = load_from(&paths, Some("mode = \"live\"\n"), &empty_env()).unwrap_err();

        assert!(matches!(
            error,
            ConfigError::Validation(ref issue) if issue.field() == "mode"
        ));
    }

    #[test]
    fn unknown_mode_value_is_rejected() {
        let paths = temp_paths("bad-mode");

        let error = load_from(&paths, Some("mode = \"daytrading\"\n"), &empty_env()).unwrap_err();

        assert!(matches!(error, ConfigError::Figment { .. }), "{error}");
    }

    #[test]
    fn unsupported_currency_is_rejected() {
        let paths = temp_paths("bad-currency");

        let error =
            load_from(&paths, Some("reporting_currency = \"JPY\"\n"), &empty_env()).unwrap_err();

        assert!(matches!(error, ConfigError::Figment { .. }), "{error}");
    }

    #[test]
    fn accepts_iana_timezones() {
        for timezone in [
            "UTC",
            "America/New_York",
            "Europe/London",
            "Asia/Tokyo",
            "Australia/Sydney",
        ] {
            let paths = temp_paths("good-timezone");
            let file = format!("timezone = \"{timezone}\"\n");

            let config = load_from(&paths, Some(&file), &empty_env()).unwrap();

            assert_eq!(config.timezone, timezone);
        }
    }

    #[test]
    fn unknown_timezone_is_rejected_naming_field_and_value() {
        let paths = temp_paths("bad-timezone");

        let error =
            load_from(&paths, Some("timezone = \"Mars/Olympus\"\n"), &empty_env()).unwrap_err();

        assert!(matches!(
            error,
            ConfigError::Validation(ref issue) if issue.field() == "timezone"
        ));
        assert!(
            error.to_string().contains("Mars/Olympus"),
            "the error must name the offending value: {error}"
        );
    }

    #[test]
    fn malformed_toml_is_rejected() {
        let paths = temp_paths("bad-toml");

        let error = load_from(&paths, Some("mode = [not valid\n"), &empty_env()).unwrap_err();

        assert!(matches!(error, ConfigError::Figment { .. }), "{error}");
    }

    #[test]
    fn path_environment_variables_do_not_pollute_the_config_tree() {
        let paths = temp_paths("path-env");
        let env = env(&[
            ("ALGOPAL_CONFIG_DIR", "/tmp/elsewhere"),
            ("ALGOPAL_DATA_DIR", "/tmp/elsewhere-data"),
            ("ALGOPAL_CACHE_DIR", "/tmp/elsewhere-cache"),
            ("ALGOPAL_LOG_DIR", "/tmp/elsewhere-logs"),
            ("ALGOPAL_HISTORY_DIR", "/tmp/elsewhere-history"),
        ]);

        let config = load_from(&paths, None, &env).unwrap();

        assert_eq!(config, AppConfig::default());
    }

    #[test]
    fn venue_url_environment_variables_do_not_pollute_the_config_tree() {
        let paths = temp_paths("venue-url-env");
        let env = env(&[
            ("ALGOPAL_KRAKEN_BASE_URL", "http://127.0.0.1:18080"),
            ("ALGOPAL_HYPERLIQUID_BASE_URL", "http://127.0.0.1:18081"),
            ("ALGOPAL_COINBASE_BASE_URL", "http://127.0.0.1:18082"),
            ("ALGOPAL_MODE", "testnet"),
        ]);

        // `load_from` validates before returning, so `Ok` proves the three URL
        // overrides no longer break deserialisation or validation (B-67).
        let config = load_from(&paths, None, &env).unwrap();

        assert_eq!(config.mode, Mode::Testnet);
        assert_eq!(config.timezone, "UTC");
        assert_eq!(config.risk, RiskConfig::default());
        validate(&config).unwrap();

        // The URL variables are venue wiring, not settings: none of their names
        // may appear in the loaded configuration.
        let rendered = toml::Value::try_from(&config).unwrap();
        let table = rendered.as_table().unwrap();
        for key in [
            "kraken_base_url",
            "hyperliquid_base_url",
            "coinbase_base_url",
        ] {
            assert!(!table.contains_key(key), "{key} leaked into {table:?}");
        }
    }

    #[test]
    fn an_unknown_environment_variable_is_refused() {
        let paths = temp_paths("unknown-env");
        let env = env(&[("ALGOPAL_NOT_A_SETTING", "1")]);

        let error = load_from(&paths, None, &env).unwrap_err();

        assert!(matches!(error, ConfigError::Figment { .. }), "{error}");
        assert!(
            error.to_string().contains("not_a_setting"),
            "the error must name the offending variable: {error}"
        );
    }

    #[test]
    fn history_dir_variable_is_settable_and_leaves_config_valid() {
        let paths = temp_paths("history-env");
        let env = env(&[("ALGOPAL_HISTORY_DIR", "/tmp/elsewhere-history")]);

        // `load_from` validates before returning, so `Ok` proves both that the
        // variable no longer breaks deserialisation and that the result passes
        // validation.
        let config = load_from(&paths, Some("mode = \"testnet\"\n"), &env).unwrap();

        assert_eq!(config.mode, Mode::Testnet);
        assert_eq!(config.timezone, "UTC");
        validate(&config).unwrap();
    }

    #[test]
    fn read_config_file_returns_none_when_missing() {
        let paths = temp_paths("missing-file");

        let contents = super::read_config_file(&paths).unwrap();

        assert!(contents.is_none());
        assert!(!paths.config_dir.exists());
    }

    #[test]
    fn read_config_file_reads_existing_file() {
        let paths = temp_paths("present-file");
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.config_file(), "mode = \"testnet\"\n").unwrap();

        let contents = super::read_config_file(&paths).unwrap();

        assert_eq!(contents.as_deref(), Some("mode = \"testnet\"\n"));

        let _ = std::fs::remove_dir_all(&paths.config_dir);
    }

    #[test]
    fn load_from_never_creates_directories() {
        let paths = temp_paths("no-write");

        let _ = load_from(&paths, Some("mode = \"paper\"\n"), &empty_env()).unwrap();

        assert!(!paths.config_dir.exists());
        assert!(!paths.data_dir.exists());
        assert!(!paths.cache_dir.exists());
        assert!(!paths.log_dir.exists());
        assert!(!paths.history_dir.exists());
    }

    #[test]
    fn data_defaults_reproduce_the_pre_chain_provider_order() {
        let config = AppConfig::default();

        // The live feed has always opened on Hyperliquid, and `ProviderSet::resolve`
        // has always preferred Kraken for the symbols it maps (D-070).
        assert_eq!(config.data.streaming, vec![ProviderId::Hyperliquid]);
        assert_eq!(
            config.data.history,
            vec![ProviderId::Kraken, ProviderId::Hyperliquid]
        );
        assert!(config.data.symbols.is_empty());
        assert_eq!(
            config.data.streaming_for("BTC/USD"),
            [ProviderId::Hyperliquid]
        );
        assert_eq!(
            config.data.history_for("BTC/USD"),
            [ProviderId::Kraken, ProviderId::Hyperliquid]
        );
    }

    #[test]
    fn a_data_section_sets_the_chains_and_symbol_overrides() {
        let paths = temp_paths("data-chains");
        let toml = concat!(
            "[data]\n",
            "streaming = [\"HYPERLIQUID\", \"KRAKEN\"]\n",
            "history = [\"KRAKEN\"]\n",
            "\n",
            "[data.symbols.\"SPY\"]\n",
            "streaming = [\"YAHOO_FINANCE\"]\n",
        );

        let config = load_from(&paths, Some(toml), &empty_env()).unwrap();

        assert_eq!(
            config.data.streaming,
            vec![ProviderId::Hyperliquid, ProviderId::Kraken]
        );
        assert_eq!(config.data.history, vec![ProviderId::Kraken]);
        // The override applies to its own symbol only, and only to the plane it names.
        assert_eq!(config.data.streaming_for("SPY"), [ProviderId::YahooFinance]);
        assert_eq!(config.data.history_for("SPY"), [ProviderId::Kraken]);
        assert_eq!(
            config.data.streaming_for("BTC/USD"),
            [ProviderId::Hyperliquid, ProviderId::Kraken]
        );
    }

    #[test]
    fn an_unknown_provider_name_is_a_load_error() {
        let paths = temp_paths("data-unknown");

        let error = load_from(
            &paths,
            Some("[data]\nstreaming = [\"BINANCE\"]\n"),
            &empty_env(),
        )
        .unwrap_err();

        let text = error.to_string();
        assert!(
            text.contains("BINANCE"),
            "the error must name the provider: {text}"
        );
    }

    #[test]
    fn an_unknown_key_under_data_is_a_load_error() {
        let paths = temp_paths("data-typo");

        let error = load_from(&paths, Some("[data]\nstreamingg = []\n"), &empty_env()).unwrap_err();

        assert!(error.to_string().contains("streamingg"), "{error}");
    }
}
