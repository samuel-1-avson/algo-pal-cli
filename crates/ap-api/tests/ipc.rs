//! Transport tests: a real endpoint, a real connection, the real framing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use ap_api::ipc::{
    BUSY, Client, DOMAIN_ERROR, Endpoint, Handler, INVALID_REQUEST, IpcError, Limits,
    METHOD_NOT_FOUND, PARSE_ERROR, RpcError, UNAUTHORIZED, bind, call, call_as, call_blocking,
    is_live, request_rotation, serve,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Echoes `params` back, names its caller for `who`, refuses `refuse`, and
/// reports any other method as unknown.
struct Echo;

impl Handler for Echo {
    fn handle(&self, caller: Client, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "echo" => Ok(params),
            "who" => Ok(json!(caller.as_str())),
            "refuse" => Err(RpcError::domain("no")),
            other => Err(RpcError::method_not_found(other)),
        }
    }
}

/// A fresh endpoint for one test, derived from a unique store path so that
/// parallel tests never share a socket or a pipe.
fn endpoint(tag: &str) -> Endpoint {
    let dir = std::env::temp_dir().join(format!("algopal-ipc-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    Endpoint::for_store(&dir.join("ledger.sqlite"))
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

/// Starts a server with `limits` and waits until it answers.
async fn start_with(endpoint: &Endpoint, limits: Limits) {
    let listener = bind(endpoint).unwrap().with_limits(limits);
    tokio::spawn(async move { listener.run(Arc::new(Echo)).await });
    for _ in 0..200 {
        if call(endpoint, "echo", json!(null)).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the server never answered on {}", endpoint.as_str());
}

/// Reads the endpoint's auth file, as a client would.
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

/// Writes one raw frame and returns the decoded reply, bypassing [`call`] so a
/// test can send frames the client would never produce.
async fn raw_reply(endpoint: &Endpoint, frame: &str) -> Value {
    let stream = open_raw(endpoint).await;
    let (read, mut write) = tokio::io::split(stream);
    let mut payload = frame.to_owned();
    if !payload.ends_with('\n') {
        payload.push('\n');
    }
    write.write_all(payload.as_bytes()).await.unwrap();
    write.flush().await.unwrap();
    let mut lines = BufReader::new(read).lines();
    let line = lines.next_line().await.unwrap().expect("a reply line");
    serde_json::from_str(&line).unwrap()
}

#[tokio::test]
async fn a_call_returns_the_result() {
    let endpoint = endpoint("result");
    start(&endpoint).await;
    let result = call(
        &endpoint,
        "echo",
        json!({ "symbol": "BTC/USD", "qty": "0.05" }),
    )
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
    assert!(
        second.is_err(),
        "a second server must not take the endpoint"
    );
    assert!(is_live(&endpoint));
}

#[tokio::test]
async fn a_blocking_call_gets_the_same_answer_as_an_async_one() {
    let endpoint = endpoint("blocking");
    start(&endpoint).await;
    let blocking_endpoint = endpoint.clone();
    let result = tokio::task::spawn_blocking(move || {
        call_blocking(&blocking_endpoint, "echo", &json!({ "qty": "0.05" }))
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result, json!({ "qty": "0.05" }));

    let refusal =
        tokio::task::spawn_blocking(move || call_blocking(&endpoint, "refuse", &Value::Null))
            .await
            .unwrap();
    match refusal {
        Err(IpcError::Rpc(error)) => assert_eq!(error.message, "no"),
        other => panic!("expected an rpc error, got {other:?}"),
    }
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

#[tokio::test]
async fn a_frame_that_is_not_json_is_a_parse_error() {
    let endpoint = endpoint("parse");
    start(&endpoint).await;
    let reply = raw_reply(&endpoint, "this is not JSON at all").await;
    assert_eq!(reply["error"]["code"], json!(PARSE_ERROR));
    assert_eq!(reply["id"], Value::Null);
}

#[tokio::test]
async fn a_frame_that_is_not_jsonrpc_2_0_is_an_invalid_request() {
    let endpoint = endpoint("version");
    start(&endpoint).await;
    let frame = format!(
        r#"{{"jsonrpc":"1.0","id":7,"method":"echo","params":null,"auth":"{}"}}"#,
        auth_file(&endpoint)
    );
    let reply = raw_reply(&endpoint, &frame).await;
    assert_eq!(reply["error"]["code"], json!(INVALID_REQUEST));
    assert_eq!(reply["id"], json!(7));
}

#[tokio::test]
async fn a_frame_without_auth_is_unauthorized_and_the_server_survives() {
    let endpoint = endpoint("noauth");
    start(&endpoint).await;
    let reply = raw_reply(
        &endpoint,
        r#"{"jsonrpc":"2.0","id":1,"method":"echo","params":null}"#,
    )
    .await;
    assert_eq!(reply["error"]["code"], json!(UNAUTHORIZED));

    // The refused connection is closed, but the listener keeps serving.
    let result = call(&endpoint, "echo", json!("still here")).await.unwrap();
    assert_eq!(result, json!("still here"));
}

#[tokio::test]
async fn a_frame_with_a_wrong_auth_is_unauthorized() {
    let endpoint = endpoint("wrongauth");
    start(&endpoint).await;
    let frame = concat!(
        r#"{"jsonrpc":"2.0","id":2,"method":"echo","params":null,"#,
        r#""auth":"00000000000000000000000000000000"}"#
    );
    let reply = raw_reply(&endpoint, frame).await;
    assert_eq!(reply["error"]["code"], json!(UNAUTHORIZED));

    let result = call(&endpoint, "echo", json!("ok")).await.unwrap();
    assert_eq!(result, json!("ok"));
}

#[tokio::test]
async fn the_auth_file_lives_with_the_listener() {
    let endpoint = endpoint("authfile");
    let listener = bind(&endpoint).unwrap();

    assert!(endpoint.token_path().exists(), "bind writes the auth file");
    let value = auth_file(&endpoint);
    assert_eq!(value.len(), 32, "the value is 32 hex characters");
    assert!(
        value.chars().all(|character| character.is_ascii_hexdigit()),
        "the value is hex"
    );

    drop(listener);
    assert!(
        !endpoint.token_path().exists(),
        "dropping the listener removes the auth file"
    );
}

/// AP-023: the key a request carries tells the handler who sent it.
#[tokio::test]
async fn the_handler_learns_which_client_called() {
    let endpoint = endpoint("who");
    start(&endpoint).await;
    let cli = call(&endpoint, "who", Value::Null).await.unwrap();
    assert_eq!(cli, json!("cli"));
    let app = call_as(&endpoint, Client::App, "who", Value::Null)
        .await
        .unwrap();
    assert_eq!(app, json!("app"));
}

#[tokio::test]
async fn each_client_has_its_own_key_and_every_key_goes_with_the_listener() {
    let endpoint = endpoint("keys");
    let listener = bind(&endpoint).unwrap();
    let read = |client| {
        let path = endpoint.token_path_for(client);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("no key at {}: {error}", path.display()))
            .trim()
            .to_owned()
    };
    let cli = read(Client::CommandLine);
    let app = read(Client::App);
    assert_eq!(app.len(), 32, "the app's key is as long as the other");
    assert_ne!(cli, app, "the app's key is not the command line's");

    drop(listener);
    for client in Client::ALL {
        assert!(
            !endpoint.token_path_for(client).exists(),
            "dropping the listener removes the {client} key"
        );
    }
}

/// A key file removed while the daemon runs is reissued under the same owner.
#[tokio::test]
async fn an_app_key_removed_while_serving_is_reissued_as_the_app() {
    let endpoint = endpoint("fallback");
    start(&endpoint).await;
    let app_path = endpoint.token_path_for(Client::App);
    std::fs::remove_file(&app_path).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !app_path.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the app key was not reissued"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let who = call_as(&endpoint, Client::App, "who", Value::Null)
        .await
        .unwrap();
    assert_eq!(who, json!("app"));
}

/// F05 / B-76: a key file that holds the wrong key is repaired by the daemon,
/// and its client comes back as itself. It never borrows another client's key.
#[tokio::test]
async fn a_wrong_key_file_is_repaired_and_its_client_stays_itself() {
    let endpoint = endpoint("stale-call");
    start(&endpoint).await;
    for (client, name) in [(Client::App, "app"), (Client::CommandLine, "cli")] {
        let path = endpoint.token_path_for(client);
        let before = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, b"stale-token").unwrap();
        let who = call_as(&endpoint, client, "who", Value::Null)
            .await
            .unwrap_or_else(|error| panic!("the {client} key was not repaired: {error:?}"));
        assert_eq!(who, json!(name), "a stale key must not change who calls");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "the daemon writes the key it already knows"
        );
    }
}

/// Keys that a cleaner deleted come back within a second. A rotation asked for
/// in that second is done, and does not report a daemon that stopped.
#[tokio::test]
async fn a_rotation_waits_for_keys_that_were_just_deleted() {
    let endpoint = endpoint("rotate-deleted");
    start(&endpoint).await;
    let before = std::fs::read_to_string(endpoint.token_path()).unwrap();
    for client in Client::ALL {
        std::fs::remove_file(endpoint.token_path_for(client)).unwrap();
    }
    request_rotation(&endpoint).await.unwrap();
    let after = std::fs::read_to_string(endpoint.token_path()).unwrap();
    assert_ne!(after, before, "repaired is not rotated");
    for (client, name) in [(Client::App, "app"), (Client::CommandLine, "cli")] {
        let who = call_as(&endpoint, client, "who", Value::Null).await;
        assert_eq!(who.unwrap(), json!(name));
    }
}

/// Without a daemon there is nothing to rotate, and no request is left behind
/// for the next one.
#[tokio::test]
async fn a_rotation_without_a_daemon_says_so() {
    let endpoint = endpoint("rotate-nobody");
    let answer = request_rotation(&endpoint).await;
    assert!(
        matches!(answer, Err(IpcError::NotRunning { .. })),
        "{answer:?}"
    );
    assert!(!endpoint.rotate_request_path().exists());
}

/// F05: an app whose key cannot be read is told so, and the daemon hears
/// nothing: neither from the app nor from "the command line".
#[tokio::test]
async fn an_app_without_a_key_is_told_so_and_sends_nothing() {
    let endpoint = endpoint("no-app-key");
    let calls = Arc::new(Callers::default());
    let listener = bind(&endpoint).unwrap();
    let served = Arc::clone(&calls);
    tokio::spawn(async move { listener.run(served).await });

    // A folder in its place cannot be read, and the daemon cannot replace it.
    let path = endpoint.token_path_for(Client::App);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let answer = call_as(&endpoint, Client::App, "who", Value::Null).await;
    std::fs::remove_dir(&path).unwrap();

    match answer {
        Err(IpcError::NoKey { client, message }) => {
            assert_eq!(client, Client::App);
            assert!(message.contains("terminal app has no key"), "{message}");
            assert!(message.contains("older version"), "{message}");
            assert!(message.contains(".app.token"), "{message}");
        }
        other => panic!("expected no key, got {other:?}"),
    }
    assert_eq!(*calls.0.lock().unwrap(), [], "nothing may reach the daemon");
}

/// Names every client that reached the handler.
#[derive(Default)]
struct Callers(std::sync::Mutex<Vec<Client>>);

impl Handler for Callers {
    fn handle(&self, caller: Client, _: &str, _: Value) -> Result<Value, RpcError> {
        self.0.lock().unwrap().push(caller);
        Ok(json!(caller.as_str()))
    }
}

/// A stale app key present before the daemon binds is replaced with a fresh
/// key that the daemon knows, so the app is still taken for the app.
#[tokio::test]
async fn a_stale_app_token_left_before_start_is_replaced_with_a_working_app_key() {
    let endpoint = endpoint("stale-start");
    let app_path = endpoint.token_path_for(Client::App);
    std::fs::create_dir_all(app_path.parent().unwrap()).unwrap();
    std::fs::write(&app_path, b"stale-token").unwrap();
    start(&endpoint).await;
    let who = call_as(&endpoint, Client::App, "who", Value::Null)
        .await
        .unwrap();
    assert_eq!(who, json!("app"));
}

/// Startup replaces stale keys atomically (a rename, not an in-place rewrite)
/// and leaves no temporary files behind; dropping the listener removes both.
#[tokio::test]
async fn bind_replaces_stale_tokens_atomically_and_removes_every_key_on_drop() {
    let endpoint = endpoint("stale-bind");
    let shared_path = endpoint.token_path_for(Client::CommandLine);
    let app_path = endpoint.token_path_for(Client::App);
    std::fs::write(&shared_path, b"stale-shared").unwrap();
    std::fs::write(&app_path, b"stale-token").unwrap();
    #[cfg(unix)]
    let stale_inodes = {
        use std::os::unix::fs::MetadataExt;
        (
            std::fs::metadata(&shared_path).unwrap().ino(),
            std::fs::metadata(&app_path).unwrap().ino(),
        )
    };

    let listener = bind(&endpoint).unwrap();

    let read = |path: &std::path::Path| {
        std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("no key at {}: {error}", path.display()))
            .trim()
            .to_owned()
    };
    let shared = read(&shared_path);
    let app = read(&app_path);
    assert!(shared_path.exists(), "bind writes the shared key");
    assert!(app_path.exists(), "bind writes the app key");
    assert_ne!(shared, "stale-shared", "the stale shared key is replaced");
    assert_ne!(app, "stale-token", "the stale app key is replaced");
    assert_eq!(shared.len(), 32);
    assert_eq!(app.len(), 32);
    assert_ne!(shared, app);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_ne!(
            std::fs::metadata(&shared_path).unwrap().ino(),
            stale_inodes.0,
            "the shared key is published by atomic rename, not rewritten in place"
        );
        assert_ne!(
            std::fs::metadata(&app_path).unwrap().ino(),
            stale_inodes.1,
            "the app key is published by atomic rename, not rewritten in place"
        );
    }

    let parent = app_path.parent().unwrap();
    let app_name = app_path.file_name().unwrap().to_string_lossy().into_owned();
    let shared_name = shared_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let leftovers: Vec<String> = std::fs::read_dir(parent)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with(&format!(".{app_name}.tmp-"))
                || name.starts_with(&format!(".{shared_name}.tmp-"))
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temporary token files remain: {leftovers:?}"
    );

    drop(listener);
    assert!(
        !shared_path.exists(),
        "dropping the listener removes the shared key"
    );
    assert!(
        !app_path.exists(),
        "dropping the listener removes the app key"
    );
}

/// The endpoint auth files must not live in `%TEMP%`, where cleanup tools and
/// reboots sweep them away. On Windows they belong under the per-user local
/// application data directory.
#[test]
fn auth_tokens_use_a_durable_per_user_directory() {
    let endpoint = endpoint("durable-token-dir");
    let path = endpoint.token_path();
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA is set for a user");
        let expected = std::path::PathBuf::from(base).join("algopal").join("run");
        assert_eq!(path.parent(), Some(expected.as_path()));
        assert!(
            path.starts_with(&expected),
            "the token {} must be under {}",
            path.display(),
            expected.display()
        );
    }
    #[cfg(unix)]
    {
        assert!(path.to_string_lossy().ends_with(".token"));
    }
}

/// AP-023: if a live daemon's key file is removed, the daemon must notice and
/// republish the same current key so the next client works instead of the
/// process staying alive but unreachable.
#[tokio::test]
async fn a_token_deleted_while_the_daemon_runs_is_republished_and_clients_recover() {
    let endpoint = endpoint("republish-live");
    start(&endpoint).await;
    let cli_path = endpoint.token_path_for(Client::CommandLine);
    let app_path = endpoint.token_path_for(Client::App);
    let cli_before = std::fs::read_to_string(&cli_path).unwrap();
    let app_before = std::fs::read_to_string(&app_path).unwrap();

    std::fs::remove_file(&cli_path).unwrap();
    std::fs::remove_file(&app_path).unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(cli_path.exists() && app_path.exists()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the daemon did not republish its deleted auth files (cli={}, app={})",
            cli_path.exists(),
            app_path.exists()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(std::fs::read_to_string(&cli_path).unwrap(), cli_before);
    assert_eq!(std::fs::read_to_string(&app_path).unwrap(), app_before);
    assert_eq!(
        call(&endpoint, "echo", json!(null)).await.unwrap(),
        json!(null)
    );
    assert_eq!(
        call_as(&endpoint, Client::App, "who", Value::Null)
            .await
            .unwrap(),
        json!("app")
    );
}

/// A stale key that cannot be removed fails the bind instead of being
/// silently ignored or published over.
#[tokio::test]
async fn a_stale_token_that_cannot_be_removed_fails_bind() {
    let endpoint = endpoint("stale-dir");
    let path = endpoint.token_path_for(Client::App);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(endpoint.token_path().parent().unwrap()).unwrap();
    std::fs::write(endpoint.token_path(), b"stale-shared").unwrap();
    std::fs::create_dir(&path).unwrap();

    match bind(&endpoint) {
        Err(IpcError::Io { message }) => {
            assert!(
                message.contains("auth file"),
                "the error should name the auth file, got: {message}"
            );
        }
        other => panic!("expected an io error from bind, got {other:?}"),
    }

    std::fs::remove_dir(&path).unwrap();
    let _ = std::fs::remove_file(endpoint.token_path());
}

/// AP-023: a line is refused once it is longer than the limit, before it ends,
/// so a client cannot make the server hold an endless line.
#[tokio::test]
async fn a_line_longer_than_the_limit_is_refused_before_it_ends() {
    let endpoint = endpoint("long");
    let limits = Limits {
        max_line_bytes: 256,
        ..Limits::default()
    };
    start_with(&endpoint, limits).await;
    let key = auth_file(&endpoint);

    let (read, mut write) = tokio::io::split(open_raw(&endpoint).await);
    let writer = tokio::spawn(async move {
        let frame = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"echo","auth":"{key}","params":"{}"#,
            "x".repeat(64 * 1024)
        );
        // The server may close before the frame is all written.
        let _ = write.write_all(frame.as_bytes()).await;
        let _ = write.flush().await;
        write
    });
    let mut lines = BufReader::new(read).lines();
    let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
        .await
        .expect("the server answers before the line ends")
        .unwrap()
        .expect("a reply line");
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["error"]["code"], json!(INVALID_REQUEST), "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.contains("256 bytes"), "{message}");
    assert!(
        !matches!(lines.next_line().await, Ok(Some(_))),
        "the connection is closed"
    );
    drop(writer);

    let result = call(&endpoint, "echo", json!("ok")).await.unwrap();
    assert_eq!(result, json!("ok"), "the listener keeps serving");
}

/// AP-023: a connection that sends no request in time is closed.
#[tokio::test]
async fn a_connection_that_sends_no_request_in_time_is_closed() {
    let endpoint = endpoint("silent");
    let limits = Limits {
        first_request_within: Duration::from_millis(200),
        ..Limits::default()
    };
    start_with(&endpoint, limits).await;

    let (read, _write) = tokio::io::split(open_raw(&endpoint).await);
    let mut lines = BufReader::new(read).lines();
    let ended = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
        .await
        .expect("the server closes a silent connection");
    assert!(!matches!(ended, Ok(Some(_))), "{ended:?}");

    let result = call(&endpoint, "echo", json!("ok")).await.unwrap();
    assert_eq!(result, json!("ok"), "the listener keeps serving");
}

/// AP-023: one connection more than the limit is told so, and a freed place
/// is served again.
#[tokio::test]
async fn a_connection_beyond_the_limit_is_told_the_server_is_busy() {
    let endpoint = endpoint("busy");
    let limits = Limits {
        max_connections: 2,
        first_request_within: Duration::from_secs(30),
        ..Limits::default()
    };
    start_with(&endpoint, limits).await;

    let first = open_raw(&endpoint).await;
    let second = open_raw(&endpoint).await;
    match call(&endpoint, "echo", Value::Null).await {
        Err(IpcError::Rpc(error)) => {
            assert_eq!(error.code, BUSY, "{error:?}");
            assert!(error.message.contains("2 connections"), "{error:?}");
        }
        other => panic!("expected the server to be busy, got {other:?}"),
    }

    drop(first);
    let mut served = false;
    for _ in 0..200 {
        if call(&endpoint, "echo", Value::Null).await.is_ok() {
            served = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(served, "a freed place is served again");
    drop(second);
}

/// T-04 / B-72: the IPC client names map onto the ledger's `caller_client`.
#[test]
fn ipc_clients_name_their_ledger_caller_schema_v3() {
    use ap_api::access::Client;
    assert_eq!(Client::CommandLine.as_str(), "cli");
    assert_eq!(Client::App.as_str(), "app");
    assert_eq!(Client::ALL.len(), 2);
    for client in Client::ALL {
        assert!(matches!(client.as_str(), "cli" | "app"));
    }
}
