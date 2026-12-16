//! `algopal strategy promote`: validated drafts become active strategies.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_algopal");
const VALID_YAML: &str = "name: Promoted Breakout\nentry:\n  conditions:\n    - supertrend_up\nexit:\n  conditions:\n    - supertrend_down\n";

struct Sandbox {
    root: PathBuf,
    data: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-promote-tests/{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        Self { root, data }
    }

    fn run(&self, args: &[&str]) -> Output {
        let inherited: Vec<std::ffi::OsString> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
            .collect();
        let mut command = Command::new(BIN);
        for key in inherited {
            command.env_remove(key);
        }
        command
            .env("ALGOPAL_CONFIG_DIR", self.root.join("config"))
            .env("ALGOPAL_DATA_DIR", &self.data)
            .env("ALGOPAL_CACHE_DIR", self.root.join("cache"))
            .env("ALGOPAL_LOG_DIR", self.root.join("logs"));
        command.args(args);
        command.output().unwrap()
    }

    fn json(&self, args: &[&str]) -> (Output, Value) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        let text = String::from_utf8_lossy(&output.stdout);
        let value = serde_json::from_str(text.trim()).unwrap_or_else(|error| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!("stdout is not JSON ({error}): {text}\nstderr: {stderr}")
        });
        (output, value)
    }

    fn draft(&self, name: &str, yaml: &str) -> PathBuf {
        let path = self
            .data
            .join("strategies")
            .join("drafts")
            .join(format!("{name}.yaml"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, yaml).unwrap();
        path
    }

    fn active(&self, name: &str) -> PathBuf {
        self.data.join("strategies").join(format!("{name}.yaml"))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn error_kind(output: &Output, value: &Value) -> String {
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(value["status"], "error");
    value["error"]["kind"].as_str().unwrap().to_owned()
}

#[test]
fn promote_moves_a_valid_draft_into_active_and_removes_the_draft() {
    let sandbox = Sandbox::new("draft");
    let draft = sandbox.draft("breakout_v2", VALID_YAML);

    let (output, value) = sandbox.json(&["strategy", "promote", "draft:breakout_v2"]);
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["data"]["name"], "Promoted Breakout");
    assert_eq!(value["data"]["from"], "draft");
    assert_eq!(value["data"]["to"], "active");
    assert_eq!(value["data"]["changed"], true);
    assert_eq!(value["data"]["alreadyActive"], false);
    let active = sandbox.active("breakout_v2");
    assert_eq!(value["data"]["target"], active.to_str().unwrap());
    assert_eq!(fs::read_to_string(&active).unwrap(), VALID_YAML);
    assert!(!draft.exists(), "promoted draft must be removed");

    // A bare draft name reaches the same draft and is gone now.
    let (gone, value) = sandbox.json(&["strategy", "promote", "breakout_v2"]);
    assert_eq!(error_kind(&gone, &value), "validation");

    // Re-promoting the same active name by id reports already active.
    let (again, value) = sandbox.json(&["strategy", "promote", "breakout_v2"]);
    assert_eq!(error_kind(&again, &value), "validation");
}

#[test]
fn promote_copies_an_explicit_file_idempotently_and_never_overwrites() {
    let sandbox = Sandbox::new("file");
    let source = sandbox.root.join("local_strategy.yaml");
    fs::write(&source, VALID_YAML).unwrap();
    let source_arg = source.to_str().unwrap();

    let (first, value) = sandbox.json(&["strategy", "promote", source_arg]);
    assert!(first.status.success(), "stderr: {:?}", first.stderr);
    assert_eq!(value["data"]["from"], "file");
    assert_eq!(value["data"]["changed"], true);
    assert!(source.is_file(), "explicit files are copied, not moved");
    let active = sandbox.active("local_strategy");
    assert_eq!(fs::read_to_string(&active).unwrap(), VALID_YAML);

    // Same source again: no-op, still successful.
    let (second, value) = sandbox.json(&["strategy", "promote", source_arg]);
    assert!(second.status.success(), "stderr: {:?}", second.stderr);
    assert_eq!(value["data"]["changed"], false);
    assert_eq!(value["data"]["alreadyActive"], true);
    assert_eq!(fs::read_to_string(&active).unwrap(), VALID_YAML);

    // Different content with the same file name is refused, untouched.
    let changed_yaml = "name: Changed Breakout\nentry:\n  conditions:\n    - rsi_14 < 30\nexit:\n  conditions:\n    - rsi_14 > 70\n";
    fs::write(&source, changed_yaml).unwrap();
    let (conflict, value) = sandbox.json(&["strategy", "promote", source_arg]);
    assert_eq!(error_kind(&conflict, &value), "validation");
    assert_eq!(fs::read_to_string(&active).unwrap(), VALID_YAML);

    // Draft with different content is also refused and stays a draft.
    let draft = sandbox.draft("local_strategy", changed_yaml);
    let (draft_conflict, value) = sandbox.json(&["strategy", "promote", "draft:local_strategy"]);
    assert_eq!(error_kind(&draft_conflict, &value), "validation");
    assert!(draft.is_file());
    assert_eq!(fs::read_to_string(&active).unwrap(), VALID_YAML);
}

#[test]
fn promote_rejects_invalid_yaml_traversal_and_unknown_targets() {
    let sandbox = Sandbox::new("invalid");
    let draft = sandbox.draft("broken", "name: Broken\nentry: [not yaml\n");
    let (bad, value) = sandbox.json(&["strategy", "promote", "draft:broken"]);
    assert_eq!(error_kind(&bad, &value), "validation");
    assert!(!sandbox.active("broken").exists());
    assert!(draft.is_file(), "an invalid draft must not be removed");

    for target in ["draft:../escape", "draft:bad/name", "draft:has space"] {
        let (output, value) = sandbox.json(&["strategy", "promote", target]);
        assert_eq!(error_kind(&output, &value), "validation", "target {target}");
    }
    let escaped = Path::new(&sandbox.data)
        .join("strategies")
        .join("escape.yaml");
    assert!(!escaped.exists());

    let (unknown, value) = sandbox.json(&["strategy", "promote", "no_such_draft"]);
    assert_eq!(error_kind(&unknown, &value), "validation");

    let (builtin, value) = sandbox.json(&["strategy", "promote", "ema_crossover"]);
    assert_eq!(error_kind(&builtin, &value), "validation");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("built-in strategy")
    );
}
