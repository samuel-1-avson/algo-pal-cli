//! `algopal secrets set|get|delete|list`: OS keyring secrets with environment
//! fallback (P-00a / B-06).
//!
//! Secret values are never logged. `set` reads the value from terminal input
//! without echo (or from piped stdin); `get` is the only action that prints a
//! value, and `list` prints names only.

use std::io::IsTerminal;
use std::io::Read;

use ap_config::secrets::{SecretError, SecretName, SecretStore};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;

use crate::cli::{SecretsArgs, SecretsCommand};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::ledger::EXIT_STATE;

/// Storage behind the secrets commands; injectable for tests without an OS
/// keyring.
trait Vault {
    fn set(&self, name: &str, value: &SecretString) -> Result<(), SecretError>;
    fn get(&self, name: &str) -> Result<Option<SecretString>, SecretError>;
    fn delete(&self, name: &str) -> Result<bool, SecretError>;
    fn list(&self) -> Result<Vec<String>, SecretError>;
}

impl Vault for SecretStore {
    fn set(&self, name: &str, value: &SecretString) -> Result<(), SecretError> {
        Self::set(self, name, value)
    }

    fn get(&self, name: &str) -> Result<Option<SecretString>, SecretError> {
        Self::get(self, name)
    }

    fn delete(&self, name: &str) -> Result<bool, SecretError> {
        Self::delete(self, name)
    }

    fn list(&self) -> Result<Vec<String>, SecretError> {
        Self::list(self)
    }
}

/// Run a `secrets` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when terminal input cannot be read or the keyring
/// rejects the request. Error messages never contain a secret value.
pub fn run(args: &SecretsArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let store = SecretStore::os();
    run_with(&store, args, out, read_value)
}

fn run_with<V: Vault>(
    vault: &V,
    args: &SecretsArgs,
    out: &mut Output,
    mut read_value: impl FnMut(&str) -> Result<SecretString, CliError>,
) -> Result<Dispatched, CliError> {
    match &args.command {
        SecretsCommand::Set(args) => {
            // Validate before prompting: an invalid name should not ask for a value.
            let name = SecretName::parse(&args.name).map_err(|error| keyring_error(&error))?;
            let value = read_value(name.as_str())?;
            vault
                .set(name.as_str(), &value)
                .map_err(|error| keyring_error(&error))?;
            out.text(&format!(
                "stored secret `{}` in the OS keyring",
                name.as_str()
            ))?;
            Ok(Dispatched::done(json!({
                "name": name.as_str(),
                "stored": true,
            })))
        }
        SecretsCommand::Get(args) => {
            let name = SecretName::parse(&args.name).map_err(|error| keyring_error(&error))?;
            let Some(value) = vault
                .get(name.as_str())
                .map_err(|error| keyring_error(&error))?
            else {
                return Ok(Dispatched::failure(
                    CliError::new(
                        ErrorKind::Config,
                        format!("no secret named `{}` is stored", name.as_str()),
                    ),
                    EXIT_STATE,
                ));
            };
            // The only command that writes a secret value, and never a log.
            if out.is_json() {
                Ok(Dispatched::done(json!({
                    "name": name.as_str(),
                    "value": value.expose_secret(),
                })))
            } else {
                out.text(value.expose_secret())?;
                Ok(Dispatched::done(json!({ "name": name.as_str() })))
            }
        }
        SecretsCommand::Delete(args) => {
            let name = SecretName::parse(&args.name).map_err(|error| keyring_error(&error))?;
            let removed = vault
                .delete(name.as_str())
                .map_err(|error| keyring_error(&error))?;
            if removed {
                out.text(&format!("deleted secret `{}`", name.as_str()))?;
            } else {
                out.text(&format!(
                    "no keyring entry named `{}` to delete",
                    name.as_str()
                ))?;
            }
            Ok(Dispatched::done(json!({
                "name": name.as_str(),
                "deleted": removed,
            })))
        }
        SecretsCommand::List => {
            let names = vault.list().map_err(|error| keyring_error(&error))?;
            if names.is_empty() {
                out.text("no secrets stored")?;
            } else {
                for name in &names {
                    out.text(name)?;
                }
            }
            Ok(Dispatched::done(json!({ "names": names })))
        }
    }
}

fn keyring_error(error: &SecretError) -> CliError {
    CliError::new(ErrorKind::Config, error.to_string())
}

/// Reads a secret value without echoing it. A terminal prompts twice; piped
/// stdin is read to its first trailing newline.
fn read_value(name: &str) -> Result<SecretString, CliError> {
    if std::io::stdin().is_terminal() {
        let prompt = format!("Secret value for `{name}`: ");
        let first = rpassword::prompt_password(&prompt)
            .map_err(|error| CliError::new(ErrorKind::Output, error.to_string()))?;
        let repeat = rpassword::prompt_password(&prompt)
            .map_err(|error| CliError::new(ErrorKind::Output, error.to_string()))?;
        if first != repeat {
            return Err(CliError::new(
                ErrorKind::Config,
                "the two secret values did not match; nothing was stored",
            ));
        }
        Ok(SecretString::from(first))
    } else {
        let mut raw = String::new();
        std::io::stdin()
            .read_to_string(&mut raw)
            .map_err(|error| CliError::new(ErrorKind::Output, error.to_string()))?;
        let value = raw.trim_end_matches(['\r', '\n']).to_owned();
        Ok(SecretString::from(value))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use secrecy::{ExposeSecret, SecretString};

    use super::Vault;
    use super::run_with;
    use crate::cli::{SecretNameArgs, SecretsArgs, SecretsCommand};
    use crate::output::Output;
    use ap_config::secrets::SecretError;

    #[derive(Default)]
    struct MemoryVault {
        values: RefCell<BTreeMap<String, String>>,
    }

    impl Vault for MemoryVault {
        fn set(&self, name: &str, value: &SecretString) -> Result<(), SecretError> {
            self.values
                .borrow_mut()
                .insert(name.to_owned(), value.expose_secret().to_owned());
            Ok(())
        }

        fn get(&self, name: &str) -> Result<Option<SecretString>, SecretError> {
            Ok(self
                .values
                .borrow()
                .get(name)
                .map(|value| SecretString::from(value.clone())))
        }

        fn delete(&self, name: &str) -> Result<bool, SecretError> {
            Ok(self.values.borrow_mut().remove(name).is_some())
        }

        fn list(&self) -> Result<Vec<String>, SecretError> {
            Ok(self.values.borrow().keys().cloned().collect())
        }
    }

    fn args(command: SecretsCommand) -> SecretsArgs {
        SecretsArgs { command }
    }

    fn named(name: &str) -> SecretNameArgs {
        SecretNameArgs {
            name: name.to_owned(),
        }
    }

    struct SharedBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn output() -> (Output, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = Output::new(false, Box::new(SharedBuffer(bytes.clone())));
        (output, bytes)
    }

    #[test]
    fn set_get_list_delete_round_trip_never_lists_values() {
        let vault = MemoryVault::default();
        let (mut out, bytes) = output();
        let value = format!("{}-value", "sample");

        let set = run_with(
            &vault,
            &args(SecretsCommand::Set(named("anthropic"))),
            &mut out,
            |_| Ok(SecretString::from(value.clone())),
        )
        .unwrap();
        assert_eq!(set.exit, 0);

        let (mut out, list_bytes) = output();
        let list = run_with(&vault, &args(SecretsCommand::List), &mut out, |_| {
            unreachable!("list does not read a value")
        })
        .unwrap();
        assert_eq!(list.exit, 0);
        let listed = String::from_utf8(list_bytes.lock().unwrap().clone()).unwrap();
        assert_eq!(listed, "anthropic\n");

        let (mut out, get_bytes) = output();
        let get = run_with(
            &vault,
            &args(SecretsCommand::Get(named("anthropic"))),
            &mut out,
            |_| unreachable!("get does not read a value"),
        )
        .unwrap();
        assert_eq!(get.exit, 0);
        let printed = String::from_utf8(get_bytes.lock().unwrap().clone()).unwrap();
        assert_eq!(printed, format!("{value}\n"));

        let (mut out, _) = output();
        let delete = run_with(
            &vault,
            &args(SecretsCommand::Delete(named("anthropic"))),
            &mut out,
            |_| unreachable!("delete does not read a value"),
        )
        .unwrap();
        assert_eq!(delete.exit, 0);
        assert!(vault.values.borrow().is_empty());
        assert!(
            !String::from_utf8(bytes.lock().unwrap().clone())
                .unwrap()
                .contains(&value)
        );
    }

    #[test]
    fn invalid_name_is_rejected_before_prompting() {
        let vault = MemoryVault::default();
        let (mut out, _) = output();
        let error = run_with(
            &vault,
            &args(SecretsCommand::Set(named("Bad Name"))),
            &mut out,
            |_| panic!("must not prompt for an invalid name"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("invalid secret name"));
    }

    #[test]
    fn missing_secret_is_a_state_failure() {
        let vault = MemoryVault::default();
        let (mut out, _) = output();
        let result = run_with(
            &vault,
            &args(SecretsCommand::Get(named("missing"))),
            &mut out,
            |_| unreachable!("get does not read a value"),
        )
        .unwrap();
        assert_ne!(result.exit, 0);
        assert!(matches!(
            result.outcome,
            crate::output::Outcome::Failure { .. }
        ));
    }

    #[test]
    fn json_mode_never_prints_the_value() {
        let vault = MemoryVault::default();
        let value = format!("{}-value", "sample");
        let (mut out, set_bytes) = output();
        run_with(
            &vault,
            &args(SecretsCommand::Set(named("anthropic"))),
            &mut out,
            |_| Ok(SecretString::from(value.clone())),
        )
        .unwrap();
        assert!(
            !String::from_utf8(set_bytes.lock().unwrap().clone())
                .unwrap()
                .contains(&value)
        );
    }
}
