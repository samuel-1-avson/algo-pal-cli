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

use serde::Deserialize;

use crate::theme::ThemeName;

/// File name inside the configuration directory.
pub const FILE_NAME: &str = "tui.toml";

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
pub fn write_saved_theme(path: &Path, theme: ThemeName) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("toml.tmp");
    {
        let mut file = fs::File::create(&temporary)?;
        writeln!(file, "theme = \"{}\"", theme.as_str())?;
        file.sync_all()?;
    }
    fs::rename(&temporary, path)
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
