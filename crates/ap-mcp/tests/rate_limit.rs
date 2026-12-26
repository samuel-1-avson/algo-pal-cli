//! M-03: a daemon rate-limit refusal reaches a host as a typed error that says how
//! long to wait.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;

use ap_api::ipc::{self, Client, Handler, Listener, RpcError};
use serde_json::{Value, json};

use support::{Host, endpoint};

const VERSION: &str = "2025-11-25";

/// The daemon refuses every request with `-32004` and 850 ms.
struct Limited;

impl Handler for Limited {
    fn handle(&self, _caller: Client, method: &str, _params: Value) -> Result<Value, RpcError> {
        assert_eq!(method, "system.health");
        Err(RpcError::rate_limited(850))
    }
}

#[tokio::test]
async fn rate_limit_refusal_is_typed_with_retry_after_ms() {
    let endpoint = endpoint("rate-limit");
    let listener: Listener = ipc::bind(&endpoint).unwrap();
    listener.mcp_keys().set(&[support::hermes()]);
    tokio::spawn(listener.run(Arc::new(Limited)));
    let mut host = Host::greeted(endpoint, VERSION).await;

    let answer = host.call("daemon_health", json!({})).await;
    let result = &answer["result"];
    assert_eq!(result["isError"], true, "{answer}");
    assert!(result["structuredContent"].is_null(), "{answer}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("RATE_LIMITED: "), "{text}");
    assert!(text.contains("retry_after_ms=850"), "{text}");
    assert!(
        !text.contains("retry_after_ms ("),
        "the wire wording stays in the log: {text}"
    );
    // A rate-limited call has no envelope: nothing was read.
    assert!(result.get("structuredContent").is_none() || result["structuredContent"].is_null());
}
