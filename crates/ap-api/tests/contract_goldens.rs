//! V-04: the frozen IPC v1 contract, exercised over a real endpoint.
//!
//! Every method the daemon serves has a request and a response fixture in
//! `tests/golden/`. The fixtures pin the envelope (`jsonrpc`, `schema_version`,
//! `id`, `method`, `params`, `auth`, `result`, `error`) and the payload shapes
//! of the `ap-api` contract types. A real server is then asked each fixture
//! request, so a production envelope that drifts from the fixtures fails here
//! even if both sides are internally consistent.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ap_api::ipc::{
    Client, Endpoint, Handler, INVALID_REQUEST, IpcError, Limits, PARSE_ERROR, RpcError,
    UNAUTHORIZED, call, call_as, serve,
};
use ap_api::{
    AccountListParams, AuditQueryParams, AuditQueryResponse, BotControlParams, BotCreateParams,
    BotInfoParams, BotResponse, BotsListResponse, DAEMON_METHODS, DaemonStopResponse,
    EngineControlParams, EngineControlResponse, EngineStatusResponse, FillView, KillSetParams,
    KillStatusParams, METHOD_SYSTEM_HEALTH, MarketCandlesParams, MarketCandlesResponse,
    MarketQuoteParams, MarketQuoteResponse, OrderCancelParams, OrderView, PositionView,
    ResearchBacktestParams, ResearchBacktestResponse, ResearchCpcvParams, ResearchCpcvResponse,
    ResearchRealityCheckParams, ResearchRealityCheckResponse, ResearchWalkForwardParams,
    ResearchWalkForwardResponse, RiskStatusResponse,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const SCHEMA_VERSION: &str = "1.0";
const FIXTURE_PROOF: &str = "fixture-proof";
const MAX_LINE_BYTES: usize = 1024 * 1024;

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
}

fn fixture_stem(method: &str) -> String {
    method.replace('.', "_")
}

fn fixture_path(method: &str, kind: &str) -> PathBuf {
    golden_dir().join(format!("{}.{kind}.json", fixture_stem(method)))
}

fn read_fixture(method: &str, kind: &str) -> Value {
    let path = fixture_path(method, kind);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("{} is not valid JSON: {error}", path.display()))
}

/// A fresh endpoint for one test, derived from a unique store path so that
/// parallel tests never share a socket or a pipe.
fn endpoint(tag: &str) -> Endpoint {
    let dir = std::env::temp_dir().join(format!("algopal-contract-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    Endpoint::for_store(&dir.join("ledger.sqlite"))
}

fn auth_file(endpoint: &Endpoint) -> String {
    let path = endpoint.token_path();
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("no auth file at {}: {error}", path.display()))
        .trim()
        .to_owned()
}

#[cfg(unix)]
async fn open_raw(endpoint: &Endpoint) -> tokio::net::UnixStream {
    tokio::net::UnixStream::connect(endpoint.as_str())
        .await
        .unwrap()
}

#[cfg(windows)]
async fn open_raw(endpoint: &Endpoint) -> tokio::net::windows::named_pipe::NamedPipeClient {
    use tokio::net::windows::named_pipe::ClientOptions;

    for _ in 0..200 {
        match ClientOptions::new().open(endpoint.as_str()) {
            Ok(client) => return client,
            Err(error) if error.raw_os_error() == Some(231) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(error) => panic!("cannot open {}: {error}", endpoint.as_str()),
        }
    }
    panic!("{} stayed busy", endpoint.as_str());
}

/// Sends one raw frame and decodes the reply.
async fn raw_reply(endpoint: &Endpoint, frame: &str) -> Value {
    let stream = open_raw(endpoint).await;
    let (read, mut write) = tokio::io::split(stream);
    write.write_all(frame.as_bytes()).await.unwrap();
    write.write_all(b"\n").await.unwrap();
    write.flush().await.unwrap();
    let mut lines = BufReader::new(read).lines();
    let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .expect("the server answers promptly")
        .unwrap()
        .expect("a reply line");
    serde_json::from_str(&line).unwrap()
}

/// Answers the golden results and the two identity helpers used by the tests.
struct Golden {
    results: BTreeMap<String, Value>,
}

impl Handler for Golden {
    fn handle(&self, caller: Client, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "echo" => Ok(params),
            "who" => Ok(json!(caller.to_string())),
            other => self
                .results
                .get(other)
                .cloned()
                .ok_or_else(|| RpcError::method_not_found(other)),
        }
    }
}

fn golden_results() -> BTreeMap<String, Value> {
    let mut results = BTreeMap::new();
    for method in DAEMON_METHODS {
        let response = read_fixture(method, "response");
        results.insert(method.to_owned(), response["result"].clone());
    }
    results
}

/// Starts a server on `endpoint` with the default limits and waits until it
/// answers, returning the golden result per method.
async fn start_golden(endpoint: &Endpoint) -> BTreeMap<String, Value> {
    let results = golden_results();
    let handler = Golden {
        results: results.clone(),
    };
    let served = endpoint.clone();
    tokio::spawn(async move { serve(&served, Arc::new(handler)).await });
    for _ in 0..300 {
        if call(endpoint, "echo", json!("ready")).await.is_ok() {
            return results;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the golden server never answered on {}", endpoint.as_str());
}

/// Checks the exact member set and version members of a request envelope.
fn check_request_envelope(value: &Value) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| "request envelope is not an object".to_owned())?;
    let keys: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    let expected: BTreeSet<&str> = [
        "auth",
        "id",
        "jsonrpc",
        "method",
        "params",
        "schema_version",
    ]
    .into_iter()
    .collect();
    if keys != expected {
        return Err(format!("unexpected request envelope fields: {keys:?}"));
    }
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err("jsonrpc is not \"2.0\"".to_owned());
    }
    if object.get("schema_version").and_then(Value::as_str) != Some(SCHEMA_VERSION) {
        return Err(format!("schema_version is not {SCHEMA_VERSION:?}"));
    }
    if !object.get("method").is_some_and(Value::is_string) {
        return Err("method is not a string".to_owned());
    }
    if !object.get("auth").is_some_and(Value::is_string) {
        return Err("auth is not a string".to_owned());
    }
    if !object.contains_key("id") {
        return Err("request has no id".to_owned());
    }
    Ok(())
}

/// Checks the exact member set and version members of a response envelope.
fn check_response_envelope(value: &Value, success: bool) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| "response envelope is not an object".to_owned())?;
    let keys: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    let expected: BTreeSet<&str> = if success {
        ["id", "jsonrpc", "result", "schema_version"]
            .into_iter()
            .collect()
    } else {
        ["error", "id", "jsonrpc", "schema_version"]
            .into_iter()
            .collect()
    };
    if keys != expected {
        return Err(format!("unexpected response envelope fields: {keys:?}"));
    }
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err("jsonrpc is not \"2.0\"".to_owned());
    }
    if object.get("schema_version").and_then(Value::as_str) != Some(SCHEMA_VERSION) {
        return Err(format!("schema_version is not {SCHEMA_VERSION:?}"));
    }
    if !object.contains_key("id") {
        return Err("response has no id".to_owned());
    }
    Ok(())
}

fn parse_contract<T: DeserializeOwned>(what: &str, value: &Value) -> T {
    serde_json::from_value(value.clone())
        .unwrap_or_else(|error| panic!("{what} does not match its contract type: {error}"))
}

/// Pins the fixture payloads to the `ap-api` contract documents, so a fixture
/// cannot drift from the types the clients decode.
fn validate_routed_result(method: &str, result: &Value) {
    let routed = matches!(
        method,
        "mark.set"
            | "order.preview"
            | "order.confirm"
            | "order.cancel"
            | "kill.set"
            | "kill.status"
            | "account.positions"
            | "account.orders"
            | "account.fills"
            | "bots.create"
            | "bots.list"
            | "bots.info"
            | "bots.control"
            | "engine.status"
            | "engine.control"
    );
    if !routed {
        return;
    }
    let keys: BTreeSet<&str> = result
        .as_object()
        .unwrap_or_else(|| panic!("{method} result is not an object"))
        .keys()
        .map(String::as_str)
        .collect();
    let expected: BTreeSet<&str> = ["data", "error", "exit", "outcome", "text"]
        .into_iter()
        .collect();
    assert_eq!(keys, expected, "{method} routed result fields");
    assert_eq!(result["outcome"], json!("done"), "{method}");
    assert_eq!(result["exit"], json!(0), "{method}");
    assert!(result["text"].is_array(), "{method} text");
    assert!(result["data"].is_object(), "{method} data");
    assert!(result["error"].is_null(), "{method} error");
}

fn validate_contract_params(method: &str, params: &Value) {
    match method {
        "kill.set" => {
            let _: KillSetParams = parse_contract("kill.set params", params);
        }
        "kill.status" => {
            let _: KillStatusParams = parse_contract("kill.status params", params);
        }
        "account.positions" | "account.orders" | "account.fills" => {
            let _: AccountListParams = parse_contract("account list params", params);
        }
        "audit.query" => {
            let _: AuditQueryParams = parse_contract("audit.query params", params);
        }
        "market.quote" => {
            let typed: MarketQuoteParams = parse_contract("market.quote params", params);
            assert_eq!(json!(typed), *params);
        }
        "market.candles" => {
            let typed: MarketCandlesParams = parse_contract("market.candles params", params);
            assert_eq!(json!(typed), *params);
        }
        "research.backtest" => {
            let typed: ResearchBacktestParams = parse_contract("research.backtest params", params);
            assert_eq!(json!(typed), *params);
        }
        "research.walk_forward" => {
            let typed: ResearchWalkForwardParams =
                parse_contract("research.walk_forward params", params);
            assert_eq!(json!(typed), *params);
        }
        "research.cpcv" => {
            let typed: ResearchCpcvParams = parse_contract("research.cpcv params", params);
            assert_eq!(json!(typed), *params);
        }
        "research.reality_check" => {
            let typed: ResearchRealityCheckParams =
                parse_contract("research.reality_check params", params);
            assert_eq!(json!(typed), *params);
        }
        "order.cancel" => {
            let _: OrderCancelParams = parse_contract("order.cancel params", params);
        }
        "bots.create" => {
            let _: BotCreateParams = parse_contract("bots.create params", params);
        }
        "bots.info" => {
            let _: BotInfoParams = parse_contract("bots.info params", params);
        }
        "bots.control" => {
            let _: BotControlParams = parse_contract("bots.control params", params);
        }
        "engine.control" => {
            let _: EngineControlParams = parse_contract("engine.control params", params);
        }
        _ => {}
    }
}

fn validate_contract_result(method: &str, result: &Value) {
    if method == "system.health" {
        for key in [
            "account",
            "alerts",
            "endpoint",
            "events",
            "feed",
            "ok",
            "pid",
            "pumpErrors",
            "pumpFailing",
            "pumps",
            "startedAt",
            "store",
        ] {
            assert!(result.get(key).is_some(), "system.health lacks {key}");
        }
    }
    let data = result.get("data").unwrap_or(&Value::Null);
    match method {
        "daemon.stop" => {
            let _: DaemonStopResponse = parse_contract("daemon.stop result", result);
        }
        "risk.status" => {
            let _: RiskStatusResponse = parse_contract("risk.status result", result);
        }
        "audit.query" => {
            let typed: AuditQueryResponse = parse_contract("audit.query result", result);
            assert_eq!(
                json!(typed),
                *result,
                "nothing of it is unknown to a client"
            );
        }
        "market.quote" => {
            let typed: MarketQuoteResponse = parse_contract("market.quote result", result);
            assert_eq!(json!(typed), *result, "a client knows all of it");
        }
        "market.candles" => {
            let typed: MarketCandlesResponse = parse_contract("market.candles result", result);
            assert_eq!(json!(typed), *result, "a client knows all of it");
        }
        "research.backtest" => {
            let typed: ResearchBacktestResponse =
                parse_contract("research.backtest result", result);
            assert_eq!(json!(typed), *result, "a client knows all of it");
        }
        "research.walk_forward" => {
            let typed: ResearchWalkForwardResponse =
                parse_contract("research.walk_forward result", result);
            assert_eq!(json!(typed), *result, "a client knows all of it");
        }
        "research.cpcv" => {
            let typed: ResearchCpcvResponse = parse_contract("research.cpcv result", result);
            assert_eq!(json!(typed), *result, "a client knows all of it");
        }
        "research.reality_check" => {
            let typed: ResearchRealityCheckResponse =
                parse_contract("research.reality_check result", result);
            assert_eq!(json!(typed), *result, "a client knows all of it");
        }
        "account.positions" => {
            let _: Vec<PositionView> =
                parse_contract("account.positions data.positions", &data["positions"]);
        }
        "account.orders" => {
            let _: Vec<OrderView> = parse_contract("account.orders data.orders", &data["orders"]);
        }
        "account.fills" => {
            let _: Vec<FillView> = parse_contract("account.fills data.fills", &data["fills"]);
        }
        "bots.create" | "bots.info" | "bots.control" => {
            let _: BotResponse = parse_contract("bot response", data);
        }
        "bots.list" => {
            let _: BotsListResponse = parse_contract("bots.list response", data);
        }
        "engine.status" => {
            let _: EngineStatusResponse = parse_contract("engine.status response", data);
        }
        "engine.control" => {
            let _: EngineControlResponse = parse_contract("engine.control response", data);
        }
        _ => {}
    }
}

fn validate_typed_contract(method: &str, params: &Value, result: &Value) {
    validate_routed_result(method, result);
    validate_contract_params(method, params);
    validate_contract_result(method, result);
}

#[test]
fn golden_fixtures_cover_every_daemon_method_and_match_contract_types() {
    let mut expected_files = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for method in DAEMON_METHODS {
        assert!(seen.insert(method), "duplicate method {method}");
        for kind in ["request", "response"] {
            expected_files.insert(format!("{}.{kind}.json", fixture_stem(method)));
        }
        let request = read_fixture(method, "request");
        check_request_envelope(&request)
            .unwrap_or_else(|error| panic!("{method} request: {error}"));
        assert_eq!(request["method"], json!(method), "{method} fixture method");
        assert_eq!(request["id"], json!(1), "{method} fixture id");
        assert_eq!(
            request["auth"],
            json!(FIXTURE_PROOF),
            "{method} fixture auth"
        );
        assert!(
            request["params"].is_object(),
            "{method} params must be an object"
        );

        let response = read_fixture(method, "response");
        check_response_envelope(&response, true)
            .unwrap_or_else(|error| panic!("{method} response: {error}"));
        assert_eq!(response["id"], json!(1), "{method} response id");
        assert!(
            response["result"].is_object(),
            "{method} result must be an object"
        );
        let round_tripped: Value =
            serde_json::from_str(&serde_json::to_string(&response).unwrap()).unwrap();
        assert_eq!(round_tripped, response, "{method} response round-trip");

        validate_typed_contract(method, &request["params"], &response["result"]);
    }
    let actual: BTreeSet<String> = std::fs::read_dir(golden_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        actual, expected_files,
        "tests/golden must hold exactly one request/response pair per daemon method"
    );
}

#[tokio::test]
async fn golden_requests_round_trip_through_a_real_server() {
    let endpoint = endpoint("golden-round-trip");
    let results = start_golden(&endpoint).await;
    let key = auth_file(&endpoint);
    for method in DAEMON_METHODS {
        let mut request = read_fixture(method, "request");
        request["auth"] = json!(key);
        let reply = raw_reply(&endpoint, &request.to_string()).await;
        check_response_envelope(&reply, true)
            .unwrap_or_else(|error| panic!("{method} reply envelope: {error}"));
        let golden = read_fixture(method, "response");
        assert_eq!(
            reply, golden,
            "the server reply for {method} drifted from its golden fixture"
        );
        let result = call(&endpoint, method, request["params"].clone())
            .await
            .unwrap_or_else(|error| panic!("call({method}) failed: {error:?}"));
        assert_eq!(result, results[method], "call({method}) result drifted");
    }
}

#[tokio::test]
async fn unknown_request_envelope_fields_are_rejected() {
    let endpoint = endpoint("unknown-field");
    start_golden(&endpoint).await;
    let key = auth_file(&endpoint);
    let mut request = read_fixture(METHOD_SYSTEM_HEALTH, "request");
    request["auth"] = json!(key);
    request["extra"] = json!(true);
    let reply = raw_reply(&endpoint, &request.to_string()).await;
    check_response_envelope(&reply, false).unwrap_or_else(|error| panic!("{error}: {reply}"));
    assert_eq!(reply["id"], json!(1));
    assert_eq!(reply["error"]["code"], json!(INVALID_REQUEST));
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("unknown") && message.contains("extra"),
        "the error should name the unknown field: {message}"
    );
}

#[tokio::test]
async fn malformed_and_unsupported_schema_versions_are_rejected() {
    let endpoint = endpoint("bad-schema");
    start_golden(&endpoint).await;
    let key = auth_file(&endpoint);
    let versions = [
        json!("1"),
        json!("1.0.0"),
        json!("2.0"),
        json!("0.9"),
        json!(1.0),
        json!(2),
        json!(null),
        json!({}),
    ];
    for version in versions {
        let mut request = read_fixture(METHOD_SYSTEM_HEALTH, "request");
        request["auth"] = json!(key);
        request["id"] = json!(11);
        request["schema_version"] = version.clone();
        let reply = raw_reply(&endpoint, &request.to_string()).await;
        check_response_envelope(&reply, false)
            .unwrap_or_else(|error| panic!("schema_version {version}: {error} ({reply})"));
        assert_eq!(reply["id"], json!(11), "schema_version {version}");
        assert_eq!(
            reply["error"]["code"],
            json!(INVALID_REQUEST),
            "schema_version {version}: {reply}"
        );
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("schema_version") && message.contains(SCHEMA_VERSION),
            "schema_version {version}: {message}"
        );
    }

    // Parse errors and refusals also answer with the frozen v1 envelope.
    let reply = raw_reply(&endpoint, "{broken").await;
    check_response_envelope(&reply, false).unwrap_or_else(|error| panic!("{error}: {reply}"));
    assert_eq!(reply["error"]["code"], json!(PARSE_ERROR));
    assert_eq!(reply["id"], Value::Null);

    let mut request = read_fixture(METHOD_SYSTEM_HEALTH, "request");
    request["auth"] = json!("wrong-proof");
    let reply = raw_reply(&endpoint, &request.to_string()).await;
    check_response_envelope(&reply, false).unwrap_or_else(|error| panic!("{error}: {reply}"));
    assert_eq!(reply["error"]["code"], json!(UNAUTHORIZED));

    // The server keeps serving after malformed frames.
    let echoed = call(&endpoint, "echo", json!("still here")).await.unwrap();
    assert_eq!(echoed, json!("still here"));
}

#[tokio::test]
async fn versionless_frames_are_dual_accepted_during_the_deprecation_window() {
    let endpoint = endpoint("versionless");
    start_golden(&endpoint).await;
    let key = auth_file(&endpoint);
    let mut request = read_fixture(METHOD_SYSTEM_HEALTH, "request");
    request["auth"] = json!(key);
    assert!(
        request
            .as_object_mut()
            .unwrap()
            .remove("schema_version")
            .is_some(),
        "the golden request must carry schema_version"
    );
    let reply = raw_reply(&endpoint, &request.to_string()).await;
    check_response_envelope(&reply, true).unwrap_or_else(|error| panic!("{error}: {reply}"));
    let golden = read_fixture(METHOD_SYSTEM_HEALTH, "response");
    assert_eq!(
        reply, golden,
        "a versionless request is still answered with the v1 response envelope"
    );
}

fn oversized_frame(auth: Option<&str>) -> String {
    let padding = "x".repeat(MAX_LINE_BYTES);
    match auth {
        Some(key) => format!(
            r#"{{"jsonrpc":"2.0","schema_version":"1.0","id":1,"method":"echo","params":"{padding}","auth":"{key}"}}"#
        ),
        None => format!(
            r#"{{"jsonrpc":"2.0","schema_version":"1.0","id":1,"method":"echo","params":"{padding}"}}"#
        ),
    }
}

/// Sends an oversized frame without a newline until after the server answers,
/// then asserts the connection closes promptly.
async fn oversized_exchange(endpoint: &Endpoint, frame: String) -> Value {
    let stream = open_raw(endpoint).await;
    let (read, mut write) = tokio::io::split(stream);
    let writer = tokio::spawn(async move {
        let _ = write.write_all(frame.as_bytes()).await;
        let _ = write.write_all(b"\n").await;
        let _ = write.flush().await;
    });
    let mut lines = BufReader::new(read).lines();
    let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .expect("the server refuses an oversized line before it ends")
        .unwrap()
        .expect("an error reply line");
    let reply: Value = serde_json::from_str(&line).unwrap();
    let next = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .expect("the server closes an oversized connection promptly")
        .unwrap();
    writer.abort();
    assert!(
        next.is_none(),
        "an oversized connection must close immediately after its answer"
    );
    reply
}

#[tokio::test]
async fn lines_over_one_mebibyte_are_rejected_and_closed() {
    assert_eq!(Limits::default().max_line_bytes, MAX_LINE_BYTES);
    let endpoint = endpoint("oversize");
    start_golden(&endpoint).await;
    let key = auth_file(&endpoint);

    let reply = oversized_exchange(&endpoint, oversized_frame(Some(&key))).await;
    check_response_envelope(&reply, false).unwrap_or_else(|error| panic!("{error}: {reply}"));
    assert_eq!(reply["error"]["code"], json!(INVALID_REQUEST));
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&MAX_LINE_BYTES.to_string()),
        "the error should name the limit: {message}"
    );

    // Pre-auth oversized frames are refused and closed without taking the
    // listener down; the server never waits for the newline.
    let reply = oversized_exchange(&endpoint, oversized_frame(None)).await;
    check_response_envelope(&reply, false).unwrap_or_else(|error| panic!("{error}: {reply}"));
    assert_eq!(reply["error"]["code"], json!(INVALID_REQUEST));
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&MAX_LINE_BYTES.to_string()),
        "the error should name the limit: {message}"
    );
    let echoed = call(&endpoint, "echo", json!("alive")).await.unwrap();
    assert_eq!(echoed, json!("alive"));
}

/// F05 / B-76: the file that every client read before keys were per client is
/// the command line's alone. A usable copy of it never makes the app the
/// command line: the app comes back as itself, or not at all.
#[tokio::test]
async fn the_shared_key_never_stands_in_for_the_apps_own() {
    let endpoint = endpoint("legacy-shared-key");
    start_golden(&endpoint).await;
    let app_key = endpoint.token_path_for(Client::App);

    // Wrong: the daemon puts the right one back, and the caller is the app.
    std::fs::write(&app_key, b"stale-app").unwrap();
    let who = call_as(&endpoint, Client::App, "who", Value::Null).await;
    assert_eq!(who.unwrap(), json!("app"));

    // Missing, and the daemon cannot write it: refused, with the reason.
    std::fs::remove_file(&app_key).unwrap();
    std::fs::create_dir(&app_key).unwrap();
    let who = call_as(&endpoint, Client::App, "who", Value::Null).await;
    std::fs::remove_dir(&app_key).unwrap();
    assert!(
        matches!(&who, Err(IpcError::NoKey { client, .. }) if *client == Client::App),
        "an app without a key must be refused, got {who:?}"
    );
    let who = call(&endpoint, "who", Value::Null).await;
    assert_eq!(who.unwrap(), json!("cli"), "the shared key itself works");
}

/// The end of the time in which frames without a `schema_version` are accepted.
///
/// Version 0.1.0 was tagged before the contract had one, so 0.2 still accepts
/// them: one minor release (D-194). When this test fails, the version has
/// reached 0.3: refuse such frames in `ipc.rs` and turn the dual-accept tests
/// into refusals. Do not move the limit without a decision.
#[test]
fn versionless_frames_are_refused_from_version_0_3() {
    let mut version = env!("CARGO_PKG_VERSION").split('.').map(str::parse::<u32>);
    let (Some(Ok(major)), Some(Ok(minor))) = (version.next(), version.next()) else {
        panic!("the package version is not major.minor.patch");
    };
    assert!(
        (major, minor) < (0, 3),
        "the time for frames without a schema_version is over"
    );
}

/// Breaking-change detection: any envelope shape change is refused by the
/// frozen-contract checks. A production change in `ipc.rs` is caught by the
/// live round-trip above; this pins the checker itself against each class.
#[test]
fn breaking_change_detection() {
    let request = read_fixture(METHOD_SYSTEM_HEALTH, "request");
    check_request_envelope(&request).unwrap();
    let mut extra = request.clone();
    extra["extra"] = json!(1);
    assert!(
        check_request_envelope(&extra).is_err(),
        "unknown request field"
    );
    let mut renamed = request.clone();
    let params = renamed.as_object_mut().unwrap().remove("params").unwrap();
    renamed["arguments"] = params;
    assert!(
        check_request_envelope(&renamed).is_err(),
        "renamed request field"
    );
    let mut bumped = request.clone();
    bumped["schema_version"] = json!("1.1");
    assert!(
        check_request_envelope(&bumped).is_err(),
        "request schema bump"
    );
    let mut versionless = request.clone();
    versionless
        .as_object_mut()
        .unwrap()
        .remove("schema_version");
    assert!(
        check_request_envelope(&versionless).is_err(),
        "versionless request is not a new contract"
    );

    let response = read_fixture(METHOD_SYSTEM_HEALTH, "response");
    check_response_envelope(&response, true).unwrap();
    let mut extra = response.clone();
    extra["extra"] = json!(true);
    assert!(
        check_response_envelope(&extra, true).is_err(),
        "unknown response field"
    );
    let mut renamed = response.clone();
    let result = renamed.as_object_mut().unwrap().remove("result").unwrap();
    renamed["data"] = result;
    assert!(
        check_response_envelope(&renamed, true).is_err(),
        "renamed result field"
    );
    let mut bumped = response.clone();
    bumped["schema_version"] = json!("1.1");
    assert!(
        check_response_envelope(&bumped, true).is_err(),
        "response schema bump"
    );
    let mut wrong_kind = response.clone();
    let result = wrong_kind
        .as_object_mut()
        .unwrap()
        .remove("result")
        .unwrap();
    wrong_kind["error"] = result;
    assert!(
        check_response_envelope(&wrong_kind, true).is_err(),
        "error envelope used where success is required"
    );
    let mut versionless = response.clone();
    versionless
        .as_object_mut()
        .unwrap()
        .remove("schema_version");
    assert!(
        check_response_envelope(&versionless, true).is_err(),
        "versionless response is not a new contract"
    );
}
