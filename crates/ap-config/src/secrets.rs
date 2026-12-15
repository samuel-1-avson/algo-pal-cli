//! OS keyring-backed secrets with environment-variable fallback (P-00a / B-06).
//!
//! Values are held behind `secrecy::SecretString`, are never logged, and are
//! never returned by [`SecretStore::list`]. The keyring is authoritative;
//! `ALGOPAL_SECRET_<NAME>` environment variables are a read-only fallback for
//! headless hosts where no OS keyring is available.

use std::collections::BTreeSet;
use std::fmt;

use secrecy::{ExposeSecret, SecretString};
use thiserror::Error;

/// Service name under which every Algo Pal credential is stored.
pub const KEYRING_SERVICE: &str = "algopal-ipc";

/// Prefix of the environment-variable fallback.
pub const ENV_PREFIX: &str = "ALGOPAL_SECRET_";

/// Reserved keyring entry holding the JSON list of stored secret names.
const INDEX_NAME: &str = "__algopal_names_v1__";

/// A validated secret name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SecretName(String);

impl SecretName {
    /// Validate `name`: 1-64 characters, ASCII lowercase letters, digits, `_`
    /// or `-`, starting with a letter or digit.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError::InvalidName`] when the name breaks those rules.
    pub fn parse(name: &str) -> Result<Self, SecretError> {
        let valid_len = !name.is_empty() && name.len() <= 64;
        let valid_first = name
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let valid_rest = name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        });
        if !valid_len || !valid_first || !valid_rest {
            return Err(SecretError::InvalidName(name.to_owned()));
        }
        Ok(Self(name.to_owned()))
    }

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a secret operation failed. Values never appear in these messages.
#[derive(Debug, Error)]
pub enum SecretError {
    /// The name does not meet the naming rules.
    #[error(
        "invalid secret name `{0}`: use 1-64 lowercase letters, digits, `_` or `-` and start with a letter or digit"
    )]
    InvalidName(String),
    /// An empty value was supplied.
    #[error("secret value must not be empty")]
    EmptyValue,
    /// The OS keyring is unavailable on this host.
    #[error("the OS keyring is unavailable: {0}")]
    KeyringUnavailable(String),
    /// Any other keyring failure. The message never contains a value.
    #[error("the OS keyring rejected the request: {0}")]
    Keyring(String),
    /// The keyring's name index could not be read or written.
    #[error("the secret-name index is corrupt or unreadable: {0}")]
    Index(String),
}

/// Raw storage behind a [`SecretStore`].
trait Backend: fmt::Debug + Send + Sync {
    fn read(&self, name: &str) -> Result<Option<String>, SecretError>;
    fn write(&self, name: &str, value: &str) -> Result<(), SecretError>;
    /// Returns `true` when an entry existed.
    fn remove(&self, name: &str) -> Result<bool, SecretError>;
}

/// Environment source, injectable for hermetic tests.
#[derive(Debug)]
enum Environment {
    Process,
    #[cfg(test)]
    Map(std::collections::BTreeMap<String, String>),
}

impl Environment {
    fn get(&self, key: &str) -> Option<SecretString> {
        match self {
            Self::Process => std::env::var(key).ok().map(SecretString::from),
            #[cfg(test)]
            Self::Map(values) => values.get(key).cloned().map(SecretString::from),
        }
    }

    fn names(&self) -> Vec<String> {
        match self {
            Self::Process => std::env::vars_os()
                .filter_map(|(key, value)| {
                    let key = key.into_string().ok()?;
                    if value.is_empty() {
                        return None;
                    }
                    env_secret_name(&key)
                })
                .collect(),
            #[cfg(test)]
            Self::Map(values) => values
                .iter()
                .filter(|(_, value)| !value.is_empty())
                .filter_map(|(key, _)| env_secret_name(key))
                .collect(),
        }
    }
}

/// Derives the canonical secret name from an `ALGOPAL_SECRET_<NAME>` key.
fn env_secret_name(key: &str) -> Option<String> {
    let suffix = key.strip_prefix(ENV_PREFIX)?;
    if suffix.is_empty() || !suffix.is_ascii() {
        return None;
    }
    let name = suffix.to_ascii_lowercase().replace('_', "-");
    SecretName::parse(&name).ok().map(|name| name.0)
}

/// The environment variable holding the fallback value for `name`.
fn env_key_for(name: &str) -> String {
    format!(
        "{ENV_PREFIX}{}",
        name.replace('-', "_").to_ascii_uppercase()
    )
}

use self::platform::OsKeyring;

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod platform {
    use std::sync::OnceLock;

    use super::{Backend, KEYRING_SERVICE, SecretError};

    #[derive(Debug, Default)]
    pub(super) struct OsKeyring;

    static STORE: OnceLock<Result<(), String>> = OnceLock::new();

    fn ensure_store() -> Result<(), SecretError> {
        match STORE.get_or_init(|| {
            #[cfg(target_os = "windows")]
            let store =
                windows_native_keyring_store::Store::new().map_err(|error| error.to_string())?;
            #[cfg(target_os = "macos")]
            let store = apple_native_keyring_store::keychain::Store::new()
                .map_err(|error| error.to_string())?;
            keyring_core::set_default_store(store);
            Ok(())
        }) {
            Ok(()) => Ok(()),
            Err(reason) => Err(SecretError::KeyringUnavailable(reason.clone())),
        }
    }

    impl Backend for OsKeyring {
        fn read(&self, name: &str) -> Result<Option<String>, SecretError> {
            ensure_store()?;
            let entry = keyring_core::Entry::new(KEYRING_SERVICE, name).map_err(classify)?;
            match entry.get_password() {
                Ok(value) => Ok(Some(value)),
                Err(keyring_core::Error::NoEntry) => Ok(None),
                Err(error) => Err(classify(error)),
            }
        }

        fn write(&self, name: &str, value: &str) -> Result<(), SecretError> {
            ensure_store()?;
            let entry = keyring_core::Entry::new(KEYRING_SERVICE, name).map_err(classify)?;
            entry.set_password(value).map_err(classify)
        }

        fn remove(&self, name: &str) -> Result<bool, SecretError> {
            ensure_store()?;
            let entry = keyring_core::Entry::new(KEYRING_SERVICE, name).map_err(classify)?;
            match entry.delete_credential() {
                Ok(()) => Ok(true),
                Err(keyring_core::Error::NoEntry) => Ok(false),
                Err(error) => Err(classify(error)),
            }
        }
    }

    fn classify(error: keyring_core::Error) -> SecretError {
        match error {
            keyring_core::Error::NoStorageAccess(inner) => {
                SecretError::KeyringUnavailable(inner.to_string())
            }
            keyring_core::Error::NoDefaultStore => {
                SecretError::KeyringUnavailable("no OS keyring store is configured".to_owned())
            }
            other => SecretError::Keyring(other.to_string()),
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::io::Write;
    use std::process::{Command, Output, Stdio};

    use super::{Backend, KEYRING_SERVICE, SecretError};

    const PROGRAM: &str = "secret-tool";
    const LABEL: &str = "Algo Pal secret";

    #[derive(Debug, Default)]
    pub(super) struct OsKeyring;

    impl Backend for OsKeyring {
        fn read(&self, name: &str) -> Result<Option<String>, SecretError> {
            lookup(name)
        }

        fn write(&self, name: &str, value: &str) -> Result<(), SecretError> {
            let args = [
                "store",
                "--label",
                LABEL,
                "service",
                KEYRING_SERVICE,
                "user",
                name,
            ];
            let output = run(&args, Some(value))?;
            if output.status.success() {
                Ok(())
            } else {
                Err(failure("store", &output))
            }
        }

        fn remove(&self, name: &str) -> Result<bool, SecretError> {
            if lookup(name)?.is_none() {
                return Ok(false);
            }
            let args = ["clear", "service", KEYRING_SERVICE, "user", name];
            let output = run(&args, None)?;
            if output.status.success() {
                Ok(true)
            } else {
                Err(failure("clear", &output))
            }
        }
    }

    fn lookup(name: &str) -> Result<Option<String>, SecretError> {
        let args = ["lookup", "service", KEYRING_SERVICE, "user", name];
        let output = run(&args, None)?;
        if output.status.success() {
            let mut bytes = output.stdout;
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
            }
            return String::from_utf8(bytes).map(Some).map_err(|_| {
                SecretError::Keyring("secret-tool returned non-UTF-8 data".to_owned())
            });
        }
        if output.status.code() == Some(1) && output.stderr.is_empty() {
            return Ok(None);
        }
        Err(failure("lookup", &output))
    }

    fn run(args: &[&str], input: Option<&str>) -> Result<Output, SecretError> {
        let mut command = Command::new(PROGRAM);
        command
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = command.spawn().map_err(|error| {
            SecretError::KeyringUnavailable(format!("{PROGRAM} could not start: {error}"))
        })?;
        let write_result = match input {
            Some(value) => {
                let mut stdin = child.stdin.take().ok_or_else(|| {
                    SecretError::Keyring("secret-tool stdin was not piped".to_owned())
                })?;
                let result = stdin.write_all(value.as_bytes());
                drop(stdin);
                Some(result)
            }
            None => None,
        };
        let output = child.wait_with_output().map_err(|error| {
            SecretError::Keyring(format!("{PROGRAM} could not be waited for: {error}"))
        })?;
        if let Some(result) = write_result {
            result.map_err(|error| {
                SecretError::Keyring(format!("{PROGRAM} stdin write failed: {error}"))
            })?;
        }
        Ok(output)
    }

    fn failure(operation: &str, output: &Output) -> SecretError {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        let status = output.status.code().map_or_else(
            || "terminated by signal".to_owned(),
            |code| code.to_string(),
        );
        if detail.is_empty() {
            SecretError::Keyring(format!("{PROGRAM} {operation} exited with status {status}"))
        } else {
            SecretError::Keyring(format!("{PROGRAM} {operation} failed ({status}): {detail}"))
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
mod platform {
    use super::{Backend, SecretError};

    #[derive(Debug, Default)]
    pub(super) struct OsKeyring;

    impl Backend for OsKeyring {
        fn read(&self, _name: &str) -> Result<Option<String>, SecretError> {
            Err(unavailable())
        }

        fn write(&self, _name: &str, _value: &str) -> Result<(), SecretError> {
            Err(unavailable())
        }

        fn remove(&self, _name: &str) -> Result<bool, SecretError> {
            Err(unavailable())
        }
    }

    fn unavailable() -> SecretError {
        SecretError::KeyringUnavailable("no OS keyring backend for this platform".to_owned())
    }
}

/// OS keyring-backed secret store with environment fallback.
#[derive(Debug)]
pub struct SecretStore {
    backend: Box<dyn Backend>,
    environment: Environment,
}

impl Default for SecretStore {
    fn default() -> Self {
        Self::os()
    }
}

impl SecretStore {
    /// A store backed by the platform OS keyring.
    #[must_use]
    pub fn os() -> Self {
        Self {
            backend: Box::new(OsKeyring),
            environment: Environment::Process,
        }
    }

    #[cfg(test)]
    fn with_backend(backend: Box<dyn Backend>, environment: Environment) -> Self {
        Self {
            backend,
            environment,
        }
    }

    /// Store `value` under `name`, replacing any previous value.
    ///
    /// # Errors
    ///
    /// Returns a [`SecretError`] for an invalid name, an empty value, or a
    /// keyring failure. Error messages never include `value`.
    pub fn set(&self, name: &str, value: &SecretString) -> Result<(), SecretError> {
        let name = SecretName::parse(name)?;
        let value = value.expose_secret();
        if value.is_empty() {
            return Err(SecretError::EmptyValue);
        }
        self.backend.write(name.as_str(), value)?;
        let mut names = self.index()?;
        if names.insert(name.as_str().to_owned()) {
            self.write_index(&names)?;
        }
        Ok(())
    }

    /// Read the secret under `name`. The OS keyring wins; when the keyring is
    /// unavailable, `ALGOPAL_SECRET_<NAME>` is consulted.
    ///
    /// # Errors
    ///
    /// Returns a [`SecretError`] for an invalid name or an unexpected keyring
    /// failure.
    pub fn get(&self, name: &str) -> Result<Option<SecretString>, SecretError> {
        let name = SecretName::parse(name)?;
        match self.backend.read(name.as_str()) {
            Ok(Some(value)) => Ok(Some(SecretString::from(value))),
            Ok(None) => Ok(self.environment.get(&env_key_for(name.as_str()))),
            Err(SecretError::KeyringUnavailable(_)) => {
                Ok(self.environment.get(&env_key_for(name.as_str())))
            }
            Err(error) => Err(error),
        }
    }

    /// Delete the secret under `name`. Returns `true` when a keyring entry was
    /// removed. Environment fallback entries are read-only and not removed.
    ///
    /// # Errors
    ///
    /// Returns a [`SecretError`] for an invalid name or a keyring failure.
    pub fn delete(&self, name: &str) -> Result<bool, SecretError> {
        let name = SecretName::parse(name)?;
        let removed = match self.backend.remove(name.as_str()) {
            Ok(removed) => removed,
            Err(SecretError::KeyringUnavailable(_)) => false,
            Err(error) => return Err(error),
        };
        let mut names = match self.index() {
            Ok(names) => names,
            Err(SecretError::KeyringUnavailable(_)) => BTreeSet::new(),
            Err(error) => return Err(error),
        };
        if names.remove(name.as_str()) {
            self.write_index(&names)?;
        }
        Ok(removed)
    }

    /// List stored secret names (keyring and fallback), sorted, never values.
    ///
    /// # Errors
    ///
    /// Returns a [`SecretError`] only when the keyring is reachable but the
    /// stored name index is corrupt; an unavailable keyring degrades to the
    /// environment fallback.
    pub fn list(&self) -> Result<Vec<String>, SecretError> {
        let mut names = match self.index() {
            Ok(names) => names,
            Err(SecretError::KeyringUnavailable(_)) => BTreeSet::new(),
            Err(error) => return Err(error),
        };
        names.extend(self.environment.names());
        Ok(names.into_iter().collect())
    }

    /// Read the name index, treating a missing entry as empty.
    fn index(&self) -> Result<BTreeSet<String>, SecretError> {
        match self.backend.read(INDEX_NAME) {
            Ok(None) => Ok(BTreeSet::new()),
            Ok(Some(raw)) => serde_json::from_str::<BTreeSet<String>>(&raw)
                .map_err(|error| SecretError::Index(error.to_string())),
            Err(error) => Err(error),
        }
    }

    fn write_index(&self, names: &BTreeSet<String>) -> Result<(), SecretError> {
        let raw =
            serde_json::to_string(names).map_err(|error| SecretError::Index(error.to_string()))?;
        self.backend.write(INDEX_NAME, &raw)
    }
}

#[cfg(test)]
mod tests;
