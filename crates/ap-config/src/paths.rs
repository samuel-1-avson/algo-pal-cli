//! Platform configuration, data, cache, and log directories.
//!
//! Paths are resolved with [`directories::BaseDirs`] plus the application name
//! `algopal`, and each directory can be overridden with an environment
//! variable:
//!
//! | Directory | Environment variable |
//! | --- | --- |
//! | [`AppPaths::config_dir`] | `ALGOPAL_CONFIG_DIR` |
//! | [`AppPaths::data_dir`] | `ALGOPAL_DATA_DIR` |
//! | [`AppPaths::cache_dir`] | `ALGOPAL_CACHE_DIR` |
//! | [`AppPaths::log_dir`] | `ALGOPAL_LOG_DIR` |
//! | [`AppPaths::history_dir`] | `ALGOPAL_HISTORY_DIR` |
//!
//! Resolving paths performs no filesystem access. Directories are only created
//! when [`AppPaths::ensure_dirs`] is called explicitly, so read-only commands
//! such as `algopal config path` never write to the user's home directory.
//!
//! `BaseDirs` gives the platform roots (`%APPDATA%`, `%LOCALAPPDATA%`,
//! `~/.config`, `~/.local/share`, `~/Library/Application Support`); appending
//! `algopal` keeps Windows config in `%APPDATA%\algopal` and data in
//! `%LOCALAPPDATA%\algopal`, as `TARGET_ARCHITECTURE` section 11 requires.

use std::ffi::OsString;
use std::path::PathBuf;

use directories::BaseDirs;

/// Environment variable overriding [`AppPaths::config_dir`].
pub const ENV_CONFIG_DIR: &str = "ALGOPAL_CONFIG_DIR";
/// Environment variable overriding [`AppPaths::data_dir`].
pub const ENV_DATA_DIR: &str = "ALGOPAL_DATA_DIR";
/// Environment variable overriding [`AppPaths::cache_dir`].
pub const ENV_CACHE_DIR: &str = "ALGOPAL_CACHE_DIR";
/// Environment variable overriding [`AppPaths::log_dir`].
pub const ENV_LOG_DIR: &str = "ALGOPAL_LOG_DIR";
/// Environment variable overriding [`AppPaths::history_dir`].
pub const ENV_HISTORY_DIR: &str = "ALGOPAL_HISTORY_DIR";

/// Application name used for every platform directory.
const APP_NAME: &str = "algopal";

/// Resolved application directories.
///
/// The struct is plain data: constructing it never touches the filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// Configuration directory; `config.toml` lives here.
    pub config_dir: PathBuf,
    /// Persistent data directory (events, history, state).
    pub data_dir: PathBuf,
    /// Cache directory for disposable artifacts.
    pub cache_dir: PathBuf,
    /// Log directory for rolling tracing output.
    pub log_dir: PathBuf,
    /// Root of the local candle-history store; `<data_dir>/history` unless
    /// overridden. The data layer creates it on first write.
    pub history_dir: PathBuf,
}

impl AppPaths {
    /// Resolve the platform directories, honoring the `ALGOPAL_*_DIR`
    /// environment variables from the current process.
    ///
    /// # Errors
    ///
    /// Returns [`PathError::Unavailable`] when the platform provides no
    /// configuration directory (for example when `HOME` is unset).
    pub fn discover() -> Result<Self, PathError> {
        Self::discover_with(|key| std::env::var_os(key))
    }

    /// Resolve the platform directories using a caller-provided environment
    /// lookup. This keeps tests hermetic: they never depend on, or mutate, the
    /// real process environment.
    ///
    /// Empty values are treated as "not set" so a stray `ALGOPAL_DATA_DIR=`
    /// falls back to the platform default.
    ///
    /// # Errors
    ///
    /// Returns [`PathError::Unavailable`] when the platform provides no
    /// configuration directory.
    pub fn discover_with<E>(env: E) -> Result<Self, PathError>
    where
        E: Fn(&str) -> Option<OsString>,
    {
        let base = BaseDirs::new().ok_or(PathError::Unavailable)?;

        let config_dir = resolve(&env, ENV_CONFIG_DIR, || base.config_dir().join(APP_NAME));
        let data_dir = resolve(&env, ENV_DATA_DIR, || base.data_local_dir().join(APP_NAME));
        let cache_dir = resolve(&env, ENV_CACHE_DIR, || base.cache_dir().join(APP_NAME));
        // Logs are data, not cache: they must survive a cache purge.
        let log_dir = resolve(&env, ENV_LOG_DIR, || data_dir.join("logs"));
        // Recorded candles are data as well, and `ap-cli` already documents
        // this override as `ALGOPAL_HISTORY_DIR` or `<data_dir>/history`.
        let history_dir = resolve(&env, ENV_HISTORY_DIR, || data_dir.join("history"));

        Ok(Self {
            config_dir,
            data_dir,
            cache_dir,
            log_dir,
            history_dir,
        })
    }

    /// Path of the layered `config.toml` file.
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// Create every resolved directory if it does not already exist.
    ///
    /// # Errors
    ///
    /// Returns [`PathError::CreateDir`] naming the first directory that could
    /// not be created.
    pub fn ensure_dirs(&self) -> Result<(), PathError> {
        for dir in [
            &self.config_dir,
            &self.data_dir,
            &self.cache_dir,
            &self.log_dir,
            &self.history_dir,
        ] {
            std::fs::create_dir_all(dir).map_err(|source| PathError::CreateDir {
                path: dir.clone(),
                source,
            })?;
        }
        Ok(())
    }
}

/// Errors raised while resolving or creating application directories.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PathError {
    /// The platform did not provide a usable configuration directory.
    #[error("could not determine the platform directories for `algopal`")]
    Unavailable,
    /// A directory could not be created.
    #[error("could not create directory `{path}`: {source}")]
    CreateDir {
        /// Directory that failed to be created.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
}

/// Return the environment override for `key`, or `fallback` when unset/empty.
fn resolve<E, F>(env: &E, key: &str, fallback: F) -> PathBuf
where
    E: Fn(&str) -> Option<OsString>,
    F: FnOnce() -> PathBuf,
{
    match env(key) {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => fallback(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::{
        AppPaths, ENV_CACHE_DIR, ENV_CONFIG_DIR, ENV_DATA_DIR, ENV_HISTORY_DIR, ENV_LOG_DIR,
    };

    /// A unique scratch root under the system temp directory.
    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "algopal-ap-config-tests/{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn env_map(pairs: &[(&str, &Path)]) -> HashMap<String, OsString> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.as_os_str().to_owned()))
            .collect()
    }

    #[test]
    fn discover_uses_env_overrides_for_every_directory() {
        let root = temp_root("overrides");
        let config = root.join("cfg");
        let data = root.join("data");
        let cache = root.join("cache");
        let logs = root.join("logs");
        let history = root.join("history");
        let env = env_map(&[
            (ENV_CONFIG_DIR, config.as_path()),
            (ENV_DATA_DIR, data.as_path()),
            (ENV_CACHE_DIR, cache.as_path()),
            (ENV_LOG_DIR, logs.as_path()),
            (ENV_HISTORY_DIR, history.as_path()),
        ]);

        let paths = AppPaths::discover_with(|key| env.get(key).cloned()).unwrap();

        assert_eq!(paths.config_dir, config);
        assert_eq!(paths.data_dir, data);
        assert_eq!(paths.cache_dir, cache);
        assert_eq!(paths.log_dir, logs);
        assert_eq!(paths.history_dir, history);
        assert_eq!(paths.config_file(), config.join("config.toml"));
    }

    #[test]
    fn discover_derives_log_and_history_dirs_from_overridden_data_dir() {
        let root = temp_root("derived-log");
        let data = root.join("data");
        let env = env_map(&[(ENV_DATA_DIR, data.as_path())]);

        let paths = AppPaths::discover_with(|key| env.get(key).cloned()).unwrap();

        assert_eq!(paths.log_dir, data.join("logs"));
        assert_eq!(paths.history_dir, data.join("history"));
    }

    #[test]
    fn empty_override_falls_back_to_platform_default() {
        let env = HashMap::from([(ENV_CONFIG_DIR.to_owned(), OsString::new())]);

        let paths = AppPaths::discover_with(|key| env.get(key).cloned()).unwrap();

        assert!(!paths.config_dir.as_os_str().is_empty());
        // `ProjectDirs` returns `<base>/algopal` on Linux/macOS and
        // `<base>/algopal/config` on Windows; both live under an algopal dir.
        assert!(paths.config_dir.to_string_lossy().contains("algopal"));
    }

    #[test]
    fn platform_defaults_use_the_algopal_directory_names() {
        let paths = AppPaths::discover_with(|_| None).unwrap();

        for dir in [
            &paths.config_dir,
            &paths.data_dir,
            &paths.cache_dir,
            &paths.log_dir,
            &paths.history_dir,
        ] {
            assert!(
                dir.to_string_lossy().contains("algopal"),
                "unexpected path: {dir:?}"
            );
        }
        assert_eq!(paths.log_dir, paths.data_dir.join("logs"));
        assert_eq!(paths.history_dir, paths.data_dir.join("history"));
    }

    #[test]
    fn discover_does_not_create_directories() {
        let root = temp_root("no-create");

        let paths = AppPaths::discover_with(|key| match key {
            ENV_CONFIG_DIR => Some(root.join("cfg").into_os_string()),
            ENV_DATA_DIR => Some(root.join("data").into_os_string()),
            ENV_CACHE_DIR => Some(root.join("cache").into_os_string()),
            ENV_LOG_DIR => Some(root.join("logs").into_os_string()),
            ENV_HISTORY_DIR => Some(root.join("history").into_os_string()),
            _ => None,
        })
        .unwrap();

        assert!(!paths.config_dir.exists());
        assert!(!paths.data_dir.exists());
        assert!(!paths.cache_dir.exists());
        assert!(!paths.log_dir.exists());
        assert!(!paths.history_dir.exists());
        assert!(!root.exists());
    }

    #[test]
    fn ensure_dirs_creates_all_directories() {
        let root = temp_root("ensure");
        let paths = AppPaths {
            config_dir: root.join("cfg"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            log_dir: root.join("logs"),
            history_dir: root.join("history"),
        };

        paths.ensure_dirs().unwrap();

        assert!(paths.config_dir.is_dir());
        assert!(paths.data_dir.is_dir());
        assert!(paths.cache_dir.is_dir());
        assert!(paths.log_dir.is_dir());
        assert!(paths.history_dir.is_dir());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_dirs_reports_the_failing_path() {
        let root = temp_root("blocked");
        std::fs::create_dir_all(&root).unwrap();
        let blocker = root.join("blocker");
        std::fs::write(&blocker, b"not a directory").unwrap();
        let paths = AppPaths {
            config_dir: blocker.join("cfg"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            log_dir: root.join("logs"),
            history_dir: root.join("history"),
        };

        let error = paths.ensure_dirs().unwrap_err();

        assert!(matches!(
            error,
            super::PathError::CreateDir { ref path, .. } if path == &blocker.join("cfg")
        ));

        let _ = std::fs::remove_dir_all(&root);
    }
}
