//! The theme saved by `:theme save`, in `tui.toml` beside `layouts/`.
//!
//! The file holds one key, `theme`. It is the TUI's own file, so it is rewritten
//! whole and atomically and never touches `config.toml`, whose schema rejects
//! unknown keys. A missing, unreadable, or unknown value reads as "no saved theme";
//! startup then falls back to the default. Nothing is written except by the
//! explicit save.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::theme::ThemeName;

/// File name inside the configuration directory.
pub const FILE_NAME: &str = "tui.toml";

/// How many times a locked rename is retried before the save is given up.
const RENAME_ATTEMPTS: u32 = 5;
/// Pause between rename attempts; a lock held by a sync client is transient.
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(20);

/// The on-disk shape. Unknown keys are rejected, so a typo reads as "no saved theme".
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedTheme {
    theme: Option<String>,
}

/// The saved-theme path for this user, or `None` when no configuration directory
/// can be resolved.
#[must_use]
pub fn default_saved_theme_path() -> Option<PathBuf> {
    crate::preset::default_config_dir().map(|dir| dir.join(FILE_NAME))
}

/// Reads the saved theme at `path`. Missing, unreadable, malformed, or unknown
/// values give `None`.
#[must_use]
pub fn read_saved_theme(path: &Path) -> Option<ThemeName> {
    let text = fs::read_to_string(path).ok()?;
    let saved: SavedTheme = toml::from_str(&text).ok()?;
    saved.theme?.parse().ok()
}

/// Writes `theme` to `path` atomically: a temporary file, synced, then renamed
/// over the target. The parent directory is created when needed.
///
/// # Errors
///
/// Returns the I/O error from creating the directory, writing, or renaming.
/// A failed write or rename leaves no temporary file behind.
pub fn write_saved_theme(path: &Path, theme: ThemeName) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("toml.tmp");
    let written = (|| -> io::Result<()> {
        let mut file = fs::File::create(&temporary)?;
        writeln!(file, "theme = \"{}\"", theme.as_str())?;
        file.sync_all()
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    rename_into_place(&temporary, path)
}

/// Renames `temporary` over `target`, retrying a transient Windows/OneDrive
/// lock, and returns the rename error with the temporary file removed when the
/// replacement ultimately fails.
///
/// The same shape as [`crate::preset`]'s profile save: when the direct rename is
/// refused (the target is open elsewhere), remove the target and retry. The
/// temporary file never outlives a failed save.
fn rename_into_place(temporary: &Path, target: &Path) -> io::Result<()> {
    let mut last_error = None;
    for attempt in 0..RENAME_ATTEMPTS {
        match fs::rename(temporary, target) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_error = Some(error);
                // Windows will not replace a file another process holds open.
                let _ = fs::remove_file(target);
                if attempt + 1 < RENAME_ATTEMPTS {
                    std::thread::sleep(RENAME_RETRY_DELAY);
                }
            }
        }
    }
    let _ = fs::remove_file(temporary);
    Err(last_error.unwrap_or_else(|| io::Error::other("could not replace the saved theme")))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{read_saved_theme, write_saved_theme};
    use crate::theme::ThemeName;

    /// A fresh directory under the system temp dir, unique per call.
    fn scratch_dir() -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "algopal-saved-theme-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_saved_theme_round_trips_and_overwrites() {
        let dir = scratch_dir();
        let path = dir.join("nested").join("tui.toml");
        write_saved_theme(&path, ThemeName::Amber).expect("write");
        assert_eq!(read_saved_theme(&path), Some(ThemeName::Amber));

        write_saved_theme(&path, ThemeName::Dos).expect("overwrite");
        assert_eq!(read_saved_theme(&path), Some(ThemeName::Dos));
        assert!(
            !dir.join("nested").join("tui.toml.tmp").exists(),
            "the temporary file is renamed away"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_replaced_theme_leaves_only_the_real_file() {
        let dir = scratch_dir();
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("tui.toml");
        std::fs::write(&path, "theme = \"amber\"\n").expect("seed");
        write_saved_theme(&path, ThemeName::Dos).expect("replace");

        let mut entries: Vec<String> = std::fs::read_dir(&dir)
            .expect("read_dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            ["tui.toml"],
            "no temporary file outlives the replace"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "theme = \"dos\"\n",
            "the replacement is written whole"
        );
        assert_eq!(read_saved_theme(&path), Some(ThemeName::Dos));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_replace_removes_the_temporary_file() {
        let dir = scratch_dir();
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("tui.toml");
        // A directory at the target path fails the rename on every platform,
        // standing in for a lock that never clears.
        std::fs::create_dir(&path).expect("blocking dir");

        let error = write_saved_theme(&path, ThemeName::Dos).unwrap_err();
        assert!(path.is_dir(), "the blocked target is untouched: {error}");
        assert!(
            !dir.join("tui.toml.tmp").exists(),
            "a failed save must not leave a temporary file behind"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_malformed_and_unknown_values_read_as_no_saved_theme() {
        let dir = scratch_dir();
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("tui.toml");
        assert_eq!(read_saved_theme(&path), None, "missing file");

        std::fs::write(&path, "theme = \"neon\"\n").expect("write");
        assert_eq!(read_saved_theme(&path), None, "unknown theme name");

        std::fs::write(&path, "theme = [\n").expect("write");
        assert_eq!(read_saved_theme(&path), None, "not TOML");

        std::fs::write(&path, "theme = \"dos\"\nmode = \"live\"\n").expect("write");
        assert_eq!(read_saved_theme(&path), None, "unknown key is rejected");

        std::fs::write(&path, "theme = \"Amber\"\n").expect("write");
        assert_eq!(
            read_saved_theme(&path),
            Some(ThemeName::Amber),
            "names match case-insensitively"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
