//! The protocol side: the greeting, the list of tools, the calls and their log.

use std::borrow::Cow;
use std::time::Instant;

use ap_api::McpClient;
use ap_api::ipc::Endpoint;
use jiff::Timestamp;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    Implementation, ListResourceTemplatesResult, ListResourcesResult, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ReadResourceRequestParams, ReadResourceResponse,
    ReadResourceResult, ResourceContents, ServerCapabilities, ServerConfig,
};
use rmcp::service::{RequestContext, ServerInitializeError};
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::{RoleServer, ServerHandler, ServiceExt};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::envelope;
use crate::failure::{Code, Failure, short};
use crate::resources::{Asked, MIME, Refusal, Resource};
use crate::tools::Tool;

/// The protocol versions that this server speaks, the older one first.
///
/// They are named here and not taken from the library, so an update of it does not
/// change what a host gets. Two, because hosts do not all move at the same time.
const VERSIONS: [ProtocolVersion; 2] = [ProtocolVersion::V_2025_06_18, PREFERRED];

/// The version for a host that wishes for one that is not in [`VERSIONS`]. The host
/// then decides whether it goes on.
const PREFERRED: ProtocolVersion = ProtocolVersion::V_2025_11_25;

/// The longest line a host may send, as much as the daemon takes, and the largest answer
/// that it gets.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// How many names of arguments the log has at most.
const LOGGED_ARGUMENTS: usize = 8;

/// An MCP server for one client and one ledger.
///
/// It keeps nothing and decides nothing. Each call of a tool asks the daemon with the
/// key of the client, and the daemon decides what the client may do.
#[derive(Debug, Clone)]
pub struct Server {
    endpoint: Endpoint,
    client: McpClient,
}

/// Why a server ended that should have gone on.
#[derive(Debug, thiserror::Error)]
#[error("the MCP connection failed: {0}")]
pub struct ServeError(String);

impl Server {
    /// A server that asks the daemon at `endpoint` as `client`.
    #[must_use]
    pub const fn new(endpoint: Endpoint, client: McpClient) -> Self {
        Self { endpoint, client }
    }

    /// Serves a host on the standard input and output until the host closes them.
    ///
    /// Nothing else may write to the standard output meanwhile, or hold its lock: the
    /// answers are written on another thread.
    ///
    /// # Errors
    ///
    /// The same as [`Self::run`].
    pub async fn run_stdio(self) -> Result<(), ServeError> {
        self.run(tokio::io::stdin(), tokio::io::stdout()).await
    }

    /// Serves a host that writes to `read` and reads from `write`, until it ends the
    /// connection.
    ///
    /// # Errors
    ///
    /// [`ServeError`] when the host does not begin with the greeting, or the
    /// connection breaks.
    pub async fn run<R, W>(self, read: R, write: W) -> Result<(), ServeError>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let transport =
            AsyncRwTransport::new_server(read, write).with_max_line_length(MAX_LINE_BYTES);
        let service = match self.serve(transport).await {
            Ok(service) => service,
            // A host that looks whether the program starts, and says nothing.
            Err(ServerInitializeError::ConnectionClosed(_)) => return Ok(()),
            Err(error) => return Err(ServeError(short(&error.to_string()).to_owned())),
        };
        match service.waiting().await {
            Ok(_) => Ok(()),
            Err(error) => Err(ServeError(error.to_string())),
        }
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let name = Implementation::new("algopal", env!("CARGO_PKG_VERSION")).with_title("Algo Pal");
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_protocol_version(PREFERRED)
        .with_server_info(name)
        .with_instructions(envelope::INSTRUCTIONS)
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Owned(VERSIONS.to_vec())
    }

    fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> {
        let asks_for_more = request.is_some_and(|request| request.cursor.is_some());
        std::future::ready(if asks_for_more {
            Err(ErrorData::invalid_params(
                "the list of tools has one page",
                None,
            ))
        } else {
            let tools = Tool::ALL.into_iter().map(Tool::definition).collect();
            Ok(ListToolsResult::with_all_items(tools))
        })
    }

    fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListResourcesResult, ErrorData>> {
        let asks_for_more = request.is_some_and(|request| request.cursor.is_some());
        std::future::ready(if asks_for_more {
            Err(ErrorData::invalid_params(
                "the list of resources has one page",
                None,
            ))
        } else {
            let resources = Resource::LISTED
                .into_iter()
                .map(Resource::definition)
                .collect();
            Ok(ListResourcesResult::with_all_items(resources))
        })
    }

    fn list_resource_templates(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListResourceTemplatesResult, ErrorData>> {
        let asks_for_more = request.is_some_and(|request| request.cursor.is_some());
        std::future::ready(if asks_for_more {
            Err(ErrorData::invalid_params(
                "the list of resource templates has one page",
                None,
            ))
        } else {
            let templates = Resource::TEMPLATED
                .into_iter()
                .map(Resource::template)
                .collect();
            Ok(ListResourceTemplatesResult::with_all_items(templates))
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let began = Instant::now();
        let arguments = request.arguments.unwrap_or_default();
        let Some(tool) = Tool::named(&request.name) else {
            let name = short(&request.name);
            tracing::info!(
                mcp_client = %self.client.name,
                tool = name,
                status = "UNKNOWN_TOOL",
                "mcp tool call"
            );
            return Err(ErrorData::invalid_params(
                format!("there is no tool `{name}`"),
                None,
            ));
        };
        let outcome = tool.run(&self.endpoint, self.client, &arguments).await;
        let outcome = outcome
            .map(|data| {
                let envelope = envelope::wrap(
                    tool.source(),
                    tool.untrusted(&data),
                    &data,
                    Timestamp::now(),
                );
                CallToolResult::structured(envelope)
            })
            .and_then(|result| {
                let bytes = size(&result);
                if bytes <= MAX_LINE_BYTES {
                    return Ok(result);
                }
                Err(Failure::invalid(format!(
                    "the answer would have {bytes} bytes, and this server gives at most \
                 {MAX_LINE_BYTES}; ask for less"
                )))
            });
        // A tool that did not work is an answer that the language model can read. An
        // error of the protocol often is not shown to it.
        let (status, reason, result) = match outcome {
            Ok(result) => ("ok", None, result),
            Err(failure) => {
                let said = vec![ContentBlock::text(failure.to_string())];
                let status = failure.code.as_str();
                (status, failure.reason, CallToolResult::error(said))
            }
        };
        let response_bytes = size(&result);
        let names = arguments.keys().take(LOGGED_ARGUMENTS);
        let names: Vec<&str> = names.map(|name| short(name)).collect();
        tracing::info!(
            mcp_client = %self.client.name,
            tool = tool.name(),
            tier = tool.tier(),
            arguments = ?names,
            duration_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            response_bytes,
            status,
            reason,
            "mcp tool call"
        );
        Ok(result.into())
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let began = Instant::now();
        let uri = short(&request.uri).to_owned();
        let asked = match Asked::parse(&request.uri) {
            Ok(asked) => asked,
            Err(Refusal::Missing(message)) => {
                self.log_read("", &uri, began, 0, "UNKNOWN_RESOURCE", None);
                return Err(ErrorData::resource_not_found(message, None));
            }
            Err(Refusal::Invalid(failure)) => {
                let error = error_of(&failure);
                self.log_read(
                    "",
                    &uri,
                    began,
                    0,
                    failure.code.as_str(),
                    failure.reason.as_deref(),
                );
                return Err(error);
            }
        };
        let resource = asked.resource().name();
        let outcome = asked
            .read(&self.endpoint, self.client)
            .await
            .and_then(|value| document(&request.uri, &value));
        let (status, reason, answer) = match outcome {
            Ok(result) => ("ok", None, Ok(result)),
            Err(failure) => {
                let error = error_of(&failure);
                let status = failure.code.as_str();
                (status, failure.reason, Err(error))
            }
        };
        let response_bytes = answer.as_ref().map_or(0, read_size);
        self.log_read(
            resource,
            &uri,
            began,
            response_bytes,
            status,
            reason.as_deref(),
        );
        answer.map(Into::into)
    }
}

impl Server {
    /// One line of the log for a read of a resource. `resource` is empty when the URI
    /// named none of this server before the read failed.
    fn log_read(
        &self,
        resource: &str,
        uri: &str,
        began: Instant,
        response_bytes: usize,
        status: &str,
        reason: Option<&str>,
    ) {
        tracing::info!(
            mcp_client = %self.client.name,
            resource,
            uri,
            duration_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            response_bytes,
            status,
            reason,
            "mcp resource read"
        );
    }
}

/// The answer of a read of a resource: its document as the text of one content, if it
/// fits in a line to the host.
fn document(uri: &str, value: &Value) -> Result<ReadResourceResult, Failure> {
    let text = serde_json::to_string(value).map_err(|error| Failure::strange(error.to_string()))?;
    let contents = ResourceContents::text(text, uri).with_mime_type(MIME);
    let result = ReadResourceResult::new(vec![contents]);
    let bytes = read_size(&result);
    if bytes <= MAX_LINE_BYTES {
        return Ok(result);
    }
    Err(Failure::invalid(format!(
        "the answer would have {bytes} bytes, and this server gives at most \
         {MAX_LINE_BYTES}; ask for less"
    )))
}

/// The error of the protocol for a read that did not work: one whose arguments do not
/// hold is the host's to fix, and anything else is the daemon's or this server's.
fn error_of(failure: &Failure) -> ErrorData {
    let message = failure.to_string();
    if failure.code == Code::Validation {
        ErrorData::invalid_params(message, None)
    } else {
        ErrorData::internal_error(message, None)
    }
}

/// How many bytes `result` takes in the line for the host.
fn size(result: &CallToolResult) -> usize {
    serde_json::to_vec(result).map_or(0, |line| line.len())
}

/// How many bytes the read `result` takes in the line for the host.
fn read_size(result: &ReadResourceResult) -> usize {
    serde_json::to_vec(result).map_or(0, |line| line.len())
}
