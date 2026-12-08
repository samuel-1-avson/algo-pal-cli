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
//! On Unix the endpoint is a domain socket path, bound with mode `0600`. On
//! Windows it is a named pipe. Windows pipes here use the default security
//! descriptor, which admits the owner, administrators and SYSTEM. A descriptor
//! that admits only the current user is a follow-up, because it needs a
//! `SECURITY_ATTRIBUTES` value and this crate forbids `unsafe`.
//!
//! # Liveness
//!
//! [`is_live`] is a synchronous probe, so the ledger commands can refuse to
//! write while a daemon owns the store. A server that starts on an endpoint
//! another daemon holds fails to bind, and that failure is the second guard.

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
    /// The endpoint for a data directory: `algopal.sock` inside it on Unix, and
    /// a pipe named for a hash of the directory on Windows, so two data
    /// directories never share a pipe.
    #[must_use]
    pub fn for_data_dir(data_dir: &Path) -> Self {
        if cfg!(windows) {
            Self {
                raw: format!(r"\\.\pipe\algopal-{:016x}", fnv1a(&data_dir.to_string_lossy())),
            }
        } else {
            Self {
                raw: data_dir.join("algopal.sock").to_string_lossy().into_owned(),
            }
        }
    }

    /// An endpoint from its raw spelling: a socket path or a `\\.\pipe\` name.
    #[must_use]
    pub fn from_raw(raw: impl Into<String>) -> Self {
        Self { raw: raw.into() }
    }

    /// The raw spelling, for messages and for the platform binding.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// The socket path (Unix only meaningful; kept for symmetry).
    #[must_use]
    pub fn path(&self) -> PathBuf {
        PathBuf::from(&self.raw)
    }
}

/// 64-bit FNV-1a, enough to tell data directories apart in a pipe name.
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

/// Probes an endpoint without a request. Synchronous, for the ledger commands.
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
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(endpoint.as_str())
        .is_ok()
}

/// Calls one method on a daemon and returns its result.
///
/// # Errors
///
/// [`IpcError::NotRunning`] when no daemon answers, [`IpcError::Rpc`] for an
/// error object, and the transport errors otherwise.
pub async fn call(endpoint: &Endpoint, method: &str, params: Value) -> Result<Value, IpcError> {
    let stream = connect(endpoint).await?;
    exchange(stream, method, params).await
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
async fn connect(endpoint: &Endpoint) -> Result<tokio::net::windows::named_pipe::NamedPipeClient, IpcError> {
    use tokio::net::windows::named_pipe::ClientOptions;
    // ERROR_PIPE_BUSY (231): every instance is serving a client. Retry briefly.
    for _ in 0..50 {
        match ClientOptions::new().open(endpoint.as_str()) {
            Ok(client) => return Ok(client),
            Err(error) if error.raw_os_error() == Some(231) => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            Err(_) => {
                return Err(IpcError::NotRunning {
                    endpoint: endpoint.as_str().to_owned(),
                });
            }
        }
    }
    Err(IpcError::NotRunning {
        endpoint: endpoint.as_str().to_owned(),
    })
}

async fn exchange<S>(stream: S, method: &str, params: Value) -> Result<Value, IpcError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read, mut write) = tokio::io::split(stream);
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
    write.write_all(&frame).await?;
    write.flush().await?;

    let mut lines = BufReader::new(read).lines();
    let line = lines.next_line().await?.ok_or(IpcError::Closed)?;
    let mut response: Value = serde_json::from_str(&line).map_err(|error| IpcError::Protocol {
        message: error.to_string(),
    })?;
    if let Some(error) = response.get("error").cloned() {
        let error: RpcError = serde_json::from_value(error).map_err(|error| IpcError::Protocol {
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

/// Serves `handler` on `endpoint` until the task is dropped.
///
/// # Errors
///
/// [`IpcError::Io`] when the endpoint cannot be bound, for example because
/// another daemon already holds it.
#[cfg(unix)]
pub async fn serve<H: Handler>(endpoint: &Endpoint, handler: Arc<H>) -> Result<(), IpcError> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;

    let path = endpoint.path();
    if is_live(endpoint) {
        return Err(IpcError::Io {
            message: format!("{} is already served", endpoint.as_str()),
        });
    }
    // A stale socket file from a killed daemon is safe to remove: nothing answers on it.
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    loop {
        let (stream, _) = listener.accept().await?;
        let handler = Arc::clone(&handler);
        tokio::spawn(async move {
            let _ = serve_connection(stream, handler).await;
        });
    }
}

/// Serves `handler` on `endpoint` until the task is dropped.
///
/// # Errors
///
/// [`IpcError::Io`] when the pipe cannot be created, for example because
/// another daemon already holds it.
#[cfg(windows)]
pub async fn serve<H: Handler>(endpoint: &Endpoint, handler: Arc<H>) -> Result<(), IpcError> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let name = endpoint.as_str();
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(name)?;
    loop {
        server.connect().await?;
        let connected = server;
        // Create the next instance before handing this one off, so a client
        // never finds the name without a free instance.
        server = ServerOptions::new().create(name)?;
        let handler = Arc::clone(&handler);
        tokio::spawn(async move {
            let _ = serve_connection(connected, handler).await;
        });
    }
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
    let Some(method) = request.get("method").and_then(Value::as_str).map(str::to_owned) else {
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
