//! `algopal daemon start`: run the daemon in the background (AP-011).
//!
//! It starts this program again as `daemon run` and returns once that daemon
//! answers, or with the reason why it does not. A daemon that is already there is
//! left alone: starting says nothing about the options it runs with.
//!
//! # On its own
//!
//! The daemon must outlive the command, the terminal it was typed in, and a script
//! that reads the command's output. On Unix it gets a process group of its own. On
//! Windows three things tie a process to the one that started it:
//!
//! - the console, so it starts without one;
//! - the job its starter runs in, which can end everything inside it. It starts
//!   outside, where the job allows that, and the command says when it does not;
//! - the open output of its starter. Windows hands every inheritable handle on, so
//!   a script that reads this command's output would wait for the daemon to end.
//!   [`keep_output`] makes them not inheritable first.
//!
//! It still ends when the user signs out of Windows, with everything else in that
//! session; only a service would go on.
//!
//! What the daemon prints, such as an error before its log is open, goes to
//! `<ledger>.daemon.out`. Every start adds to it: after a crash the first thing
//! anybody does is start again, and the reason must still be there then.

use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ap_api::ipc::{self, Endpoint};
use ap_config::AppPaths;
use ap_config::paths::{ENV_CACHE_DIR, ENV_CONFIG_DIR, ENV_DATA_DIR, ENV_HISTORY_DIR, ENV_LOG_DIR};
use serde_json::{Value, json};

use crate::cli::DaemonRunArgs;
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::daemon::feed_spec_of;
use super::daemon_record::Ending;
use super::ledger::{EXIT_STATE, LedgerContext, ensure_parent, path_text};

/// How long a daemon may take to open its ledger and answer.
const PATIENCE: Duration = Duration::from_secs(30);

/// Pause between two looks at whether it does.
const PAUSE: Duration = Duration::from_millis(100);

/// How long it may take to answer one question.
const ANSWER: Duration = Duration::from_secs(2);

/// Run `daemon start`.
///
/// # Errors
///
/// Returns a [`CliError`] when the options are not valid or the process cannot be
/// started. A daemon that is already there, dies at once or does not answer is a
/// [`Dispatched::failure`] with its own exit status.
pub async fn start(args: &DaemonRunArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.store.as_deref())?;
    feed_spec_of(args)?;
    ensure_parent(&context.store_path)?;
    let store = std::path::absolute(&context.store_path)
        .map_err(|error| failed(format!("{}: {error}", path_text(&context.store_path))))?;
    let option = match &args.store.store {
        Some(_) => format!(" --store \"{}\"", path_text(&store)),
        None => String::new(),
    };
    let endpoint = Endpoint::for_store(&store);
    if ipc::is_live(&endpoint) {
        let pid = health(&endpoint).await.map_or_else(
            || "it does not answer".to_owned(),
            |health| format!("pid {}", health["pid"]),
        );
        let error = failed(format!(
            "a daemon already runs on {} ({pid}); stop it first with: algopal daemon stop{option}",
            path_text(&store)
        ));
        return Ok(Dispatched::failure(error, EXIT_STATE));
    }

    let paths = AppPaths::discover()?;
    let printed = printed_path(&store);
    let output = private_file(&printed)
        .map_err(|error| failed(format!("{}: {error}", path_text(&printed))))?;
    let last = Ending::of(&store);
    let before = output.metadata().map_or(0, |file| file.len());
    let mut command = daemon_command(args, &store, &paths, output)?;
    let (mut child, detached) =
        spawn_detached(&mut command).map_err(|error| failed(format!("no daemon: {error}")))?;

    let health = match answer_of(&mut child, &endpoint).await {
        Ok(health) => health,
        Err(why) => {
            let error = match why {
                Silence::Ended => failed(format!(
                    "the daemon ended right after its start: {} (everything it printed is in {})",
                    last_words(&printed, before),
                    path_text(&printed)
                )),
                Silence::Waiting => failed(format!(
                    "the daemon (pid {}) runs but has not answered for {} s; a long ledger takes \
                     a while to open. Ask again with: algopal daemon status{option}",
                    child.id(),
                    PATIENCE.as_secs()
                )),
            };
            let exit = if why == Silence::Ended { 1 } else { EXIT_STATE };
            return Ok(Dispatched::failure(error, exit));
        }
    };

    out.text(&format!(
        "daemon started  pid {}  on {}",
        child.id(),
        path_text(&store)
    ))?;
    out.text(&format!(
        "feed    {}",
        health["feed"]
            .as_str()
            .unwrap_or("none: prices come only from `mark set`; add --live to stream them")
    ))?;
    out.text(&format!("log     {}", path_text(&paths.log_dir)))?;
    out.text(&format!("stop    algopal daemon stop{option}"))?;
    if let (Ending::Broke(_), Some(words)) = (last, last.words()) {
        out.text(&format!("note    {words}"))?;
    }
    if !detached {
        out.text(
            "note    it may end together with the program this was typed in, which keeps the \
             processes started in it in one group; start it from another terminal to avoid that",
        )?;
    }
    Ok(Dispatched::done(json!({
        "pid": child.id(),
        "store": path_text(&store),
        "endpoint": endpoint.as_str(),
        "feed": health["feed"],
        "logDir": path_text(&paths.log_dir),
        "printed": path_text(&printed),
        "detached": detached,
    })))
}

fn failed(message: String) -> CliError {
    CliError::new(ErrorKind::Config, message)
}

/// Where the daemon of `store` prints: beside the ledger, as its bots are.
fn printed_path(store: &Path) -> PathBuf {
    let mut name = OsString::from(store);
    name.push(".daemon.out");
    PathBuf::from(name)
}

/// `daemon run` with the same options, in a place that does not depend on where
/// this command was typed.
fn daemon_command(
    args: &DaemonRunArgs,
    store: &Path,
    paths: &AppPaths,
    output: File,
) -> Result<Command, CliError> {
    let unusable = |error: std::io::Error| failed(format!("no daemon: {error}"));
    let mut command = Command::new(std::env::current_exe().map_err(unusable)?);
    command
        .args(["daemon", "run", "--background", "--store"])
        .arg(store);
    if args.live {
        command
            .args(["--live", "--venue", &args.venue, "--symbols"])
            .arg(args.symbols.join(","));
    }
    // A relative directory means one thing here and another where the daemon runs.
    for (name, directory) in [
        (ENV_CONFIG_DIR, &paths.config_dir),
        (ENV_DATA_DIR, &paths.data_dir),
        (ENV_CACHE_DIR, &paths.cache_dir),
        (ENV_LOG_DIR, &paths.log_dir),
        (ENV_HISTORY_DIR, &paths.history_dir),
    ] {
        command.env(name, std::path::absolute(directory).map_err(unusable)?);
    }
    // The folder a process runs in cannot be moved or deleted on Windows.
    if let Some(parent) = store.parent() {
        command.current_dir(parent);
    }
    command
        .stdin(Stdio::null())
        .stderr(output.try_clone().map_err(unusable)?)
        .stdout(output);
    Ok(command)
}

/// A file to add to that only its owner can read, like the log.
fn private_file(path: &Path) -> std::io::Result<File> {
    let mut options = File::options();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

/// Starts `command` so that it outlives this one. The flag is `false` when it
/// could not leave the job this process runs in.
#[cfg(windows)]
fn spawn_detached(command: &mut Command) -> std::io::Result<(Child, bool)> {
    use std::os::windows::process::CommandExt as _;

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const ACCESS_DENIED: i32 = 5;

    keep_output().map_err(std::io::Error::other)?;
    let alone = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    match command
        .creation_flags(alone | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
    {
        Ok(child) => Ok((child, true)),
        // The job does not let its processes go.
        Err(error) if error.raw_os_error() == Some(ACCESS_DENIED) => {
            let child = command.creation_flags(alone).spawn()?;
            Ok((child, false))
        }
        Err(error) => Err(error),
    }
}

/// Starts `command` so that it outlives this one.
#[cfg(unix)]
fn spawn_detached(command: &mut Command) -> std::io::Result<(Child, bool)> {
    use std::os::unix::process::CommandExt as _;

    Ok((command.process_group(0).spawn()?, true))
}

/// Replaces this process's standard handles with copies that a process started
/// from here does not inherit.
#[cfg(windows)]
fn keep_output() -> filedescriptor::Result<()> {
    use filedescriptor::{FileDescriptor, StdioDescriptor};

    // Each call installs a private copy and returns the inheritable original,
    // which is closed when all three are done.
    let _originals = [
        FileDescriptor::redirect_stdio(&std::io::stdin(), StdioDescriptor::Stdin)?,
        FileDescriptor::redirect_stdio(&std::io::stdout(), StdioDescriptor::Stdout)?,
        FileDescriptor::redirect_stdio(&std::io::stderr(), StdioDescriptor::Stderr)?,
    ];
    Ok(())
}

/// Why a daemon that was started does not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Silence {
    /// Its process is gone.
    Ended,
    /// It runs, and [`PATIENCE`] is over.
    Waiting,
}

/// Waits until the daemon in `child` answers.
async fn answer_of(child: &mut Child, endpoint: &Endpoint) -> Result<Value, Silence> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        // An error here means the process cannot be observed; keep asking it.
        if matches!(child.try_wait(), Ok(Some(_))) {
            return Err(Silence::Ended);
        }
        // Another daemon may have taken the ledger in between. Ours ends then.
        if let Some(health) = health(endpoint).await
            && health["pid"] == child.id()
        {
            return Ok(health);
        }
        if Instant::now() >= deadline {
            return Err(Silence::Waiting);
        }
        tokio::time::sleep(PAUSE).await;
    }
}

/// What the daemon on `endpoint` says about itself.
async fn health(endpoint: &Endpoint) -> Option<Value> {
    let ask = ipc::call(endpoint, "system.health", json!({}));
    tokio::time::timeout(ANSWER, ask).await.ok()?.ok()
}

/// Why a daemon ended, from what it printed after the first `before` bytes: its
/// error, or its last lines when it left none, as after a panic.
fn last_words(printed: &Path, before: u64) -> String {
    let bytes = std::fs::read(printed).unwrap_or_default();
    let before = usize::try_from(before).unwrap_or(usize::MAX);
    let text = String::from_utf8_lossy(bytes.get(before..).unwrap_or_default()).into_owned();
    if let Some(error) = text.lines().find_map(|line| line.strip_prefix("error: ")) {
        return error.to_owned();
    }
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return "it printed nothing".to_owned();
    }
    lines[lines.len().saturating_sub(5)..].join(" | ")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::last_words;

    #[test]
    fn the_reason_is_the_error_or_else_the_last_lines() {
        let file = std::env::temp_dir().join(format!("algopal-words-{}", std::process::id()));
        for (printed, words) in [
            ("logging to x\nerror: event store: no\n", "event store: no"),
            (
                "a\nb\nc\n\nd\ne\nthread panicked\n",
                "b | c | d | e | thread panicked",
            ),
            ("", "it printed nothing"),
        ] {
            let earlier = "error: an earlier one\n";
            std::fs::write(&file, format!("{earlier}{printed}")).unwrap();
            assert_eq!(last_words(&file, earlier.len() as u64), words);
        }
        std::fs::remove_file(&file).unwrap();
        assert_eq!(last_words(&file, 0), "it printed nothing");
    }
}
