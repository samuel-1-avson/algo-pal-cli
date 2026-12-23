//! The file with the price alert rules and events of one ledger (D-186).
//!
//! It lies beside the ledger and is named after it, `<ledger file name>.alerts.json`,
//! as the bot list is (D-080). Two ledgers in one folder therefore never fire or
//! change each other's rules.
//!
//! # One change at a time
//!
//! The daemon changes the file when a rule fires, and the `alerts` commands and an
//! import change it too, all in processes of their own. Each takes an [`Edit`]. It
//! locks `<ledger file name>.alerts.lock` from before it reads the file until after
//! it wrote it, so no change is lost. The system ends the lock of a process that
//! dies. A command that only reads takes no lock and writes nothing.
//!
//! Rules and events are one document, so a rule never says that it fired without
//! the event that says so. A save flushes a temporary file and renames it over the
//! document. A crash leaves the old one or the new one.
//!
//! # Files of earlier builds
//!
//! Earlier builds kept `alerts/rules.json` and `alerts/events.json` for every ledger
//! beside that folder. A ledger without a file of its own still reads them. The
//! first ledger that gets a daemon or a change takes them over: it gives them a name
//! that says whose they are, and then writes its own file. Only one ledger can rename
//! them, so only one gets the rules. Nothing is deleted.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind as IoErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ap_core::types::AlertRule;
use ap_engine::alerts::AlertEvent;
use ap_store::switch::occupied;
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{CliError, ErrorKind};

use super::ledger::path_text;

/// The version of the document that this build writes.
const VERSION: u32 = 1;

/// Appended to the ledger's file name for the document.
const FILE_SUFFIX: &str = ".alerts.json";

/// The folder and the files that earlier builds shared between ledgers, and what is
/// put between the name of such a file and that of the document that took it over.
const SHARED_FOLDER: &str = "alerts";
const SHARED_RULES: &str = "rules.json";
const SHARED_EVENTS: &str = "events.json";
const TAKEN: &str = ".moved-to.";

/// How many events the document keeps, the newest ones. No command shows more.
pub(super) const KEPT_EVENTS: usize = 1_000;

/// How many rules one ledger can have.
pub(super) const MAX_RULES: usize = 1_000;

/// How long a command waits for another program to finish its change.
const COMMAND_PATIENCE: Duration = Duration::from_secs(5);

/// The wait between two attempts to get the lock.
const LOCK_RETRY: Duration = Duration::from_millis(20);

/// Everything about price alerts that one ledger remembers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct AlertBook {
    version: u32,
    #[serde(with = "stored_rules")]
    pub(super) rules: Vec<AlertRule>,
    /// What the rules did, oldest first.
    pub(super) events: Vec<AlertEvent>,
    /// Rules of an import that could not be used. Nothing evaluates them.
    #[serde(default)]
    pub(super) quarantined: Vec<Quarantined>,
}

/// A rule of an import that could not be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Quarantined {
    /// Its identifier where it came from.
    pub(super) id: String,
    /// What is wrong with it. This never repeats its content, which can hold a
    /// webhook URL.
    pub(super) reason: String,
}

impl Default for AlertBook {
    fn default() -> Self {
        Self {
            version: VERSION,
            rules: Vec::new(),
            events: Vec::new(),
            quarantined: Vec::new(),
        }
    }
}

impl AlertBook {
    /// Adds what a rule did, both to the rule and to the events.
    pub(super) fn record(&mut self, event: &AlertEvent) {
        let rule = self
            .rules
            .iter_mut()
            .find(|rule| rule.id.to_string() == event.rule_id);
        if let Some(rule) = rule {
            rule.trigger_count = rule.trigger_count.saturating_add(1);
            rule.last_triggered_at = Timestamp::from_millisecond(event.triggered_at).ok();
        }
        self.events.push(event.clone());
    }
}

/// The document of one ledger. It is created by the first change.
#[derive(Debug, Clone)]
pub(super) struct AlertFile {
    path: PathBuf,
}

impl AlertFile {
    /// The alert file of the ledger at `ledger`.
    pub(super) fn beside_ledger(ledger: &Path) -> Self {
        let mut name = ledger
            .file_name()
            .map_or_else(|| "ledger".into(), OsString::from);
        name.push(FILE_SUFFIX);
        Self {
            path: ledger.with_file_name(name),
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// The files that hold the alerts of this ledger now, if there are any.
    pub(super) fn in_use(&self) -> Vec<PathBuf> {
        if occupied(&self.path) {
            vec![self.path.clone()]
        } else {
            self.earlier().into_iter().map(|(path, _)| path).collect()
        }
    }

    /// What the file says. This writes nothing and does not wait.
    ///
    /// # Errors
    ///
    /// Returns a [`CliError`] when it cannot be read or understood.
    pub(super) fn read(&self) -> Result<AlertBook, CliError> {
        self.load().map(|(book, _)| book)
    }

    /// Opens the file for one change, or returns `None` when another program is
    /// still changing it after `patience`.
    ///
    /// # Errors
    ///
    /// Returns a [`CliError`] when it cannot be locked, read or understood.
    pub(super) fn edit(&self, patience: Duration) -> Result<Option<Edit>, CliError> {
        let Some(lock) = self.lock(patience)? else {
            return Ok(None);
        };
        let (book, earlier) = self.load()?;
        Ok(Some(Edit {
            path: self.path.clone(),
            book,
            earlier,
            _lock: lock,
        }))
    }

    /// The same for a command, which cannot go on without it.
    ///
    /// # Errors
    ///
    /// As [`edit`](Self::edit), and when another program keeps the file.
    pub(super) fn change(&self) -> Result<Edit, CliError> {
        self.edit(COMMAND_PATIENCE)?.ok_or_else(|| {
            config_error(format!(
                "another program is changing {}; nothing was changed, so try again",
                path_text(&self.path)
            ))
        })
    }

    fn lock(&self, patience: Duration) -> Result<Option<File>, CliError> {
        // A file of its own that stays: the document is replaced by each save.
        let path = self.path.with_extension("lock");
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

    /// The document, or else the content of the files of an earlier build, which then
    /// come with it.
    fn load(&self) -> Result<(AlertBook, Vec<Earlier>), CliError> {
        if let Some(value) = read_json(&self.path)? {
            // The version first: a newer document can have another shape.
            let version = value.get("version").and_then(Value::as_u64);
            if version.is_some_and(|version| version > u64::from(VERSION)) {
                return Err(config_error(format!(
                    "{} was written by a newer build of algopal",
                    path_text(&self.path)
                )));
            }
            return Ok((parse(&self.path, value)?, Vec::new()));
        }
        let earlier = self.earlier();
        let mut book = AlertBook::default();
        for (path, taken) in &earlier {
            let Some(mut value) = read_json(path)? else {
                continue;
            };
            if *taken == self.taken(SHARED_EVENTS) {
                book.events = parse(path, value)?;
            } else {
                stored_rules::rename(&mut value, stored_rules::ON_DISK, stored_rules::IN_MEMORY);
                book.rules = parse(path, value)?;
            }
        }
        Ok((book, earlier))
    }

    /// The files of an earlier build that this ledger uses without a document. One that
    /// it has taken over already goes before one that all ledgers share.
    fn earlier(&self) -> Vec<Earlier> {
        [SHARED_RULES, SHARED_EVENTS]
            .into_iter()
            .filter_map(|name| {
                let taken = self.taken(name);
                let shared = self.path.with_file_name(SHARED_FOLDER).join(name);
                let path = [taken.clone(), shared]
                    .into_iter()
                    .find(|path| occupied(path))?;
                Some((path, taken))
            })
            .collect()
    }

    /// The name of a shared file once this ledger has taken it over.
    fn taken(&self, shared: &str) -> PathBuf {
        let mut name = OsString::from(shared);
        name.push(TAKEN);
        name.push(self.path.file_name().unwrap_or_default());
        self.path.with_file_name(SHARED_FOLDER).join(name)
    }
}

/// A file of an earlier build: where it is, and where it is once it is taken over.
type Earlier = (PathBuf, PathBuf);

/// One change of an alert file. Nobody else can change it until this is dropped.
#[derive(Debug)]
pub(super) struct Edit {
    path: PathBuf,
    /// What the file says, to be changed.
    pub(super) book: AlertBook,
    /// The files of an earlier build that [`save`](Self::save) takes over.
    earlier: Vec<Earlier>,
    _lock: File,
}

impl Edit {
    /// Whether the content is still in the files of an earlier build.
    pub(super) const fn takes_over(&self) -> bool {
        !self.earlier.is_empty()
    }

    /// Writes the document. What it returns is for the owner: where the files of an
    /// earlier build went.
    ///
    /// # Errors
    ///
    /// Returns a [`CliError`] when it could not be written, or when another ledger took
    /// over the shared files since they were read. The document is then as it was.
    pub(super) fn save(&mut self) -> Result<Option<String>, CliError> {
        let old = self.book.events.len().saturating_sub(KEPT_EVENTS);
        self.book.events.drain(..old);
        let body = serde_json::to_vec_pretty(&self.book)
            .map_err(|error| unreadable(&self.path, &error))?;
        create_folder_of(&self.path)?;
        // First, because it decides which ledger gets them. This one still finds them
        // if it gets no further.
        for (path, taken) in &self.earlier {
            if path != taken {
                fs::rename(path, taken).map_err(|error| failed("take over", path, &error))?;
            }
        }
        let temporary = self.path.with_extension("json.tmp");
        File::create(&temporary)
            .and_then(|mut file| {
                file.write_all(&body)?;
                file.sync_all()
            })
            .map_err(|error| failed("write", &temporary, &error))?;
        fs::rename(&temporary, &self.path).map_err(|error| {
            let _ = fs::remove_file(&temporary);
            failed("replace", &self.path, &error)
        })?;
        let taken = std::mem::take(&mut self.earlier);
        Ok(taken.first().map(|(_, taken)| {
            format!(
                "the alerts in {} moved to {}. Other ledgers beside that folder no longer use them",
                path_text(taken.parent().unwrap_or(taken)),
                path_text(&self.path)
            )
        }))
    }
}

/// The stored form of the rules. It calls the destination `webhookRef`, because it
/// is the name of a secret and never a URL.
mod stored_rules {
    use super::{AlertRule, Value};
    use serde::{Deserialize as _, Deserializer, Serialize as _, Serializer, de, ser};

    pub(super) const IN_MEMORY: &str = "webhookUrl";
    pub(super) const ON_DISK: &str = "webhookRef";

    pub(super) fn rename(rules: &mut Value, from: &str, to: &str) {
        for rule in rules.as_array_mut().into_iter().flatten() {
            if let Some(fields) = rule.as_object_mut()
                && let Some(reference) = fields.remove(from)
            {
                fields.insert(to.to_owned(), reference);
            }
        }
    }

    pub(super) fn serialize<S: Serializer>(rules: &[AlertRule], to: S) -> Result<S::Ok, S::Error> {
        let mut value = serde_json::to_value(rules).map_err(ser::Error::custom)?;
        rename(&mut value, IN_MEMORY, ON_DISK);
        value.serialize(to)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        from: D,
    ) -> Result<Vec<AlertRule>, D::Error> {
        let mut value = Value::deserialize(from)?;
        rename(&mut value, ON_DISK, IN_MEMORY);
        serde_json::from_value(value).map_err(de::Error::custom)
    }
}

/// The JSON at `path`, or `None` without a file.
fn read_json(path: &Path) -> Result<Option<Value>, CliError> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|error| unreadable(path, &error)),
        Err(error) if error.kind() == IoErrorKind::NotFound => Ok(None),
        Err(error) => Err(failed("read", path, &error)),
    }
}

fn parse<T: DeserializeOwned>(path: &Path, value: Value) -> Result<T, CliError> {
    serde_json::from_value(value).map_err(|error| unreadable(path, &error))
}

fn create_folder_of(path: &Path) -> Result<(), CliError> {
    let folder = path.parent().unwrap_or(path);
    if folder.as_os_str().is_empty() {
        return Ok(());
    }
    fs::create_dir_all(folder).map_err(|error| failed("create", folder, &error))
}

fn failed(action: &str, path: &Path, error: &std::io::Error) -> CliError {
    config_error(format!("could not {action} {}: {error}", path_text(path)))
}

fn unreadable(path: &Path, error: &serde_json::Error) -> CliError {
    config_error(format!("{} is not valid: {error}", path_text(path)))
}

fn config_error(message: String) -> CliError {
    CliError::new(ErrorKind::Config, message)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    /// A folder of its own for one test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("algopal-alert-file-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, ledger: &str) -> AlertFile {
            AlertFile::beside_ledger(&self.0.join(ledger))
        }

        /// The files of an earlier build, with one event.
        fn share(&self) -> PathBuf {
            let folder = self.0.join(SHARED_FOLDER);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(SHARED_RULES), "[]").unwrap();
            let events = serde_json::to_string(&[event("AEV-1")]).unwrap();
            fs::write(folder.join(SHARED_EVENTS), events).unwrap();
            folder
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn event(id: &str) -> AlertEvent {
        AlertEvent {
            id: id.to_owned(),
            rule_id: "none".to_owned(),
            symbol: "BTC/USD".to_owned(),
            condition: "PRICE_ABOVE".to_owned(),
            severity: "WARN".to_owned(),
            threshold: "1".to_owned(),
            observed_value: 2.0,
            message: "above".to_owned(),
            triggered_at: 0,
            webhook_status: None,
        }
    }

    #[test]
    fn the_newest_events_are_kept() {
        let folder = Folder::new("newest");
        let mut edit = folder.file("a.sqlite").change().unwrap();
        for number in 0..KEPT_EVENTS + 2 {
            edit.book.record(&event(&number.to_string()));
        }
        assert_eq!(edit.save().unwrap(), None);
        drop(edit);
        let events = folder.file("a.sqlite").read().unwrap().events;
        assert_eq!(events.len(), KEPT_EVENTS);
        assert_eq!((events[0].id.as_str()), "2");
    }

    #[test]
    fn the_file_of_a_newer_build_is_left_alone() {
        let folder = Folder::new("newer");
        let file = folder.file("a.sqlite");
        let newer = r#"{"version":2,"rules":{}}"#;
        fs::write(file.path(), newer).unwrap();
        for error in [file.read().unwrap_err(), file.change().unwrap_err()] {
            assert!(error.to_string().contains("newer build"), "{error}");
        }
        assert_eq!(fs::read_to_string(file.path()).unwrap(), newer);
    }

    #[test]
    fn shared_files_go_to_one_of_two_ledgers_that_want_them_at_once() {
        let folder = Folder::new("race");
        folder.share();
        let (first, second) = (folder.file("a.sqlite"), folder.file("b.sqlite"));
        let (mut one, mut two) = (first.change().unwrap(), second.change().unwrap());
        assert!(one.takes_over() && two.takes_over());
        assert!(one.save().unwrap().unwrap().contains("moved to"));
        two.save().unwrap_err();
        drop((one, two));
        assert_eq!(first.read().unwrap().events.len(), 1);
        assert_eq!(second.read().unwrap(), AlertBook::default());
        assert!(second.in_use().is_empty());
    }

    #[test]
    fn a_ledger_cut_off_while_it_takes_the_shared_files_still_has_them() {
        let folder = Folder::new("cut-off");
        let shared = folder.share();
        let (first, second) = (folder.file("a.sqlite"), folder.file("b.sqlite"));
        // The document cannot be written: its temporary file is a folder.
        let blocked = first.path().with_extension("json.tmp");
        fs::create_dir_all(&blocked).unwrap();
        first.change().unwrap().save().unwrap_err();
        assert!(!shared.join(SHARED_EVENTS).exists());
        assert!(!first.path().exists());
        assert_eq!(first.read().unwrap().events.len(), 1);
        assert_eq!(first.in_use().len(), 2);
        assert!(second.in_use().is_empty());

        fs::remove_dir_all(&blocked).unwrap();
        assert!(first.change().unwrap().save().unwrap().is_some());
        assert_eq!(first.in_use(), [first.path()]);
        assert_eq!(first.read().unwrap().events.len(), 1);
    }
}
