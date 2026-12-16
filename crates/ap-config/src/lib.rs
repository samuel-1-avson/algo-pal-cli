//! Algo Pal configuration, paths, secrets, and logging.
//!
//! Layered configuration is loaded with figment; paths follow the platform
//! conventions in `TARGET_ARCHITECTURE` section 11.
//!
//! Layering, lowest priority first: built-in defaults, `config.toml` in
//! [`AppPaths::config_dir`], `ALGOPAL_*` environment variables, then explicit
//! CLI overrides. Every load is validated with [`validate`] before it is
//! returned, so callers never see a configuration that would enable live
//! trading, an unsafe bind address, or an out-of-range risk limit.

pub mod config;
pub mod logging;
pub mod paths;
pub mod policy;
pub mod secrets;
pub mod validate;

mod timezone;

pub use config::{
    AiConfig, AiProviderConfig, AlertsConfig, AppConfig, BarSource, ConfigError, ConfigOverrides,
    Currency, DataConfig, McpClientConfig, McpConfig, McpHttpConfig, Mode, RiskConfig,
    SqlLimitsConfig, load, load_from, load_from_with_overrides, load_with_overrides,
};
pub use paths::{AppPaths, PathError};
pub use policy::{to_policy, to_policy_for};
pub use validate::{ValidationError, validate};
