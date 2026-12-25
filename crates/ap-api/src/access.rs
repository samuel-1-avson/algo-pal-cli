//! Who calls the daemon, and what each caller may do (AP-023, D-111).
//!
//! The daemon writes one key per kind of client when it binds its endpoint
//! ([`crate::ipc::Endpoint::token_path_for`]). The key a request carries tells
//! the daemon which [`Client`] sent it; the daemon maps that to an [`Actor`]
//! and a [`Tier`], and refuses a method the tier does not allow.
//!
//! Every key is a file readable by the account that runs the daemon, so the
//! keys tell honest callers apart; they do not keep out a program that runs
//! as the same user and reads another client's key.
//!
//! # MCP clients
//!
//! The command line and the app are the owner's own programs, and every daemon has
//! a key for them. An MCP client is a program that a language model controls. It has
//! a key only while the owner lets it in by name (D-197), it may only read, and it
//! is an actor of its own, never the operator.

use ap_core::ClientId;
use ap_core::enums::Actor;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::types::{
    METHOD_ACCOUNT_FILLS, METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS, METHOD_AUDIT_QUERY,
    METHOD_BOTS_CONTROL, METHOD_BOTS_CREATE, METHOD_BOTS_INFO, METHOD_BOTS_LIST,
    METHOD_DAEMON_STOP, METHOD_ENGINE_CONTROL, METHOD_ENGINE_STATUS, METHOD_KILL_SET,
    METHOD_KILL_STATUS, METHOD_MARK_SET, METHOD_MARKET_CANDLES, METHOD_MARKET_QUOTE,
    METHOD_ORDER_CANCEL, METHOD_ORDER_CONFIRM, METHOD_ORDER_PREVIEW, METHOD_RESEARCH_BACKTEST,
    METHOD_RESEARCH_CPCV, METHOD_RESEARCH_REALITY_CHECK, METHOD_RESEARCH_WALK_FORWARD,
    METHOD_RISK_STATUS, METHOD_SYSTEM_HEALTH,
};

/// A kind of program that talks to the daemon, known by the key it presents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Client {
    /// `algopal` commands, and any script that runs them or reads their key.
    CommandLine,
    /// The terminal app (`algopal`, `algopal tui`, `algopal live`).
    App,
    /// An MCP client that the owner let in.
    Mcp(McpClient),
}

impl Client {
    /// The owner's own programs. Every daemon has a key for each of them.
    pub const OWNERS: [Self; 2] = [Self::CommandLine, Self::App];

    /// The actor a change from this client is recorded as.
    ///
    /// The command line and the app are the person at this computer. An MCP client
    /// is not, whatever it says.
    #[must_use]
    pub const fn actor(self) -> Actor {
        match self {
            Self::CommandLine | Self::App => Actor::Operator,
            Self::Mcp(client) => Actor::Mcp(client.id),
        }
    }

    /// What this client may do.
    ///
    /// The app reads, halts trading from its confirmed `[KILL]` control, and
    /// uses its paper order ticket (`preview`, `confirm`, `cancel`); it never
    /// resumes trading, flattens, or changes anything else (D-111, D-112,
    /// AP-023 T-04a). Flatten and clearing the switch stay with the command
    /// line. An MCP client only reads (D-197).
    #[must_use]
    pub const fn tier(self) -> Tier {
        match self {
            Self::CommandLine => Tier::Operator,
            Self::App => Tier::App,
            Self::Mcp(_) => Tier::Observe,
        }
    }
}

/// The name in the daemon's log and in the ledger: `cli`, `app` or `mcp:<name>`.
impl std::fmt::Display for Client {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CommandLine => formatter.write_str("cli"),
            Self::App => formatter.write_str("app"),
            Self::Mcp(client) => write!(formatter, "mcp:{}", client.name),
        }
    }
}

/// An MCP client that the owner let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct McpClient {
    /// What the owner calls it.
    pub name: McpName,
    /// What its changes are recorded as. A name that is let in again gets a new one.
    pub id: ClientId,
}

/// The name of an MCP client, such as `hermes` or `claude-code`.
///
/// It has 1 to [`McpName::MAX`] of the characters `a` to `z`, `0` to `9` and `-`, so
/// it can be part of a file name on every system and cannot forge a log line.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct McpName {
    /// The characters, and zeros behind them.
    text: [u8; Self::MAX],
}

impl McpName {
    /// The longest name.
    pub const MAX: usize = 32;

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        let end = self.text.iter().position(|byte| *byte == 0);
        std::str::from_utf8(&self.text[..end.unwrap_or(Self::MAX)]).unwrap_or_default()
    }
}

/// A text that cannot name an MCP client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "the name of an MCP client has 1 to {} characters: small letters a to z, digits and `-`",
    McpName::MAX
)]
pub struct InvalidMcpName;

impl std::str::FromStr for McpName {
    type Err = InvalidMcpName;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        if name.is_empty() || name.len() > Self::MAX || !name.bytes().all(allowed) {
            return Err(InvalidMcpName);
        }
        let mut text = [0; Self::MAX];
        text[..name.len()].copy_from_slice(name.as_bytes());
        Ok(Self { text })
    }
}

impl std::fmt::Display for McpName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::fmt::Debug for McpName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "McpName({self})")
    }
}

impl Serialize for McpName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for McpName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        name.parse().map_err(serde::de::Error::custom)
    }
}

/// What a caller may do (`TARGET_ARCHITECTURE` §7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tier {
    /// Read only (T0).
    Observe,
    /// Read, and halt trading; never resume it, flatten, or change anything else.
    Guard,
    /// Read, halt trading, and drive the paper order ticket (`order.preview`,
    /// `order.confirm`, `order.cancel`). Never resume or flatten trading, and
    /// never change anything else (AP-023 T-04a).
    App,
    /// Everything the daemon offers: the person at this computer.
    Operator,
}

impl Tier {
    /// Whether a caller of this tier may make a request of `access`.
    #[must_use]
    pub const fn permits(self, access: Access) -> bool {
        match (self, access) {
            (Self::Observe, Access::Read)
            | (Self::Guard, Access::Read | Access::Halt)
            | (Self::App, Access::Read | Access::Halt | Access::PaperOrder)
            | (Self::Operator, _) => true,
            (Self::Observe | Self::Guard | Self::App, _) => false,
        }
    }

    /// What this tier allows, for a refusal.
    #[must_use]
    pub const fn scope(self) -> &'static str {
        match self {
            Self::Observe => "reading only",
            Self::Guard => "reading and halting trading only",
            Self::App => "reading, halting trading and paper orders only",
            Self::Operator => "everything",
        }
    }
}

/// Whether a request only reads, halts trading, drives the app's paper order
/// ticket, or changes something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Access {
    /// Reads and changes nothing.
    Read,
    /// Sets the kill switch to `halt`.
    Halt,
    /// Sets the kill switch to `flatten` and closes every open position.
    Flatten,
    /// The app's paper order ticket: `order.preview`, `order.confirm` and
    /// `order.cancel`. It writes intents/orders to the paper ledger only and
    /// never touches live trading, which is a compile-time-off feature.
    PaperOrder,
    /// Writes to the ledger or the registry, clears the kill switch, or stops
    /// the daemon.
    Change,
}

/// Every method the daemon serves.
pub const DAEMON_METHODS: [&str; 25] = [
    METHOD_SYSTEM_HEALTH,
    METHOD_MARK_SET,
    METHOD_ORDER_PREVIEW,
    METHOD_ORDER_CONFIRM,
    METHOD_ORDER_CANCEL,
    METHOD_ACCOUNT_POSITIONS,
    METHOD_ACCOUNT_ORDERS,
    METHOD_ACCOUNT_FILLS,
    METHOD_KILL_SET,
    METHOD_KILL_STATUS,
    METHOD_RISK_STATUS,
    METHOD_AUDIT_QUERY,
    METHOD_MARKET_QUOTE,
    METHOD_MARKET_CANDLES,
    METHOD_RESEARCH_BACKTEST,
    METHOD_RESEARCH_WALK_FORWARD,
    METHOD_RESEARCH_CPCV,
    METHOD_RESEARCH_REALITY_CHECK,
    METHOD_BOTS_CREATE,
    METHOD_BOTS_LIST,
    METHOD_BOTS_INFO,
    METHOD_BOTS_CONTROL,
    METHOD_ENGINE_STATUS,
    METHOD_ENGINE_CONTROL,
    METHOD_DAEMON_STOP,
];

/// Whether a request of `method` with `params` reads, stops or changes, or
/// `None` when the daemon has no such method.
///
/// Only `kill.set` depends on its parameters: `halt` and `flatten` stop, and
/// anything else, `off` included, changes. A level in any other spelling
/// counts as a change, so a doubtful request needs the higher tier.
#[must_use]
pub fn method_access(method: &str, params: &Value) -> Option<Access> {
    if method == METHOD_KILL_SET {
        let level = params.get("level").and_then(Value::as_str);
        return Some(match level {
            Some("halt") => Access::Halt,
            Some("flatten") => Access::Flatten,
            _ => Access::Change,
        });
    }
    match method {
        METHOD_SYSTEM_HEALTH
        | METHOD_ACCOUNT_POSITIONS
        | METHOD_ACCOUNT_ORDERS
        | METHOD_ACCOUNT_FILLS
        | METHOD_KILL_STATUS
        | METHOD_RISK_STATUS
        | METHOD_AUDIT_QUERY
        | METHOD_MARKET_QUOTE
        | METHOD_MARKET_CANDLES
        | METHOD_RESEARCH_BACKTEST
        | METHOD_RESEARCH_WALK_FORWARD
        | METHOD_RESEARCH_CPCV
        | METHOD_RESEARCH_REALITY_CHECK
        | METHOD_BOTS_LIST
        | METHOD_BOTS_INFO
        | METHOD_ENGINE_STATUS => Some(Access::Read),
        METHOD_ORDER_PREVIEW | METHOD_ORDER_CONFIRM | METHOD_ORDER_CANCEL => {
            Some(Access::PaperOrder)
        }
        // A mark and the remaining writes change the daemon or the book.
        METHOD_MARK_SET
        | METHOD_BOTS_CREATE
        | METHOD_BOTS_CONTROL
        | METHOD_ENGINE_CONTROL
        | METHOD_DAEMON_STOP => Some(Access::Change),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use ap_core::ClientId;
    use ap_core::enums::Actor;
    use serde_json::{Value, json};

    use super::{Access, Client, DAEMON_METHODS, McpClient, McpName, Tier, method_access};
    use crate::types::{
        METHOD_ACCOUNT_FILLS, METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS, METHOD_AUDIT_QUERY,
        METHOD_BOTS_CONTROL, METHOD_BOTS_CREATE, METHOD_BOTS_INFO, METHOD_BOTS_LIST,
        METHOD_DAEMON_STOP, METHOD_ENGINE_CONTROL, METHOD_ENGINE_STATUS, METHOD_KILL_SET,
        METHOD_KILL_STATUS, METHOD_MARK_SET, METHOD_MARKET_CANDLES, METHOD_MARKET_QUOTE,
        METHOD_ORDER_CANCEL, METHOD_ORDER_CONFIRM, METHOD_ORDER_PREVIEW, METHOD_RESEARCH_BACKTEST,
        METHOD_RESEARCH_CPCV, METHOD_RESEARCH_REALITY_CHECK, METHOD_RESEARCH_WALK_FORWARD,
        METHOD_RISK_STATUS, METHOD_SYSTEM_HEALTH,
    };

    fn hermes() -> McpClient {
        McpClient {
            name: "hermes".parse().unwrap(),
            id: ClientId::from_bytes([7; 16]),
        }
    }

    /// M-01: a program that a language model controls is not the person here, and
    /// the ledger and the log can tell which one it was.
    #[test]
    fn an_mcp_client_is_an_actor_of_its_own() {
        let client = Client::Mcp(hermes());
        assert_eq!(client.actor(), Actor::Mcp(hermes().id));
        assert_eq!(client.to_string(), "mcp:hermes");
        for owner in Client::OWNERS {
            assert_eq!(owner.actor(), Actor::Operator, "{owner}");
        }
    }

    /// The name goes into a file name, a log line and the ledger.
    #[test]
    fn the_name_of_an_mcp_client_is_plain() {
        let longest = "a".repeat(McpName::MAX);
        for name in ["hermes", "claude-code", "codex2", "7", longest.as_str()] {
            let parsed: McpName = name.parse().unwrap();
            assert_eq!(parsed.as_str(), name);
            let json = serde_json::to_string(&parsed).unwrap();
            assert_eq!(json, format!("\"{name}\""));
            assert_eq!(serde_json::from_str::<McpName>(&json).unwrap(), parsed);
        }
        let too_long = "a".repeat(McpName::MAX + 1);
        for name in [
            "", "Hermes", "a b", "a.b", "a/b", r"a\b", "..", "a\n", "a:b", "é", "a\0", &too_long,
        ] {
            assert!(name.parse::<McpName>().is_err(), "{name:?}");
            assert!(serde_json::from_value::<McpName>(json!(name)).is_err());
        }
    }

    /// The app may halt trading from its `[KILL]` control, never flatten or
    /// resume it: flatten and clearing the switch stay with the command line.
    #[test]
    fn the_app_may_stop_trading_but_never_resume_it() {
        for (level, halts, flatten) in [
            (json!("halt"), true, false),
            (json!("flatten"), false, true),
            (json!("off"), false, false),
            (json!("HALT"), false, false),
            (Value::Null, false, false),
        ] {
            let params = json!({ "level": level, "reason": "app" });
            let Some(access) = method_access(METHOD_KILL_SET, &params) else {
                panic!("kill.set has an access");
            };
            assert_eq!(access == Access::Halt, halts, "{level}");
            assert_eq!(access == Access::Flatten, flatten, "{level}");
            assert!(Client::CommandLine.tier().permits(access));
            assert_eq!(Client::App.tier().permits(access), halts, "{level}");
            let mcp = Client::Mcp(hermes()).tier();
            assert!(!mcp.permits(access), "an MCP client cannot set {level}");
        }
    }

    /// The app's narrow order tier: preview, confirm and cancel are paper
    /// order-ticket methods; every other write stays with the command line.
    #[test]
    fn the_app_order_ticket_is_narrow() {
        for method in [
            METHOD_ORDER_PREVIEW,
            METHOD_ORDER_CONFIRM,
            METHOD_ORDER_CANCEL,
        ] {
            let Some(access) = method_access(method, &Value::Null) else {
                panic!("{method} has an access");
            };
            assert_eq!(access, Access::PaperOrder, "{method}");
            assert!(Client::App.tier().permits(access), "app may call {method}");
            assert!(Client::CommandLine.tier().permits(access));
            assert!(!Tier::Observe.permits(access));
            assert!(!Tier::Guard.permits(access));
        }
        for method in [
            METHOD_MARK_SET,
            METHOD_BOTS_CREATE,
            METHOD_BOTS_CONTROL,
            METHOD_ENGINE_CONTROL,
            METHOD_DAEMON_STOP,
        ] {
            let Some(access) = method_access(method, &Value::Null) else {
                panic!("{method} has an access");
            };
            assert!(
                !Client::App.tier().permits(access),
                "app must not call {method}"
            );
        }
    }

    /// The audit's proof of AP-023: every kind of client against every method.
    #[test]
    fn every_client_against_every_method() {
        let reads = [
            METHOD_SYSTEM_HEALTH,
            METHOD_ACCOUNT_POSITIONS,
            METHOD_ACCOUNT_ORDERS,
            METHOD_ACCOUNT_FILLS,
            METHOD_KILL_STATUS,
            METHOD_RISK_STATUS,
            METHOD_BOTS_LIST,
            METHOD_BOTS_INFO,
            METHOD_ENGINE_STATUS,
            METHOD_AUDIT_QUERY,
            METHOD_MARKET_QUOTE,
            METHOD_MARKET_CANDLES,
            METHOD_RESEARCH_BACKTEST,
            METHOD_RESEARCH_WALK_FORWARD,
            METHOD_RESEARCH_CPCV,
            METHOD_RESEARCH_REALITY_CHECK,
        ];
        for read in reads {
            assert!(DAEMON_METHODS.contains(&read), "the daemon serves {read}");
        }
        // Without parameters, `kill.set` would clear nothing and set nothing,
        // so it counts as a change; its levels are checked above.
        for method in DAEMON_METHODS {
            let Some(access) = method_access(method, &Value::Null) else {
                panic!("{method} has no access");
            };
            let reads_only = reads.contains(&method);
            assert_eq!(access == Access::Read, reads_only, "{method}");
            assert!(
                Client::CommandLine.tier().permits(access),
                "the command line may call {method}"
            );
            let paper = [
                crate::types::METHOD_ORDER_PREVIEW,
                crate::types::METHOD_ORDER_CONFIRM,
                crate::types::METHOD_ORDER_CANCEL,
            ]
            .contains(&method);
            assert_eq!(
                Client::App.tier().permits(access),
                reads_only || paper,
                "the app may call {method} only if it reads or is the paper order ticket"
            );
            assert_eq!(
                Client::Mcp(hermes()).tier().permits(access),
                reads_only,
                "an MCP client may call {method} only if it reads"
            );
        }
        assert_eq!(method_access("no.such", &Value::Null), None);
    }
}
