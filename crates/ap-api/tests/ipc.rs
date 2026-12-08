//! Transport tests: a real endpoint, a real connection, the real framing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use ap_api::ipc::{DOMAIN_ERROR, Endpoint, Handler, IpcError, METHOD_NOT_FOUND, RpcError, call, is_live, serve};
use serde_json::{Value, json};

/// Echoes `params` back, refuses `refuse`, and reports any other method as unknown.
struct Echo;

impl Handler for Echo {
    fn handle(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "echo" => Ok(params),
            "refuse" => Err(RpcError::domain("no")),
            other => Err(RpcError::method_not_found(other)),
        }
    }
}

/// A fresh endpoint for one test. Unix uses a socket inside a temp directory.
fn endpoint(tag: &str) -> Endpoint {
    if cfg!(windows) {
        Endpoint::from_raw(format!(r"\\.\pipe\algopal-ipc-test-{}-{tag}", std::process::id()))
    } else {
        let dir = std::env::temp_dir().join(format!("algopal-ipc-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Endpoint::for_data_dir(&dir)
    }
}

/// Starts a server on `endpoint` and waits until it answers.
async fn start(endpoint: &Endpoint) {
    let served = endpoint.clone();
    tokio::spawn(async move { serve(&served, Arc::new(Echo)).await });
    for _ in 0..200 {
        if call(endpoint, "echo", json!(null)).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the server never answered on {}", endpoint.as_str());
}

#[tokio::test]
async fn a_call_returns_the_result() {
    let endpoint = endpoint("result");
    start(&endpoint).await;
    let result = call(&endpoint, "echo", json!({ "symbol": "BTC/USD", "qty": "0.05" }))
        .await
        .unwrap();
    assert_eq!(result, json!({ "symbol": "BTC/USD", "qty": "0.05" }));
}

#[tokio::test]
async fn a_refusal_comes_back_as_an_rpc_error() {
    let endpoint = endpoint("refusal");
    start(&endpoint).await;
    match call(&endpoint, "refuse", Value::Null).await {
        Err(IpcError::Rpc(error)) => {
            assert_eq!(error.code, DOMAIN_ERROR);
            assert_eq!(error.message, "no");
        }
        other => panic!("expected an rpc error, got {other:?}"),
    }
}

#[tokio::test]
async fn an_unknown_method_is_method_not_found() {
    let endpoint = endpoint("unknown");
    start(&endpoint).await;
    match call(&endpoint, "nope", Value::Null).await {
        Err(IpcError::Rpc(error)) => assert_eq!(error.code, METHOD_NOT_FOUND),
        other => panic!("expected method not found, got {other:?}"),
    }
}

#[tokio::test]
async fn many_calls_share_the_endpoint() {
    let endpoint = endpoint("many");
    start(&endpoint).await;
    for index in 0..25 {
        let result = call(&endpoint, "echo", json!(index)).await.unwrap();
        assert_eq!(result, json!(index));
    }
}

#[tokio::test]
async fn a_second_server_on_the_same_endpoint_is_refused() {
    let endpoint = endpoint("second");
    start(&endpoint).await;
    let second = serve(&endpoint, Arc::new(Echo)).await;
    assert!(second.is_err(), "a second server must not take the endpoint");
    assert!(is_live(&endpoint));
}

#[tokio::test]
async fn no_server_means_not_running() {
    let endpoint = endpoint("absent");
    assert!(!is_live(&endpoint));
    match call(&endpoint, "echo", Value::Null).await {
        Err(IpcError::NotRunning { .. }) => {}
        other => panic!("expected not running, got {other:?}"),
    }
}
