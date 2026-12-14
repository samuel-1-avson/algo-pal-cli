//! Whether the last daemon of a ledger was stopped, or just ended.
//!
//! A process that crashed, was killed or lost its computer cannot say so. While it
//! runs, a daemon therefore writes the time into `<ledger>.daemon.json` every
//! [`BEAT`], and `daemon stop` is the only thing that writes that it was stopped.
//! Whoever finds no daemon later can tell the two apart, and knows when the last
//! one was alive.
//!
//! The record decides nothing about trading. A daemon that cannot write it runs on
//! and logs why.

use std::ffi::OsString;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

/// How often a running daemon writes that it is alive.
const BEAT: SignedDuration = SignedDuration::from_secs(30);

/// How the last daemon of a ledger ended. It says nothing about one that runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    /// Nobody knows: there was none, it was from an older version, or its record
    /// cannot be read.
    Unknown,
    /// `daemon stop` ended it at this time.
    Stopped(Timestamp),
    /// Nothing asked it to end. This is the last time it wrote that it was alive.
    Broke(Timestamp),
}

impl Ending {
    /// How the last daemon that wrote a record for `store` ended.
    pub(super) fn of(store: &Path) -> Self {
        let life = std::fs::read(path_of(store))
            .ok()
            .and_then(|text| serde_json::from_slice::<Life>(&text).ok());
        match life {
            None => Self::Unknown,
            Some(life) => life
                .stopped_at
                .map_or(Self::Broke(life.seen_at), Self::Stopped),
        }
    }

    /// It in words, when there is something to say.
    pub(super) fn words(self) -> Option<String> {
        let time = |at: Timestamp| at.strftime("%Y-%m-%d %H:%M:%S UTC");
        match self {
            Self::Unknown => None,
            Self::Stopped(at) => Some(format!("the last daemon was stopped at {}", time(at))),
            Self::Broke(at) => Some(format!(
                "the last daemon ended without being stopped; it was last seen alive at {}",
                time(at)
            )),
        }
    }
}

/// What the file holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Life {
    pid: u32,
    started_at: Timestamp,
    seen_at: Timestamp,
    stopped_at: Option<Timestamp>,
}

/// The record a running daemon keeps of itself.
#[derive(Debug)]
pub(super) struct Record {
    path: PathBuf,
    life: Mutex<Life>,
    /// Whether the last write failed, so that a full disk is logged once.
    failing: AtomicBool,
}

impl Record {
    /// Starts the record of this process, over that of the last daemon.
    pub(super) fn begin(store: &Path, now: Timestamp) -> Self {
        let record = Self {
            path: path_of(store),
            life: Mutex::new(Life {
                pid: std::process::id(),
                started_at: now,
                seen_at: now,
                stopped_at: None,
            }),
            failing: AtomicBool::new(false),
        };
        record.write(&record.lock());
        record
    }

    fn lock(&self) -> MutexGuard<'_, Life> {
        self.life.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self, life: &Life) {
        let written = write(&self.path, life);
        let failing = written.is_err();
        if self.failing.swap(failing, Ordering::Relaxed) == failing {
            return;
        }
        match written {
            Ok(()) => tracing::info!("the record of this daemon can be written again"),
            Err(error) => tracing::warn!(
                %error,
                path = %self.path.display(),
                "the record of this daemon cannot be written; `daemon check` may report a wrong time"
            ),
        }
    }

    /// Writes that the daemon is alive, if it is time to.
    pub(super) fn alive(&self, now: Timestamp) {
        let mut life = self.lock();
        // The clock can be set back too.
        if life.stopped_at.is_none() && now.duration_since(life.seen_at).abs() >= BEAT {
            life.seen_at = now;
            self.write(&life);
        }
    }

    /// Writes that the daemon was stopped. Nothing is written after that.
    pub(super) fn stopped(&self, now: Timestamp) {
        let mut life = self.lock();
        life.stopped_at = Some(now);
        self.write(&life);
    }
}

/// Replaces the file as a whole. What a power cut leaves has to be readable: that
/// is what the record is for.
fn write(path: &Path, life: &Life) -> std::io::Result<()> {
    let temp = path.with_extension("json.tmp");
    let mut file = File::create(&temp)?;
    file.write_all(&serde_json::to_vec(life)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temp, path)
}

fn path_of(store: &Path) -> PathBuf {
    let mut name = OsString::from(store);
    name.push(".daemon.json");
    PathBuf::from(name)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_765_700_000 + second).unwrap()
    }

    /// A ledger path in a folder of its own, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("algopal-record-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn store(&self) -> PathBuf {
            self.0.join("ledger.sqlite")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_daemon_that_was_stopped_and_one_that_died_are_told_apart() {
        let scratch = Scratch::new("ends");
        let store = scratch.store();
        assert_eq!(Ending::of(&store), Ending::Unknown);

        let record = Record::begin(&store, at(0));
        assert_eq!(
            Ending::of(&store),
            Ending::Broke(at(0)),
            "from the start on"
        );
        for second in 1..=95 {
            record.alive(at(second));
        }
        // It does not write every second, and what it wrote is recent enough.
        assert_eq!(Ending::of(&store), Ending::Broke(at(90)));

        record.stopped(at(100));
        assert_eq!(Ending::of(&store), Ending::Stopped(at(100)));
        // A look that was under way when it was stopped must not undo that.
        record.alive(at(200));
        assert_eq!(Ending::of(&store), Ending::Stopped(at(100)));

        let next = Record::begin(&store, at(300));
        assert_eq!(Ending::of(&store), Ending::Broke(at(300)));
        drop(next);
        assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 1);
    }

    #[test]
    fn a_record_that_cannot_be_read_says_nothing() {
        let scratch = Scratch::new("torn");
        let store = scratch.store();
        for torn in ["", "\0\0\0\0", "{\"pid\": 7", "[]"] {
            std::fs::write(path_of(&store), torn).unwrap();
            assert_eq!(Ending::of(&store), Ending::Unknown, "{torn:?}");
        }
    }
}
