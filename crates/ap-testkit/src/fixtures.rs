//! Hermetic loaders for the frozen golden fixtures and candle datasets.
//!
//! The golden tree is the parity contract described in `fixtures/golden/README.md`.
//! Every path is resolved from `CARGO_MANIFEST_DIR`, so tests do not depend on
//! the process working directory. The loader only reads: it never writes and
//! never touches the network.

use std::any::type_name;
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use ap_core::types::Candle;
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::ownership::{FixtureProducer, GoldenManifest};

/// Number of web-reference payload files in the frozen golden tree.
///
/// This is the 485 JSON/JSON.gz fixtures plus the 20 YAML DSL inputs. The Rust
/// v2 studies in the same tree belong to another producer and are not counted.
pub const GOLDEN_FILE_COUNT: usize = 505;

/// Number of JSON and gzip-compressed JSON fixtures in the golden tree.
pub const GOLDEN_JSON_FILE_COUNT: usize = 485;

/// Schema version every golden fixture declares.
pub const GOLDEN_SCHEMA: u64 = 1;

/// Reference tag every golden fixture was exported from.
pub const GOLDEN_SOURCE_TAG: &str = "web-reference-v0";

/// Reference commit every golden fixture was exported from.
pub const GOLDEN_SOURCE_COMMIT: &str = "1689d0f49b4ade94708b9fce824d31ac45e7e38c";

/// Identifiers of the five frozen candle datasets.
pub const DATASET_IDS: [&str; 5] = ["btc_1h", "eth_15m", "spy_1h", "eurusd_1h", "paxg_1d"];

/// Path from this crate's manifest to the golden fixture tree.
const GOLDEN_RELATIVE_ROOT: &str = "../../fixtures/golden";

/// The ownership list, relative to the golden fixture tree.
const GOLDEN_MANIFEST: &str = "MANIFEST.json";

/// Files at the top of the golden tree that describe it.
const GOLDEN_DOCUMENTS: [&str; 2] = [GOLDEN_MANIFEST, "README.md"];

/// Path from this crate's manifest to the frozen candle datasets.
const DATASETS_RELATIVE_ROOT: &str = "../../fixtures/datasets";

/// Kind of file stored in the frozen fixture tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FixtureKind {
    /// Plain UTF-8 JSON.
    Json,
    /// Deterministic gzip-compressed JSON.
    GzipJson,
    /// A YAML strategy specification, stored only as a DSL input.
    Yaml,
}

impl FixtureKind {
    /// Classifies a path by its file name, or `None` when it is not a fixture
    /// payload (for example `README.md`).
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        let mut parts = name.rsplit('.');
        let extension = parts.next()?;
        let stem_extension = parts.next();
        if extension.eq_ignore_ascii_case("gz")
            && stem_extension.is_some_and(|part| part.eq_ignore_ascii_case("json"))
        {
            Some(Self::GzipJson)
        } else if extension.eq_ignore_ascii_case("json") {
            Some(Self::Json)
        } else if extension.eq_ignore_ascii_case("yaml") {
            Some(Self::Yaml)
        } else {
            None
        }
    }

    /// Returns `true` for the JSON-backed kinds (`json` and `json.gz`).
    #[must_use]
    pub const fn is_json(self) -> bool {
        matches!(self, Self::Json | Self::GzipJson)
    }
}

/// Failure raised while locating, reading, or deserializing a fixture.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FixtureError {
    /// The fixture root is missing or is not a directory.
    #[error("fixture root is missing or not a directory: {}", path.display())]
    MissingRoot {
        /// Root that was expected to exist.
        path: PathBuf,
    },
    /// The file could not be read.
    #[error("failed to read fixture `{}`: {source}", path.display())]
    Io {
        /// File that could not be read.
        path: PathBuf,
        /// Underlying filesystem error.
        #[source]
        source: std::io::Error,
    },
    /// The gzip stream could not be decompressed.
    #[error("failed to decompress gzip fixture `{}`: {source}", path.display())]
    Gzip {
        /// Compressed fixture that could not be decoded.
        path: PathBuf,
        /// Underlying decompression error.
        #[source]
        source: std::io::Error,
    },
    /// The file contents are not valid JSON.
    #[error("fixture `{}` is not valid JSON: {source}", path.display())]
    Json {
        /// Fixture that failed to parse.
        path: PathBuf,
        /// Underlying JSON parser error.
        #[source]
        source: serde_json::Error,
    },
    /// The JSON document did not deserialize into the requested Rust type.
    #[error("fixture `{path}` did not deserialize into `{target}`: {source}")]
    Deserialize {
        /// Fixture path plus JSON pointer, for example `risk/cases.json.gz#/output/0`.
        path: String,
        /// Rust type that rejected the document.
        target: &'static str,
        /// Underlying typed-deserialization error.
        #[source]
        source: serde_json::Error,
    },
    /// A caller-supplied path is absolute or contains `..`.
    #[error("fixture path `{}` escapes the fixture root", path.display())]
    PathEscape {
        /// Rejected path.
        path: PathBuf,
    },
    /// The dataset id is not one of [`DATASET_IDS`].
    #[error("unknown dataset id `{id}`")]
    UnknownDataset {
        /// Rejected dataset id.
        id: String,
    },
}

/// A JSON fixture that parsed successfully.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedFixture {
    /// Path relative to the fixture root.
    pub relative: PathBuf,
    /// Parsed JSON document.
    pub value: Value,
}

/// Loader rooted at `fixtures/golden`.
///
/// Construct with [`GoldenFixtures::new`] in tests. [`GoldenFixtures::with_root`]
/// exists so a caller can point at a copy of the tree without changing the
/// process working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoldenFixtures {
    root: PathBuf,
}

impl Default for GoldenFixtures {
    fn default() -> Self {
        Self::new()
    }
}

impl GoldenFixtures {
    /// Creates a loader rooted at `<crate>/../../fixtures/golden`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_root(Path::new(env!("CARGO_MANIFEST_DIR")).join(GOLDEN_RELATIVE_ROOT))
    }

    /// Creates a loader rooted at an explicit directory.
    #[must_use]
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The resolved fixture root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Reads which producer owns each golden file.
    ///
    /// # Errors
    ///
    /// Returns any error from [`GoldenFixtures::read_typed`], which includes a
    /// producer that is unknown or missing.
    pub fn manifest(&self) -> Result<GoldenManifest, FixtureError> {
        self.read_typed(Path::new(GOLDEN_MANIFEST))
    }

    /// Compares the ownership list with every file of the golden folder. Empty
    /// means that no file is unknown, missing or listed twice.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`GoldenFixtures::manifest`] and
    /// [`FixtureError::Io`] when a directory cannot be read.
    pub fn ownership_problems(&self) -> Result<Vec<String>, FixtureError> {
        let manifest = self.manifest()?;
        let mut files = Vec::new();
        collect_files(&self.root, &mut files)?;
        let mut on_disk = Vec::with_capacity(files.len());
        for file in &files {
            let name = listed_name(&self.root, file)?;
            if !GOLDEN_DOCUMENTS.contains(&name.as_str()) {
                on_disk.push(name);
            }
        }
        Ok(manifest.problems(&on_disk))
    }

    /// Recursively lists every web-reference payload under the root, sorted.
    ///
    /// `.json`, `.json.gz`, and `.yaml` files are included, except the ownership
    /// list and the files it gives to the Rust v2 studies. The frozen tree
    /// contains [`GOLDEN_FILE_COUNT`] of them.
    ///
    /// # Errors
    ///
    /// Returns [`FixtureError::MissingRoot`] when the root does not exist,
    /// [`FixtureError::Io`] when a directory cannot be read, and the errors of
    /// [`GoldenFixtures::manifest`].
    pub fn all_files(&self) -> Result<Vec<PathBuf>, FixtureError> {
        ensure_root(&self.root)?;
        let manifest = self.manifest()?;
        let skipped: BTreeSet<PathBuf> = manifest
            .files(FixtureProducer::RustV2)
            .iter()
            .map(String::as_str)
            .chain([GOLDEN_MANIFEST])
            .map(|file| self.root.join(file))
            .collect();
        let mut files = Vec::new();
        collect_files(&self.root, &mut files)?;
        files.retain(|file| FixtureKind::from_path(file).is_some() && !skipped.contains(file));
        files.sort();
        Ok(files)
    }

    /// Recursively lists the JSON-backed fixtures (`.json` and `.json.gz`).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`GoldenFixtures::all_files`].
    pub fn json_files(&self) -> Result<Vec<PathBuf>, FixtureError> {
        let files = self.all_files()?;
        Ok(files
            .into_iter()
            .filter(|path| FixtureKind::from_path(path).is_some_and(FixtureKind::is_json))
            .collect())
    }

    /// Reads a fixture relative to the root, gunzipping `.json.gz` files.
    ///
    /// YAML inputs are returned as raw bytes; only `.json.gz` is decompressed.
    ///
    /// # Errors
    ///
    /// Returns [`FixtureError::PathEscape`] when `relative` is absolute or
    /// contains `..`, [`FixtureError::MissingRoot`] when the root is absent,
    /// [`FixtureError::Io`] when the file cannot be read, and
    /// [`FixtureError::Gzip`] when a compressed file is corrupt.
    pub fn read_bytes(&self, relative: &Path) -> Result<Vec<u8>, FixtureError> {
        read_raw(&self.root, relative).map(|(_, bytes)| bytes)
    }

    /// Reads and parses a fixture as JSON, gunzipping `.json.gz` files.
    ///
    /// # Errors
    ///
    /// Returns any error from [`GoldenFixtures::read_bytes`] plus
    /// [`FixtureError::Json`] when the contents are not valid JSON.
    pub fn read_json(&self, relative: &Path) -> Result<Value, FixtureError> {
        read_json_at(&self.root, relative)
    }

    /// Reads a fixture and deserializes the whole document into `T`.
    ///
    /// # Errors
    ///
    /// Returns any error from [`GoldenFixtures::read_json`] plus
    /// [`FixtureError::Deserialize`] when `T` rejects the document.
    pub fn read_typed<T>(&self, relative: &Path) -> Result<T, FixtureError>
    where
        T: DeserializeOwned,
    {
        read_typed_at(&self.root, relative)
    }

    /// Parses every JSON-backed fixture in the tree.
    ///
    /// YAML DSL inputs are not JSON and are skipped here; they are listed by
    /// [`GoldenFixtures::all_files`] and will be parsed with the DSL models in
    /// Phase 3. The returned order is the sorted tree order. Any failure stops
    /// the walk and names the offending path through [`FixtureError`].
    ///
    /// # Errors
    ///
    /// Returns the first [`FixtureError`] encountered, including the fixture
    /// path that caused it.
    pub fn parse_all(&self) -> Result<Vec<ParsedFixture>, FixtureError> {
        let mut parsed = Vec::new();
        for path in self.json_files()? {
            let relative = relative_to(&self.root, &path)?;
            let value = read_json_at(&self.root, &relative)?;
            parsed.push(ParsedFixture { relative, value });
        }
        Ok(parsed)
    }
}

/// One frozen candle dataset, deserialized from `fixtures/datasets/<id>.json`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CandleDataset {
    /// Dataset id, for example `btc_1h`.
    pub id: String,
    /// Instrument symbol, for example `BTC/USD`.
    pub symbol: String,
    /// Bar interval, for example `1h`.
    pub timeframe: String,
    /// Bar count declared by the recorder.
    pub count: usize,
    /// Closed bars, oldest first.
    pub candles: Vec<Candle>,
}

/// The frozen dataset manifest (`fixtures/datasets/MANIFEST.json`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DatasetManifest {
    /// Manifest schema version.
    pub schema: u32,
    /// One entry per frozen dataset.
    pub datasets: Vec<DatasetManifestEntry>,
}

/// One entry in the frozen dataset manifest.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DatasetManifestEntry {
    /// Dataset id.
    pub id: String,
    /// Recorded bar count.
    pub count: usize,
}

/// Loader rooted at `fixtures/datasets`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetFixtures {
    root: PathBuf,
}

impl Default for DatasetFixtures {
    fn default() -> Self {
        Self::new()
    }
}

impl DatasetFixtures {
    /// Creates a loader rooted at `<crate>/../../fixtures/datasets`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_root(Path::new(env!("CARGO_MANIFEST_DIR")).join(DATASETS_RELATIVE_ROOT))
    }

    /// Creates a loader rooted at an explicit directory.
    #[must_use]
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The resolved dataset root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Loads and deserializes one frozen dataset into `ap_core` candles.
    ///
    /// # Errors
    ///
    /// Returns [`FixtureError::UnknownDataset`] when `id` is not in
    /// [`DATASET_IDS`], plus any read, JSON, or typed-deserialization error.
    pub fn load(&self, id: &str) -> Result<CandleDataset, FixtureError> {
        if !DATASET_IDS.contains(&id) {
            return Err(FixtureError::UnknownDataset { id: id.to_owned() });
        }
        read_typed_at(&self.root, &Path::new(id).with_extension("json"))
    }

    /// Loads and deserializes the frozen dataset manifest.
    ///
    /// # Errors
    ///
    /// Returns any read, JSON, or typed-deserialization error.
    pub fn manifest(&self) -> Result<DatasetManifest, FixtureError> {
        read_typed_at(&self.root, Path::new("MANIFEST.json"))
    }
}

/// Deserializes an already-parsed JSON value into `T`.
///
/// `context` names the fixture and JSON pointer in the error, for example
/// `risk/cases.json.gz#/output/0/input/portfolio`. Use this for nested fixture
/// payloads that are not whole files.
///
/// # Errors
///
/// Returns [`FixtureError::Deserialize`] when `T` rejects the value.
pub fn deserialize_value<T>(value: &Value, context: impl Into<String>) -> Result<T, FixtureError>
where
    T: DeserializeOwned,
{
    T::deserialize(value).map_err(|source| FixtureError::Deserialize {
        path: context.into(),
        target: type_name::<T>(),
        source,
    })
}

/// Fails unless `root` exists and is a directory.
fn ensure_root(root: &Path) -> Result<(), FixtureError> {
    if root.is_dir() {
        Ok(())
    } else {
        Err(FixtureError::MissingRoot {
            path: root.to_path_buf(),
        })
    }
}

/// Rejects absolute paths and parent traversal, then joins the root.
fn resolve(root: &Path, relative: &Path) -> Result<PathBuf, FixtureError> {
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return Err(FixtureError::PathEscape {
            path: relative.to_path_buf(),
        });
    }
    Ok(root.join(relative))
}

/// Reads a fixture and returns both its resolved path and decoded bytes.
fn read_raw(root: &Path, relative: &Path) -> Result<(PathBuf, Vec<u8>), FixtureError> {
    ensure_root(root)?;
    let path = resolve(root, relative)?;
    let raw = fs::read(&path).map_err(|source| FixtureError::Io {
        path: path.clone(),
        source,
    })?;
    if FixtureKind::from_path(&path) == Some(FixtureKind::GzipJson) {
        let mut decoder = GzDecoder::new(raw.as_slice());
        let mut decompressed = Vec::new();
        decoder
            .read_to_end(&mut decompressed)
            .map_err(|source| FixtureError::Gzip {
                path: path.clone(),
                source,
            })?;
        Ok((path, decompressed))
    } else {
        Ok((path, raw))
    }
}

/// Reads a fixture and parses it as JSON.
fn read_json_at(root: &Path, relative: &Path) -> Result<Value, FixtureError> {
    let (path, bytes) = read_raw(root, relative)?;
    serde_json::from_slice(&bytes).map_err(|source| FixtureError::Json { path, source })
}

/// Reads a fixture and deserializes it into `T`.
fn read_typed_at<T>(root: &Path, relative: &Path) -> Result<T, FixtureError>
where
    T: DeserializeOwned,
{
    let value = read_json_at(root, relative)?;
    deserialize_value(&value, relative.to_string_lossy())
}

/// Recursively appends every file under `dir`.
fn collect_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), FixtureError> {
    let entries = fs::read_dir(dir).map_err(|source| FixtureError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| FixtureError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|source| FixtureError::Io {
            path: path.clone(),
            source,
        })?;
        if file_type.is_dir() {
            collect_files(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

/// The name of `path` in the ownership list: relative to `root`, with `/`
/// between its parts on every operating system.
fn listed_name(root: &Path, path: &Path) -> Result<String, FixtureError> {
    let relative = relative_to(root, path)?;
    let parts: Vec<_> = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    Ok(parts.join("/"))
}

/// Strips `root` from an absolute fixture path.
fn relative_to(root: &Path, path: &Path) -> Result<PathBuf, FixtureError> {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .map_err(|_| FixtureError::PathEscape {
            path: path.to_path_buf(),
        })
}
