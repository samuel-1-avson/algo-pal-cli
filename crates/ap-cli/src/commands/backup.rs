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
//! `backup restore` installs all of a backup or nothing (D-182). It verifies every
//! checksum before writing a single byte, refuses to replace existing files without
//! `--force`, and refuses to touch a ledger a live daemon owns. It then examines
//! copies of the files: the ledger's whole hash chain, as `algopal audit verify`
//! does, and the bot list. A chain that is broken exits [`EXIT_BROKEN`] (`2`). Only
//! after that does [`ap_store::switch`] put the files in place (`--to`, or the
//! platform config and data directories), and it keeps the ones they replace. When
//! that is cut short, the next command puts the old files back
//! ([`super::ledger::settle_restore`]).
//!
//! `backup create` examines its copies in the same way. One that `restore` would
//! refuse is kept, because it is evidence, but it is reported as a failure.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ap_api::ipc::{self, Endpoint};
use ap_config::{AppPaths, load_from};
use ap_engine::{BotState, RegistryError, RegistryFile};
use ap_store::backup::{
    self, BACKUP_CONFIG_FILE, BACKUP_LEDGER_FILE, BACKUP_MANIFEST_FILE, BACKUP_REGISTRY_SUFFIX,
    BACKUP_SUMS_FILE, BackupError, BackupFile, ParquetManifest,
};
use ap_store::switch::{self, Incoming, Switch, SwitchError};
use ap_store::{EventStore, SCHEMA_VERSION, StoreError, VerifyReport};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};

use crate::cli::{BackupArgs, BackupCommand, BackupCreateArgs, BackupRestoreArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::alert_file::AlertFile;
use super::audit::EXIT_BROKEN;
use super::calendar::OVERRIDES_FILE;
use super::ledger::{now_ms, path_text, resolve_store_path, settle_restore, store_error};
use super::mcp_file::McpFile;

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
    for file in switch::ledger_files(&ledger_dest) {
        cleanup.track(&file);
    }
    ap_store::backup_database(&ledger, &ledger_dest).map_err(store_error)?;
    // Before the checksums, because opening a ledger changes its file header.
    let mut unusable = problem_of_copy(&ledger_dest);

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
    if registry.has_note() || registry.path().is_file() {
        let name = plain_file_name(registry.path())?;
        let copy = copy_bots(&registry, &out_dir.join(&name), &mut cleanup)?;
        unusable = unusable.or(copy.load().err().map(|error| error.to_string()));
        names.push(name);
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

    if let Some(reason) = unusable {
        return Ok(Dispatched::failure(
            CliError::validation(
                "backup",
                format!(
                    "`{}` has a copy of the files, but it cannot be restored: {reason}",
                    out_dir.display()
                ),
            ),
            EXIT_BROKEN,
        ));
    }
    out.text(&format!("backup created at {}", out_dir.display()))?;
    out.text(&format!(
        "{} file(s), {} byte(s), {} Parquet partition(s); checksums verified",
        verified.len(),
        total_bytes,
        manifest.partition_count
    ))?;
    let left_out = left_out(&paths, &ledger);
    for path in &left_out {
        out.text(&format!("not in the backup: {}", path.display()))?;
    }

    Ok(Dispatched::done(json!({
        "dir": path_text(&out_dir),
        "notIncluded": left_out.iter().map(|path| path_text(path)).collect::<Vec<_>>(),
        "ledger": path_text(&ledger),
        "files": verified.iter().map(file_json).collect::<Vec<_>>(),
        "parquetPartitions": manifest.partition_count,
        "parquetBytes": manifest.total_bytes,
        "totalBytes": total_bytes,
        "verified": true,
    })))
}

/// What the owner made or fetched that a backup does not contain (B-83). The
/// candle files are at least listed in its manifest.
fn left_out(paths: &AppPaths, ledger: &Path) -> Vec<PathBuf> {
    let mut found = vec![paths.history_dir.clone()];
    found.extend(AlertFile::beside_ledger(ledger).in_use());
    found.push(McpFile::beside_ledger(ledger).path().to_path_buf());
    found.push(paths.data_dir.join("strategies"));
    // The last three are what the app saves: its theme, its layouts, its reports.
    found.extend(
        [OVERRIDES_FILE, "tui.toml", "layouts", "tearsheets"]
            .map(|name| paths.config_dir.join(name)),
    );
    found.retain(|path| path.exists());
    found
}

/// `backup restore`: verify, examine, and install all of it or nothing.
fn restore(args: &BackupRestoreArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let began = Instant::now();
    if !args.from.is_dir() {
        return Err(CliError::new(
            ErrorKind::Config,
            format!("backup directory `{}` does not exist", args.from.display()),
        ));
    }
    let from = absolute(&args.from)?;
    // Fail closed: verify every checksum before deciding or writing anything.
    let files = backup::verify_checksums(&from).map_err(backup_error)?;
    let plan = RestorePlan::resolve(&from, files, args.to.as_deref())?;
    settle_restore(&plan.ledger)?;
    plan.leaving(args.force)?;

    let mut switch =
        Switch::begin(&plan.ledger, &from, plan.files.clone()).map_err(switch_error)?;
    // Only now: a daemon that starts from here on finds the switch and stops.
    if ipc::is_live(&Endpoint::for_store(&plan.ledger)) {
        return Err(CliError::new(
            ErrorKind::Config,
            format!(
                "a daemon owns {}; stop it before restoring a backup",
                plan.ledger.display()
            ),
        ));
    }
    switch.stage().map_err(switch_error)?;
    let examined = match examine_backup(&plan, &switch) {
        Ok(examined) => examined,
        Err(unusable) => {
            let Unusable { reason, exit } = unusable;
            let words = format!("the backup cannot be used, and nothing was replaced: {reason}");
            return Ok(Dispatched::failure(
                CliError::validation("backup", words),
                exit,
            ));
        }
    };
    let previous = switch
        .install(&plan.leaving(args.force)?)
        .map_err(switch_error)?;

    let restored = Restored {
        previous,
        warnings: plan.warnings(&examined.running),
        ledger: examined.ledger,
        migrated_from: examined.migrated_from,
        took_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
    };
    restored.print(&plan, out)?;
    Ok(Dispatched::done(restored.data(&plan)))
}

/// Why a file of a backup cannot be installed.
#[derive(Debug)]
struct Unusable {
    reason: String,
    exit: u8,
}

impl Unusable {
    fn new(reason: impl std::fmt::Display) -> Self {
        Self {
            reason: reason.to_string(),
            exit: 1,
        }
    }
}

/// What a ledger that passed its audit has in it.
#[derive(Debug)]
struct Audited {
    report: VerifyReport,
    last_at: Option<Timestamp>,
}

/// What a backup that can be installed has in it.
#[derive(Debug)]
struct Examined {
    ledger: Audited,
    /// The older format that the ledger had, if it was converted.
    migrated_from: Option<i64>,
    /// The names of the bots that trade once a daemon starts.
    running: Vec<String>,
}

/// Examines everything that has to work for an installation to be one, in the copies
/// that will be installed: the ledger and the bot list.
fn examine_backup(plan: &RestorePlan, switch: &Switch) -> Result<Examined, Unusable> {
    let mut bots = Vec::new();
    if let Some(list) = switch.staged(&plan.registry) {
        bots = RegistryFile::new(list).load().map_err(|error| {
            // The copy is gone when somebody reads this, so name the original.
            let original = plan.source_of(&plan.registry).unwrap_or(list);
            let words = error.to_string();
            Unusable::new(words.replace(&path_text(list), &path_text(original)))
        })?;
    }
    let staged = switch
        .staged(&plan.ledger)
        .ok_or_else(|| Unusable::new("it has no ledger"))?;
    let format = ap_store::schema_version(staged).map_err(unusable_ledger)?;
    let mut migrated_from = None;
    if is_older(format) {
        // The backup is most needed after an update. It keeps its own format.
        EventStore::migrate_file(staged).map_err(unusable_ledger)?;
        migrated_from = Some(format);
    }
    bots.retain(|bot| bot.state == BotState::Running);
    Ok(Examined {
        ledger: audit(staged, format)?,
        migrated_from,
        running: bots.into_iter().map(|bot| bot.spec.name).collect(),
    })
}

/// Why `backup restore` would refuse the new copy of a ledger, as far as this build
/// can say without converting it. An older format stays, because the build that
/// wrote it may need the backup.
fn problem_of_copy(ledger: &Path) -> Option<String> {
    match ap_store::schema_version(ledger) {
        Ok(format) if is_older(format) => None,
        Ok(format) => audit(ledger, format).err().map(|found| found.reason),
        Err(error) => Some(error.to_string()),
    }
}

const fn is_older(format: i64) -> bool {
    0 < format && format < SCHEMA_VERSION
}

/// Checks the whole hash chain of a ledger that nothing else uses.
fn audit(ledger: &Path, format: i64) -> Result<Audited, Unusable> {
    if format == 0 {
        // Opening it would make a new and empty ledger of it.
        return Err(Unusable::new("its ledger.sqlite is not an Algo Pal ledger"));
    }
    let store = EventStore::open(ledger).map_err(unusable_ledger)?;
    let report = store.verify().map_err(unusable_ledger)?;
    if let Some(broken) = &report.first_break {
        return Err(Unusable {
            reason: format!(
                "the hash chain of its ledger is broken at seq {} ({})",
                broken.seq, broken.reason
            ),
            exit: EXIT_BROKEN,
        });
    }
    let last = store.tail(1).map_err(unusable_ledger)?;
    // The file is moved without its log, so nothing may be left in there.
    store.checkpoint_wal().map_err(unusable_ledger)?;
    Ok(Audited {
        report,
        last_at: last.first().map(|event| event.entry.at),
    })
}

#[allow(clippy::needless_pass_by_value)]
fn unusable_ledger(error: StoreError) -> Unusable {
    Unusable::new(format!("its ledger: {error}"))
}

/// A backup that was installed.
struct Restored {
    /// The folders with the files that were there before.
    previous: Vec<PathBuf>,
    warnings: Vec<String>,
    ledger: Audited,
    migrated_from: Option<i64>,
    took_ms: u64,
}

impl Restored {
    fn print(&self, plan: &RestorePlan, out: &mut Output) -> Result<(), CliError> {
        let Audited { report, last_at } = &self.ledger;
        out.text(&format!(
            "restored {} file(s) from {} in {} ms",
            plan.files.len(),
            plan.from.display(),
            self.took_ms
        ))?;
        for file in &plan.files {
            out.text(&format!("  {} -> {}", file_name(file), file.dest.display()))?;
        }
        for folder in &self.previous {
            out.text(&format!(
                "the files from before are in {}",
                folder.display()
            ))?;
        }
        if let Some(format) = self.migrated_from {
            out.text(&format!(
                "the ledger was converted from format {format} to {SCHEMA_VERSION}"
            ))?;
        }
        let checked = report.checked;
        match last_at {
            Some(at) => out.text(&format!(
                "audit verify OK · {checked} event(s) checked · last seq {} at {at}",
                report.head.seq
            ))?,
            None => out.text(&format!(
                "audit verify OK · {checked} event(s) checked · the ledger is empty"
            ))?,
        }
        out.text(&format!(
            "head seq {} {}",
            report.head.seq,
            report.head.hash_hex()
        ))?;
        if let Some((made, age)) = plan.made_at() {
            out.text(&format!("the backup was made at {made}, {age:#} ago"))?;
        }
        for warning in &self.warnings {
            out.text(&format!("warning: {warning}"))?;
        }
        Ok(())
    }

    fn data(&self, plan: &RestorePlan) -> Value {
        let report = &self.ledger.report;
        let made = plan.made_at();
        json!({
            "from": path_text(&plan.from),
            "to": path_text(&plan.primary),
            "ledger": path_text(&plan.ledger),
            "files": plan
                .files
                .iter()
                .map(|file| json!({"source": file_name(file), "to": path_text(&file.dest)}))
                .collect::<Vec<_>>(),
            "restored": plan.files.len(),
            "previous": self.previous.iter().map(|folder| path_text(folder)).collect::<Vec<_>>(),
            "migratedFrom": self.migrated_from,
            "verified": true,
            "checked": report.checked,
            "lastSeq": report.head.seq,
            "lastAt": self.ledger.last_at.map(Timestamp::as_millisecond),
            "head": {"seq": report.head.seq, "hash": report.head.hash_hex()},
            "createdAt": made.map(|(at, _)| at.as_millisecond()),
            "ageMs": made.map(|(_, age)| age.as_millis()),
            "tookMs": self.took_ms,
            "candles": plan.manifest.as_ref().map(|manifest| json!({
                "listed": manifest.partitions.len(),
                "missing": manifest.missing_from(&plan.history).len(),
            })),
            "warnings": self.warnings,
        })
    }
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

/// Copies a bot list into the backup directory, with what its note says.
fn copy_bots(
    registry: &RegistryFile,
    dest: &Path,
    cleanup: &mut Cleanup,
) -> Result<RegistryFile, CliError> {
    let copy = RegistryFile::new(dest);
    if registry.has_note() {
        // The daemon could not save its last stops in the list, so a plain copy
        // would bring those bots back to trading.
        cleanup.track(dest);
        cleanup.track(&dest.with_extension("json.tmp"));
        registry
            .load()
            .and_then(|bots| copy.save(&bots))
            .map_err(registry_error)?;
    } else {
        copy_into(registry.path(), dest, cleanup)?;
    }
    Ok(copy)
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

/// What a restore installs, and where.
struct RestorePlan {
    from: PathBuf,
    ledger: PathBuf,
    registry: PathBuf,
    config: PathBuf,
    history: PathBuf,
    primary: PathBuf,
    files: Vec<Incoming>,
    /// The candle files that the backup lists, if it does so readably.
    manifest: Option<ParquetManifest>,
}

impl RestorePlan {
    /// Map verified backup members onto restore destinations.
    ///
    /// With `--to dir`, every file lands flat in `dir`. Without it, the ledger
    /// and its bot registry go to the platform data directory and
    /// `config.toml` goes to the platform config directory. The Parquet
    /// manifest is informational and is not restored. Any member that is not a
    /// known role is refused.
    fn resolve(
        from: &Path,
        members: Vec<BackupFile>,
        explicit: Option<&Path>,
    ) -> Result<Self, CliError> {
        let (data_dir, config_dir, history) = if let Some(dir) = explicit {
            let dir = absolute(dir)?;
            (dir.clone(), dir.clone(), dir.join("history"))
        } else {
            let paths = AppPaths::discover()?;
            (
                absolute(&paths.data_dir)?,
                absolute(&paths.config_dir)?,
                paths.history_dir,
            )
        };
        let ledger = data_dir.join(BACKUP_LEDGER_FILE);
        let registry = RegistryFile::beside_ledger(&ledger).path().to_path_buf();
        let config = config_dir.join(BACKUP_CONFIG_FILE);
        let mut files = Vec::new();
        let mut manifest = None;
        for member in members {
            let source = from.join(&member.name);
            let dest = match member.name.as_str() {
                BACKUP_LEDGER_FILE => &ledger,
                BACKUP_CONFIG_FILE => &config,
                BACKUP_MANIFEST_FILE => {
                    manifest = backup::read_parquet_manifest(&source).ok();
                    continue;
                }
                name if name.ends_with(BACKUP_REGISTRY_SUFFIX) => &registry,
                _ => {
                    return Err(backup_error(BackupError::UnexpectedFile {
                        name: member.name,
                    }));
                }
            };
            files.push(Incoming {
                source,
                sha256: member.sha256,
                dest: dest.clone(),
            });
        }
        Ok(Self {
            from: from.to_path_buf(),
            ledger,
            registry,
            config,
            history,
            primary: data_dir,
            files,
            manifest,
        })
    }

    /// The backup's file for `dest`, if it has one.
    fn source_of(&self, dest: &Path) -> Option<&Path> {
        let file = self.files.iter().find(|file| file.dest == dest)?;
        Some(&file.source)
    }

    /// The existing files that have to leave for this backup.
    ///
    /// The bots go with their ledger even when the backup has none: they would trade
    /// on an account that never had them. Settings are not about one ledger, so
    /// those stay when the backup has none.
    fn leaving(&self, force: bool) -> Result<Vec<PathBuf>, CliError> {
        let mut files = switch::ledger_files(&self.ledger);
        files.push(self.registry.clone());
        files.push(RegistryFile::new(&self.registry).note_path());
        if self.source_of(&self.config).is_some() {
            files.push(self.config.clone());
        }
        files.retain(|file| switch::occupied(file));
        match files.first() {
            Some(existing) if !force => Err(CliError::new(
                ErrorKind::Config,
                format!(
                    "`{}` already exists; pass --force to replace it",
                    existing.display()
                ),
            )),
            _ => Ok(files),
        }
    }

    /// When the backup was made, and how long ago that is.
    fn made_at(&self) -> Option<(Timestamp, SignedDuration)> {
        let made = self.manifest.as_ref()?.created_at?;
        let age = now_ms().duration_since(made).max(SignedDuration::ZERO);
        Some((
            made,
            SignedDuration::from_millis(age.as_millis().try_into().ok()?),
        ))
    }

    /// What the owner has to know about the restored installation, or to do for it.
    fn warnings(&self, running: &[String]) -> Vec<String> {
        let mut warnings = Vec::new();
        if !running.is_empty() {
            // The owner can have stopped them after the backup.
            warnings.push(format!(
                "these bots were running in the backup and trade again when a daemon starts: {}",
                running.join(", ")
            ));
        }
        match self.source_of(&self.config) {
            Some(source) => warnings.extend(self.config_problem(source).map(|problem| {
                format!(
                    "most commands will refuse to run until you correct the settings: {problem}"
                )
            })),
            None => warnings.push(format!(
                "the backup has no config.toml, so the settings in {} stay as they are",
                self.config.display()
            )),
        }
        if let Some(manifest) = &self.manifest {
            let missing = manifest.missing_from(&self.history).len();
            if missing > 0 {
                warnings.push(format!(
                    "{missing} of {} candle files are missing from {}; a backup only lists them, \
                     so fetch them again with `algopal data backfill`",
                    manifest.partitions.len(),
                    self.history.display()
                ));
            }
        } else {
            warnings.push("the backup does not say which candle files there were".to_owned());
        }
        warnings
    }

    /// Why the settings of the backup do not load, if they do not.
    ///
    /// This does not stop a restore: settings can be corrected, but the ledger
    /// cannot be written again.
    fn config_problem(&self, source: &Path) -> Option<String> {
        let paths = AppPaths {
            config_dir: self.config.with_file_name(""),
            ..AppPaths::discover().ok()?
        };
        match std::fs::read_to_string(source) {
            Ok(text) => load_from(&paths, Some(&text), &BTreeMap::new())
                .err()
                .map(|error| error.to_string()),
            Err(error) => Some(error.to_string()),
        }
    }
}

/// The name of a member in the backup.
fn file_name(file: &Incoming) -> String {
    let name = file.source.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// `path` as every process sees it, whatever folder it runs in.
fn absolute(path: &Path) -> Result<PathBuf, CliError> {
    std::path::absolute(path)
        .map_err(|error| CliError::new(ErrorKind::Config, format!("`{}`: {error}", path.display())))
}

/// Files that were not replaced, or not put back.
#[allow(clippy::needless_pass_by_value)]
fn switch_error(error: SwitchError) -> CliError {
    let words = match &error {
        SwitchError::Running { .. } => error.to_string(),
        SwitchError::Unfinished { .. } => format!(
            "{error}. Close the program that uses that file. The next algopal command tries \
             again, and nothing uses this ledger before it succeeds"
        ),
        _ => format!("{error}; nothing was replaced"),
    };
    CliError::new(ErrorKind::Config, words)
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
