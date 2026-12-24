//! `algopal mcp ...`: which MCP clients may ask the daemon. The server itself,
//! `mcp serve`, is not built yet.
//!
//! An MCP client is a program that a language model controls. The owner lets it in by
//! name (D-197); nobody has access by default, and access is reading only. These
//! commands change the list beside the ledger and then wait for the running daemon to
//! follow it, because that is when a client really gets or loses its key.

use std::path::Path;
use std::time::{Duration, Instant};

use ap_api::McpName;
use ap_api::ipc::{self, Client, Endpoint};
use serde_json::json;

use crate::cli::{McpArgs, McpClientsCommand, McpCommand};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::ledger::{EXIT_STATE, now_ms, path_text, resolve_store_path};
use super::mcp_file::{Grant, McpFile};
use super::{Dispatched, phase};

/// How long a command waits for the daemon to follow a change, and how often it looks.
/// The daemon looks once a second.
const FOLLOW_TIMEOUT: Duration = Duration::from_secs(5);
const FOLLOW_INTERVAL: Duration = Duration::from_millis(50);

/// Run an `mcp` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] for a name that cannot be one or that has no access, and
/// when the list cannot be read or written.
pub fn run(args: &McpArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let McpCommand::Clients(clients) = &args.command else {
        return Ok(Dispatched::stub(phase::MCP));
    };
    let ledger = resolve_store_path(clients.store.as_deref())?;
    match &clients.command {
        McpClientsCommand::List => list(&ledger, out),
        McpClientsCommand::Grant(client) => grant(&ledger, &client.name, out),
        McpClientsCommand::Revoke(client) => revoke(&ledger, &client.name, out),
    }
}

fn list(ledger: &Path, out: &mut Output) -> Result<Dispatched, CliError> {
    let file = McpFile::beside_ledger(ledger);
    let clients = file.read()?;
    if clients.is_empty() {
        out.text(&format!(
            "No MCP client has access to {}. Let one in with `algopal mcp clients grant <NAME>`.",
            path_text(ledger)
        ))?;
    }
    for grant in &clients {
        out.text(&format!(
            "{}  reading only  since {}",
            grant.name, grant.granted_at
        ))?;
    }
    Ok(Dispatched::done(json!({
        "ledger": path_text(ledger),
        "file": path_text(file.path()),
        "clients": clients,
    })))
}

fn grant(ledger: &Path, name: &str, out: &mut Output) -> Result<Dispatched, CliError> {
    let (grant, new) = McpFile::beside_ledger(ledger).grant(parse_name(name)?, now_ms())?;
    out.text(&if new {
        format!(
            "{} may read what the daemon of {} knows, and nothing else. Take it back with \
             `algopal mcp clients revoke {}`.",
            grant.name,
            path_text(ledger),
            grant.name
        )
    } else {
        format!("{} has access since {}", grant.name, grant.granted_at)
    })?;
    let follows = daemon_follows(ledger, &grant, true);
    if follows == Some(false) {
        out.text(
            "note: the running daemon has made no key for it yet. A daemon of an older \
             version never does: stop it with the version that started it, then start it \
             with this one",
        )?;
    }
    Ok(Dispatched::done(json!({
        "client": grant,
        "new": new,
        "daemonFollows": follows,
    })))
}

fn revoke(ledger: &Path, name: &str, out: &mut Output) -> Result<Dispatched, CliError> {
    let gone = McpFile::beside_ledger(ledger).revoke(parse_name(name)?)?;
    let follows = daemon_follows(ledger, &gone, false);
    if follows == Some(false) {
        return Ok(Dispatched::failure(
            CliError::new(
                ErrorKind::Config,
                format!(
                    "{} is off the list, but the running daemon still has a key for it. Stop \
                     the daemon with `algopal daemon stop` to end its access",
                    gone.name
                ),
            ),
            EXIT_STATE,
        ));
    }
    out.text(&format!("{} has no access any more", gone.name))?;
    Ok(Dispatched::done(json!({
        "revoked": gone,
        "daemonFollows": follows,
    })))
}

fn parse_name(name: &str) -> Result<McpName, CliError> {
    name.parse()
        .map_err(|error: ap_api::InvalidMcpName| CliError::validation("name", error.to_string()))
}

/// Whether the running daemon has a key for this client now, or none, as `wanted`.
/// `None` without a daemon.
fn daemon_follows(ledger: &Path, grant: &Grant, wanted: bool) -> Option<bool> {
    let endpoint = Endpoint::for_store(ledger);
    if !ipc::is_live(&endpoint) {
        return None;
    }
    let key = endpoint.token_path_for(Client::Mcp(grant.client()));
    let began = Instant::now();
    while key.exists() != wanted {
        if began.elapsed() >= FOLLOW_TIMEOUT {
            // It can have ended meanwhile.
            return ipc::is_live(&endpoint).then_some(false);
        }
        std::thread::sleep(FOLLOW_INTERVAL);
    }
    Some(true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::to_value;

    use super::*;

    /// What a script reads: the names of the fields, and no key.
    #[test]
    fn a_grant_has_a_name_an_actor_and_a_time() {
        let grant = Grant {
            name: "hermes".parse().unwrap(),
            id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(),
            granted_at: "2026-12-24T10:00:00Z".parse().unwrap(),
        };
        let expected = json!({
            "name": "hermes",
            "id": "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "grantedAt": "2026-12-24T10:00:00Z",
        });
        assert_eq!(to_value(&grant).unwrap(), expected);
    }
}
