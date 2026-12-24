//! `algopal mcp ...`: which MCP clients may ask the daemon, and the server through
//! which they ask.
//!
//! An MCP client is a program that a language model controls. The owner lets it in by
//! name (D-197); nobody has access by default, and access is reading only. `mcp clients`
//! changes the list beside the ledger and then waits for the running daemon to follow
//! it, because that is when a client really gets or loses its key. `mcp serve` is what
//! such a program starts; the server itself is the crate `ap-mcp`.

use std::path::Path;
use std::time::{Duration, Instant};

use ap_api::McpName;
use ap_api::ipc::{self, Client, Endpoint};
use ap_config::logging::{LoggingConfig, init_logging};
use ap_config::{AppPaths, load};
use ap_mcp::Server;
use serde_json::json;

use crate::cli::{McpArgs, McpClientsCommand, McpCommand, McpServeArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::ledger::{EXIT_STATE, now_ms, path_text, resolve_store_path};
use super::mcp_file::{Grant, McpFile};

/// What the server logs: its own lines, and what goes wrong elsewhere. The MCP library
/// logs whole messages of the host below that.
const SERVER_LOG: &str = "warn,ap_mcp=info";

/// How long a command waits for the daemon to follow a change, and how often it looks.
/// The daemon looks once a second.
const FOLLOW_TIMEOUT: Duration = Duration::from_secs(5);
const FOLLOW_INTERVAL: Duration = Duration::from_millis(50);

/// Runs the MCP server until the host that started it ends the connection.
///
/// `main` calls this, not [`run`]: an [`Output`] holds the standard output for as long
/// as its command runs, and the server writes its answers there on another thread.
///
/// It needs no daemon to start, because hosts start it at any time. A call then says
/// that there is no daemon.
///
/// # Errors
///
/// Returns a [`CliError`] when the settings switch the server off, when the owner did
/// not let the client in, and when the connection breaks.
pub fn serve(args: &McpServeArgs) -> Result<(), CliError> {
    if args.http.is_some() {
        return Err(CliError::validation(
            "http",
            "MCP over HTTP is planned, not in this build; use --stdio",
        ));
    }
    let name = parse_name("client", &args.client)?;
    if !load(&AppPaths::discover()?)?.mcp.stdio {
        return Err(CliError::validation(
            "mcp.stdio",
            "the MCP server is switched off in the settings",
        ));
    }
    let ledger = resolve_store_path(args.store.as_deref())?;
    let clients = McpFile::beside_ledger(&ledger).read()?;
    let Some(grant) = clients.iter().find(|grant| grant.name == name) else {
        return Err(CliError::validation(
            "client",
            format!(
                "{name} has no access to {}. The owner of this computer lets it in with \
                 `algopal mcp clients grant {name}`",
                path_text(&ledger)
            ),
        ));
    };

    let _logging = init_logging(&LoggingConfig {
        level: SERVER_LOG.to_owned(),
        file_enabled: false,
        ..LoggingConfig::default()
    })
    .map_err(|error| CliError::new(ErrorKind::Config, error.to_string()))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let server = Server::new(Endpoint::for_store(&ledger), grant.client());
    let ended = runtime.block_on(server.run_stdio());
    // A thread that still reads the standard input cannot be stopped. Do not wait for it.
    runtime.shutdown_background();
    ended.map_err(|error| CliError::new(ErrorKind::Output, error.to_string()))
}

/// Run an `mcp clients` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] for a name that cannot be one or that has no access, and
/// when the list cannot be read or written.
pub fn run(args: &McpArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let McpCommand::Clients(clients) = &args.command else {
        return Err(CliError::new(
            ErrorKind::Config,
            "internal: the MCP server is not started here",
        ));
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
    let name = parse_name("name", name)?;
    let (grant, new) = McpFile::beside_ledger(ledger).grant(name, now_ms())?;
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
    let gone = McpFile::beside_ledger(ledger).revoke(parse_name("name", name)?)?;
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

/// The name that was given as `argument`.
fn parse_name(argument: &str, name: &str) -> Result<McpName, CliError> {
    name.parse()
        .map_err(|error: ap_api::InvalidMcpName| CliError::validation(argument, error.to_string()))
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
