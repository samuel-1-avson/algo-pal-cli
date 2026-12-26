//! JSON-RPC 2.0 over a local endpoint (`TARGET_ARCHITECTURE` §10.1).
//!
//! # Framing
//!
//! One JSON object per line. A connection may carry any number of
//! request-response pairs, answered in order. Requests run one at a time per
//! connection, so a client that needs parallel work opens more connections.
//! Every request object carries an `auth` member holding the endpoint's token
//! (see below) and a `schema_version` member holding [`IPC_SCHEMA_VERSION`].
//!
//! # Schema contract
//!
//! IPC v1 is frozen. A request envelope has exactly `jsonrpc`,
//! `schema_version`, `id`, `method`, `params` and `auth`; a response envelope
//! has exactly `jsonrpc`, `schema_version`, `id` and one of `result` or
//! `error`. Unknown members are refused. Frames without a `schema_version`, as
//! version 0.1.0 sends them, are accepted up to version 0.2 and logged as a
//! deprecated `ipc.schema_mismatch` (D-194); any other `schema_version` is
//! refused and logged as `ipc.schema_mismatch`. That is about the form of a
//! message only: with or without a version, it needs a valid key. Golden
//! fixtures live in `tests/golden/` and are checked by
//! `tests/contract_goldens.rs`; `tests/peers.rs` covers older programs.
//!
//! # Endpoint
//!
//! The endpoint belongs to one ledger store: [`Endpoint::for_store`] derives it
//! from the store path, so two stores never share one. On Unix it is a domain
//! socket in the per-user runtime or temp directory. On Windows it is a named
//! pipe.
//!
//! # Security model
//!
//! The transport is local-only, owner-only, and carries a shared secret.
//!
//! - **Unix.** The socket is bound with mode `0600`, and after `accept` the
//!   server compares the connection's peer uid (`UnixStream::peer_cred`)
//!   with the uid of the socket file; a mismatch is dropped before a byte is
//!   read.
//! - **Windows.** Every pipe instance rejects remote (SMB) clients, and the
//!   first instance also sets `first_pipe_instance` so no other process can
//!   preempt the name.
//! - **Keys.** [`bind`] removes any token files left by an earlier daemon,
//!   generates one 32-hex-character key per [`Client`] from OS-seeded entropy,
//!   publishes each atomically at [`Endpoint::token_path_for`] before the
//!   endpoint can be connected, and removes them when the [`Listener`] is
//!   dropped. Every request object must carry one as `auth`; a missing or
//!   unknown value is refused with [`UNAUTHORIZED`] and the connection is
//!   closed. The key tells the [`Handler`] which client called (AP-023).
//!   [`call`] and [`call_blocking`] present the command line's key; [`call_as`]
//!   presents its client's own. No call ever presents another client's key: a
//!   key that stays missing or refused fails closed (D-193). The daemon keeps
//!   the files in order while it runs, so a call waits a moment for its key.
//!   Keys are never logged or included in error messages.
//! - **MCP clients.** They have no key when a daemon starts. [`McpKeys::set`]
//!   gives one to each client that the owner let in, and takes it away from
//!   every other. A key that is taken away is void at once, without the grace
//!   period of a rotation (D-197).
//! - **Limits.** [`Limits`] bounds a request line, the time a connection has
//!   to send a request with a valid key, and the connections served at once.
//!   A longer line is refused with [`INVALID_REQUEST`] before it ends and
//!   logged as `ipc.frame_rejected_oversize`; the connection closes at once,
//!   even before a key has been presented, and no buffer grows past the limit.
//!   A slow connection is closed, and one too many is answered with [`BUSY`].
//!
//! Not covered: the Windows pipe keeps the default security descriptor (owner,
//! administrators, SYSTEM) because a descriptor limited to the current user
//! needs `SECURITY_ATTRIBUTES` and this crate forbids `unsafe`. A process
//! running as the same user, or an administrator, can read any key file and
//! connect as that client. The keys separate users, prevent accidental
//! connections and tell honest clients apart; they do not defend against a
//! compromised session of the same account. A crash leaves stale key files;
//! the next [`bind`] removes them before publishing fresh keys atomically.
//!
//! # Error codes
//!
//! A frame `serde_json` cannot parse gets [`PARSE_ERROR`]. A parsed frame that
//! is not an object, has an unknown envelope field, whose `jsonrpc` is not
//! `"2.0"`, whose `schema_version` is neither [`IPC_SCHEMA_VERSION`] nor
//! absent (see above), whose `id` is absent, or whose
//! `method` is not a string gets [`INVALID_REQUEST`]. A request without the
//! right `auth` token gets [`UNAUTHORIZED`]. Method dispatch then answers with
//! [`INVALID_PARAMS`], [`METHOD_NOT_FOUND`], [`DOMAIN_ERROR`], or
//! [`INTERNAL_ERROR`] (a handler panic). `-32000..=-32099` is reserved for the
//! daemon: `-32000` is [`DOMAIN_ERROR`], `-32001` [`UNAUTHORIZED`], `-32002`
//! [`FORBIDDEN`] (the caller's tier does not allow the method), `-32003`
//! [`BUSY`] and `-32004` [`RATE_LIMITED`] (the caller sent too many requests;
//! the error object then carries `data` with `retry_after_ms`, added by D-208;
//! every other error leaves `data` out).
//!
//! # Ownership
//!
//! [`bind`] claims the endpoint and fails when another server holds it. A daemon
//! binds before it opens the ledger, so a CLI that probes with [`is_live`] sees
//! the claim before the daemon writes anything.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::task::Poll;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

pub use crate::access::{Client, McpClient, McpName};

/// The JSON-RPC protocol version every frame carries.
pub const JSONRPC_VERSION: &str = "2.0";

/// The IPC schema version every request and response envelope carries.
pub const IPC_SCHEMA_VERSION: &str = "1.0";

/// The envelope member that carries [`IPC_SCHEMA_VERSION`].
pub const IPC_SCHEMA_FIELD: &str = "schema_version";

/// Parse error: the frame is not JSON (JSON-RPC 2.0 standard code).
pub const PARSE_ERROR: i64 = -32700;

/// Invalid request: the frame is JSON but not a JSON-RPC 2.0 request object
/// (JSON-RPC 2.0 standard code).
pub const INVALID_REQUEST: i64 = -32600;

/// Method not found (JSON-RPC 2.0 standard code).
pub const METHOD_NOT_FOUND: i64 = -32601;

/// Invalid method parameters (JSON-RPC 2.0 standard code).
pub const INVALID_PARAMS: i64 = -32602;

/// Internal error: the handler panicked (JSON-RPC 2.0 standard code).
pub const INTERNAL_ERROR: i64 = -32603;

/// A refusal or failure from the server's domain (implementation-defined).
pub const DOMAIN_ERROR: i64 = -32000;

/// The request did not carry the endpoint's `auth` token.
///
/// `-32000..=-32099` is reserved for implementation-defined server errors; the
/// daemon uses `-32000` for [`DOMAIN_ERROR`] and `-32001` here.
pub const UNAUTHORIZED: i64 = -32001;

/// The caller is known, and its tier does not allow the method (AP-023).
pub const FORBIDDEN: i64 = -32002;

/// The server already serves as many connections as it allows (AP-023).
pub const BUSY: i64 = -32003;

/// The caller sent too many requests and must wait (`M-03`). The error's `data`
/// carries `retry_after_ms`.
pub const RATE_LIMITED: i64 = -32004;

/// Windows `ERROR_PIPE_BUSY`: every instance of the pipe is serving a client.
#[cfg(windows)]
const PIPE_BUSY: i32 = 231;

/// A JSON-RPC error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    /// Numeric code; see the constants in this module.
    pub code: i64,
    /// Human-readable message. Carries no secret material.
    pub message: String,
    /// Structured details of a refusal, such as `{ "retry_after_ms": 850 }` of
    /// [`RATE_LIMITED`]. Left out of the frame when it is `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    /// Builds an error object.
    #[must_use]
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// The frame was not JSON.
    #[must_use]
    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::new(PARSE_ERROR, message)
    }

    /// The frame is JSON but not a valid request object.
    #[must_use]
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(INVALID_REQUEST, message)
    }

    /// The method is not served by this endpoint.
    #[must_use]
    pub fn method_not_found(method: &str) -> Self {
        Self::new(METHOD_NOT_FOUND, format!("method not found: {method}"))
    }

    /// The parameters do not fit the method.
    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    /// The request did not carry the endpoint's token.
    #[must_use]
    pub fn unauthorized() -> Self {
        Self::new(UNAUTHORIZED, "the request did not carry a valid auth token")
    }

    /// `caller` may not call `method`.
    #[must_use]
    pub fn forbidden(caller: Client, method: &str) -> Self {
        Self::new(
            FORBIDDEN,
            format!(
                "this {method} request is beyond the key of the {}, which allows {}",
                caller_words(caller),
                caller.tier().scope()
            ),
        )
    }

    /// The server already serves `max_connections` connections.
    #[must_use]
    pub fn busy(max_connections: usize) -> Self {
        Self::new(
            BUSY,
            format!(
                "the daemon is already serving {max_connections} connections, its most; \
                 try again shortly"
            ),
        )
    }

    /// The server refused or failed the call in its domain.
    #[must_use]
    pub fn domain(message: impl Into<String>) -> Self {
        Self::new(DOMAIN_ERROR, message)
    }

    /// The caller sent too many requests; `retry_after_ms` says how long to wait.
    #[must_use]
    pub fn rate_limited(retry_after_ms: u64) -> Self {
        Self {
            code: RATE_LIMITED,
            message: format!("the client sent too many requests; try again in {retry_after_ms} ms"),
            data: Some(json!({ "retry_after_ms": retry_after_ms })),
        }
    }

    /// How long [`RATE_LIMITED`] asks the caller to wait, if the frame carries it.
    #[must_use]
    pub fn retry_after_ms(&self) -> Option<u64> {
        self.data.as_ref()?.get("retry_after_ms")?.as_u64()
    }

    /// The server itself failed, for example a panicking handler.
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
    }
}

/// How a refusal names a client.
fn caller_words(caller: Client) -> String {
    match caller {
        Client::CommandLine => "command line".to_owned(),
        Client::App => "terminal app".to_owned(),
        Client::Mcp(client) => format!("MCP client {}", client.name),
    }
}

/// Failures of the transport itself, or a call the server answered with an
/// error.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum IpcError {
    /// No daemon answers on the endpoint.
    #[error("no daemon is listening on {endpoint}")]
    NotRunning {
        /// The endpoint that was tried.
        endpoint: String,
    },
    /// The client has no key of its own for this daemon, so nothing was sent.
    #[error("{message}")]
    NoKey {
        /// The client that called.
        client: Client,
        /// What is missing, and what a person can do about it.
        message: String,
    },
    /// The socket or pipe failed.
    #[error("ipc i/o failed: {message}")]
    Io {
        /// A sanitized description of the failure.
        message: String,
    },
    /// A frame was not a JSON-RPC response.
    #[error("malformed response: {message}")]
    Protocol {
        /// What was wrong with the frame.
        message: String,
    },
    /// The connection closed before a response arrived.
    #[error("the connection closed before a response arrived")]
    Closed,
    /// The server answered with an error object.
    #[error("{}", .0.message)]
    Rpc(RpcError),
}

impl From<std::io::Error> for IpcError {
    fn from(error: std::io::Error) -> Self {
        Self::Io {
            message: error.to_string(),
        }
    }
}

/// Where a daemon listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    raw: String,
}

/// The spelling the endpoint name hashes.
///
/// The same file reached as `C:/data/ledger.sqlite`, `C:\data\ledger.sqlite`
/// or through a relative path must name the same daemon, so the path is
/// canonicalized first; Windows is case-insensitive, so it is also folded. A
/// store that does not exist yet is resolved through its parent, which the
/// caller has already created.
fn store_key(store: &Path) -> String {
    let resolved = store.canonicalize().or_else(|_| {
        let parent = store
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        Ok::<std::path::PathBuf, std::io::Error>(
            parent.canonicalize()?.join(
                store
                    .file_name()
                    .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?,
            ),
        )
    });
    let path = resolved.unwrap_or_else(|_| store.to_path_buf());
    let key = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        key.to_ascii_lowercase()
    } else {
        key
    }
}

impl Endpoint {
    /// The endpoint for the ledger at `store`.
    ///
    /// The name hashes the full store path, so two stores get two endpoints. On
    /// Unix the socket lives in the per-user runtime directory, or the temporary
    /// directory, not beside the store: a socket path is capped at about 104
    /// bytes on macOS, and a store path under the data directory can exceed that.
    /// A runtime directory that is too long itself is passed over.
    #[must_use]
    pub fn for_store(store: &Path) -> Self {
        let key = format!("{:016x}", fnv1a(&store_key(store)));
        if cfg!(windows) {
            Self {
                raw: format!(r"\\.\pipe\algopal-{key}"),
            }
        } else {
            Self {
                raw: socket_path(&socket_dirs(), &format!("algopal-{key}.sock"))
                    .to_string_lossy()
                    .into_owned(),
            }
        }
    }

    /// The raw spelling, for messages and for the platform binding.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// The authentication file that guards this endpoint.
    ///
    /// On Unix it is the endpoint's path string with `.token` appended, so the
    /// file sits beside the socket. On Windows it is the pipe name's last
    /// segment and `.token` under the per-user runtime directory
    /// `%LOCALAPPDATA%\algopal\run`, not `%TEMP%`, so temp cleaners and reboots
    /// do not take the key away. [`bind`] writes the file before the endpoint
    /// can be connected, and [`call`] reads it automatically.
    #[must_use]
    pub fn token_path(&self) -> PathBuf {
        #[cfg(unix)]
        {
            PathBuf::from(format!("{}.token", self.raw))
        }
        #[cfg(windows)]
        {
            let stem = self.raw.rsplit('\\').next().unwrap_or(self.raw.as_str());
            token_dir().join(format!("{stem}.token"))
        }
    }

    /// What the names of all key files of this endpoint begin with.
    fn token_stem(&self) -> String {
        let shared = self.token_path();
        let stem = shared.file_stem().unwrap_or_default();
        stem.to_string_lossy().into_owned()
    }

    /// The file whose existence asks a running daemon to rotate its keys.
    #[must_use]
    pub fn rotate_request_path(&self) -> PathBuf {
        let shared = self.token_path();
        let mut name = shared.file_name().map_or_else(
            || std::ffi::OsString::from("token"),
            std::ffi::OsStr::to_os_string,
        );
        name.push(".rotate");
        shared.with_file_name(name)
    }

    /// The key file of one client.
    ///
    /// The command line's is [`Endpoint::token_path`], the only file there was
    /// before keys were issued per client. A program from then that reads it is
    /// taken for the command line, whatever it is; the daemon cannot tell. The
    /// others sit beside it: the app's ends in `.app.token`, and that of an MCP
    /// client in `.mcp-<name>.token`.
    #[must_use]
    pub fn token_path_for(&self, client: Client) -> PathBuf {
        let shared = self.token_path();
        match client {
            Client::CommandLine => shared,
            Client::App => shared.with_extension("app.token"),
            Client::Mcp(client) => shared.with_extension(format!("mcp-{}.token", client.name)),
        }
    }

    /// The endpoint in the same place whose key files begin with `stem`.
    fn beside(&self, stem: &str) -> Self {
        let place = self.raw.strip_suffix(&self.token_stem());
        Self {
            raw: format!("{}{stem}", place.unwrap_or_default()),
        }
    }

    /// The socket path on Unix.
    #[cfg(unix)]
    fn path(&self) -> PathBuf {
        PathBuf::from(&self.raw)
    }
}

/// The durable per-user runtime directory for Windows endpoint keys.
///
/// `%LOCALAPPDATA%` carries the user profile's inherited ACL (the signed-in
/// user, SYSTEM and Administrators), unlike `%TEMP%`, which cleanup tools and
/// storage policies may empty while a daemon is running. Tests and unusual
/// environments without it fall back to `%USERPROFILE%\AppData\Local`.
#[cfg(windows)]
fn token_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|dir| !dir.is_empty())
                .map(|home| PathBuf::from(home).join("AppData").join("Local"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("algopal").join("run")
}

/// The longest socket path that every Unix takes: macOS has room for 104 bytes,
/// and the last one is a zero. Linux takes four more.
const MAX_SOCKET_PATH: usize = 103;

/// The directories for Unix sockets, best first: `$XDG_RUNTIME_DIR` when the
/// system sets one (per user, mode `0700`), the temporary directory (per user on
/// macOS), and the one temporary directory that is short everywhere.
fn socket_dirs() -> Vec<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .chain([std::env::temp_dir(), PathBuf::from("/tmp")])
        .collect()
}

/// Where the socket `name` goes: in the first of `dirs` where its path is short
/// enough. Without one, in the first, so that the system's refusal names it.
fn socket_path(dirs: &[PathBuf], name: &str) -> PathBuf {
    dirs.iter()
        .map(|dir| dir.join(name))
        .find(|path| path.as_os_str().len() <= MAX_SOCKET_PATH)
        .unwrap_or_else(|| {
            dirs.first()
                .map_or_else(|| name.into(), |dir| dir.join(name))
        })
}

/// 64-bit FNV-1a, enough to tell store paths apart in an endpoint name. It is the same
/// in every build and on every system, and it is no protection: anybody can compute it.
#[must_use]
pub fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// The shared secret a server publishes and a client presents.
///
/// `Debug` never prints the secret itself, so a stray log line cannot leak it.
#[derive(Clone)]
struct Proof(Arc<str>);

impl Proof {
    /// A fresh 32-hex-character value derived from OS-seeded hashers.
    fn generate() -> Self {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};

        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let pid = u64::from(std::process::id());
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);

        // `RandomState` is seeded from OS entropy and bumped per instance, so
        // two instances over distinct inputs yield two independent values.
        let mut first = RandomState::new().build_hasher();
        first.write_u128(nanos);
        first.write_u64(pid);
        first.write_u64(counter);
        let mut second = RandomState::new().build_hasher();
        second.write_u64(counter);
        second.write_u64(pid);
        second.write_u128(nanos);

        Self(format!("{:016x}{:016x}", first.finish(), second.finish()).into())
    }

    /// The secret itself, for the auth file and the server-side comparison.
    fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Proof {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Proof(<redacted>)")
    }
}

/// How long a rotated-away key is still accepted so live callers can drain.
pub const AUTH_ROTATION_GRACE: Duration = Duration::from_secs(30);

/// How often a running daemon checks for a rotation request.
const ROTATION_POLL: Duration = Duration::from_millis(50);

/// How often a running daemon checks that its files still hold its keys.
const TOKEN_SELF_HEAL_INTERVAL: Duration = Duration::from_secs(1);

type ProofSet = Arc<[(Client, Proof)]>;
type PreviousKeys = (ProofSet, Instant);

/// The current and previous key sets a listener accepts.
///
/// `previous` carries the instant after which the old keys are refused. Both
/// sets are kept under one lock, so identifying a caller cannot see a half
/// swapped pair.
#[derive(Debug)]
struct KeyState {
    /// Has the owner's keys as long as the listener is there, and nothing after.
    current: ProofSet,
    previous: Option<PreviousKeys>,
}

/// One key per client (AP-023), with bounded rotation (P-00a).
///
/// Whoever writes or removes a key file holds the lock, so the files and the keys
/// change together, and no file is written once [`Keys::withdraw`] is done.
#[derive(Debug, Clone)]
struct Keys(Arc<RwLock<KeyState>>);

impl Keys {
    /// Keys for the owner's own programs.
    fn generate() -> Self {
        let owners = Client::OWNERS.map(|client| (client, Proof::generate()));
        Self(Arc::new(RwLock::new(KeyState {
            current: Arc::new(owners),
            previous: None,
        })))
    }

    fn read(&self) -> RwLockReadGuard<'_, KeyState> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, KeyState> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes every key to its file, before the endpoint can be connected. The
    /// files are there until the returned guard is dropped.
    fn publish(&self, endpoint: &Endpoint) -> Result<Published, IpcError> {
        cleanup_stale_tokens(endpoint)?;
        let published = Published {
            endpoint: endpoint.clone(),
            keys: self.clone(),
        };
        let current = Arc::clone(&self.read().current);
        for (client, proof) in current.iter() {
            write_token(&endpoint.token_path_for(*client), proof.expose())?;
        }
        Ok(published)
    }

    /// Ends every key and removes its file.
    fn withdraw(&self, endpoint: &Endpoint) {
        let mut state = self.write();
        state.previous = None;
        for (client, _) in std::mem::take(&mut state.current).iter() {
            remove_key_file(endpoint, *client);
        }
    }

    /// Replaces every key and its file, and keeps the old set for the grace
    /// period.
    ///
    /// A client that reads a new file at once is not refused: its request waits
    /// until the daemon knows the new keys. When a file cannot be written, the
    /// old keys stay. The new ones, some of which are on disk by then, are
    /// accepted for the grace period, and [`Self::repair_files`] writes the old
    /// ones back.
    fn rotate(&self, endpoint: &Endpoint) -> Result<(), IpcError> {
        let mut state = self.write();
        let old = Arc::clone(&state.current);
        let fresh: ProofSet = old
            .iter()
            .map(|(client, _)| (*client, Proof::generate()))
            .collect();
        let written = fresh.iter().try_for_each(|(client, proof)| {
            write_token(&endpoint.token_path_for(*client), proof.expose())
        });
        let (current, previous) = if written.is_ok() {
            (fresh, old)
        } else {
            (old, fresh)
        };
        state.current = current;
        state.previous = Some((previous, Instant::now() + AUTH_ROTATION_GRACE));
        written
    }

    /// Gives each of `clients` a key and takes every other MCP client's away.
    fn set_mcp(&self, endpoint: &Endpoint, clients: &[McpClient]) {
        let mut state = self.write();
        let known = |client: &Client| state.current.iter().any(|(it, _)| it == client);
        let stays = |client: Client| match client {
            Client::Mcp(client) => clients.contains(&client),
            Client::CommandLine | Client::App => true,
        };
        let gone: Vec<Client> = state
            .current
            .iter()
            .map(|(client, _)| *client)
            .filter(|client| !stays(*client))
            .collect();
        let new: Vec<(Client, Proof)> = clients
            .iter()
            .map(|client| Client::Mcp(*client))
            .filter(|client| !known(client))
            .map(|client| (client, Proof::generate()))
            .collect();
        let served = !state.current.is_empty();
        if !served || (gone.is_empty() && new.is_empty()) {
            return;
        }
        // First, because a name that is let in again has the same file.
        for client in gone {
            remove_key_file(endpoint, client);
        }
        for (client, proof) in &new {
            let path = endpoint.token_path_for(*client);
            // `repair_files` tries again.
            if let Err(error) = write_token(&path, proof.expose()) {
                log_unwritten(&client.to_string(), &path, &error);
            }
        }
        let remaining = |keys: &ProofSet| -> Vec<(Client, Proof)> {
            keys.iter()
                .filter(|(client, _)| stays(*client))
                .cloned()
                .collect()
        };
        let current = remaining(&state.current).into_iter().chain(new).collect();
        if let Some((previous, _)) = &mut state.previous {
            *previous = remaining(previous).into();
        }
        state.current = current;
    }

    /// Repairs any key file that does not hold its client's current key while
    /// the listener is running: removed, emptied or overwritten. The existing
    /// in-memory key is written again, so clients that already read it are not
    /// locked out and the next caller recovers without restarting the daemon. A
    /// write failure is logged and retried on the next check; it never takes
    /// down the serving loop.
    fn repair_files(&self, endpoint: &Endpoint) {
        for (client, proof) in self.read().current.iter() {
            let path = endpoint.token_path_for(*client);
            let right = std::fs::read_to_string(&path).is_ok_and(|key| key == proof.expose());
            if right {
                continue;
            }
            let client = client.to_string();
            match write_token(&path, proof.expose()) {
                Ok(()) => log_token_event("WARN", "ipc.token_republished", &client, &path, None),
                Err(error) => log_unwritten(&client, &path, &error),
            }
        }
    }

    /// Drops the previous key set once its grace period has passed.
    fn expire_previous(&self) {
        let mut state = self.write();
        if state
            .previous
            .as_ref()
            .is_some_and(|(_, deadline)| Instant::now() >= *deadline)
        {
            state.previous = None;
        }
    }

    /// The client whose key `presented` is. Every key is compared in full, so
    /// the time taken does not tell which one came close. A previous key is
    /// accepted only until its rotation grace period ends.
    fn identify(&self, presented: &str) -> Option<Client> {
        let state = self.read();
        if let Some(client) = identify_in(&state.current, presented) {
            return Some(client);
        }
        let (previous, deadline) = state.previous.as_ref()?;
        if Instant::now() >= *deadline {
            return None;
        }
        identify_in(previous, presented)
    }
}

/// The keys of a listener are on disk. Dropping this ends them.
#[derive(Debug)]
struct Published {
    endpoint: Endpoint,
    keys: Keys,
}

impl Drop for Published {
    fn drop(&mut self) {
        self.keys.withdraw(&self.endpoint);
    }
}

/// Finds `presented` in one immutable key set, comparing every entry in full.
fn identify_in(keys: &[(Client, Proof)], presented: &str) -> Option<Client> {
    let mut found = None;
    for (client, proof) in keys {
        if proof_matches(presented, proof.expose()) && found.is_none() {
            found = Some(*client);
        }
    }
    found
}

/// Asks the daemon serving `endpoint` to rotate its keys and waits until both
/// token files carry a fresh value.
///
/// The request is only a marker file, so no secret crosses the wire. The daemon
/// replaces the token files atomically and accepts the previous keys for
/// [`AUTH_ROTATION_GRACE`], letting calls already in flight finish before they
/// are refused.
///
/// Only the command line asks for this, so it needs the command line's key and
/// waits for it as a call does.
///
/// # Errors
///
/// [`IpcError::NotRunning`] when nothing serves `endpoint`, [`IpcError::NoKey`]
/// when the daemon there keeps no key where this version looks for it, and
/// [`IpcError::Io`] when the request cannot be published or the daemon does not
/// rotate before the client gives up.
pub async fn request_rotation(endpoint: &Endpoint) -> Result<(), IpcError> {
    if !is_live(endpoint) {
        return Err(IpcError::NotRunning {
            endpoint: endpoint.as_str().to_owned(),
        });
    }
    let until = Instant::now() + KEY_WAIT;
    while let Err(error) = read_key(endpoint, Client::CommandLine) {
        if Instant::now() >= until {
            return Err(error);
        }
        tokio::time::sleep(KEY_POLL).await;
    }
    let before: Vec<Option<Vec<u8>>> = Client::OWNERS
        .iter()
        .map(|client| std::fs::read(endpoint.token_path_for(*client)).ok())
        .collect();
    let marker = endpoint.rotate_request_path();
    write_token(&marker, "rotate")?;

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rotated = Client::OWNERS.iter().enumerate().all(|(index, client)| {
            std::fs::read(endpoint.token_path_for(*client))
                .ok()
                .filter(|bytes| !bytes.is_empty())
                .is_some_and(|bytes| before[index].as_deref() != Some(bytes.as_slice()))
        });
        if rotated && !marker.exists() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = std::fs::remove_file(&marker);
            return Err(IpcError::Io {
                message: format!(
                    "the daemon serving {} did not rotate its keys in time. {KEY_ADVICE}",
                    endpoint.as_str()
                ),
            });
        }
        tokio::time::sleep(ROTATION_POLL).await;
    }
}

/// Watches for the rotation marker while a listener serves and applies a
/// rotation when it appears. It also repairs any key file that is lost or
/// changed while the daemon runs, so the process cannot stay alive but
/// unreachable when a temp cleaner or an operator touches a key. Runs until its
/// [`Watcher`] is dropped.
async fn watch_auth_rotation(endpoint: Endpoint, keys: Keys) {
    let marker = endpoint.rotate_request_path();
    let mut next_token_check = Instant::now();
    loop {
        tokio::time::sleep(ROTATION_POLL).await;
        if marker.exists() {
            match keys.rotate(&endpoint) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&marker);
                    eprintln!(
                        "{}",
                        json!({
                            "level": "INFO",
                            "event": "security.auth_rotated",
                            "path": endpoint.as_str(),
                        })
                    );
                }
                Err(error) => {
                    let _ = std::fs::remove_file(&marker);
                    eprintln!(
                        "{}",
                        json!({
                            "level": "ERROR",
                            "event": "security.auth_rotation_failed",
                            "path": endpoint.as_str(),
                            "error": error.to_string(),
                        })
                    );
                }
            }
        } else {
            keys.expire_previous();
        }
        if Instant::now() >= next_token_check {
            next_token_check = Instant::now() + TOKEN_SELF_HEAL_INTERVAL;
            keys.repair_files(&endpoint);
        }
    }
}

/// The task that runs [`watch_auth_rotation`]. It ends when this is dropped, also
/// when nobody waits for the listener any more.
struct Watcher(tokio::task::JoinHandle<()>);

impl Watcher {
    fn start(endpoint: &Endpoint, keys: &Keys) -> Self {
        let watch = watch_auth_rotation(endpoint.clone(), keys.clone());
        Self(tokio::spawn(watch))
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One of the connections a listener serves at once; it frees its place when dropped.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    /// Takes a place among `max`, or `None` when all are taken.
    fn take(active: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        active
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                (count < max).then_some(count + 1)
            })
            .ok()
            .map(|_| Self(Arc::clone(active)))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Removes the key file of a client whose key has ended. A failure is logged: the
/// key is void all the same.
fn remove_key_file(endpoint: &Endpoint, client: Client) {
    let path = endpoint.token_path_for(client);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => log_token_event(
            "ERROR",
            "ipc.token_cleanup_failed",
            &client.to_string(),
            &path,
            Some(&error),
        ),
    }
}

/// Removes token files left by an earlier daemon before fresh keys are
/// written. A file that cannot be removed fails the bind instead of being
/// published over: it may still authorize a caller or shadow the fresh key.
/// A missing file is normal and ignored.
fn cleanup_stale_tokens(endpoint: &Endpoint) -> Result<(), IpcError> {
    let owners = Client::OWNERS.map(|client| (client.to_string(), endpoint.token_path_for(client)));
    let mine = endpoint.token_stem();
    let left = client_key_files(endpoint)
        .into_iter()
        .filter(|file| file.stem == mine && file.client != "app")
        .map(|file| (file.client, file.path));
    for (client, path) in owners.into_iter().chain(left) {
        match std::fs::remove_file(&path) {
            Ok(()) => {
                log_token_event("WARN", "ipc.stale_token_removed", &client, &path, None);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                log_token_event(
                    "ERROR",
                    "ipc.stale_token_cleanup_failed",
                    &client,
                    &path,
                    Some(&error),
                );
                return Err(token_file_error(&path, &error));
            }
        }
    }
    Ok(())
}

/// A key file of the app or of an MCP client, whichever daemon it is of.
struct ClientKeyFile {
    path: PathBuf,
    /// What the names of all key files of its daemon begin with.
    stem: String,
    /// `app` or `mcp:<name>`.
    client: String,
}

impl ClientKeyFile {
    /// The file at `path`, when its name is that of such a file.
    fn named(path: PathBuf) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        let (stem, client) = name.strip_suffix(".token")?.rsplit_once('.')?;
        let client = match client.strip_prefix("mcp-") {
            Some(name) => format!("mcp:{name}"),
            None if client == "app" => client.to_owned(),
            None => return None,
        };
        let stem = stem.to_owned();
        Some(Self { path, stem, client })
    }
}

/// The key files of the app and of MCP clients beside this endpoint's own, sorted.
/// The command line's are not among them.
fn client_key_files(endpoint: &Endpoint) -> Vec<ClientKeyFile> {
    let folder = endpoint.token_path().parent().map(Path::to_path_buf);
    let mut found: Vec<_> = folder
        .and_then(|folder| std::fs::read_dir(folder).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| ClientKeyFile::named(entry.path()))
        .collect();
    found.sort_by(|left, right| left.path.cmp(&right.path));
    found
}

/// Writes the auth file atomically: a temporary sibling is filled, restricted
/// to the owner on Unix, and renamed over `path`. Any failure removes the
/// temporary file and reports the path, never the secret.
fn write_token(path: &Path, proof: &str) -> Result<(), IpcError> {
    ensure_token_parent(path)?;
    let (temp_path, mut file) = create_temp_token(path)?;
    let prepared = write_temp_token(&mut file, &temp_path, proof);
    drop(file);
    if let Err(error) = prepared {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(token_file_error(path, &error));
    }
    Ok(())
}

/// Creates the auth file's parent directory when it is missing. On Windows the
/// new directory inherits the ACL of `%LOCALAPPDATA%\algopal` (the user's own
/// profile), so it stays owner-only without an explicit security descriptor.
fn ensure_token_parent(path: &Path) -> Result<(), IpcError> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Ok(());
    };
    std::fs::create_dir_all(parent).map_err(|error| token_file_error(path, &error))
}

/// Creates a uniquely named temporary file beside `path`, owner-only on Unix.
fn create_temp_token(path: &Path) -> Result<(PathBuf, std::fs::File), IpcError> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path.file_name().map_or_else(
        || "token".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let pid = std::process::id();
    for _ in 0..64 {
        let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(".{name}.tmp-{pid}-{serial}"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;

            options.mode(0o600);
        }
        match options.open(&temp_path) {
            Ok(file) => return Ok((temp_path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(token_file_error(&temp_path, &error)),
        }
    }
    Err(token_file_error(
        path,
        &std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "no free temporary auth file name",
        ),
    ))
}

/// Fills `temp_path` through its open handle, then makes it owner-only on Unix
/// before it is published by rename.
fn write_temp_token(
    file: &mut std::fs::File,
    temp_path: &Path,
    proof: &str,
) -> Result<(), IpcError> {
    use std::io::Write;

    file.write_all(proof.as_bytes())
        .map_err(|error| token_file_error(temp_path, &error))?;
    file.flush()
        .map_err(|error| token_file_error(temp_path, &error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(temp_path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| token_file_error(temp_path, &error))?;
    }
    Ok(())
}

/// Builds an auth-file error that names the path but never the secret.
fn token_file_error(path: &Path, error: &std::io::Error) -> IpcError {
    IpcError::Io {
        message: format!(
            "cannot prepare the endpoint auth file at {}: {error}",
            path.display()
        ),
    }
}

/// Emits one structured JSON log line for token cleanup to stderr.
///
/// `ap-api` has no logging-crate dependency, so this writes the daemon's
/// level/event/field shape directly. Callers pass only paths and I/O errors;
/// proof values are never passed.
fn log_token_event(
    level: &str,
    event: &str,
    client: &str,
    path: &Path,
    error: Option<&std::io::Error>,
) {
    let mut fields = json!({
        "level": level,
        "event": event,
        "client": client,
        "path": path.display().to_string(),
    });
    if let Some(error) = error
        && let Some(object) = fields.as_object_mut()
    {
        object.insert("error".to_owned(), json!(error.to_string()));
    }
    eprintln!("{fields}");
}

/// Logs that the key file of `client` could not be written.
fn log_unwritten(client: &str, path: &Path, error: &IpcError) {
    let error = std::io::Error::other(error.to_string());
    log_token_event(
        "ERROR",
        "ipc.token_republish_failed",
        client,
        path,
        Some(&error),
    );
}

/// Envelope members accepted on a request (V-04).
const REQUEST_ENVELOPE_FIELDS: [&str; 6] = [
    "auth",
    "id",
    "jsonrpc",
    "method",
    "params",
    IPC_SCHEMA_FIELD,
];

/// Envelope members accepted on a response; use [`REQUEST_ENVELOPE_FIELDS`] for
/// requests. A response carries exactly `jsonrpc`, `id`, `schema_version` and
/// one of `result` or `error`.
const RESPONSE_ENVELOPE_FIELDS: [&str; 5] = ["error", "id", "jsonrpc", "result", IPC_SCHEMA_FIELD];

/// Builds the structured `ipc.schema_mismatch` warning record.
///
/// Emitted when a frame carries a malformed or unsupported `schema_version`.
fn schema_mismatch_record(side: &str, method: Option<&str>, got: &Value) -> Value {
    let mut record = json!({
        "level": "WARN",
        "event": "ipc.schema_mismatch",
        "side": side,
        "expected": IPC_SCHEMA_VERSION,
        "got": bounded(got.as_str().unwrap_or(&got.to_string())),
    });
    if let (Some(method), Some(object)) = (method, record.as_object_mut()) {
        object.insert("method".to_owned(), json!(bounded(method)));
    }
    record
}

/// The version from which frames without a `schema_version` are refused.
///
/// Version 0.1.0 had no such member, so 0.2 is the one minor release that still
/// accepts them (D-194). `tests/contract_goldens.rs` fails once it is reached.
const VERSIONLESS_REFUSED_FROM: &str = "0.3.0";

/// Builds the structured `ipc.schema_mismatch` deprecation warning.
///
/// Emitted when a frame omits `schema_version`, which stays accepted until
/// [`VERSIONLESS_REFUSED_FROM`]. `got` is null and `deprecated` is true so a log
/// reader can tell the tolerated case from a refusal.
fn schema_version_missing_record(side: &str, method: Option<&str>) -> Value {
    let mut record = json!({
        "level": "WARN",
        "event": "ipc.schema_mismatch",
        "side": side,
        "expected": IPC_SCHEMA_VERSION,
        "got": Value::Null,
        "deprecated": true,
        "refused_from": VERSIONLESS_REFUSED_FROM,
    });
    if let (Some(method), Some(object)) = (method, record.as_object_mut()) {
        object.insert("method".to_owned(), json!(bounded(method)));
    }
    record
}

/// Builds the structured `ipc.frame_rejected_oversize` warning record.
///
/// `authenticated` is false when the line was refused before any valid key was
/// seen; `read_line` already stopped at the limit, so no buffer grew past it.
fn oversize_record(max_line_bytes: usize, authenticated: bool) -> Value {
    json!({
        "level": "WARN",
        "event": "ipc.frame_rejected_oversize",
        "max_line_bytes": max_line_bytes,
        "authenticated": authenticated,
    })
}

/// The beginning of `text`, which came with a request that nobody has checked.
/// Without the bound, one such frame could put a mebibyte in the log.
fn bounded(text: &str) -> String {
    match text.char_indices().nth(64) {
        None => text.to_owned(),
        Some((end, _)) => format!("{}...", &text[..end]),
    }
}

/// Answers one request. Implementations must be cheap to call from any thread:
/// the server runs each call on the blocking pool.
pub trait Handler: Send + Sync + 'static {
    /// Serves `method` with `params` for `caller`, or refuses with a [`RpcError`].
    ///
    /// `caller` is the client whose key the request carried.
    ///
    /// # Errors
    ///
    /// Returns the error object to send back to the caller.
    fn handle(&self, caller: Client, method: &str, params: Value) -> Result<Value, RpcError>;

    /// Like [`Handler::handle`], with a cooperative cancellation flag that turns
    /// `true` if the peer disconnects before the call finishes.
    ///
    /// # Errors
    ///
    /// Returns the error object to send back to the caller.
    fn handle_cancellable(
        &self,
        caller: Client,
        method: &str,
        params: Value,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Value, RpcError> {
        let _ = cancel;
        self.handle(caller, method, params)
    }
}

/// Bounds on what one client can make the server hold (AP-023).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The longest request line, newline excluded. A longer one is refused and
    /// its connection closed.
    pub max_line_bytes: usize,
    /// How long a new connection has to send a complete request with a valid
    /// key. A connection that has not by then is closed without an answer.
    pub first_request_within: Duration,
    /// How many connections are served at once. One more is told so and closed.
    pub max_connections: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: 1024 * 1024,
            first_request_within: Duration::from_secs(5),
            max_connections: 32,
        }
    }
}

/// Probes an endpoint without sending a request.
///
/// A pipe whose instances are all busy counts as live: a daemon is serving
/// clients, and a writer that treated it as absent would race the daemon.
#[must_use]
pub fn is_live(endpoint: &Endpoint) -> bool {
    probe(endpoint)
}

/// Key files of the app and of MCP clients whose daemon is not live, in this
/// endpoint's runtime directory.
///
/// A daemon removes its key files when it shuts down cleanly. A file left
/// behind for an endpoint nothing listens on is an orphan from a crash or a
/// killed process; `algopal doctor` lists them so an operator can remove them.
/// Only paths are returned; file contents are never read.
#[must_use]
pub fn orphaned_keys(endpoint: &Endpoint) -> Vec<PathBuf> {
    client_key_files(endpoint)
        .into_iter()
        .filter(|file| !is_live(&endpoint.beside(&file.stem)))
        .map(|file| file.path)
        .collect()
}

/// Removes every file that [`orphaned_keys`] lists.
///
/// Each one is probed again immediately before removal, so a daemon that
/// started after the scan keeps its key. The command line's `.token` files are
/// never touched. Returns how many files were removed.
#[must_use]
pub fn remove_orphaned_keys(endpoint: &Endpoint) -> usize {
    client_key_files(endpoint)
        .into_iter()
        .filter(|file| !is_live(&endpoint.beside(&file.stem)))
        .filter(|file| std::fs::remove_file(&file.path).is_ok())
        .count()
}

#[cfg(unix)]
fn probe(endpoint: &Endpoint) -> bool {
    std::os::unix::net::UnixStream::connect(endpoint.path()).is_ok()
}

#[cfg(windows)]
fn probe(endpoint: &Endpoint) -> bool {
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(endpoint.as_str())
    {
        Ok(_) => true,
        Err(error) => error.raw_os_error() == Some(PIPE_BUSY),
    }
}

/// A bound endpoint that has not started serving yet.
///
/// Dropping it releases the socket or pipe and removes every key file.
#[derive(Debug)]
pub struct Listener {
    #[cfg(unix)]
    socket: tokio::net::UnixListener,
    #[cfg(unix)]
    path: PathBuf,
    #[cfg(windows)]
    next: tokio::net::windows::named_pipe::NamedPipeServer,
    #[cfg(windows)]
    name: String,
    endpoint: Endpoint,
    keys: Keys,
    /// Held only so that its `Drop` ends the keys with the listener.
    #[expect(dead_code, reason = "held for its Drop side effect")]
    published: Published,
    limits: Limits,
}

impl Listener {
    /// Serves with `limits` instead of [`Limits::default`].
    #[must_use]
    pub const fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The keys of the MCP clients. There are none until [`McpKeys::set`].
    #[must_use]
    pub fn mcp_keys(&self) -> McpKeys {
        McpKeys {
            endpoint: self.endpoint.clone(),
            keys: self.keys.clone(),
        }
    }
}

/// Decides which MCP clients have a key while a [`Listener`] serves.
#[derive(Debug, Clone)]
pub struct McpKeys {
    endpoint: Endpoint,
    keys: Keys,
}

impl McpKeys {
    /// Gives each of `clients` a key and takes every other MCP client's away.
    ///
    /// No two of them have the same name. Once the listener is gone, this does
    /// nothing.
    pub fn set(&self, clients: &[McpClient]) {
        self.keys.set_mcp(&self.endpoint, clients);
    }
}

/// Claims `endpoint` so that no other server can serve it.
///
/// Writes the endpoint's auth file before the socket can be connected, so a
/// live endpoint always has a readable secret.
///
/// # Errors
///
/// [`IpcError::Io`] when another server holds the endpoint or it cannot be
/// created.
#[cfg(unix)]
pub fn bind(endpoint: &Endpoint) -> Result<Listener, IpcError> {
    use std::os::unix::fs::PermissionsExt;

    let path = endpoint.path();
    if is_live(endpoint) {
        return Err(IpcError::Io {
            message: format!("{} is already served", endpoint.as_str()),
        });
    }
    // A socket file left by a killed daemon answers nothing, so it is safe to remove.
    let _ = std::fs::remove_file(&path);

    let keys = Keys::generate();
    // The keys land before the socket exists, so `is_live` implies keys.
    let published = keys.publish(endpoint)?;
    let socket = tokio::net::UnixListener::bind(&path).map_err(|error| IpcError::Io {
        message: format!("cannot serve {}: {error}", endpoint.as_str()),
    })?;
    if let Err(error) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(&path);
        return Err(IpcError::Io {
            message: format!("cannot restrict {}: {error}", endpoint.as_str()),
        });
    }
    Ok(Listener {
        socket,
        path,
        endpoint: endpoint.clone(),
        keys,
        published,
        limits: Limits::default(),
    })
}

/// Claims `endpoint` so that no other server can serve it.
///
/// Writes the endpoint's auth file before the pipe can be connected, so a live
/// endpoint always has a readable secret.
///
/// # Errors
///
/// [`IpcError::Io`] when another server holds the endpoint or it cannot be
/// created.
#[cfg(windows)]
pub fn bind(endpoint: &Endpoint) -> Result<Listener, IpcError> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let name = endpoint.as_str().to_owned();
    if is_live(endpoint) {
        return Err(IpcError::Io {
            message: format!("{name} is already served"),
        });
    }

    let keys = Keys::generate();
    let published = keys.publish(endpoint)?;
    let next = ServerOptions::new()
        // The pipe is a local control channel; SMB clients must not reach it.
        .reject_remote_clients(true)
        .first_pipe_instance(true)
        .create(&name)
        .map_err(|error| IpcError::Io {
            message: format!("cannot serve {name}: {error}"),
        })?;
    Ok(Listener {
        next,
        name,
        endpoint: endpoint.clone(),
        keys,
        published,
        limits: Limits::default(),
    })
}

#[cfg(unix)]
impl Listener {
    /// Serves `handler` until the listener fails.
    ///
    /// Every accepted connection must come from the user who owns the socket
    /// file; another user's connection is dropped before any byte is read.
    ///
    /// # Errors
    ///
    /// [`IpcError::Io`] when the socket's owner cannot be read or accepting a
    /// connection fails.
    pub async fn run<H: Handler>(self, handler: Arc<H>) -> Result<(), IpcError> {
        use std::os::unix::fs::MetadataExt;

        let owner = std::fs::metadata(&self.path)
            .map_err(|error| IpcError::Io {
                message: format!("cannot read the owner of {}: {error}", self.path.display()),
            })?
            .uid();
        let active = Arc::new(AtomicUsize::new(0));
        let _watcher = Watcher::start(&self.endpoint, &self.keys);
        loop {
            let (stream, _) = self.socket.accept().await?;
            if !stream.peer_cred().is_ok_and(|cred| cred.uid() == owner) {
                // Another user reached the socket: drop the connection now.
                continue;
            }
            spawn_connection(stream, &handler, &self.keys, self.limits, &active);
        }
    }
}

#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(windows)]
impl Listener {
    /// Serves `handler` until the listener fails.
    ///
    /// Every instance rejects remote (SMB) clients, including the ones created
    /// by this loop.
    ///
    /// # Errors
    ///
    /// [`IpcError::Io`] when a pipe instance cannot be connected or created.
    pub async fn run<H: Handler>(self, handler: Arc<H>) -> Result<(), IpcError> {
        use tokio::net::windows::named_pipe::ServerOptions;

        let mut server = self.next;
        let active = Arc::new(AtomicUsize::new(0));
        let _watcher = Watcher::start(&self.endpoint, &self.keys);
        loop {
            server.connect().await?;
            let connected = server;
            // Create the next instance before handing this one off, so a client
            // never finds the name without a free instance.
            server = ServerOptions::new()
                .reject_remote_clients(true)
                .create(&self.name)?;
            spawn_connection(connected, &handler, &self.keys, self.limits, &active);
        }
    }
}

/// Serves one accepted connection on a task of its own, or tells it the
/// server is busy when `limits` allows no more.
fn spawn_connection<S, H>(
    stream: S,
    handler: &Arc<H>,
    keys: &Keys,
    limits: Limits,
    active: &Arc<AtomicUsize>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    H: Handler,
{
    // The place is taken here, in accept order, so the next accepted
    // connection already counts this one.
    let slot = Slot::take(active, limits.max_connections);
    let handler = Arc::clone(handler);
    let keys = keys.clone();
    tokio::spawn(async move {
        match slot {
            Some(slot) => {
                let _ = serve_connection(stream, handler, keys, limits).await;
                drop(slot);
            }
            None => turn_away(stream, limits.max_connections).await,
        }
    });
}

/// Tells a connection beyond the limit that the server is busy, and closes it.
async fn turn_away<S: AsyncWrite + Unpin>(mut stream: S, max_connections: usize) {
    let reply = error_reply(&Value::Null, &RpcError::busy(max_connections));
    if let Ok(mut frame) = serde_json::to_vec(&reply) {
        frame.push(b'\n');
        let _ = stream.write_all(&frame).await;
        let _ = stream.flush().await;
    }
    let _ = stream.shutdown().await;
}

/// Binds and serves `handler` on `endpoint` until the task is dropped.
///
/// # Errors
///
/// The errors of [`bind`] and [`Listener::run`].
pub async fn serve<H: Handler>(endpoint: &Endpoint, handler: Arc<H>) -> Result<(), IpcError> {
    bind(endpoint)?.run(handler).await
}

/// Calls one method on a daemon and returns its result.
///
/// # Errors
///
/// [`IpcError::NotRunning`] when no daemon answers, [`IpcError::Rpc`] for an
/// error object, and the transport errors otherwise.
pub async fn call(endpoint: &Endpoint, method: &str, params: Value) -> Result<Value, IpcError> {
    call_as(endpoint, Client::CommandLine, method, params).await
}

/// Calls one method on a daemon as `client`, with that client's key.
///
/// `client` is never taken for another one: no other key is tried when its own
/// is missing or refused (D-193). A running daemon puts a lost or wrong key
/// file right within a second, so the call tries its own key again for two
/// seconds before it gives up. That cannot carry a request out twice: a daemon
/// that refuses the key does nothing with the request.
///
/// # Errors
///
/// [`IpcError::NoKey`] when `client` has no key to present. When the daemon
/// refuses the key, [`IpcError::Rpc`] with [`UNAUTHORIZED`]. Otherwise the same
/// errors as [`call`].
pub async fn call_as(
    endpoint: &Endpoint,
    client: Client,
    method: &str,
    params: Value,
) -> Result<Value, IpcError> {
    let until = Instant::now() + KEY_WAIT;
    loop {
        match call_once(endpoint, client, method, &params).await {
            Err(error) if wants_a_key(&error) && Instant::now() < until => {
                tokio::time::sleep(KEY_POLL).await;
            }
            outcome => return outcome.map_err(|error| explained(error, client)),
        }
    }
}

/// How long a call waits for a key that the daemon accepts. It is longer than
/// [`TOKEN_SELF_HEAL_INTERVAL`] and shorter than any caller waits for an answer.
const KEY_WAIT: Duration = Duration::from_secs(2);

/// The pause before a key is read and tried again.
const KEY_POLL: Duration = Duration::from_millis(50);

/// Whether `error` says that the daemon did nothing for want of the right key.
fn wants_a_key(error: &IpcError) -> bool {
    match error {
        IpcError::NoKey { .. } => true,
        IpcError::Rpc(error) => error.code == UNAUTHORIZED,
        _ => false,
    }
}

/// What a person can do when a daemon and a client do not agree on a key.
const KEY_ADVICE: &str = "If the daemon is from an older version, stop it with the version that \
                          started it, then start it with this one";

/// The same for `client`. An MCP client can also be without a key because the owner
/// did not let it in.
fn key_advice(client: Client) -> String {
    match client {
        Client::CommandLine | Client::App => KEY_ADVICE.to_owned(),
        Client::Mcp(client) => format!(
            "The owner of this computer lets it in with `algopal mcp clients grant {}`. \
             {KEY_ADVICE}",
            client.name
        ),
    }
}

/// `error`, or in place of a bare refusal of `client`'s key what it means.
fn explained(error: IpcError, client: Client) -> IpcError {
    match error {
        IpcError::Rpc(error) if error.code == UNAUTHORIZED => IpcError::Rpc(RpcError::new(
            UNAUTHORIZED,
            format!(
                "the daemon refused the key of the {}, so nothing was done. {}",
                caller_words(client),
                key_advice(client)
            ),
        )),
        other => other,
    }
}

/// Opens a fresh connection and makes one call with `client`'s key.
///
/// It connects first: without a daemon the answer is that, and not a missing key.
async fn call_once(
    endpoint: &Endpoint,
    client: Client,
    method: &str,
    params: &Value,
) -> Result<Value, IpcError> {
    let stream = connect(endpoint).await?;
    let key = read_key(endpoint, client)?;
    call_on(stream, &key, method, params).await
}

/// Makes one call with `key` on `stream` and returns the parsed response.
async fn call_on<S>(stream: S, key: &str, method: &str, params: &Value) -> Result<Value, IpcError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let frame = request_frame(method, params, key)?;
    let line = exchange_on(stream, &frame).await?;
    parse_response(&line)
}

/// Calls one method on a daemon from synchronous code, as the command line.
///
/// The ledger commands are synchronous, so they use this instead of [`call`].
///
/// # Errors
///
/// The same errors as [`call`].
pub fn call_blocking(endpoint: &Endpoint, method: &str, params: &Value) -> Result<Value, IpcError> {
    let until = Instant::now() + KEY_WAIT;
    loop {
        match call_blocking_once(endpoint, method, params) {
            Err(error) if wants_a_key(&error) && Instant::now() < until => {
                std::thread::sleep(KEY_POLL);
            }
            outcome => return outcome.map_err(|error| explained(error, Client::CommandLine)),
        }
    }
}

/// [`call_once`] for the command line, from synchronous code.
#[cfg(unix)]
fn call_blocking_once(
    endpoint: &Endpoint,
    method: &str,
    params: &Value,
) -> Result<Value, IpcError> {
    let mut stream = std::os::unix::net::UnixStream::connect(endpoint.path()).map_err(|_| {
        IpcError::NotRunning {
            endpoint: endpoint.as_str().to_owned(),
        }
    })?;
    let key = read_key(endpoint, Client::CommandLine)?;
    let frame = request_frame(method, params, &key)?;
    std::io::Write::write_all(&mut stream, &frame)?;
    let line = read_line_blocking(&stream)?;
    parse_response(&line)
}

/// [`call_once`] for the command line, from synchronous code.
#[cfg(windows)]
fn call_blocking_once(
    endpoint: &Endpoint,
    method: &str,
    params: &Value,
) -> Result<Value, IpcError> {
    let mut pipe = open_pipe_blocking(endpoint)?;
    let key = read_key(endpoint, Client::CommandLine)?;
    let frame = request_frame(method, params, &key)?;
    std::io::Write::write_all(&mut pipe, &frame)?;
    let line = read_line_blocking(&pipe)?;
    parse_response(&line)
}

/// Opens a client handle on the pipe, waiting briefly while it is busy.
#[cfg(windows)]
fn open_pipe_blocking(endpoint: &Endpoint) -> Result<std::fs::File, IpcError> {
    for _ in 0..200 {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(endpoint.as_str())
        {
            Ok(file) => return Ok(file),
            Err(error) if error.raw_os_error() == Some(PIPE_BUSY) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => {
                return Err(IpcError::NotRunning {
                    endpoint: endpoint.as_str().to_owned(),
                });
            }
        }
    }
    Err(IpcError::Io {
        message: format!("{} stayed busy", endpoint.as_str()),
    })
}

/// Reads one response line from a blocking handle.
#[cfg(any(unix, windows))]
fn read_line_blocking<R>(source: &R) -> Result<String, IpcError>
where
    for<'a> &'a R: std::io::Read,
{
    let mut reader = std::io::BufReader::new(source);
    let mut line = String::new();
    let read = std::io::BufRead::read_line(&mut reader, &mut line)?;
    if read == 0 {
        return Err(IpcError::Closed);
    }
    Ok(line)
}

/// Builds one request frame: a JSON object followed by a newline.
fn request_frame(method: &str, params: &Value, proof: &str) -> Result<Vec<u8>, IpcError> {
    let request = json!({
        "jsonrpc": JSONRPC_VERSION,
        IPC_SCHEMA_FIELD: IPC_SCHEMA_VERSION,
        "id": 1,
        "method": method,
        "params": params,
        "auth": proof,
    });
    let mut frame = serde_json::to_vec(&request).map_err(|error| IpcError::Protocol {
        message: error.to_string(),
    })?;
    frame.push(b'\n');
    Ok(frame)
}

/// Reads `client`'s own key, failing closed when there is none.
fn read_key(endpoint: &Endpoint, client: Client) -> Result<String, IpcError> {
    let path = endpoint.token_path_for(client);
    let why = match std::fs::read_to_string(&path) {
        Ok(key) if !key.trim().is_empty() => return Ok(key.trim().to_owned()),
        Ok(_) => "the file is empty".to_owned(),
        Err(error) => error.to_string(),
    };
    Err(IpcError::NoKey {
        client,
        message: format!(
            "the {} has no key for this daemon, so nothing was sent. {}. \
             The key belongs in {}: {why}",
            caller_words(client),
            key_advice(client),
            path.display()
        ),
    })
}

/// Reads a response line and returns its `result`, or the error it carries.
fn parse_response(line: &str) -> Result<Value, IpcError> {
    let mut response: Value =
        serde_json::from_str(line.trim_end()).map_err(|error| IpcError::Protocol {
            message: error.to_string(),
        })?;
    let Some(object) = response.as_object() else {
        return Err(IpcError::Protocol {
            message: "a response must be a JSON object".to_owned(),
        });
    };
    if let Some(unknown) = object
        .keys()
        .find(|key| !RESPONSE_ENVELOPE_FIELDS.contains(&key.as_str()))
    {
        return Err(IpcError::Protocol {
            message: format!("unknown response field `{unknown}`"),
        });
    }
    if object.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return Err(IpcError::Protocol {
            message: format!("a response must use jsonrpc {JSONRPC_VERSION:?}"),
        });
    }
    match object.get(IPC_SCHEMA_FIELD) {
        Some(version) if version.as_str() == Some(IPC_SCHEMA_VERSION) => {}
        Some(version) => {
            eprintln!("{}", schema_mismatch_record("response", None, version));
            return Err(IpcError::Protocol {
                message: format!(
                    "unsupported schema_version {version}; this client speaks {IPC_SCHEMA_VERSION:?}"
                ),
            });
        }
        None => {
            eprintln!("{}", schema_version_missing_record("response", None));
        }
    }
    if object.contains_key("result") == object.contains_key("error") {
        return Err(IpcError::Protocol {
            message: "a response carries exactly one of result or error".to_owned(),
        });
    }
    if let Some(error) = response.get("error").cloned() {
        let error: RpcError =
            serde_json::from_value(error).map_err(|error| IpcError::Protocol {
                message: error.to_string(),
            })?;
        return Err(IpcError::Rpc(error));
    }
    response
        .get_mut("result")
        .map(Value::take)
        .ok_or_else(|| IpcError::Protocol {
            message: "a response has neither result nor error".to_owned(),
        })
}

#[cfg(unix)]
async fn connect(endpoint: &Endpoint) -> Result<tokio::net::UnixStream, IpcError> {
    tokio::net::UnixStream::connect(endpoint.path())
        .await
        .map_err(|_| IpcError::NotRunning {
            endpoint: endpoint.as_str().to_owned(),
        })
}

#[cfg(windows)]
async fn connect(
    endpoint: &Endpoint,
) -> Result<tokio::net::windows::named_pipe::NamedPipeClient, IpcError> {
    use tokio::net::windows::named_pipe::ClientOptions;

    // ERROR_PIPE_BUSY: every instance is serving a client. Retry briefly.
    for _ in 0..200 {
        match ClientOptions::new().open(endpoint.as_str()) {
            Ok(client) => return Ok(client),
            Err(error) if error.raw_os_error() == Some(PIPE_BUSY) => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            Err(_) => break,
        }
    }
    Err(IpcError::NotRunning {
        endpoint: endpoint.as_str().to_owned(),
    })
}

async fn exchange_on<S>(stream: S, frame: &[u8]) -> Result<String, IpcError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read, mut write) = tokio::io::split(stream);
    write.write_all(frame).await?;
    write.flush().await?;
    let mut lines = BufReader::new(read).lines();
    lines.next_line().await?.ok_or(IpcError::Closed)
}

async fn serve_connection<S, H>(
    stream: S,
    handler: Arc<H>,
    keys: Keys,
    limits: Limits,
) -> Result<(), IpcError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    H: Handler,
{
    let (read, mut write) = tokio::io::split(stream);
    let mut reader = BufReader::new(read);
    // Until a request carries a valid key, the connection has a deadline.
    let deadline = tokio::time::Instant::now() + limits.first_request_within;
    let mut known = false;
    loop {
        let read = read_line(&mut reader, limits.max_line_bytes);
        let line = if known {
            read.await?
        } else {
            match tokio::time::timeout_at(deadline, read).await {
                Ok(line) => line?,
                // Silent, or never a valid key: close without an answer.
                Err(_) => break,
            }
        };
        let (reply, next) = match line {
            Line::End => break,
            Line::TooLong => {
                eprintln!("{}", oversize_record(limits.max_line_bytes, known));
                (
                    error_reply(
                        &Value::Null,
                        &RpcError::invalid_request(format!(
                            "a request line is longer than {} bytes",
                            limits.max_line_bytes
                        )),
                    ),
                    Next::Close,
                )
            }
            Line::Text(text) => match answer(&text, &handler, &keys, &mut reader).await {
                Some(pair) => pair,
                None => break,
            },
        };
        let mut frame = serde_json::to_vec(&reply).map_err(|error| IpcError::Protocol {
            message: error.to_string(),
        })?;
        frame.push(b'\n');
        write.write_all(&frame).await?;
        write.flush().await?;
        match next {
            Next::Served => known = true,
            Next::Malformed => {}
            Next::Close => {
                // A refused request ends the connection after its answer.
                let _ = write.shutdown().await;
                break;
            }
        }
    }
    Ok(())
}

/// One request line, read with a bound on its length.
enum Line {
    /// The line, without its `\n` or `\r\n`.
    Text(String),
    /// The line went past the limit before it ended.
    TooLong,
    /// The client closed the connection.
    End,
}

/// Reads one line of at most `max` bytes, and stops reading as soon as it is
/// longer, so a client cannot make the server hold an endless line.
async fn read_line<R>(reader: &mut R, max: usize) -> Result<Line, IpcError>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            // A last line without its newline is still a request.
            return if line.is_empty() {
                Ok(Line::End)
            } else {
                text_of(line).map(Line::Text)
            };
        }
        let (taken, ended) = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or((available.len(), false), |at| (at, true));
        if line.len() + taken > max {
            return Ok(Line::TooLong);
        }
        line.extend_from_slice(&available[..taken]);
        reader.consume(if ended { taken + 1 } else { taken });
        if ended {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return text_of(line).map(Line::Text);
        }
    }
}

/// A line as text; a line that is not UTF-8 ends the connection.
fn text_of(line: Vec<u8>) -> Result<String, IpcError> {
    String::from_utf8(line).map_err(|_| IpcError::Protocol {
        message: "a request line is not UTF-8".to_owned(),
    })
}

/// What becomes of a connection after one answer.
enum Next {
    /// The request carried a valid key and was answered.
    Served,
    /// The request was not a valid request; the client may send another.
    Malformed,
    /// The request was refused; the connection closes after the answer.
    Close,
}

/// A request envelope that passed every transport-level check except `auth`.
struct ParsedRequest {
    id: Value,
    method: String,
    params: Value,
    auth: Option<String>,
}

/// Validates one request line against the IPC v1 envelope contract.
///
/// `emit_log` is false only for the fuzz harness, so malformed inputs do not
/// flood stderr; production servers always pass true.
fn parse_request_fields(line: &str, emit_log: bool) -> Result<ParsedRequest, (Value, Next)> {
    let request: Value = serde_json::from_str(line).map_err(|error| {
        (
            error_reply(
                &Value::Null,
                &RpcError::parse_error(format!("not JSON: {error}")),
            ),
            Next::Malformed,
        )
    })?;
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(object) = request.as_object() else {
        return Err((
            error_reply(
                &Value::Null,
                &RpcError::invalid_request("a request must be a JSON object"),
            ),
            Next::Malformed,
        ));
    };
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(unknown) = object
        .keys()
        .find(|key| !REQUEST_ENVELOPE_FIELDS.contains(&key.as_str()))
    {
        return Err((
            error_reply(
                &id,
                &RpcError::invalid_request(format!("unknown request field `{}`", bounded(unknown))),
            ),
            Next::Malformed,
        ));
    }
    match object.get(IPC_SCHEMA_FIELD) {
        Some(version) if version.as_str() == Some(IPC_SCHEMA_VERSION) => {}
        Some(version) => {
            if emit_log {
                eprintln!(
                    "{}",
                    schema_mismatch_record("request", method.as_deref(), version)
                );
            }
            return Err((
                error_reply(
                    &id,
                    &RpcError::invalid_request(format!(
                        "unsupported schema_version {}; this endpoint speaks {IPC_SCHEMA_VERSION:?}",
                        bounded(&version.to_string())
                    )),
                ),
                Next::Malformed,
            ));
        }
        // Deprecated: accepted until `VERSIONLESS_REFUSED_FROM`.
        None => {
            if emit_log {
                eprintln!(
                    "{}",
                    schema_version_missing_record("request", method.as_deref())
                );
            }
        }
    }
    if object.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return Err((
            error_reply(&id, &RpcError::invalid_request("jsonrpc must be \"2.0\"")),
            Next::Malformed,
        ));
    }
    if object.get("id").is_none() {
        return Err((
            error_reply(&id, &RpcError::invalid_request("missing id")),
            Next::Malformed,
        ));
    }
    let Some(method) = method else {
        return Err((
            error_reply(&id, &RpcError::invalid_request("missing method")),
            Next::Malformed,
        ));
    };
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    let auth = object
        .get("auth")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(ParsedRequest {
        id,
        method,
        params,
        auth,
    })
}

/// Fuzz-only entrypoint over the real request-envelope parser.
///
/// Enabled with the `fuzz-parsers` feature so production builds are unchanged.
#[cfg(feature = "fuzz-parsers")]
#[doc(hidden)]
#[must_use]
pub fn fuzz_parse_request_line(line: &str) -> bool {
    parse_request_fields(line, false).is_ok()
}

/// Waits until `reader` sees peer disconnect (EOF or I/O error) without consuming
/// any pipelined request bytes. Returns `true` on disconnect, `false` when buffered
/// bytes are waiting for the next request.
async fn wait_for_peer_close<R>(reader: &mut R) -> bool
where
    R: AsyncBufRead + Unpin,
{
    match reader.fill_buf().await {
        Ok(bytes) => bytes.is_empty(),
        Err(_) => true,
    }
}

/// Builds the response for one request line, and what happens next.
///
/// Returns `None` when the peer disconnects while the handler is still running; in
/// that case the cancellation flag is raised and the blocking task is awaited so
/// any bounded resources it holds are released cleanly.
async fn answer<H, R>(
    line: &str,
    handler: &Arc<H>,
    keys: &Keys,
    reader: &mut R,
) -> Option<(Value, Next)>
where
    H: Handler,
    R: AsyncBufRead + Unpin,
{
    let ParsedRequest {
        id,
        method,
        params,
        auth,
    } = match parse_request_fields(line, true) {
        Ok(parsed) => parsed,
        Err((reply, next)) => return Some((reply, next)),
    };
    let caller = auth.and_then(|presented| keys.identify(&presented));
    let Some(caller) = caller else {
        return Some((error_reply(&id, &RpcError::unauthorized()), Next::Close));
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);
    let handler = Arc::clone(handler);
    let mut task = tokio::task::spawn_blocking(move || {
        handler.handle_cancellable(caller, &method, params, &cancel_worker)
    });
    let mut watch = std::pin::pin!(wait_for_peer_close(reader));
    let mut watch_active = true;
    let outcome = std::future::poll_fn(|cx| {
        if let Poll::Ready(outcome) = Pin::new(&mut task).poll(cx) {
            return Poll::Ready(Some(outcome));
        }
        if watch_active && let Poll::Ready(closed) = watch.as_mut().poll(cx) {
            if closed {
                return Poll::Ready(None);
            }
            watch_active = false;
        }
        Poll::Pending
    })
    .await;
    let Some(outcome) = outcome else {
        cancel.store(true, Ordering::Release);
        let _ = task.await;
        return None;
    };
    let reply = match outcome {
        Ok(Ok(result)) => result_reply(&id, &result),
        Ok(Err(error)) => error_reply(&id, &error),
        Err(_) => error_reply(&id, &RpcError::internal("the request handler panicked")),
    };
    Some((reply, Next::Served))
}

/// Compares a presented secret with the expected one without early exit.
fn proof_matches(presented: &str, expected: &str) -> bool {
    let presented = presented.as_bytes();
    let expected = expected.as_bytes();
    if presented.len() != expected.len() {
        return false;
    }
    let mut differing = 0_u8;
    for (left, right) in presented.iter().zip(expected) {
        differing |= left ^ right;
    }
    differing == 0
}

fn result_reply(id: &Value, result: &Value) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        IPC_SCHEMA_FIELD: IPC_SCHEMA_VERSION,
        "id": id,
        "result": result,
    })
}

fn error_reply(id: &Value, error: &RpcError) -> Value {
    let mut payload = json!({ "code": error.code, "message": error.message });
    if let Some(data) = &error.data
        && let Some(object) = payload.as_object_mut()
    {
        object.insert("data".to_owned(), data.clone());
    }
    json!({
        "jsonrpc": JSONRPC_VERSION,
        IPC_SCHEMA_FIELD: IPC_SCHEMA_VERSION,
        "id": id,
        "error": payload,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::path::PathBuf;

    use serde_json::json;

    use super::{
        Client, Endpoint, Handler, IpcError, Keys, Line, MAX_SOCKET_PATH, McpClient, RATE_LIMITED,
        RpcError, bind, call, call_on, connect, parse_response, read_key, read_line, request_frame,
        request_rotation, socket_dirs, socket_path, write_token,
    };

    /// A key file that is missing or empty is no key, and the error names the
    /// client and the file.
    #[test]
    fn a_missing_auth_file_fails_closed() {
        let (dir, endpoint) = rotation_endpoint("missing");
        for client in Client::OWNERS {
            let path = endpoint.token_path_for(client);
            let missing = read_key(&endpoint, client).expect_err("no file, no key");
            write_token(&path, " \n").expect("an empty key file");
            let empty = read_key(&endpoint, client).expect_err("an empty file is no key");
            std::fs::remove_file(&path).expect("remove the key file");
            for error in [missing, empty] {
                let text = error.to_string();
                assert!(
                    matches!(error, IpcError::NoKey { client: who, .. } if who == client),
                    "{client}: {text}"
                );
                assert!(text.contains(&path.display().to_string()), "{text}");
                assert!(text.contains("nothing was sent"), "{text}");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn one_store_has_one_endpoint_however_it_is_spelled() {
        let dir = std::env::temp_dir().join(format!("algopal-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let store = dir.join("ledger.sqlite");
        std::fs::write(&store, b"").expect("store file");
        let plain = Endpoint::for_store(&store);
        let odd = std::path::PathBuf::from(if cfg!(windows) {
            store
                .to_string_lossy()
                .replace('/', "\\")
                .to_ascii_uppercase()
        } else {
            dir.join(".")
                .join("ledger.sqlite")
                .to_string_lossy()
                .into_owned()
        });
        assert_eq!(
            plain,
            Endpoint::for_store(&odd),
            "the same file must name the same daemon"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// macOS refuses a socket path of more than 103 bytes, and its temporary
    /// directory alone takes 48. The socket of `algopal tour` came to 115.
    #[test]
    fn a_socket_goes_where_its_path_is_short_enough() {
        let name = format!("algopal-{:016x}.sock", 0);
        let length = |dir: &PathBuf| dir.join(&name).as_os_str().len();
        let temp = PathBuf::from("/var/folders/zz/zyxvpxvq6csfxvn_n0000000000000/T");
        let tour = temp.join("algopal-tour-12345-1798054800000/run");
        assert!(length(&tour) > MAX_SOCKET_PATH);

        let dirs = [tour, temp.clone(), PathBuf::from("/tmp")];
        assert_eq!(socket_path(&dirs, &name), temp.join(&name));
        // The first one that fits, also when a shorter one follows.
        assert_eq!(socket_path(&dirs[1..], &name), temp.join(&name));
        // One byte decides.
        for (bytes, fits) in [(MAX_SOCKET_PATH, true), (MAX_SOCKET_PATH + 1, false)] {
            let dir = PathBuf::from(format!("/{}", "d".repeat(bytes - name.len() - 2)));
            assert_eq!(length(&dir), bytes);
            let chosen = socket_path(&[dir.clone(), "/tmp".into()], &name);
            assert_eq!(chosen.starts_with(&dir), fits, "{bytes}");
        }
        // Where nothing fits, the refusal names the folder that was asked for.
        let long = PathBuf::from(format!("/{}", "d".repeat(200)));
        assert_eq!(
            socket_path(std::slice::from_ref(&long), &name),
            long.join(&name)
        );
        // No user meets that: the last place is short on every computer.
        let dirs = socket_dirs();
        assert!(length(dirs.last().expect("a place")) <= MAX_SOCKET_PATH);
        assert_eq!(dirs.last(), Some(&PathBuf::from("/tmp")));
    }

    #[test]
    fn a_failed_publish_removes_the_temp_file_and_never_names_the_secret() {
        let dir = std::env::temp_dir().join(format!("algopal-ipc-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let target = dir.join("endpoint.app.token");
        std::fs::create_dir(&target).expect("placeholder directory");
        let proof = "super-secret-proof";

        let error = write_token(&target, proof).expect_err("a file cannot replace a directory");
        let message = match &error {
            IpcError::Io { message } => message.clone(),
            _ => String::new(),
        };
        assert!(
            matches!(error, IpcError::Io { .. }),
            "expected an io error, got {error:?}"
        );
        assert!(
            message.contains("auth file"),
            "the error should name the auth file, got: {message}"
        );
        assert!(
            !message.contains(proof),
            "the error must not include the proof value"
        );

        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .expect("read temp dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| name.starts_with(".endpoint.app.token.tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "a failed write must remove its temporary file, left: {leftovers:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_published_token_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("algopal-ipc-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("endpoint.app.token");

        write_token(&path, "secret-proof").expect("publish token");
        let mode = std::fs::metadata(&path)
            .expect("token metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the token file is restricted to its owner");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn request_frame_carries_the_schema_version() {
        let frame = request_frame("echo", &serde_json::json!({"x": 1}), "fixture-proof")
            .expect("build the request frame");
        let line = std::str::from_utf8(&frame).expect("the frame is UTF-8");
        assert!(line.ends_with('\n'), "a frame ends with a newline");
        let request: serde_json::Value =
            serde_json::from_str(line.trim_end()).expect("the frame is JSON");
        assert_eq!(request["jsonrpc"], "2.0");
        assert_eq!(request["schema_version"], "1.0");
        assert_eq!(request["method"], "echo");
        assert_eq!(request["params"], serde_json::json!({"x": 1}));
    }

    #[test]
    fn parse_response_rejects_an_unknown_envelope_field() {
        let line = r#"{"jsonrpc":"2.0","schema_version":"1.0","id":1,"result":{},"extra":true}"#;
        let error = parse_response(line).expect_err("unknown response fields are rejected");
        assert!(
            matches!(&error, IpcError::Protocol { .. }),
            "expected a protocol error, got {error:?}"
        );
        if let IpcError::Protocol { message } = &error {
            assert!(message.contains("extra"), "{message}");
        }
    }

    #[test]
    fn parse_response_rejects_malformed_or_unsupported_schema_versions() {
        for version in [r#""2.0""#, r#""1""#, r#""1.0.0""#, "2", "null", "{}"] {
            let line =
                format!(r#"{{"jsonrpc":"2.0","schema_version":{version},"id":1,"result":{{}}}}"#);
            let error = parse_response(&line).expect_err("a bad schema_version is rejected");
            assert!(
                matches!(&error, IpcError::Protocol { .. }),
                "schema_version {version}: expected a protocol error, got {error:?}"
            );
            if let IpcError::Protocol { message } = &error {
                assert!(
                    message.contains("schema_version") && message.contains("1.0"),
                    "schema_version {version}: {message}"
                );
            }
        }
    }

    #[test]
    fn parse_response_dual_accepts_a_versionless_envelope() {
        let line = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        let result = parse_response(line).expect("a versionless frame stays accepted for now");
        assert_eq!(result, serde_json::json!({"ok": true}));
    }

    #[tokio::test]
    async fn read_line_stops_at_the_bound_without_consuming_an_endless_line() {
        use tokio::io::BufReader;

        let max = 4096usize;
        let payload = vec![b'x'; 8 * 1024 * 1024];
        let mut reader = BufReader::with_capacity(1024, std::io::Cursor::new(payload));
        let line = read_line(&mut reader, max)
            .await
            .expect("read the bounded line");
        assert!(
            matches!(line, Line::TooLong),
            "an oversized line is refused"
        );
        let consumed = reader.into_inner().position();
        let allowed = u64::try_from(max + 1024).expect("the bound fits in u64");
        assert!(
            consumed <= allowed,
            "read_line consumed {consumed} bytes of an 8 MiB line (max {max})"
        );
    }

    #[test]
    fn ipc_schema_version_is_pinned() {
        assert_eq!(super::IPC_SCHEMA_VERSION, "1.0");
        assert_eq!(super::IPC_SCHEMA_FIELD, "schema_version");
    }

    #[test]
    fn schema_mismatch_record_is_structured_and_bounded() {
        let long = serde_json::json!("v".repeat(200));
        let record = super::schema_mismatch_record("request", Some("system.health"), &long);
        assert_eq!(record["level"], "WARN");
        assert_eq!(record["event"], "ipc.schema_mismatch");
        assert_eq!(record["side"], "request");
        assert_eq!(record["expected"], "1.0");
        assert_eq!(record["method"], "system.health");
        let got = record["got"].as_str().expect("got is text");
        assert!(
            got.chars().count() <= 67,
            "got must be bounded, got {} chars",
            got.chars().count()
        );
        let value: serde_json::Value =
            serde_json::from_str(&record.to_string()).expect("a record is one JSON line");
        assert_eq!(value["event"], "ipc.schema_mismatch");
        let response = super::schema_mismatch_record("response", None, &serde_json::json!("2.0"));
        assert!(response.get("method").is_none());
        assert_eq!(response["got"], "2.0");
    }

    #[test]
    fn versionless_record_is_a_deprecation_warning() {
        let record = super::schema_version_missing_record("request", Some("echo"));
        assert_eq!(record["level"], "WARN");
        assert_eq!(record["event"], "ipc.schema_mismatch");
        assert!(record["got"].is_null());
        assert_eq!(record["side"], "request");
        assert_eq!(record["expected"], "1.0");
        assert_eq!(record["deprecated"], true);
        assert_eq!(record["refused_from"], "0.3.0");
        assert_eq!(record["method"], "echo");
    }

    struct HealthHandler;

    impl Handler for HealthHandler {
        fn handle(
            &self,
            _caller: Client,
            _method: &str,
            _params: serde_json::Value,
        ) -> Result<serde_json::Value, RpcError> {
            Ok(serde_json::json!({ "ok": true }))
        }
    }

    fn rotation_endpoint(tag: &str) -> (std::path::PathBuf, Endpoint) {
        let dir =
            std::env::temp_dir().join(format!("algopal-rotate-auth-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let endpoint = Endpoint::for_store(&dir.join("ledger.sqlite"));
        (dir, endpoint)
    }

    #[test]
    fn rotate_auth_accepts_the_old_key_only_during_the_grace_period() {
        use std::time::{Duration, Instant};

        let (dir, endpoint) = rotation_endpoint("grace");
        let keys = Keys::generate();
        let guards = keys.publish(&endpoint).expect("publish keys");
        let old_cli = std::fs::read_to_string(endpoint.token_path_for(Client::CommandLine))
            .expect("read old cli key");
        let old_app = std::fs::read_to_string(endpoint.token_path_for(Client::App))
            .expect("read old app key");

        keys.rotate(&endpoint).expect("rotate keys");
        let new_cli = std::fs::read_to_string(endpoint.token_path_for(Client::CommandLine))
            .expect("read new cli key");
        let new_app = std::fs::read_to_string(endpoint.token_path_for(Client::App))
            .expect("read new app key");

        assert_ne!(old_cli, new_cli, "the cli key must change");
        assert_ne!(old_app, new_app, "the app key must change");
        assert_eq!(keys.identify(&new_cli), Some(Client::CommandLine));
        assert_eq!(keys.identify(&new_app), Some(Client::App));
        assert_eq!(keys.identify(&old_cli), Some(Client::CommandLine));
        assert_eq!(keys.identify(&old_app), Some(Client::App));

        {
            let mut state = keys.0.write().expect("keys lock");
            let (previous, _) = state.previous.take().expect("previous keys");
            state.previous = Some((
                previous,
                Instant::now()
                    .checked_sub(Duration::from_secs(1))
                    .expect("one second in the past"),
            ));
        }
        keys.expire_previous();
        assert_eq!(keys.identify(&old_cli), None);
        assert!(!dir.join(".ledger.sqlite.token.tmp").exists());
        drop(guards);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn rotate_auth_request_replaces_files_atomically_and_old_connections_drain() {
        use std::sync::Arc;

        let (dir, endpoint) = rotation_endpoint("request");
        let listener = bind(&endpoint).expect("bind endpoint");
        let server = tokio::spawn(listener.run(Arc::new(HealthHandler)));
        let old_cli = std::fs::read_to_string(endpoint.token_path_for(Client::CommandLine))
            .expect("read old cli key");

        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            request_rotation(&endpoint),
        )
        .await
        .expect("rotation completes before the deadline")
        .expect("request rotation");
        assert!(
            !endpoint.rotate_request_path().exists(),
            "the request marker is removed once handled"
        );
        assert_ne!(
            std::fs::read_to_string(endpoint.token_path_for(Client::CommandLine))
                .expect("read new key"),
            old_cli
        );
        assert_eq!(
            call(&endpoint, "system.health", serde_json::json!({}))
                .await
                .expect("new key works"),
            serde_json::json!({ "ok": true })
        );
        let stream = connect(&endpoint).await.expect("connect");
        assert_eq!(
            call_on(stream, &old_cli, "system.health", &serde_json::json!({}))
                .await
                .expect("old key still drains inside the grace period"),
            serde_json::json!({ "ok": true })
        );

        server.abort();
        let _ = server.await;
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The key a client finds in its file.
    fn key_in(path: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    /// V-04: a client may read a new key as soon as its file is there, so the
    /// daemon must know the key before it writes the file. When only some files
    /// could be written, every key on disk still works, and the files are
    /// repaired with the keys that stay.
    #[test]
    fn a_rotation_that_fails_halfway_locks_nobody_out() {
        let (dir, endpoint) = rotation_endpoint("halfway");
        let keys = Keys::generate();
        let guards = keys.publish(&endpoint).expect("publish keys");
        let cli = endpoint.token_path_for(Client::CommandLine);
        let app = endpoint.token_path_for(Client::App);
        let (old_cli, old_app) = (key_in(&cli).expect("cli"), key_in(&app).expect("app"));

        // A folder in the place of the app's file: only the first write works.
        std::fs::remove_file(&app).expect("remove the app key");
        std::fs::create_dir(&app).expect("block the app key");
        keys.rotate(&endpoint)
            .expect_err("the app key cannot be written");
        std::fs::remove_dir(&app).expect("unblock the app key");

        let on_disk = key_in(&cli).expect("the command line's file");
        assert_eq!(keys.identify(&on_disk), Some(Client::CommandLine));
        assert_eq!(keys.identify(&old_cli), Some(Client::CommandLine));
        assert_eq!(keys.identify(&old_app), Some(Client::App));

        keys.repair_files(&endpoint);
        assert_eq!(key_in(&cli), Some(old_cli), "the key that stays is back");
        assert_eq!(key_in(&app), Some(old_app), "the key that stays is back");
        drop(guards);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// V-04: a frame is up to 1 MiB and is answered before its key is checked,
    /// so what it says about itself is shortened in the log and in the answer.
    #[test]
    fn what_a_stranger_sends_is_not_repeated_at_length() {
        let long = "x".repeat(100_000);
        let named = serde_json::json!("2.0");
        for record in [
            super::schema_mismatch_record("request", Some(&long), &named),
            super::schema_version_missing_record("request", Some(&long)),
        ] {
            assert!(record.to_string().len() < 400, "a log line of {long:.8}...");
        }
        for frame in [
            format!(r#"{{"jsonrpc":"2.0","schema_version":"1.0","id":1,"{long}":1}}"#),
            format!(r#"{{"jsonrpc":"2.0","schema_version":"{long}","id":1}}"#),
        ] {
            let Err((reply, _)) = super::parse_request_fields(&frame, false) else {
                unreachable!("both frames are invalid");
            };
            assert!(reply.to_string().len() < 400, "an answer of {long:.8}...");
        }
    }

    #[test]
    fn oversize_record_reports_limit_and_connection_state() {
        let before_login = super::oversize_record(1024 * 1024, false);
        assert_eq!(before_login["level"], "WARN");
        assert_eq!(before_login["event"], "ipc.frame_rejected_oversize");
        assert_eq!(before_login["max_line_bytes"], 1024 * 1024);
        assert_eq!(before_login["authenticated"], false);
        let known = super::oversize_record(256, true);
        assert_eq!(known["max_line_bytes"], 256);
        assert_eq!(known["authenticated"], true);
    }

    #[tokio::test]
    async fn peer_disconnect_signals_cooperative_cancellation() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        use serde_json::Value;
        use tokio::io::AsyncWriteExt;

        struct WaitForCancel {
            started: Arc<AtomicBool>,
            saw_cancel: Arc<AtomicBool>,
        }
        impl Handler for WaitForCancel {
            fn handle(
                &self,
                _caller: Client,
                _method: &str,
                _params: Value,
            ) -> Result<Value, RpcError> {
                unreachable!("server must route through handle_cancellable");
            }
            fn handle_cancellable(
                &self,
                _caller: Client,
                _method: &str,
                _params: Value,
                cancel: &Arc<AtomicBool>,
            ) -> Result<Value, RpcError> {
                self.started.store(true, Ordering::Release);
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline {
                    if cancel.load(Ordering::Acquire) {
                        self.saw_cancel.store(true, Ordering::Release);
                        return Err(RpcError::new(super::BUSY, "cancelled"));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(serde_json::json!({ "ok": false }))
            }
        }

        let (dir, endpoint) = rotation_endpoint("cancel");
        let listener = bind(&endpoint).expect("bind listener");
        let started = Arc::new(AtomicBool::new(false));
        let saw_cancel = Arc::new(AtomicBool::new(false));
        let handler = Arc::new(WaitForCancel {
            started: Arc::clone(&started),
            saw_cancel: Arc::clone(&saw_cancel),
        });
        let server = tokio::spawn(listener.run(handler));

        let proof = read_key(&endpoint, Client::CommandLine).expect("cli key");
        let request = format!(
            r#"{{"jsonrpc":"2.0","schema_version":"1.0","id":1,"method":"research.backtest","params":{{}},"auth":"{proof}"}}"#
        );

        let mut stream = {
            #[cfg(unix)]
            {
                tokio::net::UnixStream::connect(endpoint.as_str())
                    .await
                    .expect("connect unix socket")
            }
            #[cfg(windows)]
            {
                use tokio::net::windows::named_pipe::ClientOptions;
                let mut open = None;
                for _ in 0..200 {
                    match ClientOptions::new().open(endpoint.as_str()) {
                        Ok(s) => {
                            open = Some(s);
                            break;
                        }
                        Err(err) if err.raw_os_error() == Some(231) => {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        Err(err) => {
                            assert!(err.raw_os_error() == Some(231), "open pipe: {err}");
                        }
                    }
                }
                open.expect("named pipe opened")
            }
        };
        stream
            .write_all(request.as_bytes())
            .await
            .expect("write request");
        stream.write_all(b"\n").await.expect("write newline");
        stream.flush().await.expect("flush request");

        wait_flag(&started).await;
        assert!(started.load(Ordering::Acquire), "handler started");

        // Drop the client connection while the handler is still running.
        drop(stream);

        wait_flag(&saw_cancel).await;
        assert!(
            saw_cancel.load(Ordering::Acquire),
            "dropping the peer must flip the cooperative cancellation flag"
        );
        server.abort();
        std::fs::remove_dir_all(&dir).ok();
    }

    async fn wait_flag(flag: &std::sync::atomic::AtomicBool) {
        for _ in 0..200 {
            if flag.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn rate_limit_error_carries_retry_after_ms_in_data() {
        let error = RpcError::rate_limited(850);
        assert_eq!(error.code, RATE_LIMITED);
        assert_eq!(error.retry_after_ms(), Some(850));
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            json!({
                "code": RATE_LIMITED,
                "message": "the client sent too many requests; try again in 850 ms",
                "data": { "retry_after_ms": 850 },
            })
        );
        let back: RpcError = serde_json::from_value(serde_json::to_value(&error).unwrap()).unwrap();
        assert_eq!(back, error);
        assert_eq!(back.retry_after_ms(), Some(850));
    }

    #[test]
    fn other_errors_leave_the_data_member_out() {
        let client = McpClient {
            name: "hermes".parse().unwrap(),
            id: ap_core::ClientId::from_bytes([7; 16]),
        };
        let error = RpcError::forbidden(Client::Mcp(client), "kill.set");
        let frame = serde_json::to_value(&error).unwrap();
        assert!(frame.get("data").is_none(), "{frame}");
        assert_eq!(error.retry_after_ms(), None);
        let back: RpcError = serde_json::from_value(frame).unwrap();
        assert_eq!(back, error);
    }
}
