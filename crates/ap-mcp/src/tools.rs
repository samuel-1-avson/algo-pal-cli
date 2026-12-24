//! The tools: what a host is told about each, and what each does.
//!
//! This is the one place that defines them. The answer to `tools/list`, the check of
//! the arguments and the log all come from [`Tool`].

use std::fmt::Display;
use std::sync::Arc;
use std::time::Duration;

use ap_api::ipc::{self, Client, Endpoint, IpcError};
use ap_api::{METHOD_SYSTEM_HEALTH, McpClient};
use rmcp::model::{self, JsonObject, ToolAnnotations};
use serde_json::{Value, json};

/// How long a daemon may take to answer.
const PATIENCE: Duration = ap_api::monitor::READ_LIMIT;

/// What of the daemon's health a host sees.
///
/// A host can send all of it to the company behind its language model. So this is a
/// list of what to give, and a field that the daemon gets later is not in it by
/// itself. Not in it are the paths of the ledger and the endpoint, which have the
/// name of the user in them, the account and the process number.
const HEALTH_FIELDS: [&str; 20] = [
    "ok",
    "version",
    "startedAt",
    "uptimeMs",
    "heartbeatAt",
    "barSource",
    "feed",
    "feedLagS",
    "books",
    "history",
    "pumps",
    "events",
    "pumpErrors",
    "pumpFailing",
    "lastPumpError",
    "lastPumpErrorAt",
    "http429Count",
    "walBytes",
    "ledger",
    "alerts",
];

/// A tool of this server. Each only reads (T0); a tool that proposes a change comes
/// with `M-04`, and one that approves a change never comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// `system.health` of the daemon.
    DaemonHealth,
}

impl Tool {
    /// All of them, in the order of the list.
    pub const ALL: [Self; 1] = [Self::DaemonHealth];

    /// The tool that a host calls by `name`.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::DaemonHealth => "daemon_health",
        }
    }

    /// The tier of the plan, for the log.
    pub const fn tier(self) -> &'static str {
        match self {
            Self::DaemonHealth => "T0",
        }
    }

    /// What a host is told about it.
    pub fn definition(self) -> model::Tool {
        let (title, description, properties) = match self {
            Self::DaemonHealth => (
                "Health of the daemon",
                "Says how the local Algo Pal daemon is: how long it runs, its price feed, \
                 its trading loop, its ledger file and the alerts that need the owner. \
                 Trading is on paper only. Times are Unix milliseconds. This tool reads \
                 and changes nothing.",
                JsonObject::new(),
            ),
        };
        let mut schema = JsonObject::new();
        schema.insert(
            "$schema".to_owned(),
            json!("https://json-schema.org/draft/2020-12/schema"),
        );
        schema.insert("type".to_owned(), json!("object"));
        schema.insert("additionalProperties".to_owned(), json!(false));
        schema.insert("properties".to_owned(), Value::Object(properties));
        model::Tool::new(self.name(), description, Arc::new(schema))
            .with_title(title)
            .with_annotations(
                ToolAnnotations::new()
                    .read_only(true)
                    .destructive(false)
                    .idempotent(true)
                    .open_world(false),
            )
    }

    /// Runs it for `client`.
    pub async fn run(
        self,
        endpoint: &Endpoint,
        client: McpClient,
        arguments: &JsonObject,
    ) -> Result<Value, Failure> {
        match self {
            Self::DaemonHealth => {
                if let Some(name) = arguments.keys().next() {
                    return Err(Failure::new(
                        Code::Validation,
                        format!("{} takes no arguments, not `{}`", self.name(), short(name)),
                    ));
                }
                let health = ask(endpoint, client, METHOD_SYSTEM_HEALTH).await?;
                let Value::Object(mut health) = health else {
                    return Err(Failure::new(
                        Code::Internal,
                        "the daemon said something that is not its health",
                    ));
                };
                health.retain(|field, _| HEALTH_FIELDS.contains(&field.as_str()));
                Ok(Value::Object(health))
            }
        }
    }
}

/// Asks the daemon with the key of `client`, and with no other.
async fn ask(endpoint: &Endpoint, client: McpClient, method: &str) -> Result<Value, Failure> {
    let call = ipc::call_as(endpoint, Client::Mcp(client), method, json!({}));
    match tokio::time::timeout(PATIENCE, call).await {
        Ok(answer) => answer.map_err(|error| Failure::of(&error, client)),
        Err(_) => Err(Failure::new(
            Code::Unavailable,
            format!("the daemon did not answer within {} s", PATIENCE.as_secs()),
        )),
    }
}

/// Why a tool did not work, in the words of the plan (§9.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// The arguments do not fit the tool.
    Validation,
    /// The client has no access, or not to this.
    Forbidden,
    /// There is no daemon that answers.
    Unavailable,
    /// Anything else.
    Internal,
}

impl Code {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Validation => "VALIDATION_ERROR",
            Self::Forbidden => "FORBIDDEN_TIER",
            Self::Unavailable => "DAEMON_UNAVAILABLE",
            Self::Internal => "INTERNAL_ERROR",
        }
    }
}

/// What a host is told instead of a result.
#[derive(Debug)]
pub struct Failure {
    pub code: Code,
    message: String,
    /// The reason in the words of the daemon or the system, for the log only. It can
    /// name a file, and with it the user of this computer.
    pub reason: Option<String>,
}

impl Failure {
    fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            reason: None,
        }
    }

    /// Why `client` got no answer from the daemon.
    fn of(error: &IpcError, client: McpClient) -> Self {
        let no_access = || {
            let name = client.name;
            let message = format!(
                "{name} has no access to the daemon. The owner of this computer lets it in \
                 with `algopal mcp clients grant {name}`; the log of this server says more"
            );
            (Code::Forbidden, message)
        };
        let fixed = |code, message: &str| (code, message.to_owned());
        let (code, message) = match error {
            IpcError::NotRunning { .. } => fixed(
                Code::Unavailable,
                "no Algo Pal daemon runs for this ledger. The owner of this computer starts \
                 it with `algopal daemon start`",
            ),
            IpcError::NoKey { .. } => no_access(),
            IpcError::Rpc(refusal) if refusal.code == ipc::UNAUTHORIZED => no_access(),
            IpcError::Rpc(refusal) if refusal.code == ipc::FORBIDDEN => fixed(
                Code::Forbidden,
                "the daemon does not let an MCP client do this",
            ),
            IpcError::Rpc(refusal) if refusal.code == ipc::BUSY => {
                fixed(Code::Unavailable, "the daemon is busy; try again later")
            }
            IpcError::Io { .. } | IpcError::Closed => fixed(
                Code::Unavailable,
                "the connection to the daemon broke; the log of this server says why",
            ),
            _ => fixed(
                Code::Internal,
                "the daemon could not answer; the log of this server says why",
            ),
        };
        Self {
            code,
            message,
            reason: Some(error.to_string()),
        }
    }
}

impl Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)
    }
}

/// The beginning of a text that a host sent, for a message or the log.
pub fn short(text: &str) -> &str {
    const LONGEST: usize = 64;
    let end = text
        .char_indices()
        .map(|(at, _)| at)
        .find(|at| *at >= LONGEST);
    &text[..end.unwrap_or(text.len())]
}

#[cfg(test)]
mod tests {
    use super::short;

    #[test]
    fn a_long_text_is_cut_between_two_characters() {
        assert_eq!(short("store"), "store");
        assert_eq!(short(&"x".repeat(100)).len(), 64);
        assert_eq!(short(&"\u{20ac}".repeat(100)), "\u{20ac}".repeat(22));
    }
}
