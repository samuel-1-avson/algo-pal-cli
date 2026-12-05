//! `algopal config path|validate` (Phase 1).

use std::path::Path;

use ap_config::{AppPaths, Mode, load};
use serde_json::json;

use crate::cli::{ConfigArgs, ConfigCommand};
use crate::error::CliError;
use crate::output::{Outcome, Output};

/// Phase in which `config edit` arrives with the rest of the config workflow.
const EDIT_PHASE: u8 = 2;

/// Run a `config` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the platform directories cannot be resolved or
/// the layered configuration is unreadable or invalid.
pub fn run(args: &ConfigArgs, out: &mut Output) -> Result<Outcome, CliError> {
    match &args.command {
        ConfigCommand::Path => path(out),
        ConfigCommand::Validate => validate(out),
        ConfigCommand::Edit => Ok(Outcome::Stub { phase: EDIT_PHASE }),
    }
}

/// Print the four platform directories plus the `config.toml` path.
///
/// Resolving paths never touches the filesystem, so this is safe to run
/// anywhere and never creates directories.
fn path(out: &mut Output) -> Result<Outcome, CliError> {
    let paths = AppPaths::discover()?;
    let config_file = paths.config_file();

    out.text(&format!("config dir:  {}", paths.config_dir.display()))?;
    out.text(&format!("data dir:    {}", paths.data_dir.display()))?;
    out.text(&format!("cache dir:   {}", paths.cache_dir.display()))?;
    out.text(&format!("log dir:     {}", paths.log_dir.display()))?;
    out.text(&format!("config file: {}", config_file.display()))?;

    Ok(Outcome::Done {
        data: json!({
            "configDir": path_text(&paths.config_dir),
            "dataDir": path_text(&paths.data_dir),
            "cacheDir": path_text(&paths.cache_dir),
            "logDir": path_text(&paths.log_dir),
            "configFile": path_text(&config_file),
        }),
    })
}

/// Load the layered configuration and validate it, printing `ok` on success.
fn validate(out: &mut Output) -> Result<Outcome, CliError> {
    let paths = AppPaths::discover()?;
    let config = load(&paths)?;
    let config_file = paths.config_file();
    let present = config_file.is_file();

    out.text("ok")?;

    Ok(Outcome::Done {
        data: json!({
            "configFile": path_text(&config_file),
            "configFilePresent": present,
            "mode": mode_name(config.mode),
            "timezone": config.timezone,
        }),
    })
}

/// Lowercase mode name, matching the values accepted in `config.toml`.
fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Paper => "paper",
        Mode::Testnet => "testnet",
        Mode::Live => "live",
        _ => "unknown",
    }
}

/// Lossy UTF-8 rendering of a path for human and JSON output.
fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
