//! Replaces the files of an installation as one unit (D-182).
//!
//! A restore replaces the ledger, its bot list and `config.toml`, which can lie
//! in another folder. No single rename switches all of them, so a [`Switch`]
//! makes the change undoable until it is complete:
//!
//! 1. [`Switch::begin`] creates a journal beside the ledger,
//!    `<ledger>.restore-journal`, and keeps it locked while the switch lives.
//! 2. [`Switch::stage`] copies the new files into `restore-<time>.incoming`
//!    beside their destinations and compares their checksums. The caller examines
//!    the copies there.
//! 3. [`Switch::install`] writes into the journal which files have to leave,
//!    moves them to `before-restore-<time>` in their own folder, and moves the
//!    new files into place.
//! 4. It empties the journal. From that moment the new files count.
//!
//! Before step 4 the old files count. A step that fails puts them back, and so
//! does dropping the switch. When the process ends in between, [`settle`] does it
//! for the next one, which must call it before it reads any of the files. Undoing
//! can itself be interrupted and repeated.
//!
//! No file that was there before is ever deleted or written over.
//!
//! # Limits
//!
//! The lock keeps out those who call [`settle`]. A process that opened the ledger
//! just before the journal appeared is not stopped by it. On Windows its open
//! file makes the move fail, which undoes the switch. A power cut is as safe as
//! the file system keeps renames in order (B-82).

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::backup::{BackupError, sha256_file};

/// Appended to the ledger's file name for the journal.
const JOURNAL_SUFFIX: &str = ".restore-journal";

/// The journal version this build writes and reads.
const JOURNAL_VERSION: u32 = 1;

/// What SQLite can leave beside a database file. A log that belongs to another
/// database would be written into it, so these files leave with their ledger.
const SQLITE_SIDE_FILES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// A file of the new installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    /// The file to copy.
    pub source: PathBuf,
    /// Its lowercase hex SHA-256 digest.
    pub sha256: String,
    /// Where it goes.
    pub dest: PathBuf,
}

/// A restore that did not finish and that [`settle`] undid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undone {
    /// The backup it restored.
    pub from: PathBuf,
    /// When it began.
    pub started: Timestamp,
}

/// Why files were not replaced, or not put back.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SwitchError {
    /// A file or folder could not be read or written.
    #[error("`{path}`: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The operating system error.
        #[source]
        source: io::Error,
    },
    /// The checksum of a copy could not be computed.
    #[error(transparent)]
    Backup(#[from] BackupError),
    /// The copy of a file does not have the checksum of the original.
    #[error("`{path}` changed while it was copied")]
    Changed {
        /// The file that was copied.
        path: PathBuf,
    },
    /// Another process is replacing these files.
    #[error("a restore is replacing these files now (it holds `{journal}`); wait until it is done")]
    Running {
        /// The journal it has locked.
        journal: PathBuf,
    },
    /// The journal of an interrupted switch cannot be used.
    #[error("`{journal}` cannot be read: {reason}")]
    Journal {
        /// The journal.
        journal: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// A file cannot go back because another one took its place.
    #[error("`{path}` is in the place of `{kept}`; move it to another folder")]
    Occupied {
        /// The file that is in the way.
        path: PathBuf,
        /// The file that belongs there.
        kept: PathBuf,
    },
    /// The switch failed, and so did putting the old files back.
    #[error("{cause}. Not every old file could be put back yet: {undo}")]
    Unfinished {
        /// Why the switch failed.
        cause: Box<SwitchError>,
        /// Why it could not be undone.
        undo: Box<SwitchError>,
    },
}

/// A rename that can be reversed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Move {
    from: PathBuf,
    to: PathBuf,
}

/// The first line of the journal. The second one is a list of [`Move`]s: the
/// files that leave. It is written before the first rename.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Plan {
    version: u32,
    from: PathBuf,
    started: Timestamp,
    incoming: Vec<Move>,
}

/// One replacement of an installation's files; see the [module docs](self).
#[derive(Debug)]
pub struct Switch {
    journal: Journal,
    plan: Plan,
    files: Vec<Incoming>,
    /// Whether dropping this still has to clean up.
    armed: bool,
}

impl Switch {
    /// Announces that the files of `ledger`'s installation are about to be
    /// replaced with `files`, which come from the backup `from`.
    ///
    /// Every path must be absolute, because the process that undoes an interrupted
    /// switch can run in another folder. Call [`settle`] first.
    ///
    /// # Errors
    ///
    /// [`SwitchError::Running`] when another process is doing the same, or
    /// [`SwitchError::Io`].
    pub fn begin(ledger: &Path, from: &Path, files: Vec<Incoming>) -> Result<Self, SwitchError> {
        let started = Timestamp::now();
        let folder = format!("restore-{}.incoming", stamp(started));
        let plan = Plan {
            version: JOURNAL_VERSION,
            from: from.to_path_buf(),
            started,
            incoming: files
                .iter()
                .map(|file| Move {
                    from: in_folder(&file.dest, &folder),
                    to: file.dest.clone(),
                })
                .collect(),
        };
        let mut journal = Journal::create(ledger)?;
        journal.write(&plan).inspect_err(|_| {
            let _ = journal.close();
        })?;
        Ok(Self {
            journal,
            plan,
            files,
            armed: true,
        })
    }

    /// Copies the new files beside their destinations, where [`Self::staged`]
    /// finds them.
    ///
    /// # Errors
    ///
    /// [`SwitchError::Changed`] when a copy does not have its checksum, or
    /// [`SwitchError::Io`].
    pub fn stage(&mut self) -> Result<(), SwitchError> {
        for (file, step) in self.files.iter().zip(&self.plan.incoming) {
            create_folder_of(&step.from)?;
            copy(&file.source, &step.from)?;
            if sha256_file(&step.from)?.0 != file.sha256 {
                return Err(SwitchError::Changed {
                    path: file.source.clone(),
                });
            }
        }
        Ok(())
    }

    /// The copy that will be installed at `dest`.
    #[must_use]
    pub fn staged(&self, dest: &Path) -> Option<&Path> {
        let step = self.plan.incoming.iter().find(|step| step.to == dest)?;
        Some(&step.from)
    }

    /// Moves the files in `leaving` aside and the new ones into place, and returns
    /// the folders with the files that left.
    ///
    /// # Errors
    ///
    /// [`SwitchError::Io`] when a file could not be moved; everything is then as it
    /// was. [`SwitchError::Unfinished`] when not all of it could be put back; the
    /// journal stays for [`settle`].
    pub fn install(mut self, leaving: &[PathBuf]) -> Result<Vec<PathBuf>, SwitchError> {
        let aside = self.record(leaving)?;
        self.armed = false;
        let mut moved = self.steps(&aside).try_for_each(run);
        if moved.is_ok() {
            moved = self.journal.clear();
        }
        if let Err(cause) = moved {
            return Err(match undo(&mut self.journal, &self.plan, Some(&aside)) {
                Ok(()) => cause,
                Err(undo) => SwitchError::Unfinished {
                    cause: Box::new(cause),
                    undo: Box::new(undo),
                },
            });
        }
        clean_up(&self.plan, &[]);
        let _ = self.journal.close();
        let mut folders: Vec<PathBuf> = aside
            .iter()
            .filter_map(|step| step.to.parent().map(Path::to_path_buf))
            .collect();
        folders.dedup();
        Ok(folders)
    }

    /// Writes down which files leave, and where they go.
    fn record(&mut self, leaving: &[PathBuf]) -> Result<Vec<Move>, SwitchError> {
        let folder = format!("before-restore-{}", stamp(self.plan.started));
        let aside: Vec<Move> = leaving
            .iter()
            .map(|path| Move {
                from: path.clone(),
                to: in_folder(path, &folder),
            })
            .collect();
        self.journal.write(&aside)?;
        Ok(aside)
    }

    /// Every rename of the switch, in order.
    fn steps<'a>(&'a self, aside: &'a [Move]) -> impl Iterator<Item = &'a Move> {
        aside.iter().chain(&self.plan.incoming)
    }
}

impl Drop for Switch {
    fn drop(&mut self) {
        if self.armed {
            // No file was moved yet, so there are only copies to remove.
            let _ = undo(&mut self.journal, &self.plan, None);
        }
    }
}

/// Undoes a switch of `ledger`'s installation that a process did not finish.
///
/// Call this before reading the ledger, its bot list or its configuration. It
/// costs one look for the journal when there is nothing to do.
///
/// # Errors
///
/// [`SwitchError::Running`] while another process replaces the files, and any other
/// error when they could not be put back. The files must not be used then.
pub fn settle(ledger: &Path) -> Result<Option<Undone>, SwitchError> {
    let Some(mut journal) = Journal::open(ledger)? else {
        return Ok(None);
    };
    let text = journal.read()?;
    // A line without an end was not completely written, so nothing followed it.
    let mut lines = text
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'));
    let Some(plan) = lines.next() else {
        let _ = journal.close();
        return Ok(None);
    };
    let plan: Plan = journal.parse(plan)?;
    if plan.version != JOURNAL_VERSION {
        return Err(journal.unusable(format!(
            "it has version {}, this build understands {JOURNAL_VERSION}",
            plan.version
        )));
    }
    let aside: Option<Vec<Move>> = lines.next().map(|line| journal.parse(line)).transpose()?;
    undo(&mut journal, &plan, aside.as_deref())?;
    Ok(Some(Undone {
        from: plan.from,
        started: plan.started,
    }))
}

/// `ledger` and the files that SQLite keeps beside it.
#[must_use]
pub fn ledger_files(ledger: &Path) -> Vec<PathBuf> {
    std::iter::once(ledger.to_path_buf())
        .chain(
            SQLITE_SIDE_FILES
                .iter()
                .map(|suffix| with_suffix(ledger, suffix)),
        )
        .collect()
}

/// Whether there is, or may be, something at `path`.
#[must_use]
pub fn occupied(path: &Path) -> bool {
    !matches!(
        fs::symlink_metadata(path),
        Err(error) if error.kind() == ErrorKind::NotFound
    )
}

/// Puts every file back that `aside` says has left, then forgets the switch.
///
/// Without `aside`, no file was moved.
fn undo(journal: &mut Journal, plan: &Plan, aside: Option<&[Move]>) -> Result<(), SwitchError> {
    if let Some(aside) = aside {
        for step in plan.incoming.iter().rev() {
            // A copy that is gone has become the file in place, unless the old file
            // is there: one that has not left yet, or is already back.
            let old_is_there = aside
                .iter()
                .any(|old| old.from == step.to && !occupied(&old.to));
            if !occupied(&step.from) && occupied(&step.to) && !old_is_there {
                run(&reversed(step))?;
            }
        }
        for step in aside.iter().rev().filter(|step| occupied(&step.to)) {
            run(&reversed(step))?;
        }
    }
    // Before the copies go, because a missing copy means something above.
    journal.clear()?;
    clean_up(plan, aside.unwrap_or_default());
    let _ = journal.close();
    Ok(())
}

/// Removes the copies of the new files, and the folders that are empty now.
fn clean_up(plan: &Plan, aside: &[Move]) {
    for step in &plan.incoming {
        for file in ledger_files(&step.from) {
            let _ = fs::remove_file(file);
        }
    }
    let kept = aside.iter().map(|step| &step.to);
    for file in plan.incoming.iter().map(|step| &step.from).chain(kept) {
        if let Some(folder) = file.parent() {
            // This leaves a folder that has anything in it.
            let _ = fs::remove_dir(folder);
        }
    }
}

/// Moves a file to where there is none.
fn run(step: &Move) -> Result<(), SwitchError> {
    if occupied(&step.to) {
        return Err(SwitchError::Occupied {
            path: step.to.clone(),
            kept: step.from.clone(),
        });
    }
    create_folder_of(&step.to)?;
    fs::rename(&step.from, &step.to).map_err(|source| io_error(&step.from, source))
}

fn reversed(step: &Move) -> Move {
    Move {
        from: step.to.clone(),
        to: step.from.clone(),
    }
}

/// Copies what is in the file, but not its permissions: a backup can be
/// read-only, and a ledger must not be.
fn copy(source: &Path, dest: &Path) -> Result<(), SwitchError> {
    let mut input = File::open(source).map_err(|error| io_error(source, error))?;
    File::create(dest)
        .and_then(|mut output| {
            io::copy(&mut input, &mut output)?;
            output.sync_all()
        })
        .map_err(|error| io_error(dest, error))
}

fn create_folder_of(path: &Path) -> Result<(), SwitchError> {
    let folder = path.parent().unwrap_or(path);
    fs::create_dir_all(folder).map_err(|source| io_error(folder, source))
}

/// `path` in a subfolder of its own folder.
fn in_folder(path: &Path, folder: &str) -> PathBuf {
    path.with_file_name(folder)
        .join(path.file_name().unwrap_or_default())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    PathBuf::from(name)
}

fn stamp(at: Timestamp) -> String {
    at.strftime("%Y%m%dT%H%M%S%3fZ").to_string()
}

fn io_error(path: &Path, source: io::Error) -> SwitchError {
    SwitchError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// The locked journal file. An empty one says that nothing is unfinished.
#[derive(Debug)]
struct Journal {
    file: File,
    path: PathBuf,
}

impl Journal {
    fn create(ledger: &Path) -> Result<Self, SwitchError> {
        let path = with_suffix(ledger, JOURNAL_SUFFIX);
        create_folder_of(&path)?;
        let journal = match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => Self { file, path }.locked()?,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                return Err(SwitchError::Running { journal: path });
            }
            Err(source) => return Err(SwitchError::Io { path, source }),
        };
        // Somebody can have settled the empty file before it was locked.
        if occupied(&journal.path) {
            Ok(journal)
        } else {
            Err(SwitchError::Running {
                journal: journal.path,
            })
        }
    }

    fn open(ledger: &Path) -> Result<Option<Self>, SwitchError> {
        let path = with_suffix(ledger, JOURNAL_SUFFIX);
        match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => Self { file, path }.locked().map(Some),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(source) => Err(SwitchError::Io { path, source }),
        }
    }

    fn locked(self) -> Result<Self, SwitchError> {
        match self.file.try_lock() {
            Ok(()) => Ok(self),
            Err(TryLockError::WouldBlock) => Err(SwitchError::Running { journal: self.path }),
            Err(TryLockError::Error(source)) => Err(SwitchError::Io {
                path: self.path,
                source,
            }),
        }
    }

    /// Adds `value` as a line, and returns once it is on the disk.
    fn write(&mut self, value: &impl Serialize) -> Result<(), SwitchError> {
        let mut line =
            serde_json::to_string(value).map_err(|error| self.unusable(error.to_string()))?;
        line.push('\n');
        self.file
            .write_all(line.as_bytes())
            .and_then(|()| self.file.sync_all())
            .map_err(|source| io_error(&self.path, source))
    }

    fn read(&mut self) -> Result<String, SwitchError> {
        let mut text = String::new();
        self.file
            .read_to_string(&mut text)
            .map_err(|source| io_error(&self.path, source))?;
        Ok(text)
    }

    fn parse<T: serde::de::DeserializeOwned>(&self, line: &str) -> Result<T, SwitchError> {
        serde_json::from_str(line).map_err(|error| self.unusable(error.to_string()))
    }

    fn unusable(&self, reason: String) -> SwitchError {
        SwitchError::Journal {
            journal: self.path.clone(),
            reason,
        }
    }

    /// Makes the files that are in place now the ones that count.
    fn clear(&mut self) -> Result<(), SwitchError> {
        self.file
            .set_len(0)
            .map_err(|source| io_error(&self.path, source))?;
        // The length has changed for every other process. Only a power cut could
        // still bring the old one back, and undoing is right then too.
        let _ = self.file.sync_all();
        Ok(())
    }

    /// Removes the file while it is still locked.
    fn close(&self) -> io::Result<()> {
        fs::remove_file(&self.path)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::backup::sha256_bytes;

    /// The new files, and the old ones that a backup does not have.
    const NEW: [&str; 3] = [
        "config/config.toml",
        "data/ledger.sqlite",
        "data/ledger.sqlite.bots.json",
    ];
    const OLD: [&str; 4] = [NEW[0], NEW[1], "data/ledger.sqlite-wal", NEW[2]];

    struct Place(PathBuf);

    impl Place {
        /// Empty folders and a backup.
        fn empty() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let place = Self(std::env::temp_dir().join(format!(
                "algopal-store-switch/{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            )));
            let _ = fs::remove_dir_all(&place.0);
            for name in NEW {
                place.write(&format!("backup/{name}"), &format!("new {name}"));
            }
            fs::create_dir_all(place.at("config")).unwrap();
            fs::create_dir_all(place.at("data")).unwrap();
            place
        }

        fn installed() -> Self {
            let place = Self::empty();
            for name in OLD {
                place.write(name, &format!("old {name}"));
            }
            place
        }

        fn at(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn write(&self, name: &str, text: &str) {
            let path = self.at(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn ledger(&self) -> PathBuf {
            self.at("data/ledger.sqlite")
        }

        fn journal(&self) -> PathBuf {
            self.at("data/ledger.sqlite.restore-journal")
        }

        /// Everything in the installation: folders too, but not the backup.
        fn files(&self) -> BTreeMap<PathBuf, Option<String>> {
            fn walk(folder: &Path, found: &mut BTreeMap<PathBuf, Option<String>>) {
                for entry in fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        walk(&path, found);
                        found.insert(path, None);
                    } else {
                        let text = fs::read_to_string(&path).unwrap();
                        found.insert(path, Some(text));
                    }
                }
            }
            let mut found = BTreeMap::new();
            walk(&self.at("config"), &mut found);
            walk(&self.at("data"), &mut found);
            found
        }

        fn begin(&self) -> Result<Switch, SwitchError> {
            let files = NEW
                .iter()
                .map(|name| Incoming {
                    source: self.at("backup").join(name),
                    sha256: sha256_bytes(format!("new {name}").as_bytes()),
                    dest: self.at(name),
                })
                .collect();
            Switch::begin(&self.ledger(), &self.at("backup"), files)
        }

        fn staged(&self) -> Switch {
            let mut switch = self.begin().unwrap();
            switch.stage().unwrap();
            switch
        }

        fn leaving(&self) -> Vec<PathBuf> {
            let old = OLD.iter().map(|name| self.at(name));
            old.filter(|path| occupied(path)).collect()
        }

        /// What the next command does. It must bring `before` back.
        fn settles_to(&self, before: &BTreeMap<PathBuf, Option<String>>, case: &str) {
            let undone = settle(&self.ledger()).unwrap().unwrap();
            assert_eq!(undone.from, self.at("backup"), "{case}");
            assert_eq!(&self.files(), before, "{case}");
            assert_eq!(settle(&self.ledger()).unwrap(), None, "{case}");
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Switch {
        /// Leaves the files as they are and gives the lock back, as a process does
        /// that ends here.
        fn end_process(mut self) {
            self.armed = false;
        }
    }

    #[test]
    fn a_process_that_ends_at_any_move_leaves_the_old_files() {
        for place in [Place::installed, Place::empty] {
            let moves = place().leaving().len() + NEW.len();
            for done in 0..=moves {
                // Undoing can be cut short as well, after any of its own moves.
                for undone in 0..=done {
                    let place = place();
                    let before = place.files();
                    let mut switch = place.staged();
                    let aside = switch.record(&place.leaving()).unwrap();
                    let steps: Vec<Move> = switch.steps(&aside).cloned().collect();
                    for step in &steps[..done] {
                        run(step).unwrap();
                    }
                    for step in steps[done - undone..done].iter().rev() {
                        run(&reversed(step)).unwrap();
                    }
                    switch.end_process();
                    place.settles_to(&before, &format!("{done} done, {undone} undone"));
                }
            }
        }
    }

    #[test]
    fn a_process_that_ends_before_the_first_move_changed_nothing() {
        // While it copies: nothing, or only some of the files.
        for copied in 0..NEW.len() {
            let place = Place::installed();
            let before = place.files();
            let switch = place.begin().unwrap();
            for step in &switch.plan.incoming[..copied] {
                create_folder_of(&step.from).unwrap();
                fs::write(&step.from, "half of").unwrap();
            }
            switch.end_process();
            place.settles_to(&before, &format!("{copied} copied"));
        }
        // While it writes the list of files that leave.
        let place = Place::installed();
        let before = place.files();
        let mut switch = place.staged();
        switch.journal.file.write_all(b"[{\"from\":\"").unwrap();
        switch.end_process();
        place.settles_to(&before, "half a list");
        // While it creates the journal.
        fs::write(place.journal(), "").unwrap();
        assert_eq!(settle(&place.ledger()).unwrap(), None);
        assert_eq!(place.files(), before);
    }

    #[test]
    fn a_complete_switch_keeps_the_old_files_together() {
        let place = Place::installed();
        let switch = place.staged();
        let staged = switch.staged(&place.ledger()).unwrap();
        assert_eq!(
            fs::read_to_string(staged).unwrap(),
            "new data/ledger.sqlite"
        );
        assert_eq!(switch.staged(&place.journal()), None);
        let kept = switch.install(&place.leaving()).unwrap();
        assert_eq!(settle(&place.ledger()).unwrap(), None);

        assert_eq!(kept.len(), 2);
        assert!(kept[0].starts_with(place.at("config")), "{kept:?}");
        assert!(kept[1].starts_with(place.at("data")), "{kept:?}");
        let mut wanted: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();
        for name in NEW {
            wanted.insert(place.at(name), Some(format!("new {name}")));
        }
        for name in OLD {
            let folder = &kept[usize::from(name.starts_with("data"))];
            let file = place.at(name).file_name().unwrap().to_owned();
            wanted.insert(folder.join(file), Some(format!("old {name}")));
        }
        wanted.extend(kept.into_iter().map(|folder| (folder, None)));
        assert_eq!(place.files(), wanted);
    }

    #[test]
    fn a_switch_that_fails_puts_the_old_files_back() {
        // The last file cannot be installed, for example because a virus scanner
        // took its copy away.
        let place = Place::installed();
        let before = place.files();
        let switch = place.staged();
        fs::remove_file(switch.staged(&place.at(NEW[2])).unwrap()).unwrap();
        let error = switch.install(&place.leaving()).unwrap_err();
        assert!(matches!(error, SwitchError::Io { .. }), "{error}");
        assert_eq!(place.files(), before);

        // A file that nobody expected at a destination is not written over.
        let error = place.staged().install(&[]).unwrap_err();
        assert!(matches!(error, SwitchError::Occupied { .. }), "{error}");
        assert_eq!(place.files(), before);

        // A backup that changes while it is copied.
        place.write("backup/config/config.toml", "other");
        let mut switch = place.begin().unwrap();
        let error = switch.stage().unwrap_err();
        assert!(matches!(error, SwitchError::Changed { .. }), "{error}");
        drop(switch);
        assert_eq!(place.files(), before);
        assert_eq!(settle(&place.ledger()).unwrap(), None);
    }

    #[test]
    fn only_one_process_replaces_the_files() {
        let place = Place::installed();
        let switch = place.staged();
        let during = place.at("data").read_dir().unwrap().count();
        let error = settle(&place.ledger()).unwrap_err();
        assert!(matches!(error, SwitchError::Running { .. }), "{error}");
        let error = place.begin().unwrap_err();
        assert!(matches!(error, SwitchError::Running { .. }), "{error}");
        assert_eq!(place.at("data").read_dir().unwrap().count(), during);
        switch.install(&place.leaving()).unwrap();
        assert!(place.begin().is_ok());
    }

    #[test]
    fn undoing_stops_at_a_file_that_somebody_put_there() {
        let place = Place::installed();
        let before = place.files();
        let mut switch = place.staged();
        let aside = switch.record(&place.leaving()).unwrap();
        aside.iter().try_for_each(run).unwrap();
        switch.end_process();
        place.write("data/ledger.sqlite", "somebody's");
        for _ in 0..2 {
            let error = settle(&place.ledger()).unwrap_err();
            assert!(matches!(error, SwitchError::Occupied { .. }), "{error}");
            let text = fs::read_to_string(place.ledger()).unwrap();
            assert_eq!(text, "somebody's");
        }
        fs::remove_file(place.ledger()).unwrap();
        place.settles_to(&before, "after it was moved");
    }

    #[test]
    fn a_journal_that_cannot_be_understood_is_left_alone() {
        for text in [
            "not json\n".to_owned(),
            r#"{"version":2,"from":"b","started":"2026-12-22T20:00:00Z","incoming":[]}"#.to_owned()
                + "\n",
        ] {
            let place = Place::installed();
            fs::write(place.journal(), text).unwrap();
            let before = place.files();
            let error = settle(&place.ledger()).unwrap_err();
            assert!(matches!(error, SwitchError::Journal { .. }), "{error}");
            assert_eq!(place.files(), before);
        }
    }
}
