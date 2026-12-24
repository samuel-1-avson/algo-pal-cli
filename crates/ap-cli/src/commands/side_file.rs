//! Small JSON documents that lie beside a ledger and belong to it: its price alerts
//! (`super::alert_file`) and its MCP clients (`super::mcp_file`).
//!
//! A document is named after its ledger, so two ledgers in one folder never share
//! one. Whoever changes it holds the lock of a file of its own from before the
//! document is read until after it is written, so no change is lost. The system ends
//! the lock of a process that dies. Who only reads takes no lock and writes nothing.
//! A save flushes a temporary file and renames it over the document: a crash leaves
//! the old one or the new one.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind as IoErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{CliError, ErrorKind};

use super::ledger::path_text;

/// How long a command waits for another program to finish its change.
pub(super) const COMMAND_PATIENCE: Duration = Duration::from_secs(5);

/// The wait between two attempts to get the lock.
const LOCK_RETRY: Duration = Duration::from_millis(20);

/// The document of `ledger` whose name ends in `suffix`.
pub(super) fn beside(ledger: &Path, suffix: &str) -> PathBuf {
    let mut name = ledger
        .file_name()
        .map_or_else(|| "ledger".into(), OsString::from);
    name.push(suffix);
    ledger.with_file_name(name)
}

/// Locks the document at `path` for one change, or returns `None` when another
/// program still changes it after `patience`. The lock ends when the file is dropped.
///
/// # Errors
///
/// Returns a [`CliError`] when the lock file cannot be created or locked.
pub(super) fn lock(path: &Path, patience: Duration) -> Result<Option<File>, CliError> {
    // A file of its own that stays: the document is replaced by each save.
    let path = path.with_extension("lock");
    create_folder_of(&path)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| failed("open", &path, &error))?;
    let began = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if began.elapsed() < patience => {
                std::thread::sleep(LOCK_RETRY);
            }
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(failed("lock", &path, &error)),
        }
    }
}

/// The answer to a command that did not get the lock of the document at `path`.
pub(super) fn busy(path: &Path) -> CliError {
    config_error(format!(
        "another program is changing {}; nothing was changed, so try again",
        path_text(path)
    ))
}

/// The document at `path`, or `None` without a file.
///
/// # Errors
///
/// Returns a [`CliError`] when it cannot be read or understood, or when its `version`
/// is above `version`: a newer build can mean something by it that this one does not
/// know.
pub(super) fn read_document<T: DeserializeOwned>(
    path: &Path,
    version: u32,
) -> Result<Option<T>, CliError> {
    let Some(value) = read_json(path)? else {
        return Ok(None);
    };
    // The version first: a newer document can have another shape.
    let written = value.get("version").and_then(Value::as_u64);
    if written.is_some_and(|written| written > u64::from(version)) {
        return Err(config_error(format!(
            "{} was written by a newer build of algopal",
            path_text(path)
        )));
    }
    parse(path, value).map(Some)
}

/// The JSON at `path`, or `None` without a file.
///
/// # Errors
///
/// Returns a [`CliError`] when it cannot be read or is not JSON.
pub(super) fn read_json(path: &Path) -> Result<Option<Value>, CliError> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|error| unreadable(path, &error)),
        Err(error) if error.kind() == IoErrorKind::NotFound => Ok(None),
        Err(error) => Err(failed("read", path, &error)),
    }
}

/// `value`, which was read from `path`, as what it stands for.
///
/// # Errors
///
/// Returns a [`CliError`] when it has another shape.
pub(super) fn parse<T: DeserializeOwned>(path: &Path, value: Value) -> Result<T, CliError> {
    serde_json::from_value(value).map_err(|error| unreadable(path, &error))
}

/// Writes `document` to `path`, all of it or nothing.
///
/// # Errors
///
/// Returns a [`CliError`] when it could not be written. What was there is then as it
/// was.
pub(super) fn replace(path: &Path, document: &impl Serialize) -> Result<(), CliError> {
    let body = serde_json::to_vec_pretty(document).map_err(|error| unreadable(path, &error))?;
    create_folder_of(path)?;
    let temporary = path.with_extension("json.tmp");
    File::create(&temporary)
        .and_then(|mut file| {
            file.write_all(&body)?;
            file.sync_all()
        })
        .map_err(|error| failed("write", &temporary, &error))?;
    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        failed("replace", path, &error)
    })
}

fn create_folder_of(path: &Path) -> Result<(), CliError> {
    let folder = path.parent().unwrap_or(path);
    if folder.as_os_str().is_empty() {
        return Ok(());
    }
    fs::create_dir_all(folder).map_err(|error| failed("create", folder, &error))
}

/// That `action` on `path` did not work.
pub(super) fn failed(action: &str, path: &Path, error: &std::io::Error) -> CliError {
    config_error(format!("could not {action} {}: {error}", path_text(path)))
}

fn unreadable(path: &Path, error: &serde_json::Error) -> CliError {
    config_error(format!("{} is not valid: {error}", path_text(path)))
}

/// A failure that is not about what the caller typed.
pub(super) fn config_error(message: String) -> CliError {
    CliError::new(ErrorKind::Config, message)
}
