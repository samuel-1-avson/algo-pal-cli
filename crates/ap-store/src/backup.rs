//! Online backup layout helpers (`T-07a`).
//!
//! A backup directory is self-contained and flat:
//!
//! | File | Source | Restored |
//! | --- | --- | --- |
//! | `ledger.sqlite` | `VACUUM INTO` snapshot ([`crate::backup_database`]) | yes |
//! | `config.toml` | `<config dir>/config.toml`, when present | yes |
//! | `<ledger>.bots.json` | the bot registry beside the ledger, when present | yes, renamed to match the restored ledger |
//! | `parquet_manifest.json` | partition listing of the history store | no (informational) |
//! | `BACKUP_SHA256SUMS` | `sha256sum`-compatible digest of every file above | verified before any write |
//!
//! Runtime IPC auth tokens (`.token` files) live in the same directories as
//! the ledger and config but are never named here, so they can never enter a
//! backup. Restore verifies every digest before copying a single byte, so a
//! tampered or truncated backup fails closed. A digest does not say that the
//! file can be used, so a restore examines the copies as well, and
//! [`crate::switch`] then installs all of them or none.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::StoreError;

/// Checksum manifest written at the root of every backup.
pub const BACKUP_SUMS_FILE: &str = "BACKUP_SHA256SUMS";
/// Parquet partition manifest written at the root of every backup.
pub const BACKUP_MANIFEST_FILE: &str = "parquet_manifest.json";
/// Snapshot of the SQLite ledger inside a backup directory.
pub const BACKUP_LEDGER_FILE: &str = "ledger.sqlite";
/// Copy of `config.toml` inside a backup directory, when one exists.
pub const BACKUP_CONFIG_FILE: &str = "config.toml";
/// Suffix of the bot registry file copied beside the ledger.
pub const BACKUP_REGISTRY_SUFFIX: &str = ".bots.json";
/// Format version of [`ParquetManifest`].
pub const PARQUET_MANIFEST_VERSION: u32 = 1;

/// A backup file that failed verification or serialization.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BackupError {
    /// A file could not be read or written.
    #[error("backup I/O error at `{path}`: {source}")]
    Io {
        /// Path being read or written.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// `BACKUP_SHA256SUMS` is absent from the backup directory.
    #[error("`{BACKUP_SUMS_FILE}` is missing from `{dir}`")]
    MissingSums {
        /// Backup directory that was inspected.
        dir: PathBuf,
    },
    /// A file listed in the checksum manifest does not exist.
    #[error("`{file}` is listed in {BACKUP_SUMS_FILE} but is missing from `{dir}`")]
    MissingFile {
        /// Backup directory that was inspected.
        dir: PathBuf,
        /// File name from the manifest.
        file: String,
    },
    /// A file's SHA-256 differs from the manifest.
    #[error("checksum mismatch for `{file}`: expected {expected}, found {found}")]
    ChecksumMismatch {
        /// File name from the manifest.
        file: String,
        /// Digest recorded in `BACKUP_SHA256SUMS`.
        expected: String,
        /// Digest computed from the file on disk.
        found: String,
    },
    /// A name in the manifest is not a plain file name (path traversal guard).
    #[error("unsafe file name `{name}` in {BACKUP_SUMS_FILE}: {reason}")]
    UnsafeName {
        /// Offending name.
        name: String,
        /// Why it was rejected.
        reason: &'static str,
    },
    /// A line of the manifest is not `<64-hex>  <name>`.
    #[error("malformed {BACKUP_SUMS_FILE} at line {line}: {reason}")]
    MalformedSums {
        /// One-based line number.
        line: usize,
        /// Why the line was rejected.
        reason: &'static str,
    },
    /// The manifest lists the same file twice.
    #[error("`{file}` is listed more than once in {BACKUP_SUMS_FILE}")]
    Duplicate {
        /// File name that repeats.
        file: String,
    },
    /// The manifest does not list the ledger snapshot.
    #[error("{BACKUP_SUMS_FILE} does not list `{BACKUP_LEDGER_FILE}`")]
    MissingLedger,
    /// The backup lists more than one bot registry.
    #[error("the backup lists more than one bot registry")]
    MultipleRegistries,
    /// The backup lists a file the format does not define.
    #[error("unexpected file `{name}` in the backup")]
    UnexpectedFile {
        /// File name that is not part of the backup format.
        name: String,
    },
    /// The Parquet manifest could not be serialized or has an unknown version.
    #[error("invalid Parquet manifest: {reason}")]
    Manifest {
        /// What is wrong with the manifest.
        reason: String,
    },
    /// The SQLite layer failed.
    #[error("store: {0}")]
    Store(#[from] StoreError),
}

/// One file covered by `BACKUP_SHA256SUMS`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    /// File name relative to the backup directory (a single path component).
    pub name: String,
    /// Size in bytes.
    pub bytes: u64,
    /// Lowercase hex SHA-256 digest.
    pub sha256: String,
}

/// One Parquet partition in the history store at backup time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParquetPartition {
    /// Path relative to the history root, with `/` separators.
    pub path: String,
    /// Size in bytes.
    pub bytes: u64,
    /// Lowercase hex SHA-256 digest.
    pub sha256: String,
}

/// Listing of the Parquet history partitions captured by a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParquetManifest {
    /// Manifest format version ([`PARQUET_MANIFEST_VERSION`]).
    pub version: u32,
    /// When the backup was made. Backups of earlier builds do not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<Timestamp>,
    /// Number of partitions listed.
    pub partition_count: usize,
    /// Total size of the listed partitions in bytes.
    pub total_bytes: u64,
    /// Partitions sorted by relative path.
    pub partitions: Vec<ParquetPartition>,
}

impl ParquetManifest {
    /// The listed partitions that `history_root` does not have.
    ///
    /// A backup lists the partitions but does not contain them, so this is what has
    /// to be fetched again. A file counts as present when its size is right; its
    /// digest is not computed, because a history can be large.
    #[must_use]
    pub fn missing_from(&self, history_root: &Path) -> Vec<&ParquetPartition> {
        self.partitions
            .iter()
            .filter(|partition| {
                let found = fs::metadata(history_root.join(&partition.path));
                !found.is_ok_and(|file| file.is_file() && file.len() == partition.bytes)
            })
            .collect()
    }
}

/// Lowercase hex SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

/// Lowercase hex SHA-256 digest and byte size of the file at `path`.
///
/// # Errors
///
/// [`BackupError::Io`] when the file cannot be opened or read.
pub fn sha256_file(path: &Path) -> Result<(String, u64), BackupError> {
    let mut file = File::open(path).map_err(|source| io_error(path, source))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut bytes: u64 = 0;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|source| io_error(path, source))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        bytes += read as u64;
    }
    Ok((hex(&hasher.finalize()), bytes))
}

/// Write `BACKUP_SHA256SUMS` for `names` in `dir`.
///
/// Files are hashed from disk and listed sorted by name in `sha256sum` format
/// (`<64-hex>  <name>`). Returns the hashed files in the same order. The
/// manifest itself is written through a temporary file so a crash cannot leave
/// a half-written checksum list.
///
/// # Errors
///
/// [`BackupError::UnsafeName`] for a name that is not a plain file name, or
/// [`BackupError::Io`] when a file cannot be read or the manifest written.
pub fn write_checksums(dir: &Path, names: &[String]) -> Result<Vec<BackupFile>, BackupError> {
    let mut sorted = names.to_vec();
    sorted.sort();
    sorted.dedup();
    let mut files = Vec::with_capacity(sorted.len());
    let mut text = String::new();
    for name in sorted {
        validate_name(&name)?;
        let path = dir.join(&name);
        let (sha256, bytes) = sha256_file(&path)?;
        text.push_str(&sha256);
        text.push_str("  ");
        text.push_str(&name);
        text.push('\n');
        files.push(BackupFile {
            name,
            bytes,
            sha256,
        });
    }
    let sums = dir.join(BACKUP_SUMS_FILE);
    let temporary = dir.join(format!("{BACKUP_SUMS_FILE}.tmp"));
    fs::write(&temporary, text).map_err(|source| io_error(&temporary, source))?;
    fs::rename(&temporary, &sums).map_err(|source| io_error(&sums, source))?;
    Ok(files)
}

/// Verify every file listed in `BACKUP_SHA256SUMS` in `dir`.
///
/// The manifest is parsed strictly: every line is `<64-hex>  <name>`, names
/// are single path components (no separators, no `..`), no file is listed
/// twice, the ledger snapshot is present, and every file is one the backup
/// format defines (`ledger.sqlite`, `config.toml`, one `*.bots.json`,
/// `parquet_manifest.json`). Every digest is then recomputed from disk. Nothing
/// is written, so a caller can verify before touching its restore target.
///
/// # Errors
///
/// [`BackupError::MissingSums`], [`BackupError::MalformedSums`],
/// [`BackupError::UnsafeName`], [`BackupError::Duplicate`],
/// [`BackupError::MissingLedger`], [`BackupError::MultipleRegistries`],
/// [`BackupError::UnexpectedFile`], [`BackupError::MissingFile`],
/// [`BackupError::ChecksumMismatch`], or [`BackupError::Io`].
pub fn verify_checksums(dir: &Path) -> Result<Vec<BackupFile>, BackupError> {
    let sums = dir.join(BACKUP_SUMS_FILE);
    let text = match fs::read_to_string(&sums) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(BackupError::MissingSums {
                dir: dir.to_path_buf(),
            });
        }
        Err(source) => return Err(io_error(&sums, source)),
    };
    let entries = parse_sums(&text)?;
    if !entries.iter().any(|(name, _)| name == BACKUP_LEDGER_FILE) {
        return Err(BackupError::MissingLedger);
    }
    let mut registries = 0usize;
    for (name, _) in &entries {
        match name.as_str() {
            BACKUP_LEDGER_FILE | BACKUP_CONFIG_FILE | BACKUP_MANIFEST_FILE => {}
            other if other.ends_with(BACKUP_REGISTRY_SUFFIX) => {
                if other.len() == BACKUP_REGISTRY_SUFFIX.len() {
                    return Err(BackupError::UnexpectedFile {
                        name: other.to_owned(),
                    });
                }
                registries += 1;
            }
            other => {
                return Err(BackupError::UnexpectedFile {
                    name: other.to_owned(),
                });
            }
        }
    }
    if registries > 1 {
        return Err(BackupError::MultipleRegistries);
    }

    let mut files = Vec::with_capacity(entries.len());
    for (name, expected) in entries {
        let path = dir.join(&name);
        let (found, bytes) = match sha256_file(&path) {
            Ok(found) => found,
            Err(BackupError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                return Err(BackupError::MissingFile {
                    dir: dir.to_path_buf(),
                    file: name,
                });
            }
            Err(other) => return Err(other),
        };
        if found != expected {
            return Err(BackupError::ChecksumMismatch {
                file: name,
                expected,
                found,
            });
        }
        files.push(BackupFile {
            name,
            bytes,
            sha256: found,
        });
    }
    files.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(files)
}

/// Write the Parquet partition manifest of `history_root` to `dest`.
///
/// Every regular `*.parquet` file under `history_root` is listed with its
/// relative path (using `/`), size, and SHA-256, sorted by path. Symlinks are
/// skipped so a link cannot pull a file from outside the history store into
/// the manifest, and non-`.parquet` files (partial `.tmp` writes, notes) are
/// ignored. A missing `history_root` produces an empty manifest.
///
/// # Errors
///
/// [`BackupError::Io`] when the tree cannot be read or `dest` written, or
/// [`BackupError::Manifest`] when serialization fails.
pub fn write_parquet_manifest(
    history_root: &Path,
    dest: &Path,
) -> Result<ParquetManifest, BackupError> {
    let mut partitions = Vec::new();
    if history_root.is_dir() {
        collect_parquet(history_root, history_root, &mut partitions)?;
    }
    partitions.sort_by(|left, right| left.path.cmp(&right.path));
    let total_bytes = partitions.iter().map(|partition| partition.bytes).sum();
    let manifest = ParquetManifest {
        version: PARQUET_MANIFEST_VERSION,
        created_at: Timestamp::from_millisecond(Timestamp::now().as_millisecond()).ok(),
        partition_count: partitions.len(),
        total_bytes,
        partitions,
    };
    let rendered =
        serde_json::to_string_pretty(&manifest).map_err(|error| BackupError::Manifest {
            reason: error.to_string(),
        })?;
    fs::write(dest, format!("{rendered}\n")).map_err(|source| io_error(dest, source))?;
    Ok(manifest)
}

/// Parse a Parquet manifest written by [`write_parquet_manifest`].
///
/// # Errors
///
/// [`BackupError::Io`] when `path` cannot be read, or
/// [`BackupError::Manifest`] when the JSON is invalid or has another version.
pub fn read_parquet_manifest(path: &Path) -> Result<ParquetManifest, BackupError> {
    let text = fs::read_to_string(path).map_err(|source| io_error(path, source))?;
    let manifest: ParquetManifest =
        serde_json::from_str(&text).map_err(|error| BackupError::Manifest {
            reason: error.to_string(),
        })?;
    if manifest.version != PARQUET_MANIFEST_VERSION {
        return Err(BackupError::Manifest {
            reason: format!(
                "unsupported version {} (expected {PARQUET_MANIFEST_VERSION})",
                manifest.version
            ),
        });
    }
    Ok(manifest)
}

/// Recursively collect every regular `*.parquet` file under `dir`.
fn collect_parquet(
    root: &Path,
    dir: &Path,
    out: &mut Vec<ParquetPartition>,
) -> Result<(), BackupError> {
    let entries = fs::read_dir(dir).map_err(|source| io_error(dir, source))?;
    for entry in entries {
        let entry = entry.map_err(|source| io_error(dir, source))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|source| io_error(&path, source))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_parquet(root, &path, out)?;
        } else if file_type.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "parquet")
        {
            let relative = path
                .strip_prefix(root)
                .map_err(|error| BackupError::Manifest {
                    reason: error.to_string(),
                })?;
            let relative_text = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let (sha256, bytes) = sha256_file(&path)?;
            out.push(ParquetPartition {
                path: relative_text,
                bytes,
                sha256,
            });
        }
    }
    Ok(())
}

/// Parse and strictly validate every line of a checksum manifest.
fn parse_sums(text: &str) -> Result<Vec<(String, String)>, BackupError> {
    let mut entries: Vec<(String, String)> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line_number = index + 1;
        let Some((digest, name)) = line.split_once("  ") else {
            return Err(BackupError::MalformedSums {
                line: line_number,
                reason: "expected `<sha256>  <name>`",
            });
        };
        let digest = digest.to_ascii_lowercase();
        if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(BackupError::MalformedSums {
                line: line_number,
                reason: "digest is not 64 hex characters",
            });
        }
        if name.is_empty() {
            return Err(BackupError::MalformedSums {
                line: line_number,
                reason: "missing file name",
            });
        }
        validate_name(name)?;
        if entries.iter().any(|(existing, _)| existing == name) {
            return Err(BackupError::Duplicate {
                file: name.to_owned(),
            });
        }
        entries.push((name.to_owned(), digest));
    }
    if entries.is_empty() {
        return Err(BackupError::MalformedSums {
            line: 1,
            reason: "the manifest lists no files",
        });
    }
    Ok(entries)
}

/// Reject anything that is not a single plain file name.
fn validate_name(name: &str) -> Result<(), BackupError> {
    let reason = if name.is_empty() {
        Some("empty name")
    } else if name == "." || name == ".." {
        Some("relative path component")
    } else if name.contains('/') || name.contains('\\') {
        Some("path separators are not allowed")
    } else if name.contains(':') {
        Some("drive and stream separators are not allowed")
    } else if name.chars().any(char::is_control) {
        Some("control characters are not allowed")
    } else {
        None
    };
    match reason {
        Some(reason) => Err(BackupError::UnsafeName {
            name: name.to_owned(),
            reason,
        }),
        None => Ok(()),
    }
}

fn io_error(path: &Path, source: io::Error) -> BackupError {
    BackupError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::{fs, process};

    use super::{
        BACKUP_CONFIG_FILE, BACKUP_LEDGER_FILE, BACKUP_MANIFEST_FILE, BACKUP_SUMS_FILE,
        BackupError, sha256_bytes, sha256_file, verify_checksums, write_checksums,
        write_parquet_manifest,
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "algopal-store-backup/{tag}-{}-{}",
                process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str) -> std::path::PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn checksums_round_trip_and_detect_tampering() {
        let dir = TempDir::new("roundtrip");
        fs::write(dir.file(BACKUP_LEDGER_FILE), b"ledger-bytes").unwrap();
        fs::write(dir.file(BACKUP_CONFIG_FILE), b"config-bytes").unwrap();
        let files =
            write_checksums(&dir.0, &names(&[BACKUP_CONFIG_FILE, BACKUP_LEDGER_FILE])).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].name, BACKUP_CONFIG_FILE, "sorted by name");
        assert_eq!(files[0].bytes, 12);
        assert_eq!(files[0].sha256, sha256_bytes(b"config-bytes"));
        let sums = fs::read_to_string(dir.file(BACKUP_SUMS_FILE)).unwrap();
        assert_eq!(
            sums,
            format!(
                "{}  config.toml\n{}  ledger.sqlite\n",
                sha256_bytes(b"config-bytes"),
                sha256_bytes(b"ledger-bytes")
            )
        );

        let verified = verify_checksums(&dir.0).unwrap();
        assert_eq!(verified, files);

        // A listed-but-deleted file is reported as missing.
        fs::remove_file(dir.file(BACKUP_LEDGER_FILE)).unwrap();
        assert!(matches!(
            verify_checksums(&dir.0).unwrap_err(),
            BackupError::MissingFile { .. }
        ));
        fs::write(dir.file(BACKUP_LEDGER_FILE), b"ledger-bytes").unwrap();

        // One flipped byte is caught with both digests.
        fs::write(dir.file(BACKUP_CONFIG_FILE), b"config-bytez").unwrap();
        match verify_checksums(&dir.0).unwrap_err() {
            BackupError::ChecksumMismatch {
                file,
                expected,
                found,
            } => {
                assert_eq!(file, BACKUP_CONFIG_FILE);
                assert_eq!(expected, sha256_bytes(b"config-bytes"));
                assert_eq!(found, sha256_bytes(b"config-bytez"));
            }
            other => panic!("expected checksum mismatch, got {other:?}"),
        }
    }

    #[test]
    fn checksum_manifest_rejects_traversal_duplicates_unknown_and_missing_ledger() {
        let dir = TempDir::new("hostile");
        let zero = "0".repeat(64);

        fs::write(dir.file(BACKUP_LEDGER_FILE), b"x").unwrap();
        let unsafe_cases = [
            format!("{zero}  ../escape.sqlite\n"),
            format!("{zero}  sub/ledger.sqlite\n"),
            format!("{zero}  sub\\ledger.sqlite\n"),
            format!("{zero}  C:ledger.sqlite\n"),
            format!("{zero}  .\n"),
            format!("{zero}  ..\n"),
        ];
        for case in unsafe_cases {
            fs::write(dir.file(BACKUP_SUMS_FILE), &case).unwrap();
            assert!(
                matches!(
                    verify_checksums(&dir.0).unwrap_err(),
                    BackupError::UnsafeName { .. }
                ),
                "must reject: {case:?}"
            );
        }

        for malformed in [
            String::from("\n"),
            format!("{zero} ledger.sqlite\n"),
            String::from("abc  ledger.sqlite\n"),
            format!("{zero}  \n"),
            format!("{}  ledger.sqlite\n", "z".repeat(64)),
        ] {
            fs::write(dir.file(BACKUP_SUMS_FILE), &malformed).unwrap();
            assert!(
                matches!(
                    verify_checksums(&dir.0).unwrap_err(),
                    BackupError::MalformedSums { .. }
                ),
                "must reject: {malformed:?}"
            );
        }

        // Duplicate names.
        fs::write(
            dir.file(BACKUP_SUMS_FILE),
            format!("{zero}  ledger.sqlite\n{zero}  ledger.sqlite\n"),
        )
        .unwrap();
        assert!(matches!(
            verify_checksums(&dir.0).unwrap_err(),
            BackupError::Duplicate { .. }
        ));

        // A well-formed manifest that omits the ledger.
        fs::write(dir.file(BACKUP_CONFIG_FILE), b"c").unwrap();
        let config_sha = sha256_bytes(b"c");
        fs::write(
            dir.file(BACKUP_SUMS_FILE),
            format!("{config_sha}  config.toml\n"),
        )
        .unwrap();
        assert!(matches!(
            verify_checksums(&dir.0).unwrap_err(),
            BackupError::MissingLedger
        ));

        // Unknown members and two registries are format violations.
        let ledger_sha = sha256_bytes(b"x");
        fs::write(dir.file("payload.bin"), b"p").unwrap();
        let payload_sha = sha256_bytes(b"p");
        fs::write(
            dir.file(BACKUP_SUMS_FILE),
            format!("{ledger_sha}  ledger.sqlite\n{payload_sha}  payload.bin\n"),
        )
        .unwrap();
        assert!(matches!(
            verify_checksums(&dir.0).unwrap_err(),
            BackupError::UnexpectedFile { .. }
        ));

        for name in ["soak.sqlite.bots.json", "ledger.sqlite.bots.json"] {
            fs::write(dir.file(name), b"{}").unwrap();
        }
        let a = sha256_bytes(b"{}");
        fs::write(
            dir.file(BACKUP_SUMS_FILE),
            format!(
                "{ledger_sha}  ledger.sqlite\n{a}  soak.sqlite.bots.json\n{a}  ledger.sqlite.bots.json\n"
            ),
        )
        .unwrap();
        assert!(matches!(
            verify_checksums(&dir.0).unwrap_err(),
            BackupError::MultipleRegistries
        ));

        // No manifest at all.
        fs::remove_file(dir.file(BACKUP_SUMS_FILE)).unwrap();
        assert!(matches!(
            verify_checksums(&dir.0).unwrap_err(),
            BackupError::MissingSums { .. }
        ));
    }

    #[test]
    fn parquet_manifest_lists_only_real_partitions_sorted_with_digests() {
        let dir = TempDir::new("manifest");
        let history = dir.file("history");
        let a = history.join("venue=KRAKEN/symbol=BTC-USD/timeframe=1h/year=2026/month=01");
        let b = history.join("venue=KRAKEN/symbol=ETH-USD/timeframe=1h/year=2026/month=01");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("part-2.parquet"), b"second").unwrap();
        fs::write(a.join("part-1.parquet"), b"first").unwrap();
        fs::write(b.join("part-9.parquet"), b"eth").unwrap();
        fs::write(a.join("part-3.parquet.tmp"), b"partial").unwrap();
        fs::write(a.join("notes.txt"), b"text").unwrap();

        let dest = dir.file(BACKUP_MANIFEST_FILE);
        let manifest = write_parquet_manifest(&history, &dest).unwrap();
        assert_eq!(manifest.version, 1);
        assert_eq!(manifest.partition_count, 3);
        assert_eq!(manifest.partitions.len(), 3);
        let paths: Vec<&str> = manifest
            .partitions
            .iter()
            .map(|partition| partition.path.as_str())
            .collect();
        let mut expected = paths.clone();
        expected.sort_unstable();
        assert_eq!(paths, expected, "partitions are sorted by path");
        assert!(
            paths
                .iter()
                .all(|path| !path.contains('\\') && path.ends_with(".parquet"))
        );
        let btc = manifest
            .partitions
            .iter()
            .find(|partition| partition.path.ends_with("part-1.parquet"))
            .unwrap();
        assert_eq!(btc.bytes, 5);
        assert_eq!(btc.sha256, sha256_bytes(b"first"));
        assert_eq!(
            manifest.total_bytes,
            manifest
                .partitions
                .iter()
                .map(|partition| partition.bytes)
                .sum::<u64>()
        );

        // The rendered JSON is valid and reads back identically.
        let parsed = super::read_parquet_manifest(&dest).unwrap();
        assert_eq!(parsed, manifest);

        // What is gone or has another size has to be fetched again.
        assert!(manifest.missing_from(&history).is_empty());
        fs::remove_file(a.join("part-1.parquet")).unwrap();
        fs::write(b.join("part-9.parquet"), b"torn off").unwrap();
        let missing: Vec<&str> = manifest
            .missing_from(&history)
            .into_iter()
            .map(|partition| partition.path.as_str())
            .collect();
        assert_eq!(missing, [paths[0], paths[2]]);

        // Earlier builds did not write when they made the backup.
        let text = fs::read_to_string(&dest).unwrap();
        let line = text.lines().find(|line| line.contains("createdAt"));
        fs::write(&dest, text.replace(line.unwrap(), "")).unwrap();
        let earlier = super::read_parquet_manifest(&dest).unwrap();
        assert_eq!(earlier.created_at, None);
        assert_eq!(earlier.partitions, manifest.partitions);

        // A missing history root is an empty manifest, not an error.
        let empty = write_parquet_manifest(&dir.file("absent"), &dest).unwrap();
        assert!(empty.partitions.is_empty());
        assert_eq!(empty.total_bytes, 0);
    }

    #[test]
    fn sha256_file_reports_io_errors_with_the_path() {
        let dir = TempDir::new("missing");
        let error = sha256_file(&dir.file("absent")).unwrap_err();
        assert!(matches!(error, BackupError::Io { .. }));
    }
}
