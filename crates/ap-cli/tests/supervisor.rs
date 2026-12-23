//! `scripts/dev/supervise-soak.cmd` with the real binary (audit F08, D-183).
//!
//! The script starts the daemon of a long paper run again when it is gone. These
//! tests run a copy of it on private folders. A script that names a run of its own
//! is not run at all: it could open an archived one.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ap_api::ipc::{self, Endpoint, Handler, RpcError};
use serde_json::Value;

/// Path of the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_algopal");

/// The script under test.
const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../scripts/dev/supervise-soak.cmd"
);

/// How long anything here may take.
const PATIENCE: Duration = Duration::from_secs(60);

/// Exit status of a refusal: nothing was looked at and nothing was started.
const REFUSED: i32 = 64;

/// What the script printed and its exit status.
struct Said {
    exit: i32,
    words: String,
}

/// A private installation with one run in it.
struct Sandbox {
    root: PathBuf,
    run: PathBuf,
}

impl Sandbox {
    /// `run` is the name of the run's folder.
    fn new(run: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "algopal-supervisor-tests/{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let run = root.join(run);
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("supervised.txt"), "a test\n").unwrap();
        std::fs::write(root.join("supervise.cmd"), script()).unwrap();
        Self { root, run }
    }

    fn ledger(&self) -> PathBuf {
        self.run.join("ledger.sqlite")
    }

    fn log(&self) -> PathBuf {
        self.root.join("supervisor.log")
    }

    /// A command that sees only this installation.
    fn command(&self, program: &Path) -> Command {
        let inherited: Vec<OsString> = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_string_lossy().starts_with("ALGOPAL_"))
            .collect();
        let mut command = Command::new(program);
        for key in inherited {
            command.env_remove(key);
        }
        command
            .env("ALGOPAL_CONFIG_DIR", self.root.join("config"))
            .env("ALGOPAL_DATA_DIR", self.root.join("data"))
            .env("ALGOPAL_CACHE_DIR", self.root.join("cache"))
            .env("ALGOPAL_ALERTS__DESKTOP", "false")
            .current_dir(&self.root)
            .stdin(Stdio::null());
        command
    }

    /// Runs the app on the ledger of the run.
    fn app(&self, args: &[&str]) -> Output {
        self.command(Path::new(BIN))
            .env("ALGOPAL_LOG_DIR", self.run.join("logs"))
            .args(args)
            .arg("--store")
            .arg(self.ledger())
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.app(&full);
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            let words = String::from_utf8_lossy(&output.stderr);
            panic!("{args:?}: {error}: {words}")
        })
    }

    /// The process of the daemon, if one answers.
    fn pid(&self) -> Option<u64> {
        self.json(&["daemon", "status"])["data"]["pid"].as_u64()
    }

    /// Ends the daemon the way a crash or a power cut does.
    fn crash(&self) {
        let pid = self.pid().unwrap().to_string();
        let ended = Command::new("taskkill").args(["/F", "/PID", &pid]).output();
        assert!(ended.unwrap().status.success());
        self.wait_until_gone();
    }

    fn stop(&self) {
        assert!(self.app(&["daemon", "stop"]).status.success());
        self.wait_until_gone();
        // It answers no more, and may still be writing that it was stopped.
        wait_for("record of the stop", || {
            self.app(&["daemon", "check"]).status.success()
        });
    }

    fn wait_until_gone(&self) {
        let endpoint = Endpoint::for_store(&self.ledger());
        wait_for("end of the daemon", || !ipc::is_live(&endpoint));
    }

    /// Runs the script with exactly these arguments.
    fn script(&self, args: &[&str]) -> Said {
        let mut command = self.command(&self.root.join("supervise.cmd"));
        command.args(args);
        self.finish(command)
    }

    /// Runs `command` to its end.
    ///
    /// Its output goes to a file. A daemon that it starts can hold a pipe open, and
    /// this would wait for the daemon then.
    fn finish(&self, mut command: Command) -> Said {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let printed = self.root.join(format!("printed-{number}.txt"));
        let output = File::create(&printed).unwrap();
        let mut child = command
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap();
        let mut exit = None;
        wait_for("end of the script", || {
            exit = child.try_wait().unwrap();
            exit.is_some()
        });
        Said {
            exit: exit.unwrap().code().unwrap(),
            words: std::fs::read_to_string(&printed).unwrap(),
        }
    }

    /// The script on the run, without prices.
    fn supervisor(&self) -> Command {
        let mut command = self.command(&self.root.join("supervise.cmd"));
        command
            .arg(&self.run)
            .args([BIN, &sha256(BIN)])
            .arg(self.log())
            .arg("no-feed");
        command
    }

    fn supervise(&self) -> Said {
        self.finish(self.supervisor())
    }

    /// What the script wrote into its log.
    fn logged(&self) -> String {
        std::fs::read_to_string(self.log()).unwrap_or_default()
    }

    /// The starts that the script counted.
    fn starts(&self) -> String {
        std::fs::read_to_string(self.run.join("supervisor-starts.txt")).unwrap_or_default()
    }

    /// Every file of the run with its content.
    fn files(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files: Vec<_> = std::fs::read_dir(&self.run)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .map(|path| (path.clone(), std::fs::read(&path).unwrap_or_default()))
            .collect();
        files.sort();
        files
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let stopped = self.app(&["daemon", "stop"]).status.success();
        // One that does not listen to a stop must not outlive its test.
        let record = std::fs::read(self.run.join("ledger.sqlite.daemon.json"));
        if let (false, Ok(record)) = (stopped, record)
            && ipc::is_live(&Endpoint::for_store(&self.ledger()))
            && let Ok(record) = serde_json::from_slice::<Value>(&record)
        {
            let pid = record["pid"].to_string();
            let _ = Command::new("taskkill").args(["/F", "/PID", &pid]).output();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::fs::remove_dir_all(&self.root).is_err() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The script, if it is safe to run.
fn script() -> String {
    let text = std::fs::read_to_string(SCRIPT).unwrap();
    for own in [":\\", ".algopal", "%USERPROFILE%", "%HOMEPATH%"] {
        assert!(!text.contains(own), "the script names a place: {own}");
    }
    text
}

fn sha256(file: &str) -> String {
    ap_store::backup::sha256_file(Path::new(file)).unwrap().0
}

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check() {
        assert!(Instant::now() < deadline, "no {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `cmd.exe` can lose the target of a `goto` in a file with other line ends.
#[test]
fn every_line_of_the_script_ends_as_windows_expects() {
    let text = script();
    assert!(text.lines().count() > 10);
    assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
}

#[test]
fn nothing_is_supervised_by_default() {
    let sandbox = Sandbox::new("run");
    std::fs::write(sandbox.ledger(), "a ledger").unwrap();
    let before = sandbox.files();
    let hash = sha256(BIN);
    let (run, log) = (sandbox.run.clone(), sandbox.log());
    let (run, log) = (run.to_str().unwrap(), log.to_str().unwrap());
    for args in [
        &[][..],
        &[run],
        &[run, BIN],
        &[run, BIN, &hash],
        &["", BIN, &hash, log],
        &[run, "", &hash, log],
        &[run, BIN, "", log],
        &[run, BIN, &hash, ""],
        &[run, BIN, &hash, log, "live"],
        &[run, BIN, &hash, log, "no-feed", "more"],
    ] {
        let said = sandbox.script(args);
        assert_eq!(said.exit, REFUSED, "{args:?}: {}", said.words);
        assert!(said.words.contains("usage"), "{args:?}: {}", said.words);
        assert_eq!(sandbox.logged(), "", "{args:?}");
    }
    assert!(sandbox.files() == before, "the run was touched");
}

/// Everything here is right except the name, and it is not even there.
#[test]
fn an_archived_run_is_refused_by_its_name() {
    let hash = sha256(BIN);
    for name in ["soak-e07c", "SOAK-Run5-20261215"] {
        let sandbox = Sandbox::new(name);
        std::fs::write(sandbox.ledger(), "an archived ledger").unwrap();
        let before = sandbox.files();
        let said = sandbox.supervise();
        assert_eq!(said.exit, REFUSED, "{}", said.words);
        assert!(said.words.contains("archived"), "{}", said.words);
        assert!(sandbox.files() == before, "the archive was touched");
    }

    let sandbox = Sandbox::new("run");
    std::fs::write(sandbox.ledger(), "a ledger").unwrap();
    let (run, log) = (sandbox.run.clone(), sandbox.log());
    let (run, log) = (run.to_str().unwrap(), log.to_str().unwrap());
    for args in [
        ["Z:\\soak-run5-20261215", BIN, &hash, log],
        [run, "Z:\\bin\\algopal-run5.exe", &hash, log],
        [run, "Z:\\bin\\algopal-20261214.exe", &hash, log],
        [run, BIN, &hash, "Z:\\soak-e07c\\supervisor.log"],
        [run, BIN, &hash, "Z:\\supervise-run5.log"],
    ] {
        let said = sandbox.script(&args);
        assert_eq!(said.exit, REFUSED, "{args:?}: {}", said.words);
        assert!(said.words.contains("archived"), "{args:?}: {}", said.words);
        assert_eq!(sandbox.logged(), "", "{args:?}");
    }
}

/// An old run can be reached by another name, for example through a link.
#[test]
fn a_run_that_nobody_prepared_is_refused() {
    let sandbox = Sandbox::new("run");
    std::fs::write(sandbox.ledger(), "a ledger").unwrap();
    std::fs::remove_file(sandbox.run.join("supervised.txt")).unwrap();
    let before = sandbox.files();
    let said = sandbox.supervise();
    assert_eq!(said.exit, REFUSED, "{}", said.words);
    assert!(said.words.contains("supervised.txt"), "{}", said.words);
    assert!(sandbox.files() == before, "the run was touched");

    // A folder with a typing error in its name must not become a new run.
    let sandbox = Sandbox::new("run");
    let said = sandbox.supervise();
    assert_eq!(said.exit, REFUSED, "{}", said.words);
    assert!(said.words.contains("ledger.sqlite"), "{}", said.words);
    assert!(!sandbox.ledger().exists());
}

#[test]
fn another_program_or_an_unusable_log_is_refused() {
    let sandbox = Sandbox::new("run");
    std::fs::write(sandbox.ledger(), "a ledger").unwrap();
    let before = sandbox.files();
    let hash = sha256(BIN);
    let (run, ledger, log) = (sandbox.run.clone(), sandbox.ledger(), sandbox.log());
    let (run, ledger, log) = (
        run.to_str().unwrap(),
        ledger.to_str().unwrap(),
        log.to_str().unwrap(),
    );
    let (other, folder) = ("0".repeat(64), format!("{run}\\absent\\supervisor.log"));
    let absent = format!("{run}\\algopal.exe");
    for (args, why) in [
        ([run, BIN, &other, log], "SHA-256"),
        ([run, BIN, &hash[1..], log], "SHA-256"),
        ([run, &absent, &hash, log], "program"),
        ([run, run, &hash, log], "SHA-256"),
        // The arguments in the wrong order: nothing may be added to a ledger.
        ([run, BIN, &hash, ledger], ".log"),
        ([run, BIN, &hash, &folder], "log"),
    ] {
        let said = sandbox.script(&args);
        assert_eq!(said.exit, REFUSED, "{args:?}: {}", said.words);
        assert!(said.words.contains(why), "{args:?}: {}", said.words);
        // The history of the task has only a number. The log has the reason.
        if args[3] == log {
            let reason = said.words.trim();
            assert!(sandbox.logged().contains(reason), "{}", sandbox.logged());
        }
    }
    assert!(sandbox.files() == before, "the run was touched");
}

#[test]
fn a_daemon_that_is_gone_is_started_and_one_that_was_stopped_is_not() {
    let sandbox = Sandbox::new("run");
    assert_eq!(sandbox.json(&["daemon", "start"])["ok"], true);
    assert_eq!(
        sandbox.json(&["kill", "halt", "--reason", "drill"])["ok"],
        true
    );
    let first = sandbox.pid().unwrap();

    // It runs. Its kill switch is somebody's decision.
    let said = sandbox.supervise();
    assert_eq!(said.exit, 0, "{}{}", said.words, sandbox.logged());
    assert!(sandbox.logged().contains("the daemon runs"));
    assert_eq!(sandbox.pid(), Some(first));
    assert_eq!(sandbox.starts(), "");

    // It was stopped. That is a decision too, and not a daemon in good health.
    sandbox.stop();
    std::fs::remove_file(sandbox.log()).unwrap();
    let said = sandbox.supervise();
    assert_eq!(said.exit, 0, "{}{}", said.words, sandbox.logged());
    let log = sandbox.logged();
    assert!(log.contains("stopped on purpose"), "{log}");
    assert!(!log.contains("the daemon runs"), "{log}");
    assert_eq!(sandbox.pid(), None);
    assert_eq!(sandbox.starts(), "");

    // It crashed.
    assert_eq!(sandbox.json(&["daemon", "start"])["ok"], true);
    sandbox.crash();
    let said = sandbox.supervise();
    assert_eq!(said.exit, 0, "{}{}", said.words, sandbox.logged());
    assert!(sandbox.logged().contains("1 of 5"), "{}", sandbox.logged());
    assert!(sandbox.pid().is_some());
    assert_eq!(
        sandbox.json(&["kill", "status"])["data"]["level"],
        "halt",
        "a restart must not release it"
    );
    assert!(sandbox.run.join("logs").is_dir());

    // It crashes again and again.
    let start = sandbox.starts();
    assert_eq!(start.lines().count(), 1, "{start}");
    std::fs::write(sandbox.run.join("supervisor-starts.txt"), start.repeat(5)).unwrap();
    sandbox.crash();
    let said = sandbox.supervise();
    assert_eq!(said.exit, 3, "{}{}", said.words, sandbox.logged());
    assert!(
        sandbox.logged().contains("5 times today"),
        "{}",
        sandbox.logged()
    );
    assert_eq!(sandbox.pid(), None);
    assert_eq!(sandbox.starts().lines().count(), 5);

    // The next day it may be started again.
    let yesterday = "Mon 01/01/2001 23:55:00.00\r\n".repeat(5);
    std::fs::write(sandbox.run.join("supervisor-starts.txt"), yesterday).unwrap();
    let said = sandbox.supervise();
    assert_eq!(said.exit, 0, "{}{}", said.words, sandbox.logged());
    assert!(sandbox.pid().is_some());

    // Nothing is left of what the script writes for itself.
    for (path, _) in sandbox.files() {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_ne!(path.extension().unwrap_or_default(), "tmp", "{name}");
    }
}

/// A start that cannot be counted would never reach the limit.
#[test]
fn a_start_that_cannot_be_counted_does_not_happen() {
    let sandbox = Sandbox::new("run");
    assert_eq!(sandbox.json(&["daemon", "start"])["ok"], true);
    sandbox.crash();
    std::fs::create_dir(sandbox.run.join("supervisor-starts.txt")).unwrap();
    let said = sandbox.supervise();
    assert_eq!(said.exit, 3, "{}{}", said.words, sandbox.logged());
    assert_eq!(sandbox.pid(), None);
}

/// Before anybody has signed in, a task can run without the user's profile. The keys
/// of a daemon would then lie where no command of the user looks for them: it would
/// trade, and nobody could stop it.
#[test]
fn a_daemon_that_nobody_could_reach_is_not_started() {
    let sandbox = Sandbox::new("run");
    assert_eq!(sandbox.json(&["daemon", "start"])["ok"], true);
    sandbox.crash();
    // Both, or the keys would go into the real profile of whoever runs this test.
    let mut command = sandbox.supervisor();
    command
        .env_remove("LOCALAPPDATA")
        .env_remove("USERPROFILE")
        .env("TEMP", &sandbox.root)
        .env("TMP", &sandbox.root);
    let said = sandbox.finish(command);
    assert_eq!(said.exit, REFUSED, "{}{}", said.words, sandbox.logged());
    assert!(
        sandbox.logged().contains("USERPROFILE"),
        "{}",
        sandbox.logged()
    );
    assert_eq!(sandbox.starts(), "");
    assert!(!ipc::is_live(&Endpoint::for_store(&sandbox.ledger())));

    // After the sign-in it is.
    let said = sandbox.supervise();
    assert_eq!(said.exit, 0, "{}{}", said.words, sandbox.logged());
    assert!(sandbox.pid().is_some());
}

/// The task and a person can do it at the same moment. `cmd.exe` gives both the same
/// random numbers then.
#[test]
fn two_supervisors_at_once_start_one_daemon() {
    let sandbox = Sandbox::new("run");
    assert_eq!(sandbox.json(&["daemon", "start"])["ok"], true);
    for _ in 0..3 {
        sandbox.crash();
        let before = sandbox.logged().len();
        let both = std::thread::scope(|scope| {
            let two = [(); 2].map(|()| scope.spawn(|| sandbox.supervise()));
            two.map(|one| one.join().unwrap())
        });
        let log = sandbox.logged().split_off(before);
        assert!(both.iter().any(|said| said.exit == 0), "{log}");
        for said in both {
            // One can find the log or the count of starts in use for a moment. It
            // leaves then, and the other one starts the daemon.
            let busy = said.exit == REFUSED && said.words.contains("log file")
                || said.exit == 3 && log.contains("supervisor-starts.txt cannot be written");
            let words = format!("{}{log}", said.words);
            assert!(said.exit == 0 || busy, "{}: {words}", said.exit);
            assert!(!words.contains("check failed"), "{words}");
        }
        assert!(sandbox.pid().is_some());
        // Every round is a new day for the limit.
        std::fs::remove_file(sandbox.run.join("supervisor-starts.txt")).unwrap();
    }
}

/// What its bots do, nobody knows. A second daemon would not help, and a person has
/// to look.
#[test]
fn a_daemon_that_does_not_answer_is_not_called_gone() {
    struct Mute;

    impl Handler for Mute {
        fn handle(&self, _: ipc::Client, _: &str, _: Value) -> Result<Value, RpcError> {
            Ok(Value::Null)
        }
    }

    let sandbox = Sandbox::new("run");
    std::fs::write(sandbox.ledger(), "a ledger").unwrap();
    let endpoint = Endpoint::for_store(&sandbox.ledger());
    // The thread ends with the test.
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = ipc::bind(&endpoint).unwrap();
            listener.run(Arc::new(Mute)).await
        })
    });
    let endpoint = Endpoint::for_store(&sandbox.ledger());
    wait_for("mute daemon", || ipc::is_live(&endpoint));

    let said = sandbox.supervise();
    assert_eq!(said.exit, 3, "{}{}", said.words, sandbox.logged());
    let log = sandbox.logged();
    assert!(log.contains("is there and does not answer"), "{log}");
    assert_eq!(sandbox.starts(), "", "{log}");
}

/// Settings that do not load say nothing about the daemon.
#[test]
fn a_check_that_fails_starts_nothing() {
    let sandbox = Sandbox::new("run");
    assert_eq!(sandbox.json(&["daemon", "start"])["ok"], true);
    sandbox.crash();
    std::fs::create_dir_all(sandbox.root.join("config")).unwrap();
    let config = sandbox.root.join("config").join("config.toml");
    std::fs::write(&config, "timezone = = \"UTC\"\n").unwrap();
    let said = sandbox.supervise();
    assert_eq!(said.exit, 1, "{}{}", said.words, sandbox.logged());
    let log = sandbox.logged();
    assert!(log.contains("the check failed"), "{log}");
    assert_eq!(sandbox.starts(), "", "{log}");
    std::fs::remove_file(&config).unwrap();
    assert_eq!(sandbox.pid(), None);
}
