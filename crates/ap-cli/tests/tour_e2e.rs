//! End-to-end test of `algopal tour --offline --non-interactive`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_algopal");

fn clean_root(tag: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("algopal-tour-tests/{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn parse_json(stdout: &str) -> Value {
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|error| panic!("stdout is not one JSON object ({error}): {stdout}"))
}

#[test]
#[allow(clippy::too_many_lines)]
fn offline_tour_runs_every_step_in_an_isolated_sandbox() {
    let root = clean_root("offline");
    let workspace = root.join("sandbox");
    std::fs::create_dir_all(&workspace).unwrap();
    let tearsheet = root.join("tearsheet.html");
    let active = root.join("active-install");
    std::fs::create_dir_all(active.join("data")).unwrap();
    let sentinel = active.join("data").join("ledger.sqlite");
    std::fs::write(&sentinel, b"do not touch the active ledger").unwrap();

    let mut child = Command::new(BIN)
        .args([
            "tour",
            "--non-interactive",
            "--offline",
            "--data-dir",
            workspace.to_str().unwrap(),
            "--tearsheet",
            tearsheet.to_str().unwrap(),
            "--json",
        ])
        .env("ALGOPAL_DATA_DIR", active.join("data"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdout_pipe = child.stdout.take().unwrap();
    let mut stderr_pipe = child.stderr.take().unwrap();
    let stdout_reader = thread::spawn(move || {
        let mut text = String::new();
        stdout_pipe.read_to_string(&mut text).unwrap();
        text
    });
    let stderr_reader = thread::spawn(move || {
        let mut text = String::new();
        stderr_pipe.read_to_string(&mut text).unwrap();
        text
    });

    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("offline tour did not finish within 60 seconds");
        }
        thread::sleep(Duration::from_millis(25));
    };
    let elapsed = started.elapsed();
    let stdout = stdout_reader.join().unwrap();
    let stderr = stderr_reader.join().unwrap();

    assert!(
        status.success(),
        "tour failed with {status}: stdout={stdout} stderr={stderr}"
    );
    assert!(
        elapsed < Duration::from_secs(60),
        "offline tour took {elapsed:?}"
    );

    let envelope = parse_json(&stdout);
    assert_eq!(envelope["schema"], "algopal.cli.v1");
    assert_eq!(envelope["command"], "tour");
    assert_eq!(envelope["status"], "ok");
    let data = &envelope["data"];
    assert_eq!(data["passed"], true);
    assert_eq!(data["mode"]["offline"], true);
    assert_eq!(data["mode"]["nonInteractive"], true);
    assert_eq!(data["dataset"]["source"], "bundled");
    assert!(data["dataset"]["bars"].as_u64().unwrap() >= 210);

    let steps = data["steps"].as_array().unwrap();
    let names: Vec<&str> = steps
        .iter()
        .map(|step| step["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "prepare",
            "backtest",
            "realityCheck",
            "tearsheet",
            "paperBot",
            "auditTail",
            "auditVerify",
            "cleanup",
        ]
    );
    for step in steps {
        assert_eq!(step["ok"], true, "step failed: {step}");
        assert!(step["elapsedMs"].is_u64(), "missing timing: {step}");
    }
    assert_eq!(data["paperBot"]["state"], "running");
    let events = data["auditTail"]["events"].as_array().unwrap();
    assert!(!events.is_empty());
    assert!(
        events.iter().any(|event| event["kind"] == "ACCOUNT_OPENED"),
        "audit tail did not include ACCOUNT_OPENED: {events:?}"
    );

    let exported = data["artifacts"]["tearsheet"].as_str().unwrap();
    assert_eq!(Path::new(exported), tearsheet.as_path());
    let html = std::fs::read_to_string(&tearsheet).unwrap();
    assert!(html.to_ascii_lowercase().contains("<html"));
    assert!(html.to_ascii_lowercase().contains("reality"));

    // Transient config, data, cache, logs and runtime endpoint files are
    // cleaned; the exported tearsheet is the one artifact that stays.
    for transient in ["config", "data", "cache", "logs", "run"] {
        assert!(
            !workspace.join(transient).exists(),
            "{transient} was not cleaned up"
        );
    }
    assert!(tearsheet.exists());
    let leftovers: Vec<_> = std::fs::read_dir(&workspace)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(leftovers.is_empty(), "sandbox kept {leftovers:?}");

    // The ambient active installation was never touched.
    assert_eq!(
        std::fs::read(&sentinel).unwrap(),
        b"do not touch the active ledger"
    );
    let entries: Vec<_> = std::fs::read_dir(active.join("data"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, vec![sentinel.file_name().unwrap().to_os_string()]);
}

#[test]
fn tour_refuses_a_dirty_data_directory_and_leaves_it_untouched() {
    let root = clean_root("dirty");
    let workspace = root.join("active-install");
    std::fs::create_dir_all(&workspace).unwrap();
    let sentinel = workspace.join("ledger.sqlite");
    std::fs::write(&sentinel, b"do not touch the active ledger").unwrap();

    let output = Command::new(BIN)
        .args([
            "tour",
            "--non-interactive",
            "--offline",
            "--data-dir",
            workspace.to_str().unwrap(),
            "--json",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "stderr: {:?}", output.stderr);
    let value = parse_json(&String::from_utf8_lossy(&output.stdout));
    assert_eq!(value["status"], "error");
    assert_eq!(value["error"]["kind"], "validation");
    assert_eq!(value["error"]["field"], "data_dir");
    assert_eq!(
        std::fs::read(&sentinel).unwrap(),
        b"do not touch the active ledger"
    );
    let entries: Vec<_> = std::fs::read_dir(&workspace)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, vec![std::ffi::OsString::from("ledger.sqlite")]);
}

#[test]
fn tour_keeps_ipc_endpoint_files_inside_its_sandbox() {
    let root = clean_root("runtime");
    let host = root.join("host-runtime");
    std::fs::create_dir_all(&host).unwrap();
    let sandbox = root.join("sandbox");
    let tearsheet = root.join("tearsheet.html");
    let mut command = Command::new(BIN);
    command
        .args([
            "tour",
            "--non-interactive",
            "--offline",
            "--data-dir",
            sandbox.to_str().unwrap(),
            "--tearsheet",
            tearsheet.to_str().unwrap(),
            "--json",
        ])
        .stdin(Stdio::null());
    #[cfg(windows)]
    command.env("LOCALAPPDATA", &host);
    #[cfg(unix)]
    command.env("XDG_RUNTIME_DIR", &host);
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "tour failed with {}: stdout={stdout} stderr={stderr}",
        output.status
    );
    assert!(!sandbox.join("run").exists(), "sandbox runtime dir kept");
    #[cfg(windows)]
    assert!(
        !host.join("algopal").join("run").exists(),
        "daemon wrote endpoint keys into the host LOCALAPPDATA"
    );
    #[cfg(unix)]
    {
        let leaked: Vec<_> = std::fs::read_dir(&host)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().starts_with("algopal-"))
            .collect();
        assert!(leaked.is_empty(), "daemon wrote endpoint keys: {leaked:?}");
    }
    assert!(tearsheet.exists());
}
