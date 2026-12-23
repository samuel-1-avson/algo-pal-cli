//! The gate that produces the proof for each system (V-01, V-02).
//!
//! The real `preflight.sh`, and on Windows also the real `preflight.ps1`, run in
//! a practice repository. Only `cargo` and `rustc` are stand-ins that answer at
//! once and write down which settings reached them.

#![allow(clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const STAND_IN: &str = r#"#!/bin/sh
env | grep '^ALGOPAL_' >> "$PRACTICE_SEEN"
[ "$1" = "$PRACTICE_FAILS" ] && { echo "error: the practice gate broke"; exit 1; }
case "$1 $2" in
    "nextest --version") echo "cargo-nextest 0.9.1 (practice)" ;;
    "nextest run") echo "     Summary [   0.1s] 9 tests run: 9 passed, 2 skipped" ;;
    "--version ") echo "NAME 1.98.1 (practice)" ;;
esac
"#;
const STAND_IN_FOR_WINDOWS: &str = r#"@echo off
set ALGOPAL_ >> "%PRACTICE_SEEN%"
if "%1"=="%PRACTICE_FAILS%" ( echo error: the practice gate broke& exit /b 1 )
if "%1 %2"=="nextest --version" echo cargo-nextest 0.9.1 (practice)
if "%1 %2"=="nextest run" echo      Summary [   0.1s] 9 tests run: 9 passed, 2 skipped
if "%1 %2"=="--version " echo NAME 1.98.1 (practice)
exit /b 0
"#;

#[derive(Clone, Copy, Debug)]
enum Script {
    Bash,
    PowerShell,
}

impl Script {
    const HERE: &[Self] = if cfg!(windows) {
        &[Self::Bash, Self::PowerShell]
    } else {
        &[Self::Bash]
    };
}

struct Outcome {
    passed: bool,
    text: String,
    /// The names of the settings that the stand-ins saw.
    settings: BTreeSet<String>,
    stamp: Value,
    /// Everything of this run; removed at the end.
    root: PathBuf,
}

impl Drop for Outcome {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

/// Git's Bash: on Windows, plain `bash` can be the one of WSL.
fn bash() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|folder| cfg!(windows) && folder.join("git.exe").is_file())
        .flat_map(|folder| {
            folder
                .ancestors()
                .map(Path::to_path_buf)
                .collect::<Vec<_>>()
        })
        .map(|folder| folder.join("bin/bash.exe"))
        .find(|bash| bash.is_file())
        .unwrap_or_else(|| "bash".into())
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder is made");
    std::fs::write(path, text).expect("the file is written");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("a program");
    }
}

fn git(repo: &Path, arguments: &[&str]) {
    let done = Command::new("git")
        .current_dir(repo)
        .args(["-c", "user.name=practice", "-c", "commit.gpgsign=false"])
        .args(["-c", "user.email=practice@example.invalid"])
        // Not the hooks that this account may have for all its repositories.
        .args(["-c", "core.hooksPath=none"])
        .args(arguments)
        .output()
        .expect("git starts");
    assert!(done.status.success(), "git {arguments:?}: {done:?}");
}

/// One run of the whole gate, in which the cargo command `fails` breaks.
fn preflight(script: Script, name: &str, fails: &str) -> Outcome {
    let root = std::env::temp_dir().join(format!(
        "algopal-preflight-{name}-{script:?}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let (repo, home) = (root.join("repo"), root.join("home"));
    let (sandbox, seen) = (root.join("sandbox"), root.join("seen.txt"));
    let stamp = sandbox.join("preflight-stamp.json");

    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/dev");
    for file in ["preflight.sh", "preflight.ps1"] {
        let text = std::fs::read_to_string(scripts.join(file)).expect("the script reads");
        write(&repo.join("scripts/dev").join(file), &text);
    }
    for tool in ["cargo", "rustc"] {
        let (file, text) = match script {
            Script::Bash => (tool.to_owned(), STAND_IN.to_owned()),
            Script::PowerShell => (
                format!("{tool}.cmd"),
                STAND_IN_FOR_WINDOWS.replace('\n', "\r\n"),
            ),
        };
        write(
            &home.join(".cargo/bin").join(file),
            &text.replace("NAME", tool),
        );
    }
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "--message", "practice"]);

    let mut command = match script {
        Script::Bash => {
            let mut command = Command::new(bash());
            command.args(["scripts/dev/preflight.sh", "--stamp", "--no-coverage"]);
            command.arg("--stamp-path").arg(&stamp);
            command
        }
        Script::PowerShell => {
            let mut command = Command::new("powershell");
            command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
            command.args(["scripts/dev/preflight.ps1", "-Stamp", "-NoCoverage"]);
            command.arg("-StampPath").arg(&stamp);
            // Started from PowerShell 7, this one would look for its modules there.
            command.env_remove("PSModulePath");
            command
        }
    };
    let done = command
        .current_dir(&repo)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("PRACTICE_SEEN", &seen)
        .env("PRACTICE_FAILS", fails)
        .env("ALGOPAL_PREFLIGHT_SANDBOX", &sandbox)
        // Something that the owner has set for the installed program.
        .env("ALGOPAL_ALERTS__MIN_SEVERITY", "critical")
        .output()
        .expect("the script starts");
    let text = String::from_utf8_lossy(&done.stdout) + String::from_utf8_lossy(&done.stderr);
    let settings = std::fs::read_to_string(&seen).unwrap_or_default();
    let stamp = std::fs::read_to_string(&stamp).unwrap_or_default();
    let outcome = Outcome {
        passed: done.status.success(),
        settings: settings
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, _)| name.to_owned())
            .collect(),
        stamp: serde_json::from_str(&stamp).unwrap_or(Value::Null),
        text: text.into_owned(),
        root,
    };
    assert!(outcome.stamp.is_object(), "{script:?}: {}", outcome.text);
    outcome
}

/// The program refuses a setting it does not know. So a name that is meant for
/// the script breaks every test that starts the real program, and a setting of
/// the owner changes what is tested.
#[test]
fn only_the_settings_of_the_sandbox_reach_the_tests() {
    for &script in Script::HERE {
        let outcome = preflight(script, "settings", "");
        assert!(outcome.passed, "{script:?}: {}", outcome.text);
        let expected = [
            "ALGOPAL_ALERTS__DESKTOP",
            "ALGOPAL_CACHE_DIR",
            "ALGOPAL_CONFIG_DIR",
            "ALGOPAL_DATA_DIR",
            "ALGOPAL_HISTORY_DIR",
            "ALGOPAL_LOG_DIR",
        ];
        assert_eq!(
            outcome.settings,
            expected.map(str::to_owned).into(),
            "{script:?}"
        );
    }
}

/// A result counts for one system and one toolchain only.
#[test]
fn the_stamp_names_the_system_and_the_tools() {
    for &script in Script::HERE {
        let outcome = preflight(script, "stamp", "");
        let stamp = &outcome.stamp;
        let system = stamp["platform"]["system"].as_str().unwrap_or_default();
        let name = match (std::env::consts::OS, script) {
            ("windows", Script::Bash) => "MINGW",
            ("windows", Script::PowerShell) => "Windows",
            ("macos", _) => "Darwin",
            _ => "Linux",
        };
        assert!(system.contains(name), "{script:?}: {stamp:#}");
        assert_eq!(
            stamp["tools"],
            serde_json::json!({
                "rustc": "rustc 1.98.1 (practice)",
                "cargo": "cargo 1.98.1 (practice)",
                "nextest": "cargo-nextest 0.9.1 (practice)",
            }),
            "{script:?}"
        );
        assert_eq!(stamp["counts"]["tests"]["passed"], 9, "{script:?}");
        assert_eq!(stamp["overall"], "PASS", "{script:?}");
    }
}

#[test]
fn a_failure_leaves_its_stamp_and_every_log() {
    for &script in Script::HERE {
        let outcome = preflight(script, "failure", "clippy");
        assert!(!outcome.passed, "{script:?}: {}", outcome.text);
        assert_eq!(outcome.stamp["overall"], "FAIL", "{script:?}");
        assert_eq!(outcome.stamp["gates"]["clippy"]["state"], "FAIL");
        // The gates after it still ran.
        assert_eq!(outcome.stamp["gates"]["audit"]["state"], "PASS");
        let logs = outcome.root.join("sandbox/logs");
        let log = std::fs::read_to_string(logs.join("preflight-clippy.log")).expect("a log");
        assert!(log.contains("the practice gate broke"), "{script:?}: {log}");
        assert!(logs.join("preflight-audit.log").is_file(), "{script:?}");
    }
}
