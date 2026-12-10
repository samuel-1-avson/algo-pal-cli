//! The persisted bot registry: engine state beside the ledger.
//!
//! Bot definitions and lifecycle states are not ledger events — the ledger
//! records what the *account* did, and a bot that has not traded has done
//! nothing to an account. They still must survive a daemon restart, so the
//! daemon owns a small JSON document (`<data dir>/bots.json`) written by
//! [`RegistryFile::save`] and read by [`RegistryFile::load`] (D-080).
//!
//! # Durability
//!
//! A save writes a sibling temporary file, flushes it, and renames it over the
//! document, so a crash mid-write leaves either the previous registry or the
//! new one, never half of either. The directory is not fsynced: the ledger is
//! the source of truth for money, and this file only decides which bots run
//! after a restart, so losing the very last save costs a control, not a trade.
//!
//! # Compatibility
//!
//! The document carries a version. A document from a newer engine is refused
//! rather than silently downgraded; a missing file is an empty registry, which
//! is what a fresh install reads.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::engine::PersistedBot;

/// The document version this build writes.
pub const REGISTRY_VERSION: u32 = 1;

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

    /// The registry beside a ledger file: `ledger.sqlite` → `bots.json`.
    #[must_use]
    pub fn beside_ledger(ledger: &Path) -> Self {
        let path = ledger.with_file_name("bots.json");
        Self::new(path)
    }

    /// The document path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the registry; a missing file is an empty one.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError`] when the file exists but cannot be read,
    /// parsed, or is from a newer version.
    pub fn load(&self) -> Result<Vec<PersistedBot>, RegistryError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(RegistryError::Io {
                    path: self.path.clone(),
                    source,
                });
            }
        };
        let document: Document =
            serde_json::from_str(&text).map_err(|source| RegistryError::Json {
                path: self.path.clone(),
                source,
            })?;
        if document.version > REGISTRY_VERSION {
            return Err(RegistryError::Version {
                path: self.path.clone(),
                found: document.version,
            });
        }
        Ok(document.bots)
    }

    /// Writes the registry atomically.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::Io`] when the temporary file or the rename
    /// fails.
    pub fn save(&self, bots: &[PersistedBot]) -> Result<(), RegistryError> {
        let document = Document {
            version: REGISTRY_VERSION,
            bots: bots.to_vec(),
        };
        let body = serde_json::to_vec_pretty(&document).map_err(|source| RegistryError::Json {
            path: self.path.clone(),
            source,
        })?;
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| RegistryError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let temp = self.path.with_extension("json.tmp");
        {
            let mut file = fs::File::create(&temp).map_err(|source| RegistryError::Io {
                path: temp.clone(),
                source,
            })?;
            file.write_all(&body).map_err(|source| RegistryError::Io {
                path: temp.clone(),
                source,
            })?;
            file.sync_all().map_err(|source| RegistryError::Io {
                path: temp.clone(),
                source,
            })?;
        }
        fs::rename(&temp, &self.path).map_err(|source| RegistryError::Io {
            path: self.path.clone(),
            source,
        })
    }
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
        assert_eq!(file.path(), Path::new("/data/bots.json"));
    }
}
