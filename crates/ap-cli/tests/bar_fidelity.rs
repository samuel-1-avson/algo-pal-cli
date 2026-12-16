//! CLI & config integration tests for bar fidelity (`T-05` / `B-65`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ap_config::{AppConfig, AppPaths, BarSource, load_from};

const BIN: &str = env!("CARGO_BIN_EXE_algopal");

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-bar-fidelity-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let inherited: Vec<OsString> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
            .collect();
        let mut command = Command::new(BIN);
        for key in inherited {
            command.env_remove(key);
        }
        command
            .env("ALGOPAL_CONFIG_DIR", self.root.join("config"))
            .env("ALGOPAL_DATA_DIR", self.root.join("data"))
            .env("ALGOPAL_CACHE_DIR", self.root.join("cache"))
            .env("ALGOPAL_LOG_DIR", self.root.join("logs"))
            .env("ALGOPAL_HISTORY_DIR", self.root.join("history"))
            .args(args);
        command
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn bar_fidelity_config_defaults_to_trades_and_accepts_mid_rollback() {
    let default_cfg = AppConfig::default();
    assert_eq!(default_cfg.data.bar_source, BarSource::Trades);

    let sandbox = Sandbox::new("config-mid");
    let root = sandbox.root.clone();
    let paths = AppPaths::discover_with(|key| match key {
        "ALGOPAL_CONFIG_DIR" => Some(root.join("config").into_os_string()),
        "ALGOPAL_DATA_DIR" => Some(root.join("data").into_os_string()),
        "ALGOPAL_CACHE_DIR" => Some(root.join("cache").into_os_string()),
        "ALGOPAL_LOG_DIR" => Some(root.join("logs").into_os_string()),
        "ALGOPAL_HISTORY_DIR" => Some(root.join("history").into_os_string()),
        _ => None,
    })
    .expect("discover paths");

    let from_toml = load_from(
        &paths,
        Some("[data]\nbar_source = \"mid\"\n"),
        &BTreeMap::new(),
    )
    .expect("load config with mid rollback");
    assert_eq!(from_toml.data.bar_source, BarSource::Mid);

    let env = BTreeMap::from([("ALGOPAL_DATA__BAR_SOURCE".to_owned(), "mid".to_owned())]);
    let from_env = load_from(&paths, None, &env).expect("load config with env mid rollback");
    assert_eq!(from_env.data.bar_source, BarSource::Mid);
}

#[test]
fn bar_fidelity_daemon_logs_data_bar_source_on_startup() {
    let sandbox = Sandbox::new("daemon-bar-source");
    fs::create_dir_all(sandbox.root.join("data")).unwrap();
    fs::create_dir_all(sandbox.root.join("logs")).unwrap();

    let mut command = sandbox.cmd(&["daemon", "run"]);
    command
        .env("ALGOPAL_ALERTS__DESKTOP", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = command.spawn().unwrap();
    let _guard = ChildGuard(child);

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut status_json = serde_json::Value::Null;
    while Instant::now() < deadline {
        let out = sandbox
            .cmd(&["--json", "daemon", "status"])
            .output()
            .unwrap();
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout)
            && val["ok"] == true
        {
            status_json = val;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(status_json["ok"], true, "daemon did not become ready");
    assert_eq!(
        status_json["data"]["barSource"], "trades",
        "daemon status must expose barSource=trades: {status_json}"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut text = String::new();
    while Instant::now() < deadline {
        text.clear();
        if let Ok(entries) = fs::read_dir(sandbox.root.join("logs")) {
            for entry in entries.flatten() {
                if let Ok(chunk) = fs::read_to_string(entry.path()) {
                    text.push_str(&chunk);
                }
            }
        }
        if text.contains("data.bar_source") && text.contains("trades") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        text.contains("data.bar_source") && text.contains("trades"),
        "expected data.bar_source=trades in daemon startup log:\n{text}"
    );

    let _ = sandbox.cmd(&["--json", "daemon", "stop"]).output();
}
