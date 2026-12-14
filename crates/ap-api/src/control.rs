//! What the app may ask the daemon to do, with the app's key (D-112).
//!
//! Today that is one thing: halt trading. [`halt_trading`] sends `kill.set`
//! with the level `halt` and the reason `app`, and returns what became of it
//! as a [`KillAnswer`]: the level the daemon reports, its refusal, that no
//! daemon could be reached, or that nobody knows, because a request that got
//! no answer may still have been carried out.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::ipc::{self, Client, Endpoint, IpcError};
use crate::types::METHOD_KILL_SET;

/// The reason recorded with a stop from the app.
pub const APP_REASON: &str = "app";

/// What became of a stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillAnswer {
    /// The daemon set the switch, and reports this level.
    Set {
        /// The level the daemon reports, such as `halt`.
        level: String,
        /// The ledger sequence number of the change, when the daemon gave one.
        seq: Option<u64>,
    },
    /// The daemon answered and did not set the switch, for this reason.
    Refused(String),
    /// No daemon could be reached, so nothing was sent.
    Unreachable(String),
    /// Whether the switch was set is not known, for this reason.
    Unknown(String),
}

/// Asks the daemon of `store` to halt trading, as the app, and waits at most
/// `within` for its answer.
pub async fn halt_trading(store: &Path, within: Duration) -> KillAnswer {
    let endpoint = Endpoint::for_store(store);
    let params = json!({ "level": "halt", "reason": APP_REASON });
    let call = ipc::call_as(&endpoint, Client::App, METHOD_KILL_SET, params);
    match tokio::time::timeout(within, call).await {
        Err(_) => KillAnswer::Unknown(format!("no answer within {} s", within.as_secs_f32())),
        Ok(Ok(reply)) => answer_of(&reply),
        Ok(Err(IpcError::Rpc(error))) => KillAnswer::Refused(error.message),
        Ok(Err(IpcError::NotRunning { .. })) => {
            KillAnswer::Unreachable("no daemon runs on this ledger".to_owned())
        }
        // The request may have reached the daemon before the connection failed.
        Ok(Err(error)) => KillAnswer::Unknown(error.to_string()),
    }
}

/// What a `kill.set` envelope says: the level the daemon set, or why not.
fn answer_of(reply: &Value) -> KillAnswer {
    let level = reply["data"]["level"].as_str();
    match (reply["outcome"].as_str(), level) {
        (Some("done"), Some(level)) => KillAnswer::Set {
            level: level.to_owned(),
            seq: reply["data"]["seq"].as_u64(),
        },
        (outcome, _) => KillAnswer::Refused(reply["error"]["message"].as_str().map_or_else(
            || {
                format!(
                    "the daemon did not set it ({})",
                    outcome.unwrap_or("no outcome")
                )
            },
            str::to_owned,
        )),
    }
}
