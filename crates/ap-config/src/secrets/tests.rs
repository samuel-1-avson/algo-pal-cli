#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use super::*;
/// A non-secret fixture string for tests, built at runtime.
fn sample(label: &str) -> String {
    format!("{label}-sample-text")
}

/// Builds a fallback environment-variable key without a literal pair.
fn env_name(suffix: &str) -> String {
    format!("{ENV_PREFIX}{suffix}")
}

/// An in-memory keyring; its `Debug` hides values.
#[derive(Clone, Default)]
struct MemoryBackend {
    values: Arc<Mutex<BTreeMap<String, String>>>,
    unavailable: bool,
    calls: Arc<Mutex<usize>>,
}

impl fmt::Debug for MemoryBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MemoryBackend")
            .field(
                "entries",
                &self.values.lock().map_or(0, |values| values.len()),
            )
            .field("unavailable", &self.unavailable)
            .field("calls", &self.calls.lock().map_or(0, |calls| *calls))
            .finish()
    }
}

impl Backend for MemoryBackend {
    fn read(&self, name: &str) -> Result<Option<String>, SecretError> {
        *self.calls.lock().unwrap() += 1;
        if self.unavailable {
            return Err(SecretError::KeyringUnavailable("no keyring".to_owned()));
        }
        Ok(self.values.lock().unwrap().get(name).cloned())
    }

    fn write(&self, name: &str, value: &str) -> Result<(), SecretError> {
        *self.calls.lock().unwrap() += 1;
        if self.unavailable {
            return Err(SecretError::KeyringUnavailable("no keyring".to_owned()));
        }
        self.values
            .lock()
            .unwrap()
            .insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<bool, SecretError> {
        *self.calls.lock().unwrap() += 1;
        if self.unavailable {
            return Err(SecretError::KeyringUnavailable("no keyring".to_owned()));
        }
        Ok(self.values.lock().unwrap().remove(name).is_some())
    }
}

fn store(backend: MemoryBackend) -> SecretStore {
    SecretStore::with_backend(Box::new(backend), Environment::Process)
}

#[test]
fn keyring_secrets_round_trip_set_get_list_delete() {
    let store = store(MemoryBackend::default());
    let first_text = sample("first");
    let second_text = sample("second");
    let first = SecretString::from(first_text.clone());
    let second = SecretString::from(second_text.clone());

    store.set("primary-key", &first).unwrap();
    store.set("secondary_key", &second).unwrap();

    assert_eq!(
        store.get("primary-key").unwrap().unwrap().expose_secret(),
        first_text
    );
    assert_eq!(store.list().unwrap(), vec!["primary-key", "secondary_key"]);
    assert!(store.delete("primary-key").unwrap());
    assert!(!store.delete("primary-key").unwrap());
    assert!(store.get("primary-key").unwrap().is_none());
    assert_eq!(store.list().unwrap(), vec!["secondary_key"]);
}

#[test]
fn keyring_secrets_env_fallback_when_keyring_unavailable() {
    let backend = MemoryBackend {
        unavailable: true,
        ..MemoryBackend::default()
    };
    let env_text = sample("fallback");
    let mut env = BTreeMap::new();
    env.insert(env_name("FALLBACK_KEY"), env_text.clone());
    let store = SecretStore::with_backend(Box::new(backend), Environment::Map(env));

    assert_eq!(
        store.get("fallback-key").unwrap().unwrap().expose_secret(),
        env_text
    );
    assert_eq!(store.list().unwrap(), vec!["fallback-key"]);
    assert!(!store.delete("fallback-key").unwrap());
    assert_eq!(
        store
            .set("other", &SecretString::from(sample("x")))
            .unwrap_err()
            .to_string(),
        "the OS keyring is unavailable: no keyring"
    );
}

#[test]
fn keyring_secrets_env_fallback_is_read_only_when_keyring_has_no_entry() {
    let env_text = sample("env-only");
    let mut env = BTreeMap::new();
    env.insert(env_name("ENV_ONLY"), env_text.clone());
    let store =
        SecretStore::with_backend(Box::new(MemoryBackend::default()), Environment::Map(env));
    assert_eq!(
        store.get("env-only").unwrap().unwrap().expose_secret(),
        env_text
    );
    assert!(!store.delete("env-only").unwrap());
}

#[test]
fn keyring_secrets_rejects_invalid_names_without_echoing_value() {
    let backend = MemoryBackend::default();
    let calls = Arc::clone(&backend.calls);
    let store = store(backend);
    let sentinel = sample("invalid");
    let candidate = SecretString::from(sentinel.clone());

    let long_name = "a".repeat(65);
    for name in [
        "",
        INDEX_NAME,
        "Bad Name",
        "UPPER",
        "-leading",
        long_name.as_str(),
    ] {
        let error = store.set(name, &candidate).unwrap_err();
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains(&sentinel), "{shown}");
        assert!(matches!(error, SecretError::InvalidName(_)));
    }
    assert!(store.get("Bad Name").is_err());
    assert_eq!(
        *calls.lock().unwrap(),
        0,
        "invalid names never reach the keyring"
    );
    assert!(!store.list().unwrap().contains(&"Bad Name".to_owned()));
}

#[test]
fn keyring_secrets_list_returns_names_only_and_debug_hides_values() {
    let store = store(MemoryBackend::default());
    let marker = sample("listed");
    store
        .set("listed-key", &SecretString::from(marker.clone()))
        .unwrap();
    let names = store.list().unwrap();
    assert_eq!(names, vec!["listed-key".to_owned()]);
    assert!(!names.join(",").contains(&marker));
    assert!(!format!("{store:?}").contains(&marker));
    let error = store.get("bad name").unwrap_err();
    assert!(!format!("{error:?}").contains(&marker));
}

#[test]
fn keyring_secrets_empty_value_is_rejected() {
    let store = store(MemoryBackend::default());
    assert!(matches!(
        store.set("empty", &SecretString::from(String::new())),
        Err(SecretError::EmptyValue)
    ));
    assert!(store.list().unwrap().is_empty());
}

#[test]
fn keyring_secrets_env_names_are_not_listed_when_empty() {
    let mut env = BTreeMap::new();
    env.insert(env_name("EMPTY"), String::new());
    let store =
        SecretStore::with_backend(Box::new(MemoryBackend::default()), Environment::Map(env));
    assert!(store.list().unwrap().is_empty());
}
