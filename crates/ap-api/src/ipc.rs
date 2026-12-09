//! JSON-RPC 2.0 over a local endpoint (`TARGET_ARCHITECTURE` §10.1).
//!
//! # Framing
//!
//! One JSON object per line. A connection may carry any number of
//! request-response pairs, answered in order. Requests run one at a time per
//! connection, so a client that needs parallel work opens more connections.
//!
//! # Endpoint
//!
//! The endpoint belongs to one ledger store: [`Endpoint::for_store`] derives it
//! from the store path, so two stores never share one. On Unix it is a domain
//! socket in the per-user runtime or temp directory, bound with mode `0600`. On
//! Windows it is a named pipe. The pipe uses the default security descriptor, which admits the owner,
//! administrators and SYSTEM. A descriptor that admits only the current user is
//! a follow-up, because it needs a `SECURITY_ATTRIBUTES` value and this crate
//! forbids `unsafe`.
//!
//! # Ownership
//!
//! [`bind`] claims the endpoint and fails when another server holds it. A daemon
//! binds before it opens the ledger, so a CLI that probes with [`is_live`] sees
//! the claim before the daemon writes anything.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// The JSON-RPC protocol version every frame carries.
pub const JSONRPC_VERSION: &str = "2.0";

/// Method not found (JSON-RPC 2.0 standard code).
pub const METHOD_NOT_FOUND: i64 = -32601;

/// Invalid method parameters (JSON-RPC 2.0 standard code).
pub const INVALID_PARAMS: i64 = -32602;

/// A refusal or failure from the server's domain (implementation-defined).
pub const DOMAIN_ERROR: i64 = -32000;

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
}

impl RpcError {
    /// Builds an error object.
    #[must_use]
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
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

    /// The server refused or failed the call in its domain.
    #[must_use]
    pub fn domain(message: impl Into<String>) -> Self {
        Self::new(DOMAIN_ERROR, message)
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

impl Endpoint {
    /// The endpoint for the ledger at `store`.
    ///
    /// The name hashes the full store path, so two stores get two endpoints. On
    /// Unix the socket lives in the per-user runtime directory, or the temporary
    /// directory, not beside the store: a socket path is capped at about 104
    /// bytes on macOS, and a store path under the data directory can exceed that.
    #[must_use]
    pub fn for_store(store: &Path) -> Self {
        let key = format!("{:016x}", fnv1a(&store.to_string_lossy()));
        if cfg!(windows) {
            Self {
                raw: format!(r"\\.\pipe\algopal-{key}"),
            }
        } else {
            Self {
                raw: socket_dir()
                    .join(format!("algopal-{key}.sock"))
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

    /// The socket path on Unix.
    #[cfg(unix)]
    fn path(&self) -> PathBuf {
        PathBuf::from(&self.raw)
    }
}

/// The directory for Unix sockets: `$XDG_RUNTIME_DIR` when the system sets one
/// (per user, mode `0700`), otherwise the temporary directory (per user on macOS).
fn socket_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
}

/// 64-bit FNV-1a, enough to tell store paths apart in an endpoint name.
fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Answers one request. Implementations must be cheap to call from any thread:
/// the server runs each call on the blocking pool.
pub trait Handler: Send + Sync + 'static {
    /// Serves `method` with `params`, or refuses with a [`RpcError`].
    ///
    /// # Errors
    ///
    /// Returns the error object to send back to the caller.
    fn handle(&self, method: &str, params: Value) -> Result<Value, RpcError>;
}

/// Probes an endpoint without sending a request.
///
/// A pipe whose instances are all busy counts as live: a daemon is serving
/// clients, and a writer that treated it as absent would race the daemon.
#[must_use]
pub fn is_live(endpoint: &Endpoint) -> bool {
    probe(endpoint)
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
}

/// Claims `endpoint` so that no other server can serve it.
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
    let socket = tokio::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(Listener { socket, path })
}

/// Claims `endpoint` so that no other server can serve it.
///
/// # Errors
///
/// [`IpcError::Io`] when another server holds the endpoint or it cannot be
/// created.
#[cfg(windows)]
pub fn bind(endpoint: &Endpoint) -> Result<Listener, IpcError> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let name = endpoint.as_str().to_owned();
    let next = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&name)
        .map_err(|error| IpcError::Io {
            message: format!("cannot serve {name}: {error}"),
        })?;
    Ok(Listener { next, name })
}

#[cfg(unix)]
impl Listener {
    /// Serves `handler` until the listener fails.
    ///
    /// # Errors
    ///
    /// [`IpcError::Io`] when accepting a connection fails.
    pub async fn run<H: Handler>(self, handler: Arc<H>) -> Result<(), IpcError> {
        loop {
            let (stream, _) = self.socket.accept().await?;
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let _ = serve_connection(stream, handler).await;
            });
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
    /// # Errors
    ///
    /// [`IpcError::Io`] when a pipe instance cannot be connected or created.
    pub async fn run<H: Handler>(self, handler: Arc<H>) -> Result<(), IpcError> {
        use tokio::net::windows::named_pipe::ServerOptions;

        let mut server = self.next;
        loop {
            server.connect().await?;
            let connected = server;
            // Create the next instance before handing this one off, so a client
            // never finds the name without a free instance.
            server = ServerOptions::new().create(&self.name)?;
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let _ = serve_connection(connected, handler).await;
            });
        }
    }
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
    let frame = request_frame(method, &params)?;
    let line = exchange(endpoint, &frame).await?;
    parse_response(&line)
}

/// Calls one method on a daemon from synchronous code.
///
/// The ledger commands are synchronous, so they use this instead of [`call`].
///
/// # Errors
///
/// The same errors as [`call`].
#[cfg(unix)]
pub fn call_blocking(endpoint: &Endpoint, method: &str, params: &Value) -> Result<Value, IpcError> {
    let frame = request_frame(method, params)?;
    let mut stream = std::os::unix::net::UnixStream::connect(endpoint.path()).map_err(|_| {
        IpcError::NotRunning {
            endpoint: endpoint.as_str().to_owned(),
        }
    })?;
    std::io::Write::write_all(&mut stream, &frame)?;
    let line = read_line_blocking(&stream)?;
    parse_response(&line)
}

/// Calls one method on a daemon from synchronous code.
///
/// The ledger commands are synchronous, so they use this instead of [`call`].
///
/// # Errors
///
/// The same errors as [`call`].
#[cfg(windows)]
pub fn call_blocking(endpoint: &Endpoint, method: &str, params: &Value) -> Result<Value, IpcError> {
    let frame = request_frame(method, params)?;
    let mut pipe = open_pipe_blocking(endpoint)?;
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
fn request_frame(method: &str, params: &Value) -> Result<Vec<u8>, IpcError> {
    let request = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": 1,
        "method": method,
        "params": params,
    });
    let mut frame = serde_json::to_vec(&request).map_err(|error| IpcError::Protocol {
        message: error.to_string(),
    })?;
    frame.push(b'\n');
    Ok(frame)
}

/// Reads a response line and returns its `result`, or the error it carries.
fn parse_response(line: &str) -> Result<Value, IpcError> {
    let mut response: Value =
        serde_json::from_str(line.trim_end()).map_err(|error| IpcError::Protocol {
            message: error.to_string(),
        })?;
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
async fn exchange(endpoint: &Endpoint, frame: &[u8]) -> Result<String, IpcError> {
    let stream = tokio::net::UnixStream::connect(endpoint.path())
        .await
        .map_err(|_| IpcError::NotRunning {
            endpoint: endpoint.as_str().to_owned(),
        })?;
    exchange_on(stream, frame).await
}

#[cfg(windows)]
async fn exchange(endpoint: &Endpoint, frame: &[u8]) -> Result<String, IpcError> {
    use tokio::net::windows::named_pipe::ClientOptions;

    // ERROR_PIPE_BUSY: every instance is serving a client. Retry briefly.
    for _ in 0..200 {
        match ClientOptions::new().open(endpoint.as_str()) {
            Ok(client) => return exchange_on(client, frame).await,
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

async fn serve_connection<S, H>(stream: S, handler: Arc<H>) -> Result<(), IpcError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    H: Handler,
{
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await? {
        let reply = answer(&line, &handler).await;
        let mut frame = serde_json::to_vec(&reply).map_err(|error| IpcError::Protocol {
            message: error.to_string(),
        })?;
        frame.push(b'\n');
        write.write_all(&frame).await?;
        write.flush().await?;
    }
    Ok(())
}

/// Builds the response object for one request line.
async fn answer<H: Handler>(line: &str, handler: &Arc<H>) -> Value {
    let request: Value = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(error) => {
            return error_reply(
                &Value::Null,
                &RpcError::invalid_params(format!("not JSON: {error}")),
            );
        }
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = request
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return error_reply(&id, &RpcError::invalid_params("missing method"));
    };
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let handler = Arc::clone(handler);
    let outcome = tokio::task::spawn_blocking(move || handler.handle(&method, params)).await;
    match outcome {
        Ok(Ok(result)) => json!({ "jsonrpc": JSONRPC_VERSION, "id": id, "result": result }),
        Ok(Err(error)) => error_reply(&id, &error),
        Err(_) => error_reply(&id, &RpcError::domain("the request handler panicked")),
    }
}

fn error_reply(id: &Value, error: &RpcError) -> Value {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": { "code": error.code, "message": error.message },
    })
}
