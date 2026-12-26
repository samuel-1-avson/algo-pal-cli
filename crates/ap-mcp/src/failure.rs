//! What a host is told when a tool did not work.

use std::fmt::Display;

use ap_api::McpClient;
use ap_api::ipc::{self, IpcError};

/// Why a tool did not work, in the words of the plan (§9.4, `M-03`).
#[allow(
    dead_code,
    reason = "the codes of the plan's taxonomy; M-04 and M-05 map drafts and orders onto the last four"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// The arguments do not fit the tool, or the daemon refused them.
    Validation,
    /// The client has no access, or not to this.
    Forbidden,
    /// The risk layer refused an order or a control.
    RiskRejected,
    /// A proposal or order id was used for a different request.
    IdempotencyConflict,
    /// The proposal waited too long and expired.
    ProposalExpired,
    /// There is no daemon that answers.
    Unavailable,
    /// The kill switch halts trading and refused the request.
    KillSwitchActive,
    /// The client sent too many requests; the text says `retry_after_ms`.
    RateLimited,
    /// The daemon speaks another schema version of the local protocol.
    SchemaMismatch,
    /// Anything else.
    Internal,
}

impl Code {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Validation => "VALIDATION_ERROR",
            Self::Forbidden => "FORBIDDEN_TIER",
            Self::RiskRejected => "RISK_REJECTED",
            Self::IdempotencyConflict => "IDEMPOTENCY_CONFLICT",
            Self::ProposalExpired => "PROPOSAL_EXPIRED",
            Self::Unavailable => "DAEMON_UNAVAILABLE",
            Self::KillSwitchActive => "KILL_SWITCH_ACTIVE",
            Self::RateLimited => "RATE_LIMITED",
            Self::SchemaMismatch => "SCHEMA_MISMATCH",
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
    /// How long a [`Code::RateLimited`] refusal asks the host to wait.
    retry_after_ms: Option<u64>,
}

impl Failure {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            reason: None,
            retry_after_ms: None,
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
            (Code::Forbidden, message, None::<u64>)
        };
        let fixed = |code, message: &str| (code, message.to_owned(), None::<u64>);
        let (code, message, retry_after_ms) = match error {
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
            IpcError::Rpc(refusal) if refusal.code == ipc::RATE_LIMITED => (
                Code::RateLimited,
                "too many requests from this MCP client; wait for the daemon's rate \
                 limit to refill"
                    .to_owned(),
                refusal.retry_after_ms(),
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
            IpcError::Rpc(refusal)
                if refusal.code == ipc::INVALID_REQUEST
                    && refusal.message.contains("schema_version") =>
            {
                fixed(
                    Code::SchemaMismatch,
                    "the daemon speaks another schema version of the local protocol; update \
                     Algo Pal on this computer and try again",
                )
            }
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
            retry_after_ms,
        }
    }
}

const COULD_NOT_ANSWER: &str = "the daemon could not answer; the log of this server says why";

impl Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)?;
        if let Some(retry_after_ms) = self.retry_after_ms {
            write!(formatter, "; retry_after_ms={retry_after_ms}")?;
        }
        Ok(())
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
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use ap_api::McpClient;
    use ap_api::ipc::{self, IpcError, RpcError};

    use super::{Code, Failure, short};

    fn hermes() -> McpClient {
        McpClient {
            name: "hermes".parse().unwrap(),
            id: ap_core::ClientId::from_bytes([7; 16]),
        }
    }

    #[test]
    fn a_long_text_is_cut_between_two_characters() {
        assert_eq!(short("store"), "store");
        assert_eq!(short(&"x".repeat(100)).len(), 64);
        assert_eq!(short(&"\u{20ac}".repeat(100)), "\u{20ac}".repeat(22));
    }

    #[test]
    fn rate_limit_refusal_is_typed_with_retry_after_ms() {
        let error = IpcError::Rpc(RpcError::rate_limited(850));
        let failure = Failure::of(&error, hermes());
        assert_eq!(failure.code, Code::RateLimited);
        let text = failure.to_string();
        assert!(text.starts_with("RATE_LIMITED: "), "{text}");
        assert!(text.contains("retry_after_ms=850"), "{text}");
    }

    #[test]
    fn a_schema_mismatch_refusal_is_typed() {
        let error = IpcError::Rpc(RpcError::invalid_request(
            "the request schema_version is not 1.0",
        ));
        let failure = Failure::of(&error, hermes());
        assert_eq!(failure.code, Code::SchemaMismatch);
        assert!(
            failure.to_string().starts_with("SCHEMA_MISMATCH: "),
            "{failure}"
        );
    }

    #[test]
    fn every_code_of_the_taxonomy_has_one_name() {
        assert_eq!(Code::Validation.as_str(), "VALIDATION_ERROR");
        assert_eq!(Code::Forbidden.as_str(), "FORBIDDEN_TIER");
        assert_eq!(Code::RiskRejected.as_str(), "RISK_REJECTED");
        assert_eq!(Code::IdempotencyConflict.as_str(), "IDEMPOTENCY_CONFLICT");
        assert_eq!(Code::ProposalExpired.as_str(), "PROPOSAL_EXPIRED");
        assert_eq!(Code::Unavailable.as_str(), "DAEMON_UNAVAILABLE");
        assert_eq!(Code::KillSwitchActive.as_str(), "KILL_SWITCH_ACTIVE");
        assert_eq!(Code::RateLimited.as_str(), "RATE_LIMITED");
        assert_eq!(Code::SchemaMismatch.as_str(), "SCHEMA_MISMATCH");
        assert_eq!(Code::Internal.as_str(), "INTERNAL_ERROR");
    }

    #[test]
    fn unauthenticated_daemon_answer_is_forbidden() {
        let error = IpcError::Rpc(RpcError::unauthorized());
        let failure = Failure::of(&error, hermes());
        assert_eq!(failure.code, Code::Forbidden);
        assert_eq!(Code::Forbidden.as_str(), "FORBIDDEN_TIER");
    }

    #[test]
    fn unavailable_daemon_is_typed_unavailable() {
        let error = IpcError::NotRunning {
            endpoint: "test".to_owned(),
        };
        let failure = Failure::of(&error, hermes());
        assert_eq!(failure.code, Code::Unavailable);
        assert!("DAEMON_UNAVAILABLE: ".len() <= failure.to_string().len());
        let busy = Failure::of(&IpcError::Rpc(RpcError::busy(64)), hermes());
        assert_eq!(busy.code, Code::Unavailable);
        assert_eq!(ipc::BUSY, -32003);
    }
}
