//! The persisted bot registry: engine state beside the ledger.
//!
//! Bot definitions and lifecycle states are not ledger events — the ledger
//! records what the *account* did, and a bot that has not traded has done
//! nothing to an account. They still must survive a daemon restart, so the
//! daemon owns a small JSON document named after the ledger it belongs to:
//! `<ledger file name>.bots.json`, for example `ledger.sqlite.bots.json`,
//! written by [`RegistryFile::save`] and read by [`RegistryFile::load`]
//! (D-080). Naming the registry after the ledger keeps two ledgers in one
//! folder from sharing or overwriting each other's bots (AP-028).
//!
//! Earlier builds wrote one shared `bots.json` per folder. When a daemon opens
//! a ledger whose per-ledger registry does not exist yet, it moves that legacy
//! `bots.json` to the per-ledger name with [`RegistryFile::adopt_legacy`]. Once
//! the per-ledger file exists, a legacy `bots.json` is left untouched.
//!
//! # Durability
//!
//! A save writes a sibling temporary file, flushes it, and renames it over the
//! document, so a crash mid-write leaves either the previous registry or the
//! new one, never half of either. The directory is not flushed, so a power cut
//! right after a save can bring the previous registry back (B-82).
//!
//! This file decides which bots trade after a restart. A daemon saves a start
//! before it takes effect. A stop takes effect at once, and when it cannot be
//! saved, [`RegistryFile::note_unsaved`] writes the bots as they are now into a
//! second file, `<registry>.unsaved`. While that note exists,
//! [`RegistryFile::load`] trusts neither file alone: of each bot it returns the
//! state that is further from trading, and a note that cannot be read halts
//! every running bot. The next save that works removes the note (D-181).
//!
//! # Compatibility
//!
//! The document carries a version. A document from a newer engine is refused
//! rather than silently downgraded; a missing file is an empty registry, which
//! is what a fresh install reads.

use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use ap_core::BotId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::bot::BotState;
use crate::engine::PersistedBot;

/// The document version this build writes.
pub const REGISTRY_VERSION: u32 = 1;

/// The suffix appended to a ledger's file name for its registry.
const REGISTRY_SUFFIX: &str = ".bots.json";

/// The shared registry name earlier builds wrote beside every ledger in a folder.
const LEGACY_FILE: &str = "bots.json";

/// The suffix appended to the registry's file name for the note of what it lacks.
const NOTE_SUFFIX: &str = ".unsaved";

/// The on-disk shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Document {
    version: u32,
    bots: Vec<PersistedBot>,
}

/// Why the registry could not be read or written.
#[derive(Debug, Error)]
pub enum RegistryError {
    /// The file could not be read or written.
    #[error("bot registry {path}: {source}")]
    Io {
        /// The file involved.
        path: PathBuf,
        /// The operating system error.
        source: std::io::Error,
    },
    /// The document is not valid JSON for this shape.
    #[error("bot registry {path} is not valid: {source}")]
    Json {
        /// The file involved.
        path: PathBuf,
        /// The parse error.
        source: serde_json::Error,
    },
    /// The document was written by a newer engine.
    #[error("bot registry {path} has version {found}, this build understands {REGISTRY_VERSION}")]
    Version {
        /// The file involved.
        path: PathBuf,
        /// The version found.
        found: u32,
    },
}

/// A JSON document of persisted bots at a fixed path.
#[derive(Debug, Clone)]
pub struct RegistryFile {
    path: PathBuf,
}

impl RegistryFile {
    /// A registry at `path` (created on first save).
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The registry beside a ledger file: `ledger.sqlite` →
    /// `ledger.sqlite.bots.json`.
    ///
    /// The ledger's whole file name, extension included, is kept and
    /// `.bots.json` is appended. Two ledgers in one folder therefore never
    /// share a registry: `paper.sqlite` → `paper.sqlite.bots.json` while
    /// `soak.sqlite` → `soak.sqlite.bots.json`. The rule is collision-free:
    /// a ledger whose own name ends in `.bots.json` gets another `.bots.json`
    /// appended, so distinct ledger file names always yield distinct registry
    /// file names in the folder.
    #[must_use]
    pub fn beside_ledger(ledger: &Path) -> Self {
        let mut name = ledger.file_name().map_or_else(
            || std::ffi::OsString::from("ledger"),
            std::ffi::OsStr::to_os_string,
        );
        name.push(REGISTRY_SUFFIX);
        Self::new(ledger.with_file_name(name))
    }

    /// The document path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Adopts a legacy shared `bots.json` in this registry's folder, if the
    /// per-ledger registry does not exist yet.
    ///
    /// Returns the legacy path that was moved, or `None` when there is nothing
    /// to adopt: either the per-ledger registry already exists (the legacy
    /// file is left alone) or no legacy `bots.json` is present.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Io`] when a path cannot be inspected or the
    /// rename fails. Callers must treat this as fatal rather than starting
    /// empty, because the bots may still be in the legacy file.
    pub fn adopt_legacy(&self) -> Result<Option<PathBuf>, RegistryError> {
        match fs::symlink_metadata(&self.path) {
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(RegistryError::Io {
                    path: self.path.clone(),
                    source,
                });
            }
        }
        let legacy = self.path.with_file_name(LEGACY_FILE);
        match fs::symlink_metadata(&legacy) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(RegistryError::Io {
                    path: legacy,
                    source,
                });
            }
        }
        fs::rename(&legacy, &self.path).map_err(|source| RegistryError::Io {
            path: self.path.clone(),
            source,
        })?;
        Ok(Some(legacy))
    }

    /// Reads the registry; a missing file is an empty one.
    ///
    /// A bot that was stopped while the registry could not be written comes back
    /// stopped, and one that may or may not have been comes back halted; see the
    /// module docs.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when the file exists but cannot be read,
    /// parsed, or is from a newer version.
    pub fn load(&self) -> Result<Vec<PersistedBot>, RegistryError> {
        let saved = read(&self.path)?.unwrap_or_default();
        Ok(match read(&self.note_path()) {
            Ok(None) => saved,
            Ok(Some(noted)) => safer(saved, noted),
            Err(error) => {
                let reason = format!(
                    "the last daemon could not save a change to its bots, and its note of that \
                     cannot be read: {error}"
                );
                saved.into_iter().map(|bot| held(bot, &reason)).collect()
            }
        })
    }

    /// Writes the registry atomically, and drops the note of what it lacked.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Io`] when the temporary file or the rename
    /// fails, or when an old note stays: [`load`](Self::load) would go on
    /// correcting this registry with it.
    pub fn save(&self, bots: &[PersistedBot]) -> Result<(), RegistryError> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| io_error(parent, source))?;
        }
        let temp = self.path.with_extension("json.tmp");
        write(&temp, bots)?;
        fs::rename(&temp, &self.path).map_err(|source| io_error(&self.path, source))?;
        self.discard_note()
    }

    /// Where [`note_unsaved`](Self::note_unsaved) writes.
    #[must_use]
    pub fn note_path(&self) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(NOTE_SUFFIX);
        PathBuf::from(name)
    }

    /// Whether there is, or may be, a note of a change that the registry lacks.
    #[must_use]
    pub fn has_note(&self) -> bool {
        !matches!(
            fs::symlink_metadata(self.note_path()),
            Err(error) if error.kind() == ErrorKind::NotFound
        )
    }

    /// Notes `bots` as they are now, after a [`save`](Self::save) of a stop
    /// failed.
    ///
    /// This is a plain write on purpose. It needs less of the disk than a save,
    /// and even a half-written note keeps [`load`](Self::load) from letting a
    /// bot run. A note that already says so is left alone, because half of it
    /// would halt bots that may run.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Io`] when the note cannot be written.
    pub fn note_unsaved(&self, bots: &[PersistedBot]) -> Result<(), RegistryError> {
        let note = self.note_path();
        if matches!(read(&note), Ok(Some(noted)) if noted == bots) {
            return Ok(());
        }
        write(&note, bots)
    }

    /// Removes the note, for a caller that replaced the registry as a whole.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Io`] when there is a note and it stays.
    pub fn discard_note(&self) -> Result<(), RegistryError> {
        let note = self.note_path();
        match fs::remove_file(&note) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(io_error(&note, error)),
            _ => Ok(()),
        }
    }
}

fn io_error(path: &Path, source: std::io::Error) -> RegistryError {
    RegistryError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// The bots in the document at `path`, or `None` without one.
fn read(path: &Path) -> Result<Option<Vec<PersistedBot>>, RegistryError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io_error(path, source)),
    };
    let document: Document = serde_json::from_str(&text).map_err(|source| RegistryError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    if document.version > REGISTRY_VERSION {
        return Err(RegistryError::Version {
            path: path.to_path_buf(),
            found: document.version,
        });
    }
    Ok(Some(document.bots))
}

/// Writes `bots` to `path` and flushes the file.
fn write(path: &Path, bots: &[PersistedBot]) -> Result<(), RegistryError> {
    let document = Document {
        version: REGISTRY_VERSION,
        bots: bots.to_vec(),
    };
    let body = serde_json::to_vec_pretty(&document).map_err(|source| RegistryError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    fs::File::create(path)
        .and_then(|mut file| {
            file.write_all(&body)?;
            file.sync_all()
        })
        .map_err(|source| io_error(path, source))
}

/// Of each bot, the state that is further from trading.
///
/// A daemon can end between the save and the removal of the note, so either file
/// can be the newer one. A start only takes effect after both steps, so the bot
/// ran only if both say so.
fn safer(saved: Vec<PersistedBot>, noted: Vec<PersistedBot>) -> Vec<PersistedBot> {
    let mut noted: BTreeMap<BotId, PersistedBot> =
        noted.into_iter().map(|bot| (bot.spec.id, bot)).collect();
    let mut bots: Vec<PersistedBot> = saved
        .into_iter()
        .map(|bot| match noted.remove(&bot.spec.id) {
            Some(other) if from_trading(other.state) > from_trading(bot.state) => other,
            _ => bot,
        })
        .collect();
    // The registry never lacks a bot of the note, unless it was lost.
    let reason = "the saved bot list lacks this bot; it comes from the note of an unsaved change";
    bots.extend(noted.into_values().map(|bot| held(bot, reason)));
    bots
}

/// How far a bot in `state` is from trading.
const fn from_trading(state: BotState) -> u8 {
    match state {
        BotState::Running => 0,
        BotState::Created => 1,
        BotState::Paused => 2,
        BotState::Halted => 3,
        BotState::Stopped => 4,
    }
}

/// `bot`, halted for `reason` when it would run.
fn held(mut bot: PersistedBot, reason: &str) -> PersistedBot {
    if bot.state == BotState::Running {
        bot.state = BotState::Halted;
        bot.halt_reason = Some(reason.to_owned());
    }
    bot
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use ap_core::BotId;
    use ap_core::enums::Timeframe;
    use ap_core::money::Qty;
    use ap_strategy::StrategyId;

    use crate::bot::{BotSpec, BotState};

    use super::*;

    fn temp(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "ap-engine-registry-{tag}-{}-{seq}.json",
            std::process::id()
        ))
    }

    fn bot(n: u128) -> PersistedBot {
        PersistedBot {
            spec: BotSpec::new(
                BotId::from_parts(1, n).expect("id"),
                format!("bot {n}"),
                "BTC/USD",
                Timeframe::M5,
                "ema_crossover".parse::<StrategyId>().expect("strategy"),
                "0.01".parse::<Qty>().expect("qty"),
            ),
            state: BotState::Running,
            halt_reason: None,
        }
    }

    #[test]
    fn a_missing_registry_is_empty() {
        let file = RegistryFile::new(temp("missing"));
        assert!(file.load().expect("load").is_empty());
    }

    #[test]
    fn a_saved_registry_round_trips() {
        let path = temp("roundtrip");
        let file = RegistryFile::new(&path);
        let bots = vec![bot(1), bot(2)];
        file.save(&bots).expect("save");
        assert_eq!(file.load().expect("load"), bots);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn saving_leaves_no_temporary_file() {
        let path = temp("temp");
        let file = RegistryFile::new(&path);
        file.save(&[bot(1)]).expect("save");
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_newer_version_is_refused() {
        let path = temp("version");
        std::fs::write(&path, r#"{"version":99,"bots":[]}"#).expect("write");
        let error = RegistryFile::new(&path).load().expect_err("must refuse");
        assert!(matches!(error, RegistryError::Version { found: 99, .. }));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_registry_sits_beside_the_ledger() {
        let file = RegistryFile::beside_ledger(Path::new("/data/ledger.sqlite"));
        assert_eq!(file.path(), Path::new("/data/ledger.sqlite.bots.json"));
    }

    #[test]
    fn two_ledgers_in_one_folder_have_different_registries() {
        let first = RegistryFile::beside_ledger(Path::new("/data/paper.sqlite"));
        let second = RegistryFile::beside_ledger(Path::new("/data/soak.sqlite"));
        assert_ne!(first.path(), second.path());
        assert_eq!(first.path(), Path::new("/data/paper.sqlite.bots.json"));
        assert_eq!(second.path(), Path::new("/data/soak.sqlite.bots.json"));
    }

    fn in_state(n: u128, state: BotState) -> PersistedBot {
        PersistedBot { state, ..bot(n) }
    }

    /// F06: the note of a stop that could not be saved, against the list.
    #[test]
    fn of_the_list_and_the_note_the_state_further_from_trading_counts() {
        use BotState::{Created, Halted, Paused, Running, Stopped};
        let dir = temp_dir("note");
        let file = RegistryFile::beside_ledger(&dir.join("ledger.sqlite"));
        assert!(!file.has_note());
        for (n, saved, noted, expected) in [
            (1, Running, Running, Running),
            (2, Running, Stopped, Stopped),
            (3, Running, Paused, Paused),
            (4, Running, Halted, Halted),
            (5, Running, Created, Created),
            (6, Paused, Running, Paused),
            (7, Stopped, Paused, Stopped),
            (8, Paused, Halted, Halted),
            (9, Halted, Stopped, Stopped),
        ] {
            file.save(&[in_state(n, saved)]).expect("save");
            assert!(!file.has_note(), "a save has everything");
            file.note_unsaved(&[in_state(n, noted)]).expect("note");
            assert!(file.has_note());
            let loaded = file.load().expect("load");
            assert_eq!(loaded, [in_state(n, expected)], "{saved} {noted}");
        }

        // A bot in only one of them. The one that only the note has may not run.
        file.save(&[bot(1), bot(2)]).expect("save");
        file.note_unsaved(&[in_state(1, Stopped), bot(3), in_state(4, Paused)])
            .expect("note");
        let states: Vec<BotState> = file.load().unwrap().iter().map(|it| it.state).collect();
        assert_eq!(states, [Stopped, Running, Halted, Paused]);
        std::fs::remove_file(file.path()).unwrap();
        let states: Vec<BotState> = file.load().unwrap().iter().map(|it| it.state).collect();
        assert_eq!(states, [Stopped, Halted, Paused], "the list was lost");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The daemon notes the same bots four times a second while the disk fails, and
    /// can die in the middle of a write.
    #[test]
    fn a_note_that_is_right_is_not_written_again() {
        let dir = temp_dir("same-note");
        let file = RegistryFile::beside_ledger(&dir.join("ledger.sqlite"));
        let bots = vec![in_state(1, BotState::Paused)];
        let document = Document {
            version: REGISTRY_VERSION,
            bots: bots.clone(),
        };
        let one_line = serde_json::to_string(&document).unwrap();
        std::fs::write(file.note_path(), &one_line).unwrap();
        let text = || std::fs::read_to_string(file.note_path()).unwrap();
        file.note_unsaved(&bots).expect("note");
        assert_eq!(text(), one_line, "it was written again");
        file.note_unsaved(&[in_state(1, BotState::Stopped)])
            .expect("note");
        assert!(text().contains("STOPPED"), "{}", text());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_note_that_cannot_be_read_halts_what_would_run() {
        let dir = temp_dir("bad-note");
        let file = RegistryFile::beside_ledger(&dir.join("ledger.sqlite"));
        let bots = [bot(1), in_state(2, BotState::Paused)];
        file.save(&bots).expect("save");
        let halted = |file: &RegistryFile| {
            let loaded = file.load().expect("the list itself is good");
            assert_eq!(loaded[0].state, BotState::Halted);
            let reason = loaded[0].halt_reason.clone().expect("a reason");
            assert!(reason.contains("cannot be read"), "{reason}");
            assert_eq!(loaded[1], bots[1], "it did not run anyway");
        };
        for text in ["", "{ \"version\"", r#"{"version":99,"bots":[]}"#] {
            std::fs::write(file.note_path(), text).unwrap();
            halted(&file);
        }
        std::fs::remove_file(file.note_path()).unwrap();
        std::fs::create_dir(file.note_path()).unwrap();
        halted(&file);

        // A save that leaves such a note behind has not settled anything.
        let error = file.save(&bots).expect_err("the note stays");
        assert!(error.to_string().contains(".unsaved"), "{error}");
        std::fs::remove_dir(file.note_path()).unwrap();
        file.save(&bots).expect("save");
        assert_eq!(file.load().expect("load"), bots);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ap-engine-registry-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn a_legacy_registry_is_adopted_when_the_per_ledger_one_is_missing() {
        let dir = temp_dir("adopt");
        let ledger = dir.join("ledger.sqlite");
        let legacy = dir.join("bots.json");
        let bots = vec![bot(3)];
        RegistryFile::new(&legacy).save(&bots).expect("save legacy");
        let file = RegistryFile::beside_ledger(&ledger);
        assert_eq!(file.adopt_legacy().expect("adopt"), Some(legacy.clone()));
        assert!(!legacy.exists(), "the legacy file must be moved");
        assert!(file.path().exists(), "the per-ledger file must now exist");
        assert_eq!(file.load().expect("load"), bots);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_legacy_registry_is_left_alone_when_the_per_ledger_one_exists() {
        let dir = temp_dir("adopt-both");
        let ledger = dir.join("ledger.sqlite");
        let legacy = dir.join("bots.json");
        let legacy_bots = vec![bot(1)];
        RegistryFile::new(&legacy)
            .save(&legacy_bots)
            .expect("save legacy");
        let file = RegistryFile::beside_ledger(&ledger);
        let current = vec![bot(2)];
        file.save(&current).expect("save current");
        assert_eq!(file.adopt_legacy().expect("adopt"), None);
        assert!(legacy.exists(), "the legacy file must be left alone");
        assert_eq!(
            RegistryFile::new(&legacy).load().expect("load legacy"),
            legacy_bots
        );
        assert_eq!(file.load().expect("load current"), current);
        let _ = std::fs::remove_dir_all(dir);
    }
}
