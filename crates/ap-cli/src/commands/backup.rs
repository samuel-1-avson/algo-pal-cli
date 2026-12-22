//! `algopal backup create|restore` — online ledger backup and disaster
//! recovery (`T-07a`).
//!
//! `backup create` takes a hot `VACUUM INTO` snapshot of the ledger while a
//! daemon may keep writing (WAL readers never block the writer), copies
//! `config.toml` and the bot registry beside the ledger, writes a manifest of
//! the Parquet history partitions, and seals the directory with a
//! `sha256sum`-compatible `BACKUP_SHA256SUMS`. Runtime IPC auth tokens share
//! the data directory but are never copied or listed. When the daemon could only
//! note its last stops beside the registry (D-181), the backup has them in it.
//!
//! `backup restore` verifies every checksum before writing a single byte, then
//! restores the files (into `--to`, or into the platform config and data
//! directories when omitted), refuses to overwrite existing files without
//! `--force`, refuses to touch a ledger a live daemon owns, and finally runs
//! the audit hash-chain verification on the restored ledger — the same
//! verification `algopal audit verify` performs — printing the last sequence
//! number and timestamp. A broken chain exits [`EXIT_BROKEN`] (`2`).

use std::path::{Path, PathBuf};

use ap_api::ipc::{self, Endpoint};
use ap_config::AppPaths;
use ap_engine::{RegistryError, RegistryFile};
use ap_store::EventStore;
use ap_store::backup::{
    self, BACKUP_CONFIG_FILE, BACKUP_LEDGER_FILE, BACKUP_MANIFEST_FILE, BACKUP_REGISTRY_SUFFIX,
    BACKUP_SUMS_FILE, BackupError, BackupFile,
};
use serde_json::{Value, json};

use crate::cli::{BackupArgs, BackupCommand, BackupCreateArgs, BackupRestoreArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::audit::EXIT_BROKEN;
use super::ledger::{path_text, resolve_store_path, store_error};

/// Run a `backup` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the ledger, a source file, or the destination
/// cannot be read or written, or when the backup fails verification.
pub fn run(args: &BackupArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        BackupCommand::Create(args) => create(args, out),
        BackupCommand::Restore(args) => restore(args, out),
    }
}

/// `backup create`: snapshot the ledger, config, registry, and Parquet manifest.
fn create(args: &BackupCreateArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let ledger = resolve_store_path(args.store.as_deref())?;
    if !ledger.is_file() {
        return Err(CliError::new(
            ErrorKind::Config,
            format!("no ledger at {}; nothing to back up", ledger.display()),
        ));
    }
    let paths = AppPaths::discover()?;
    let out_dir = args.out.clone();
    prepare_out_dir(&out_dir)?;

    // Every file this command writes is tracked so a mid-way failure leaves no
    // half-finished backup behind for `restore` to trip over.
    let mut cleanup = Cleanup::new();
    let ledger_dest = out_dir.join(BACKUP_LEDGER_FILE);
    cleanup.track(&ledger_dest);
    ap_store::backup_database(&ledger, &ledger_dest).map_err(store_error)?;

    let mut names = vec![String::from(BACKUP_LEDGER_FILE)];
    if paths.config_file().is_file() {
        copy_into(
            &paths.config_file(),
            &out_dir.join(BACKUP_CONFIG_FILE),
            &mut cleanup,
        )?;
        names.push(String::from(BACKUP_CONFIG_FILE));
    }
    let registry = RegistryFile::beside_ledger(&ledger);
    let noted = registry.has_note();
    if noted || registry.path().is_file() {
        let registry_name = plain_file_name(registry.path())?;
        let registry_dest = out_dir.join(&registry_name);
        if noted {
            // The daemon could not save its last stops in the list, so a copy of
            // the list would bring those bots back to trading.
            cleanup.track(&registry_dest);
            cleanup.track(&registry_dest.with_extension("json.tmp"));
            registry
                .load()
                .and_then(|bots| RegistryFile::new(&registry_dest).save(&bots))
                .map_err(registry_error)?;
        } else {
            copy_into(registry.path(), &registry_dest, &mut cleanup)?;
        }
        names.push(registry_name);
    }
    let manifest_dest = out_dir.join(BACKUP_MANIFEST_FILE);
    cleanup.track(&manifest_dest);
    let manifest =
        backup::write_parquet_manifest(&paths.history_dir, &manifest_dest).map_err(backup_error)?;
    names.push(String::from(BACKUP_MANIFEST_FILE));

    let sums_temporary = out_dir.join(format!("{BACKUP_SUMS_FILE}.tmp"));
    cleanup.track(&sums_temporary);
    let files = backup::write_checksums(&out_dir, &names).map_err(backup_error)?;
    cleanup.track(&out_dir.join(BACKUP_SUMS_FILE));
    // Self-check: read the directory back exactly as `restore` will see it.
    let verified = backup::verify_checksums(&out_dir).map_err(backup_error)?;
    debug_assert_eq!(verified, files);
    cleanup.disarm();

    let total_bytes: u64 = verified.iter().map(|file| file.bytes).sum();
    tracing::info!(
        event = "store.backup_bytes",
        bytes = total_bytes,
        files = verified.len(),
        parquet_partitions = manifest.partition_count,
        dir = %out_dir.display(),
        "store.backup_bytes"
    );

    out.text(&format!("backup created at {}", out_dir.display()))?;
    out.text(&format!(
        "{} file(s), {} byte(s), {} Parquet partition(s); checksums verified",
        verified.len(),
        total_bytes,
        manifest.partition_count
    ))?;

    Ok(Dispatched::done(json!({
        "dir": path_text(&out_dir),
        "ledger": path_text(&ledger),
        "files": verified.iter().map(file_json).collect::<Vec<_>>(),
        "parquetPartitions": manifest.partition_count,
        "parquetBytes": manifest.total_bytes,
        "totalBytes": total_bytes,
        "verified": true,
    })))
}

/// `backup restore`: verify, restore, and audit the restored ledger.
fn restore(args: &BackupRestoreArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let from = args.from.clone();
    if !from.is_dir() {
        return Err(CliError::new(
            ErrorKind::Config,
            format!("backup directory `{}` does not exist", from.display()),
        ));
    }
    // Fail closed: verify every checksum before deciding or writing anything.
    let files = backup::verify_checksums(&from).map_err(backup_error)?;
    let plan = RestorePlan::resolve(&files, args.to.as_deref())?;
    if ipc::is_live(&Endpoint::for_store(&plan.ledger)) {
        return Err(CliError::new(
            ErrorKind::Config,
            format!(
                "a daemon owns {}; stop it before restoring a backup",
                plan.ledger.display()
            ),
        ));
    }
    for step in &plan.steps {
        if let Some(existing) = step.replaces()
            && !args.force
        {
            return Err(CliError::new(
                ErrorKind::Config,
                format!(
                    "`{}` already exists; pass --force to replace it",
                    existing.display()
                ),
            ));
        }
    }
    for step in &plan.steps {
        install_file(&from.join(&step.source), &step.dest, args.force)?;
        // A note about the list that was here must not correct the restored one.
        // Until it is gone, it can only stop bots.
        if let Some(registry) = step.registry() {
            registry.discard_note().map_err(registry_error)?;
        }
    }

    let store = EventStore::open(&plan.ledger).map_err(store_error)?;
    let report = store.verify().map_err(store_error)?;
    if !report.is_intact() {
        let (seq, reason) = report
            .first_break
            .as_ref()
            .map_or((0, "unknown".to_owned()), |broken| {
                (broken.seq, broken.reason.to_string())
            });
        return Ok(Dispatched::failure(
            CliError::validation(
                "store",
                format!("restored ledger hash chain is broken at seq {seq} ({reason})"),
            ),
            EXIT_BROKEN,
        ));
    }
    let last = store.tail(1).map_err(store_error)?;
    let last_at = last.first().map(|event| event.entry.at);

    out.text(&format!(
        "restored {} file(s) from {}",
        plan.steps.len(),
        from.display()
    ))?;
    for step in &plan.steps {
        out.text(&format!("  {} -> {}", step.source, step.dest.display()))?;
    }
    match last_at {
        Some(at) => out.text(&format!(
            "audit verify OK · {} event(s) checked · last seq {} at {at}",
            report.checked, report.head.seq
        ))?,
        None => out.text(&format!(
            "audit verify OK · {} event(s) checked · the ledger is empty",
            report.checked
        ))?,
    }
    out.text(&format!(
        "head seq {} {}",
        report.head.seq,
        report.head.hash_hex()
    ))?;

    Ok(Dispatched::done(json!({
        "from": path_text(&from),
        "to": path_text(&plan.primary),
        "ledger": path_text(&plan.ledger),
        "files": plan
            .steps
            .iter()
            .map(|step| json!({"source": step.source, "to": path_text(&step.dest)}))
            .collect::<Vec<_>>(),
        "restored": plan.steps.len(),
        "verified": true,
        "checked": report.checked,
        "lastSeq": report.head.seq,
        "lastAt": last_at.map(jiff::Timestamp::as_millisecond),
        "head": {"seq": report.head.seq, "hash": report.head.hash_hex()},
    })))
}

/// A fresh destination directory for `backup create`.
///
/// Only an empty directory (or one that does not exist yet) is accepted; a
/// directory that already holds a backup, or any other path, is refused so an
/// existing backup is never overwritten in place.
fn prepare_out_dir(out_dir: &Path) -> Result<(), CliError> {
    if out_dir.exists() && !out_dir.is_dir() {
        return Err(CliError::new(
            ErrorKind::Config,
            format!(
                "backup destination `{}` is not a directory",
                out_dir.display()
            ),
        ));
    }
    if out_dir.is_dir() {
        let occupied = [BACKUP_SUMS_FILE, BACKUP_LEDGER_FILE, BACKUP_MANIFEST_FILE]
            .iter()
            .any(|name| out_dir.join(name).exists());
        if occupied {
            return Err(CliError::new(
                ErrorKind::Config,
                format!(
                    "`{}` already holds a backup; choose a new directory",
                    out_dir.display()
                ),
            ));
        }
        return Ok(());
    }
    std::fs::create_dir_all(out_dir).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!(
                "could not create backup directory `{}`: {error}",
                out_dir.display()
            ),
        )
    })
}

/// The UTF-8 file name of `path`, for a backup member name.
fn plain_file_name(path: &Path) -> Result<String, CliError> {
    let Some(name) = path.file_name() else {
        return Err(CliError::new(
            ErrorKind::Config,
            format!("`{}` has no file name", path.display()),
        ));
    };
    match name.to_str() {
        Some(text) => Ok(text.to_owned()),
        None => Err(CliError::new(
            ErrorKind::Config,
            format!("`{}` is not valid UTF-8", path.display()),
        )),
    }
}

/// Copy one source file into the backup directory, tracking it for cleanup.
fn copy_into(source: &Path, dest: &Path, cleanup: &mut Cleanup) -> Result<(), CliError> {
    cleanup.track(dest);
    std::fs::copy(source, dest).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!(
                "could not copy `{}` to `{}`: {error}",
                source.display(),
                dest.display()
            ),
        )
    })?;
    Ok(())
}

/// Removes every tracked backup file unless disarmed after success.
struct Cleanup {
    paths: Vec<PathBuf>,
    armed: bool,
}

impl Cleanup {
    const fn new() -> Self {
        Self {
            paths: Vec::new(),
            armed: true,
        }
    }

    fn track(&mut self, path: &Path) {
        self.paths.push(path.to_path_buf());
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for path in &self.paths {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// One verified backup member and where it will be restored.
struct RestoreStep {
    source: String,
    dest: PathBuf,
}

impl RestoreStep {
    /// The bot registry this step installs, if it installs one.
    fn registry(&self) -> Option<RegistryFile> {
        self.source
            .ends_with(BACKUP_REGISTRY_SUFFIX)
            .then(|| RegistryFile::new(&self.dest))
    }

    /// The existing file that this step replaces: its destination, or a registry's
    /// note of what the daemon could not save.
    fn replaces(&self) -> Option<PathBuf> {
        if self.dest.exists() {
            return Some(self.dest.clone());
        }
        self.registry()
            .filter(RegistryFile::has_note)
            .map(|registry| registry.note_path())
    }
}

/// Where each kind of backup member lands during a restore.
struct RestorePlan {
    ledger: PathBuf,
    primary: PathBuf,
    steps: Vec<RestoreStep>,
}

impl RestorePlan {
    /// Map verified backup members onto restore destinations.
    ///
    /// With `--to dir`, every file lands flat in `dir`. Without it, the ledger
    /// and its bot registry go to the platform data directory and
    /// `config.toml` goes to the platform config directory. The Parquet
    /// manifest is informational and is not restored. Any member that is not a
    /// known role is refused.
    fn resolve(files: &[BackupFile], explicit: Option<&Path>) -> Result<Self, CliError> {
        let defaults = match explicit {
            Some(_) => None,
            None => Some(AppPaths::discover()?),
        };
        let registry_name = format!("{BACKUP_LEDGER_FILE}{BACKUP_REGISTRY_SUFFIX}");
        let destinations = match (explicit, &defaults) {
            (Some(dir), _) => Destinations {
                ledger: dir.join(BACKUP_LEDGER_FILE),
                config: dir.join(BACKUP_CONFIG_FILE),
                registry: dir.join(&registry_name),
                primary: dir.to_path_buf(),
            },
            (None, Some(paths)) => Destinations {
                ledger: paths.data_dir.join(BACKUP_LEDGER_FILE),
                config: paths.config_file(),
                registry: paths.data_dir.join(&registry_name),
                primary: paths.data_dir.clone(),
            },
            (None, None) => unreachable!("defaults exist whenever --to is absent"),
        };
        let mut steps = Vec::new();
        for file in files {
            let dest = match file.name.as_str() {
                BACKUP_LEDGER_FILE => destinations.ledger.clone(),
                BACKUP_CONFIG_FILE => destinations.config.clone(),
                BACKUP_MANIFEST_FILE => continue,
                name if name.ends_with(BACKUP_REGISTRY_SUFFIX) => destinations.registry.clone(),
                name => {
                    return Err(backup_error(BackupError::UnexpectedFile {
                        name: name.to_owned(),
                    }));
                }
            };
            steps.push(RestoreStep {
                source: file.name.clone(),
                dest,
            });
        }
        Ok(Self {
            ledger: destinations.ledger,
            primary: destinations.primary,
            steps,
        })
    }
}

/// Resolved restore destinations.
struct Destinations {
    ledger: PathBuf,
    config: PathBuf,
    registry: PathBuf,
    primary: PathBuf,
}

/// Copy one verified file to `dest` through a sibling temporary file + rename.
///
/// The rename keeps a crash from leaving a truncated destination file, and an
/// existing destination is replaced only when `force` is set.
fn install_file(source: &Path, dest: &Path, force: bool) -> Result<(), CliError> {
    let replace_error = |error: std::io::Error, what: &str| {
        CliError::new(
            ErrorKind::Config,
            format!("could not {what} `{}`: {error}", dest.display()),
        )
    };
    if let Some(parent) = dest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            CliError::new(
                ErrorKind::Config,
                format!("could not create `{}`: {error}", parent.display()),
            )
        })?;
    }
    let Some(name) = dest.file_name() else {
        return Err(CliError::new(
            ErrorKind::Config,
            format!("restore target `{}` has no file name", dest.display()),
        ));
    };
    let temporary = dest.with_file_name(format!(
        ".{}.restore-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&temporary);
    std::fs::copy(source, &temporary).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        replace_error(error, "copy into")
    })?;
    if dest.exists() {
        if !force {
            let _ = std::fs::remove_file(&temporary);
            return Err(CliError::new(
                ErrorKind::Config,
                format!(
                    "`{}` already exists; pass --force to replace it",
                    dest.display()
                ),
            ));
        }
        std::fs::remove_file(dest).map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            replace_error(error, "replace")
        })?;
    }
    std::fs::rename(&temporary, dest).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        replace_error(error, "install")
    })
}

/// A bot registry that could not be read, written or replaced.
#[allow(clippy::needless_pass_by_value)]
fn registry_error(error: RegistryError) -> CliError {
    CliError::new(ErrorKind::Config, error.to_string())
}

/// Map a backup verification failure onto the CLI error contract.
#[allow(clippy::needless_pass_by_value)]
fn backup_error(error: BackupError) -> CliError {
    CliError::validation("backup", error.to_string())
}

/// Render one backup member for JSON output.
fn file_json(file: &BackupFile) -> Value {
    json!({"name": file.name, "bytes": file.bytes, "sha256": file.sha256})
}
