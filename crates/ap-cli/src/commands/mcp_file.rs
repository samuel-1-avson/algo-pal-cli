//! The MCP clients that the owner lets in, for one ledger (D-197).
//!
//! The list lies beside the ledger, `<ledger file name>.mcp-clients.json`. It holds
//! names, no keys: a running daemon makes a key for each name on it, see
//! [`ap_api::ipc`]. Only `algopal mcp clients` changes it. The daemon reads it when it
//! starts and once a second after that ([`Follower`]), so a change needs no restart.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ap_api::ipc::McpKeys;
use ap_api::{McpClient, McpName};
use ap_core::ClientId;
use ap_core::enums::Actor;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::error::CliError;

use super::ledger::path_text;
use super::side_file::{self, COMMAND_PATIENCE};

/// The version of the document that this build writes.
const VERSION: u32 = 1;

/// Appended to the ledger's file name for the document.
const FILE_SUFFIX: &str = ".mcp-clients.json";

/// How many clients can have access to one ledger at once.
const MAX_CLIENTS: usize = 16;

/// How often a daemon tries to read the list before it shuts everybody out, and the
/// wait between. Another program that has the file open can block it for a moment.
const READS: u32 = 5;
const READ_WAIT: Duration = Duration::from_millis(50);

/// An MCP client that the owner let in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Grant {
    pub(super) name: McpName,
    /// The actor that its requests are recorded as.
    pub(super) id: ClientId,
    pub(super) granted_at: Timestamp,
}

impl Grant {
    pub(super) const fn client(&self) -> McpClient {
        McpClient {
            name: self.name,
            id: self.id,
        }
    }
}

/// The document, sorted by name.
#[derive(Debug, Serialize, Deserialize)]
struct Document {
    version: u32,
    clients: Vec<Grant>,
}

/// The list of one ledger. The first client makes the file.
#[derive(Debug, Clone)]
pub(super) struct McpFile {
    path: PathBuf,
}

impl McpFile {
    /// The list of the ledger at `ledger`.
    pub(super) fn beside_ledger(ledger: &Path) -> Self {
        Self {
            path: side_file::beside(ledger, FILE_SUFFIX),
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Who has access, sorted by name. This writes nothing and does not wait.
    ///
    /// # Errors
    ///
    /// Returns a [`CliError`] when the file cannot be read or understood.
    pub(super) fn read(&self) -> Result<Vec<Grant>, CliError> {
        let document: Option<Document> = side_file::read_document(&self.path, VERSION)?;
        let mut clients = document.map(|it| it.clients).unwrap_or_default();
        clients.sort_by_key(|grant| grant.name);
        // Which of the two would the key be of?
        if let Some(twice) = clients.windows(2).find(|two| two[0].name == two[1].name) {
            return Err(side_file::config_error(format!(
                "{} is not valid: it has {} twice",
                path_text(&self.path),
                twice[0].name
            )));
        }
        Ok(clients)
    }

    /// Lets `name` in. Returns its grant, and whether that is new.
    ///
    /// # Errors
    ///
    /// Returns a [`CliError`] when too many clients have access, or when the file cannot
    /// be locked, read or written.
    pub(super) fn grant(&self, name: McpName, now: Timestamp) -> Result<(Grant, bool), CliError> {
        let (_lock, mut clients) = self.change()?;
        if let Some(grant) = clients.iter().find(|grant| grant.name == name) {
            return Ok((grant.clone(), false));
        }
        if clients.len() >= MAX_CLIENTS {
            return Err(CliError::validation(
                "name",
                format!("at most {MAX_CLIENTS} MCP clients can have access; revoke one first"),
            ));
        }
        let grant = Grant {
            name,
            id: ClientId::from_ulid(ulid::Ulid::new()),
            granted_at: now,
        };
        clients.push(grant.clone());
        self.save(clients)?;
        Ok((grant, true))
    }

    /// Shuts `name` out, and returns the grant that it had.
    ///
    /// # Errors
    ///
    /// Returns a [`CliError`] when it has no access, or when the file cannot be locked,
    /// read or written.
    pub(super) fn revoke(&self, name: McpName) -> Result<Grant, CliError> {
        let (_lock, mut clients) = self.change()?;
        let Some(index) = clients.iter().position(|grant| grant.name == name) else {
            return Err(CliError::validation(
                "name",
                format!("no MCP client `{name}` has access"),
            ));
        };
        let gone = clients.remove(index);
        self.save(clients)?;
        Ok(gone)
    }

    /// The list, and the lock that keeps others from changing it meanwhile.
    fn change(&self) -> Result<(File, Vec<Grant>), CliError> {
        let lock = side_file::lock(&self.path, COMMAND_PATIENCE)?
            .ok_or_else(|| side_file::busy(&self.path))?;
        Ok((lock, self.read()?))
    }

    fn save(&self, mut clients: Vec<Grant>) -> Result<(), CliError> {
        clients.sort_by_key(|grant| grant.name);
        let document = Document {
            version: VERSION,
            clients,
        };
        side_file::replace(&self.path, &document)
    }
}

/// Keeps the keys of a running daemon in step with the list of its ledger.
#[derive(Debug)]
pub(super) struct Follower {
    file: McpFile,
    keys: McpKeys,
    /// Who has a key, or why nobody has.
    now: Result<Vec<McpClient>, String>,
}

impl Follower {
    /// For the daemon that owns `ledger` and gives out `keys`. Nobody has one yet.
    pub(super) fn new(ledger: &Path, keys: McpKeys) -> Self {
        Self {
            file: McpFile::beside_ledger(ledger),
            keys,
            now: Ok(Vec::new()),
        }
    }

    /// Lets in and shuts out who is new and who is gone since the last look. A list that
    /// cannot be read lets nobody in: it can be the one that shuts somebody out.
    pub(super) fn look(&mut self) {
        let next = self.read();
        if next == self.now {
            return;
        }
        let (before, after) = (
            self.now.as_deref().unwrap_or_default(),
            next.as_deref().unwrap_or_default(),
        );
        self.keys.set(after);
        for client in before.iter().filter(|client| !after.contains(client)) {
            let actor = Actor::Mcp(client.id);
            tracing::info!(mcp_client = %client.name, %actor, "mcp client shut out");
        }
        for client in after.iter().filter(|client| !before.contains(client)) {
            let actor = Actor::Mcp(client.id);
            tracing::info!(mcp_client = %client.name, %actor, "mcp client let in");
        }
        if let Err(reason) = &next {
            tracing::error!(%reason, "the list of MCP clients cannot be read; nobody is let in");
        }
        self.now = next;
    }

    fn read(&self) -> Result<Vec<McpClient>, String> {
        let mut attempt = 1;
        loop {
            match self.file.read() {
                Ok(clients) => return Ok(clients.iter().map(Grant::client).collect()),
                Err(_) if attempt < READS => std::thread::sleep(READ_WAIT),
                Err(error) => return Err(error.to_string()),
            }
            attempt += 1;
        }
    }
}
