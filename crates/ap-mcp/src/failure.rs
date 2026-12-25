//! What a host is told when a tool did not work.

use std::fmt::Display;

use ap_api::McpClient;
use ap_api::ipc::{self, IpcError};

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
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            reason: None,
        }
    }

    /// The arguments are wrong, and `message` says which one and why.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(Code::Validation, message)
    }

    /// The daemon answered, and not with what was asked. `reason` is for the log.
    pub fn strange(reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
            ..Self::new(Code::Internal, COULD_NOT_ANSWER)
        }
    }

    /// Why `client` got no answer from the daemon.
    pub fn of(error: &IpcError, client: McpClient) -> Self {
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
            IpcError::Rpc(refusal) if refusal.code == ipc::INVALID_PARAMS => fixed(
                Code::Validation,
                "the daemon refused the request arguments (for example a window over 20,000 \
                 bars); narrow the request or check the log of this server",
            ),
            IpcError::Rpc(refusal) if refusal.code == ipc::DOMAIN_ERROR => fixed(
                Code::Validation,
                "the daemon could not run the request against current local data (for example \
                 missing or too few stored closed bars); check `market_bars` or the log of this \
                 server",
            ),
            IpcError::Io { .. } | IpcError::Closed => fixed(
                Code::Unavailable,
                "the connection to the daemon broke; the log of this server says why",
            ),
            _ => fixed(Code::Internal, COULD_NOT_ANSWER),
        };
        Self {
            code,
            message,
            reason: Some(error.to_string()),
        }
    }
}

const COULD_NOT_ANSWER: &str = "the daemon could not answer; the log of this server says why";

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
