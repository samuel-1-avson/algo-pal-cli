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

use ap_core::enums::Actor;

use crate::types::{
    METHOD_ACCOUNT_FILLS, METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS, METHOD_BOTS_CONTROL,
    METHOD_BOTS_CREATE, METHOD_BOTS_INFO, METHOD_BOTS_LIST, METHOD_DAEMON_STOP,
    METHOD_ENGINE_CONTROL, METHOD_ENGINE_STATUS, METHOD_KILL_SET, METHOD_KILL_STATUS,
    METHOD_MARK_SET, METHOD_ORDER_CANCEL, METHOD_ORDER_CONFIRM, METHOD_ORDER_PREVIEW,
    METHOD_RISK_STATUS, METHOD_SYSTEM_HEALTH,
};

/// A kind of program that talks to the daemon, known by the key it presents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Client {
    /// `algopal` commands, and any script that runs them or reads their key.
    CommandLine,
    /// The terminal app (`algopal`, `algopal tui`, `algopal live`).
    App,
}

impl Client {
    /// Every kind of client the daemon issues a key for.
    pub const ALL: [Self; 2] = [Self::CommandLine, Self::App];

    /// Short name used in the daemon's log and in refusals.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CommandLine => "cli",
            Self::App => "app",
        }
    }

    /// The actor a change from this client is recorded as.
    ///
    /// Both are the person at this computer; agents and MCP clients will get
    /// actors of their own.
    #[must_use]
    pub const fn actor(self) -> Actor {
        Actor::Operator
    }

    /// What this client may do.
    ///
    /// The app reads only until it has a confirmed way to change something
    /// (D-107, D-111).
    #[must_use]
    pub const fn tier(self) -> Tier {
        match self {
            Self::CommandLine => Tier::Operator,
            Self::App => Tier::Observe,
        }
    }
}

impl std::fmt::Display for Client {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// What a caller may do (`TARGET_ARCHITECTURE` §7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tier {
    /// Read only (T0).
    Observe,
    /// Everything the daemon offers: the person at this computer.
    Operator,
}

impl Tier {
    /// Whether a caller of this tier may call a method of `access`.
    #[must_use]
    pub const fn permits(self, access: Access) -> bool {
        match (self, access) {
            (Self::Observe, Access::Read) | (Self::Operator, _) => true,
            (Self::Observe, Access::Change) => false,
        }
    }
}

/// Whether a method only reads, or changes the account, the bots or the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Access {
    /// Reads and changes nothing.
    Read,
    /// Writes to the ledger or the registry, or stops the daemon.
    Change,
}

/// Every method the daemon serves.
pub const DAEMON_METHODS: [&str; 18] = [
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
    METHOD_BOTS_CREATE,
    METHOD_BOTS_LIST,
    METHOD_BOTS_INFO,
    METHOD_BOTS_CONTROL,
    METHOD_ENGINE_STATUS,
    METHOD_ENGINE_CONTROL,
    METHOD_DAEMON_STOP,
];

/// Whether `method` reads or changes, or `None` when the daemon has no such method.
#[must_use]
pub fn method_access(method: &str) -> Option<Access> {
    match method {
        METHOD_SYSTEM_HEALTH
        | METHOD_ACCOUNT_POSITIONS
        | METHOD_ACCOUNT_ORDERS
        | METHOD_ACCOUNT_FILLS
        | METHOD_KILL_STATUS
        | METHOD_RISK_STATUS
        | METHOD_BOTS_LIST
        | METHOD_BOTS_INFO
        | METHOD_ENGINE_STATUS => Some(Access::Read),
        // A preview records an intent in the ledger, so it changes it.
        METHOD_MARK_SET
        | METHOD_ORDER_PREVIEW
        | METHOD_ORDER_CONFIRM
        | METHOD_ORDER_CANCEL
        | METHOD_KILL_SET
        | METHOD_BOTS_CREATE
        | METHOD_BOTS_CONTROL
        | METHOD_ENGINE_CONTROL
        | METHOD_DAEMON_STOP => Some(Access::Change),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::{Access, Client, DAEMON_METHODS, method_access};
    use crate::types::{
        METHOD_ACCOUNT_FILLS, METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS, METHOD_BOTS_INFO,
        METHOD_BOTS_LIST, METHOD_ENGINE_STATUS, METHOD_KILL_STATUS, METHOD_RISK_STATUS,
        METHOD_SYSTEM_HEALTH,
    };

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
        ];
        for method in DAEMON_METHODS {
            let Some(access) = method_access(method) else {
                panic!("{method} has no access");
            };
            let reads_only = reads.contains(&method);
            assert_eq!(access == Access::Read, reads_only, "{method}");
            assert!(
                Client::CommandLine.tier().permits(access),
                "the command line may call {method}"
            );
            assert_eq!(
                Client::App.tier().permits(access),
                reads_only,
                "the app may call {method} only if it reads"
            );
        }
        assert_eq!(method_access("no.such"), None);
    }
}
