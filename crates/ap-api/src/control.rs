//! What the app may ask the daemon to do, with the app's key (D-112, AP-023).
//!
//! The app has two narrow powers: halt trading (never resume or flatten), and
//! the paper order ticket (`order.preview`, `order.confirm`, `order.cancel`).
//! Each returns what the daemon actually answered: the data, its refusal, that
//! no daemon could be reached, or that nobody knows, because a request that
//! got no answer may still have been carried out.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::ipc::{self, Client, Endpoint, IpcError};
use crate::types::{
    METHOD_KILL_SET, METHOD_ORDER_CANCEL, METHOD_ORDER_CONFIRM, METHOD_ORDER_PREVIEW,
};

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
    /// No daemon could be reached, or the app has no key for it, so nothing was
    /// sent.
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
        Ok(Err(IpcError::NoKey { message, .. })) => KillAnswer::Unreachable(message),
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

/// What became of one paper order-ticket call.
#[derive(Debug, Clone, PartialEq)]
pub enum TicketAnswer {
    /// The daemon completed it and returned the order data.
    Done(Value),
    /// The daemon refused it on a risk rule or state check (still an answer).
    Blocked(Value),
    /// The daemon answered with an error (validation, unknown intent, denied).
    Refused(String),
    /// No daemon could be reached, or the app has no key for it, so nothing was
    /// sent.
    Unreachable(String),
    /// Whether the daemon acted is not known, for this reason.
    Unknown(String),
}

/// Sends one paper order-ticket request with the app's key and turns the
/// daemon's envelope into a [`TicketAnswer`].
async fn ticket_call(store: &Path, method: &str, params: Value, within: Duration) -> TicketAnswer {
    let endpoint = Endpoint::for_store(store);
    match tokio::time::timeout(within, ipc::call_as(&endpoint, Client::App, method, params)).await {
        Err(_) => TicketAnswer::Unknown(format!("no answer within {} s", within.as_secs_f32())),
        Ok(Ok(reply)) => ticket_answer_of(&reply),
        Ok(Err(IpcError::Rpc(error))) => TicketAnswer::Refused(error.message),
        Ok(Err(IpcError::NotRunning { .. })) => {
            TicketAnswer::Unreachable("no daemon runs on this ledger".to_owned())
        }
        Ok(Err(IpcError::NoKey { message, .. })) => TicketAnswer::Unreachable(message),
        // The request may have reached the daemon before the connection failed.
        Ok(Err(error)) => TicketAnswer::Unknown(error.to_string()),
    }
}

/// What an order-ticket envelope says.
fn ticket_answer_of(reply: &Value) -> TicketAnswer {
    let data = reply.get("data").cloned().unwrap_or(Value::Null);
    match reply["outcome"].as_str() {
        Some("done") => TicketAnswer::Done(data),
        Some("blocked") => TicketAnswer::Blocked(data),
        outcome => TicketAnswer::Refused(reply["error"]["message"].as_str().map_or_else(
            || {
                format!(
                    "the daemon refused it ({})",
                    outcome.unwrap_or("no outcome")
                )
            },
            str::to_owned,
        )),
    }
}

/// Previews a paper order intent as the app, recording it in the paper ledger.
pub async fn preview_order(store: &Path, params: Value, within: Duration) -> TicketAnswer {
    ticket_call(store, METHOD_ORDER_PREVIEW, params, within).await
}

/// Confirms a previously previewed paper order intent as the app.
pub async fn confirm_order(store: &Path, intent_id: &str, within: Duration) -> TicketAnswer {
    let params = json!({ "intentId": intent_id });
    ticket_call(store, METHOD_ORDER_CONFIRM, params, within).await
}

/// Requests cancellation of one working paper order as the app.
pub async fn cancel_order(store: &Path, order_id: &str, within: Duration) -> TicketAnswer {
    let params = json!({ "orderId": order_id });
    ticket_call(store, METHOD_ORDER_CANCEL, params, within).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use serde_json::json;

    use super::{TicketAnswer, ticket_answer_of};

    #[test]
    fn order_ticket_answers_keep_done_blocked_and_refusal_apart() {
        let done = ticket_answer_of(&json!({"outcome": "done", "data": {"intentId": "i1"}}));
        assert!(matches!(done, TicketAnswer::Done(ref data) if data["intentId"] == "i1"));
        let blocked = ticket_answer_of(&json!({"outcome": "blocked", "data": {"approved": false}}));
        assert!(matches!(blocked, TicketAnswer::Blocked(ref data) if data["approved"] == false));
        let refused =
            ticket_answer_of(&json!({"outcome": "failure", "error": {"message": "unknown order"}}));
        assert_eq!(refused, TicketAnswer::Refused("unknown order".into()));
    }
}
