//! End-to-end checks of the `algopal` binary contract.
//!
//! Every test points `ALGOPAL_*_DIR` at a private temporary directory and drops
//! any inherited `ALGOPAL_*` variables, so the suite never reads or writes the
//! developer's real configuration.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// A fresh, unique scratch root under the system temp directory.
fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "algopal-ap-cli-tests/{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// Run `algopal` with a hermetic environment rooted at `root`, plus `extra`.
fn algopal_with_env(root: &Path, args: &[&str], extra: &[(&str, &str)]) -> Output {
    let inherited: Vec<OsString> = std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
        .collect();

    let mut command = Command::new(BIN);
    for key in inherited {
        command.env_remove(key);
    }
    command
        .env("ALGOPAL_CONFIG_DIR", root.join("config"))
        .env("ALGOPAL_DATA_DIR", root.join("data"))
        .env("ALGOPAL_CACHE_DIR", root.join("cache"))
        .env("ALGOPAL_LOG_DIR", root.join("logs"));
    for (key, value) in extra {
        command.env(key, value);
    }
    command.args(args).output().unwrap()
}

/// Run `algopal` with a hermetic environment rooted at `root`.
fn algopal(root: &Path, args: &[&str]) -> Output {
    algopal_with_env(root, args, &[])
}

/// Parse stdout as a single JSON object, failing with the raw text otherwise.
fn text(output: &Output) -> String {
    format!(
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn json_stdout(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(text.trim())
        .unwrap_or_else(|error| panic!("stdout is not one JSON object ({error}): {text}"))
}

#[test]
fn bare_plain_prints_linear_tui_snapshot() {
    let root = temp_root("bare-plain");
    let output = algopal(&root, &["--plain"]);
    assert!(output.status.success(), "exit: {:?}", output.status);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("Workspace: Research"),
        "workspace missing: {text}"
    );
    assert!(text.contains("Panes:"), "pane list missing: {text}");
    assert!(
        !text.contains('┌'),
        "plain mode must not draw boxes: {text}"
    );
}

#[test]
fn json_config_path_reports_the_four_directories() {
    let root = temp_root("config-path");

    let output = algopal(&root, &["--json", "config", "path"]);
    assert!(output.status.success(), "exit: {:?}", output.status);
    let value = json_stdout(&output);

    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], "config path");
    assert_eq!(value["status"], "ok");
    assert_eq!(
        value["data"]["configDir"],
        Value::String(root.join("config").to_string_lossy().into_owned())
    );
    assert_eq!(
        value["data"]["dataDir"],
        Value::String(root.join("data").to_string_lossy().into_owned())
    );
    assert_eq!(
        value["data"]["cacheDir"],
        Value::String(root.join("cache").to_string_lossy().into_owned())
    );
    assert_eq!(
        value["data"]["logDir"],
        Value::String(root.join("logs").to_string_lossy().into_owned())
    );
    assert!(
        value["data"]["configFile"]
            .as_str()
            .is_some_and(|path| path.ends_with("config.toml")),
        "unexpected config file: {}",
        value["data"]["configFile"]
    );
}

#[test]
fn human_config_path_prints_labelled_lines() {
    let root = temp_root("config-path-human");

    let output = algopal(&root, &["config", "path"]);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);

    assert!(text.contains("config dir:"), "{text}");
    assert!(text.contains("data dir:"), "{text}");
    assert!(text.contains("cache dir:"), "{text}");
    assert!(text.contains("log dir:"), "{text}");
}

#[test]
fn completions_bash_emits_a_script() {
    let root = temp_root("completions");

    let output = algopal(&root, &["completions", "bash"]);
    assert!(output.status.success());
    let script = String::from_utf8_lossy(&output.stdout);

    assert!(!script.trim().is_empty());
    assert!(script.contains("_algopal"), "unexpected script: {script}");
}

#[test]
fn completions_are_available_as_json_too() {
    let root = temp_root("completions-json");

    let output = algopal(&root, &["--json", "completions", "zsh"]);
    assert!(output.status.success());
    let value = json_stdout(&output);

    assert_eq!(value["command"], "completions");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["shell"], "zsh");
    assert!(
        value["data"]["script"]
            .as_str()
            .is_some_and(|script| script.contains("_algopal")),
        "unexpected payload: {}",
        value["data"]
    );
}

#[test]
fn bots_logs_of_a_missing_ledger_succeeds_with_present_false() {
    let root = temp_root("bot-logs-missing");

    let bot = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let output = algopal(&root, &["--json", "bots", "logs", bot]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let value = json_stdout(&output);

    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], "bots logs");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["ok"], true);
    assert_eq!(value["data"]["present"], false);
    assert_eq!(value["data"]["events"].as_array().unwrap().len(), 0);
}

#[test]
fn bots_logs_of_a_missing_ledger_names_the_absent_path() {
    let root = temp_root("bot-logs-missing-human");

    let output = algopal(&root, &["bots", "logs", "01ARZ3NDEKTSV4RRFFQ69G5FAV"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .starts_with("no ledger at "),
        "unexpected output: {}",
        text(&output)
    );
}

#[test]
fn order_confirm_without_a_known_intent_fails_closed() {
    let root = temp_root("order-confirm");

    let output = algopal(&root, &["order", "confirm", "01ARZ3NDEKTSV4RRFFQ69G5FAV"]);
    assert_eq!(output.status.code(), Some(3), "a state error exits 3");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unknown intent"),
        "stderr: {:?}",
        output.stderr
    );
}

#[test]
fn secrets_get_reads_the_environment_fallback_without_listing_values() {
    let root = temp_root("secrets");
    let value = format!("{}-sample", "value");

    let output = algopal_with_env(
        &root,
        &["secrets", "get", "anthropic"],
        &[("ALGOPAL_SECRET_ANTHROPIC", value.as_str())],
    );
    assert!(output.status.success(), "exit: {:?}", output.status);
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), value);

    let aliased = algopal_with_env(
        &root,
        &["creds", "get", "anthropic"],
        &[("ALGOPAL_SECRET_ANTHROPIC", value.as_str())],
    );
    assert!(aliased.status.success(), "exit: {:?}", aliased.status);
    assert_eq!(String::from_utf8_lossy(&aliased.stdout).trim(), value);

    let listed = algopal_with_env(
        &root,
        &["secrets", "list"],
        &[("ALGOPAL_SECRET_ANTHROPIC", value.as_str())],
    );
    assert!(listed.status.success(), "exit: {:?}", listed.status);
    let text = String::from_utf8_lossy(&listed.stdout);
    assert_eq!(text.trim(), "anthropic");
    assert!(!text.contains(&value), "list must never print values");

    let invalid = algopal(&root, &["secrets", "set", "Bad Name"]);
    assert!(!invalid.status.success());
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&invalid.stdout),
        String::from_utf8_lossy(&invalid.stderr)
    );
    assert!(combined.contains("invalid secret name"), "{combined}");
    assert!(!combined.contains(&value), "errors must never echo values");
}

#[test]
fn config_validate_accepts_defaults_without_a_config_file() {
    let root = temp_root("validate-defaults");

    let output = algopal(&root, &["config", "validate"]);
    assert!(output.status.success(), "exit: {:?}", output.status);
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");
    // The command is read-only: it must not create the config directory.
    assert!(!root.join("config").exists());
}

#[test]
fn json_config_validate_describes_the_layered_config() {
    let root = temp_root("validate-json");

    let output = algopal(&root, &["--json", "config", "validate"]);
    assert!(output.status.success());
    let value = json_stdout(&output);

    assert_eq!(value["command"], "config validate");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["configFilePresent"], false);
    assert_eq!(value["data"]["mode"], "paper");
    assert_eq!(value["data"]["timezone"], "UTC");
}

#[test]
fn config_validate_rejects_live_mode_with_a_typed_error() {
    let root = temp_root("validate-live");
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(root.join("config").join("config.toml"), "mode = \"live\"\n").unwrap();

    let output = algopal(&root, &["--json", "config", "validate"]);
    assert_eq!(output.status.code(), Some(1));
    let value = json_stdout(&output);

    assert_eq!(value["schema"], "algopal.cli.v1");
    assert_eq!(value["command"], "config validate");
    assert_eq!(value["status"], "error");
    assert_eq!(value["error"]["kind"], "validation");
    assert_eq!(value["error"]["field"], "mode");
    assert!(value.get("data").is_none());
}

#[test]
fn config_validate_failure_is_reported_on_stderr_in_human_mode() {
    let root = temp_root("validate-human");
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(root.join("config").join("config.toml"), "risks = 1\n").unwrap();

    let output = algopal(&root, &["config", "validate"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(stderr.contains("config.toml"), "{stderr}");
}

#[test]
fn doctor_reports_the_build_and_phase() {
    let root = temp_root("doctor");

    let output = algopal(&root, &["--json", "doctor"]);
    assert!(output.status.success());
    let value = json_stdout(&output);

    assert_eq!(value["command"], "doctor");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["version"], env!("CARGO_PKG_VERSION"));
    // Keep in step with `PHASE` in `src/main.rs` (there is no lib target to
    // import it from). D-075: 5 while P5b is in progress.
    assert_eq!(value["data"]["phase"], 5);
    assert_eq!(value["data"]["diagnostics"]["status"], "stub");
}

#[test]
fn help_lists_every_noun() {
    let root = temp_root("help");

    let output = algopal(&root, &["--help"]);
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);

    for noun in [
        "daemon",
        "quote",
        "candles",
        "book",
        "data",
        "calendar",
        "backtest",
        "strategy",
        "scan",
        "order",
        "positions",
        "orders",
        "fills",
        "bots",
        "risk",
        "kill",
        "ask",
        "agent",
        "mcp",
        "plugin",
        "audit",
        "config",
        "secrets",
        "doctor",
        "completions",
    ] {
        assert!(help.contains(noun), "`{noun}` missing from help:\n{help}");
    }
}

#[test]
fn bare_invocation_uses_the_plain_renderer_when_requested() {
    let root = temp_root("bare");
    let output = algopal(&root, &["--plain"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Workspace: Research"),
        "bare --plain must render the TUI state"
    );
}
