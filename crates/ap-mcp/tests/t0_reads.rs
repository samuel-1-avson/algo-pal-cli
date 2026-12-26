//! M-02: what the reading tools give a host, page by page and field by field.
//!
//! The daemon here is a handler in memory that writes down what it was asked.
//! `ap-cli/tests/mcp_clients.rs` does the same with the real program and a real ledger.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use ap_api::ipc::{self, Client, Endpoint, Handler, RpcError};
use ap_strategy::StrategyId;
use ap_strategy::dsl::{SUPPORTED_YAML_PREDICATES, parse_and_validate_yaml_strategy};
use serde_json::{Value, json};

use support::{Host, data, endpoint, failure, hermes, list_tools, planned_for_reading, repository};

const VERSION: &str = "2025-11-25";

/// The tools of the T0 row that do not exist yet. Slice 6 completes all 15 T0 tools.
const MISSING: [&str; 0] = [];

type Answer = fn(&str, &Value) -> Result<Value, RpcError>;

/// Answers as it is told to and remembers what it was asked.
struct Daemon {
    asked: Mutex<Vec<(String, Value)>>,
    answer: Answer,
}

impl Daemon {
    /// Listens on `endpoint` and lets hermes in.
    fn start(endpoint: &Endpoint, answer: Answer) -> Arc<Self> {
        let listener = ipc::bind(endpoint).unwrap();
        listener.mcp_keys().set(&[hermes()]);
        let daemon = Arc::new(Self {
            asked: Mutex::new(Vec::new()),
            answer,
        });
        tokio::spawn(listener.run(Arc::clone(&daemon)));
        daemon
    }

    /// What it was asked since the last time.
    fn asked(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

impl Handler for Daemon {
    fn handle(&self, caller: Client, method: &str, params: Value) -> Result<Value, RpcError> {
        assert!(matches!(caller, Client::Mcp(it) if it.name.as_str() == "hermes"));
        let answer = (self.answer)(method, &params);
        self.asked.lock().unwrap().push((method.to_owned(), params));
        answer
    }
}

/// A row with everything that `algopal positions`, `orders` and `fills` print.
fn row(method: &str) -> Value {
    match method {
        "account.positions" => json!({
            "book": "MANUAL", "symbol": "BTC/USD", "side": "LONG", "qty": "0.015",
            "avgEntry": "60000.1234", "mark": "61000.50", "markAt": 1_767_225_600_000_i64,
            "marketValue": "915.0075", "unrealizedPnl": "15.005649", "realizedPnl": "0",
            "feesPaid": "0.315", "lockedMargin": "0", "openedAt": 1_767_225_600_001_i64,
            "updatedAt": 1_767_225_600_002_i64,
        }),
        "account.orders" => json!({
            "orderId": "01ORDER", "intentId": "01INTENT", "book": "MANUAL", "symbol": "BTC/USD",
            "side": "BUY", "type": "LIMIT", "timeInForce": "GTC", "qty": "0.01",
            "filledQty": "0", "limitPrice": "59000", "stopPrice": null, "avgFillPrice": null,
            "reduceOnly": false, "status": "ACCEPTED", "cancelRequested": false,
            "submittedAt": 1_767_225_600_003_i64, "updatedAt": 1_767_225_600_004_i64,
        }),
        "account.fills" => json!({
            "fillId": "01FILL", "orderId": "01OTHER", "book": "MANUAL", "symbol": "BTC/USD",
            "side": "BUY", "qty": "0.015", "price": "60000.1234", "feeUsd": "0.315",
            "realizedPnl": "0", "filledAt": 1_767_225_600_005_i64,
        }),
        _ => panic!("{method} has no rows"),
    }
}

/// One entry of every kind of event, as the ledger stores them. A test of `ap-core`
/// keeps the file complete.
fn every_event() -> Vec<Value> {
    let recorded = include_str!("../../ap-core/tests/golden/ledger_events.json");
    serde_json::from_str(recorded).unwrap()
}

/// A ledger with [`every_event`], as `audit.query` answers. It does not filter on the
/// fields of an entry, and the page ends at `toSeq`.
fn history(params: &Value) -> Value {
    let rows: Vec<Value> = (1_u64..)
        .zip(every_event())
        .map(|(seq, event)| {
            json!({
                "seq": seq, "book": event["book"], "somethingNew": "someone",
                "entry": {
                    "at": 1_767_225_600_000 + seq, "actor": "USER", "callerClient": "cli",
                    "account": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "epoch": 1,
                    "correlation": "01ARZ3NDEKTSV4RRFFQ69G5FAW", "causationSeq": 1,
                    "somethingNew": "someone", "event": event,
                },
            })
        })
        .collect();
    let first = params["fromSeq"].as_u64().unwrap();
    let limit = params["limit"].as_u64().unwrap();
    let last = params
        .get("toSeq")
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX);
    let head = rows.len() as u64;
    let next = first + limit;
    let page = rows.into_iter().filter(|row| {
        let seq = row["seq"].as_u64().unwrap();
        (first..next).contains(&seq) && seq <= last
    });
    json!({
        "events": page.collect::<Vec<Value>>(),
        "nextSeq": (next <= head).then_some(next), "headSeq": head,
    })
}

/// The first bar of [`bars`], and the length of each.
const OPEN_MS: i64 = 1_767_225_600_000;
const HOUR_MS: i64 = 3_600_000;

/// Seven hours of a venue, as `market.candles` answers. It takes Coinbase when the
/// question names no venue.
fn bars(params: &Value) -> Value {
    let limit = usize::try_from(params["limit"].as_u64().unwrap()).unwrap();
    let mut rows: Vec<Value> = (0..7)
        .map(|hour| {
            json!({
                "time": OPEN_MS + hour * HOUR_MS, "open": "60000.10", "high": "60200",
                "low": "59800", "close": format!("6010{hour}"), "volume": "12.5",
                "trades": 340, "somethingNew": "someone",
            })
        })
        .collect();
    let mut next = Value::Null;
    if let Some(start) = params["start"].as_i64() {
        rows.retain(|row| row["time"].as_i64().unwrap() >= start);
        if let Some(first) = rows.get(limit) {
            next = first["time"].clone();
        }
        rows.truncate(limit);
    } else {
        rows.drain(..rows.len().saturating_sub(limit));
    }
    json!({
        "symbol": "BTC/USD", "timeframe": params["timeframe"],
        "venue": params["venue"].as_str().unwrap_or("COINBASE"),
        "candles": rows, "nextStart": next, "asOf": OPEN_MS + 8 * HOUR_MS,
        "somethingNew": "someone",
    })
}

/// A daemon with one position, one open order and one fill, as the real one answers.
/// To each document it adds a field that nobody has looked at yet.
fn working(method: &str, params: &Value) -> Result<Value, RpcError> {
    let list = |key: &str| {
        let mut row = row(method);
        row["somethingNew"] = json!("someone");
        json!({
            "outcome": "done", "exit": 0, "text": ["1 row"], "error": null,
            "data": {
                "store": r"C:\Users\someone\ledger.sqlite",
                "account": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "total": 7, key: [row],
            },
        })
    };
    match method {
        "system.health" => Ok(json!({ "ok": true, "version": "9.8.7", "account": "someone" })),
        "risk.status" => {
            let golden = include_str!("../../ap-api/tests/golden/risk_status.response.json");
            let mut status = serde_json::from_str::<Value>(golden).unwrap()["result"].take();
            status["equity"] = json!("100014.690649");
            status["policy"]["maxLeverage"] = json!(7.0);
            status["killSwitch"] = json!("halt");
            status["somethingNew"] = json!("someone");
            Ok(status)
        }
        "account.positions" => Ok(list("positions")),
        "account.orders" => Ok(list("orders")),
        "account.fills" => Ok(list("fills")),
        "audit.query" => Ok(history(params)),
        "market.quote" => {
            let golden = include_str!("../../ap-api/tests/golden/market_quote.response.json");
            let mut quote = serde_json::from_str::<Value>(golden).unwrap()["result"].take();
            quote["somethingNew"] = json!("someone");
            Ok(quote)
        }
        "market.candles" => Ok(bars(params)),
        "research.backtest" => Ok(research_reply(
            include_str!("../../ap-api/tests/golden/research_backtest.response.json"),
            params,
        )),
        "research.walk_forward" => {
            let mut reply = research_reply(
                include_str!("../../ap-api/tests/golden/research_walk_forward.response.json"),
                params,
            );
            if let Some(ratio) = params.get("trainRatio").filter(|v| !v.is_null()) {
                reply["trainRatio"] = ratio.clone();
            }
            Ok(reply)
        }
        "research.cpcv" => {
            let mut reply = research_reply(
                include_str!("../../ap-api/tests/golden/research_cpcv.response.json"),
                params,
            );
            if let Some(n_trials) = params.get("nTrials").and_then(Value::as_u64) {
                reply["trialCount"] = json!(n_trials.max(9));
            }
            Ok(reply)
        }
        "research.reality_check" => {
            let mut reply = research_reply(
                include_str!("../../ap-api/tests/golden/research_reality_check.response.json"),
                params,
            );
            if let Some(n_trials) = params.get("nTrials").and_then(Value::as_u64) {
                reply["reportedTrials"] = json!(n_trials);
                reply["effectiveTrialCount"] = json!(n_trials.max(9));
            }
            Ok(reply)
        }
        other => Err(RpcError::internal(format!("nobody asks for {other}"))),
    }
}

fn research_reply(golden: &str, params: &Value) -> Value {
    let mut reply = serde_json::from_str::<Value>(golden).unwrap()["result"].take();
    if let Some(cash) = params.get("initialCash").filter(|v| !v.is_null()) {
        reply["initialCapital"] = cash.clone();
    }
    if let Some(fee) = params.get("feeBps").filter(|v| !v.is_null()) {
        reply["assumptions"]["feeBps"] = fee.clone();
    }
    if let Some(slip) = params.get("slippageBps").filter(|v| !v.is_null()) {
        reply["assumptions"]["slippageBps"] = slip.clone();
    }
    reply
}

/// The smallest arguments that `tool` takes.
fn smallest(tool: &str) -> Value {
    match tool {
        "strategy_get" => json!({ "id": "ema_crossover" }),
        "strategy_validate" | "strategy_explain" => json!({ "source": WRITTEN }),
        "market_quote" => json!({ "symbol": "BTC/USD" }),
        "market_bars" => json!({ "symbol": "BTC/USD", "timeframe": "1h" }),
        "research_backtest" | "research_walk_forward" | "research_cpcv" => json!({
            "strategy_ref": "ema_crossover",
            "symbol": "BTC/USD",
            "timeframe": "1h",
            "start": "2026-01-01T00:00:00Z",
            "end": "2026-01-03T02:00:00Z",
        }),
        "research_reality_check" => json!({
            "strategy_ref": "ema_crossover",
            "symbol": "BTC/USD",
            "timeframe": "1h",
            "start": "2026-01-01T00:00:00Z",
            "end": "2026-01-03T02:00:00Z",
            "n_trials": 24,
        }),
        _ => json!({}),
    }
}

/// A strategy as a language model could write it. The program does not know
/// `timeframe`, and it reads conditions in any case and with any spaces.
const WRITTEN: &str = "\
name: Pullback
timeframe: 4h
entry:
  conditions:
    - supertrend_up
    - RSI_14  <=  40.5
exit:
  conditions: [close > bb_upper, macd_hist < -1]
risk:
  stop_loss_atr_multiplier: 9
  leverage: 3
";

/// The list of the plan, the tools of the server and those that are missing are one
/// inventory. A tool that nobody planned, or that was forgotten, shows here.
#[tokio::test]
async fn the_tools_and_the_missing_ones_are_those_of_the_plan() {
    let planned = planned_for_reading();
    assert_eq!(planned.len(), 15, "{planned:?}");
    let mut host = Host::greeted(endpoint("inventory"), VERSION).await;
    let there = host.tools().await;
    for tool in &there {
        assert!(!MISSING.contains(&tool.as_str()), "{tool} exists");
    }
    let mut both: BTreeSet<&str> = there.iter().map(String::as_str).collect();
    both.extend(MISSING);
    let planned: BTreeSet<&str> = planned.iter().map(String::as_str).collect();
    assert_eq!(both, planned);
}

/// The server says what it is and what this client can do with it.
#[tokio::test]
async fn capabilities_name_the_tools_and_promise_no_more() {
    let endpoint = endpoint("capabilities");
    Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let tools = host.tools().await;
    let answer = host.call("capabilities", json!({})).await;
    let said = data(&answer);
    assert_eq!(said["server"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(said["daemon"], json!({ "version": "9.8.7" }));
    assert_eq!(said["client"], json!({ "name": "hermes", "tier": "T0" }));
    assert_eq!(said["mode"], "PAPER");
    let listed: Vec<&str> = said["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            assert_eq!(tool["tier"], "T0", "{tool}");
            tool["name"].as_str().unwrap()
        })
        .collect();
    assert_eq!(listed, tools, "the same list as `tools/list`");
    let limits = json!({
        "rows": 200,
        "answerBytes": 1_048_576,
        "daemonSeconds": 5,
        "rateLimits": {
            "light": { "perMinute": 60, "burst": 15 },
            "heavy": { "perMinute": 10, "burst": 2, "concurrent": 2 },
        },
    });
    assert_eq!(said["limits"], limits);
}

/// The pages of a list follow each other without a gap or a double, and the same
/// question gets the same answer.
#[tokio::test]
async fn strategies_come_in_pages() {
    let endpoint = endpoint("pages");
    Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let everything: Vec<&str> = StrategyId::ALL.iter().map(|id| id.as_str()).collect();

    let answer = host.call("strategy_list", json!({})).await;
    let whole = data(&answer);
    assert_eq!(whole["total"], 14, "{whole}");
    assert_eq!(whole["next_cursor"], Value::Null, "{whole}");
    let rows = whole["strategies"].as_array().unwrap();
    let ids: Vec<&str> = rows.iter().map(|it| it["id"].as_str().unwrap()).collect();
    assert_eq!(ids, everything, "in the order of the registry");
    assert_eq!(rows[0]["name"], "EMA 20/50 Trend Crossover");
    assert_eq!(rows[0]["category"], "TREND");
    assert!(rows[0]["description"].is_string());

    // 5 + 5 + 4. The size of a page may change on the way.
    for sizes in [[5, 5, 5], [5, 2, 200]] {
        let (mut seen, mut ask) = (Vec::new(), json!({}));
        for (page, size) in sizes.into_iter().enumerate() {
            ask["limit"] = json!(size);
            let answer = host.call("strategy_list", ask.clone()).await;
            let again = host.call("strategy_list", ask.clone()).await;
            assert_eq!(data(&answer), data(&again), "the same page twice");
            let said = data(&answer);
            assert_eq!(said["total"], 14, "{said}");
            let rows = said["strategies"].as_array().unwrap();
            assert!(rows.len() <= size, "{said}");
            seen.extend(rows.iter().cloned());
            assert_eq!(said["next_cursor"].is_null(), page == 2, "{said}");
            ask["cursor"] = said["next_cursor"].clone();
        }
        assert_eq!(&seen, rows, "{sizes:?}");
    }

    let ask = json!({ "category": "MEAN_REVERSION", "limit": 3 });
    let answer = host.call("strategy_list", ask).await;
    let some = data(&answer);
    assert_eq!(some["total"], 4, "{some}");
    let rows = some["strategies"].as_array().unwrap();
    assert!(rows.iter().all(|it| it["category"] == "MEAN_REVERSION"));

    // A page belongs to the question that it was given for.
    let cursor = some["next_cursor"].as_str().unwrap();
    let ask = json!({ "category": "MEAN_REVERSION", "cursor": cursor });
    let answer = host.call("strategy_list", ask).await;
    assert_eq!(data(&answer)["strategies"].as_array().unwrap().len(), 1);
    let far = cursor.replacen('3', "4000", 1);
    for ask in [
        json!({ "cursor": cursor }),
        json!({ "category": "TREND", "cursor": cursor }),
        json!({ "category": "MEAN_REVERSION", "cursor": far }),
        json!({ "category": "MEAN_REVERSION", "cursor": format!("+{cursor}") }),
        json!({ "cursor": "2" }),
        json!({ "cursor": "" }),
        json!({ "cursor": "\u{20ac}-\u{20ac}" }),
    ] {
        let answer = host.call("strategy_list", ask.clone()).await;
        let said = failure(&answer);
        assert!(said.starts_with("VALIDATION_ERROR: "), "{ask}: {said}");
        assert!(said.contains("cursor"), "{ask}: {said}");
    }
}

/// One strategy with its rules and parameters, as the registry has it.
#[tokio::test]
async fn a_strategy_is_described_as_the_registry_has_it() {
    let endpoint = endpoint("strategy");
    Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    for id in StrategyId::ALL {
        let ask = json!({ "id": id.as_str() });
        let answer = host.call("strategy_get", ask).await;
        let said = data(&answer);
        assert_eq!(said["summary"]["id"], id.as_str(), "{said}");
        let known = ap_strategy::StrategyRegistry::definition(id);
        assert_eq!(said["entryRules"], json!(known.rules.entry), "{said}");
        assert_eq!(said["exitRules"], json!(known.rules.exit), "{said}");
        assert_eq!(said["assumptions"], json!(known.assumptions), "{said}");
        let parameters = said["parameters"].as_array().unwrap();
        assert_eq!(parameters.len(), known.params.len(), "{said}");
        for (parameter, spec) in parameters.iter().zip(known.params) {
            assert_eq!(parameter["name"], spec.name, "{said}");
            assert_eq!(parameter["default"], spec.default, "{said}");
            assert_eq!(parameter["summary"], spec.summary, "{said}");
        }
    }
}

/// A strategy text gets the verdict of `algopal strategy validate`: a wrong one is an
/// answer and not a failure of the tool.
#[tokio::test]
async fn a_strategy_text_is_checked_as_the_program_checks_it() {
    let endpoint = endpoint("validate");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let folder = repository().join("fixtures/golden/dsl/inputs");
    let (mut good, mut bad) = (0, 0);
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let source = std::fs::read_to_string(&path).unwrap();
        if source.chars().count() > 6_000 {
            continue;
        }
        let ask = json!({ "source": source });
        let answer = host.call("strategy_validate", ask).await;
        let said = data(&answer);
        let known = parse_and_validate_yaml_strategy(&source);
        let expected = json!({
            "valid": known.valid, "errorCount": known.errors.len(), "errors": known.errors,
            "strategy": known.strategy, "riskHasEffect": false,
        });
        assert_eq!(said, &expected, "{path:?}");
        if known.valid {
            good += 1;
        } else {
            bad += 1;
        }
    }
    assert_eq!((good, bad), (13, 6), "the files of the fixtures");
    let asked = daemon.asked();
    assert_eq!(asked.len(), 19, "one question for access, each time");
    assert!(asked.iter().all(|(method, _)| method == "system.health"));

    // What the program understood, and not what was written.
    let answer = host
        .call("strategy_validate", json!({ "source": WRITTEN }))
        .await;
    let read = &data(&answer)["strategy"];
    assert_eq!(read["entryConditions"][1], "rsi_14 <= 40.5", "{read}");
    assert_eq!(read["stopLossAtrMult"], 5.0, "{read}");
    assert_eq!(read["warnings"].as_array().unwrap().len(), 1, "{read}");
    assert!(!answer.to_string().contains("4h"), "{answer}");

    // Many mistakes do not make a long answer.
    let many = format!("name: x\nentry: {{conditions: [{}]}}\n", "a, ".repeat(900));
    let answer = host
        .call("strategy_validate", json!({ "source": many }))
        .await;
    let said = data(&answer);
    assert_eq!(said["errorCount"], 901, "{said}");
    assert_eq!(said["errors"].as_array().unwrap().len(), 20, "{said}");
    assert_eq!(said["strategy"], Value::Null, "{said}");
}

/// A host learns the language from the schema, so all of it has to be there.
#[tokio::test]
async fn the_schema_teaches_the_conditions() {
    let mut host = Host::greeted(endpoint("language"), VERSION).await;
    let answer = host.ask(list_tools()).await;
    let tools = answer["result"]["tools"].as_array().unwrap();
    let tool = tools.iter().find(|it| it["name"] == "strategy_validate");
    let source = &tool.expect("the tool")["inputSchema"]["properties"]["source"];
    assert_eq!(source["maxLength"], 6_000, "{source}");
    let words = source["description"].as_str().unwrap();
    for predicate in SUPPORTED_YAML_PREDICATES {
        let left = predicate.split(' ').next().unwrap();
        let metric = words.contains(&format!("`{left}`"));
        assert!(
            metric || words.contains(&format!("`{predicate}`")),
            "{predicate}: {words}"
        );
    }
}

/// What a strategy text does, in words that hold for the program as it is.
#[tokio::test]
async fn a_strategy_text_is_explained() {
    let endpoint = endpoint("explain");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let answer = host
        .call("strategy_explain", json!({ "source": WRITTEN }))
        .await;
    let said = data(&answer);
    assert_eq!(said["name"], "Pullback", "{said}");
    let entry = json!({
        "signal": "BUY", "when": "all",
        "conditions": [
            {
                "condition": "supertrend_up",
                "meaning": "the Supertrend (10 bars, 3 average true ranges) points up",
            },
            {
                "condition": "rsi_14 <= 40.5",
                "meaning": "the relative strength index over 14 bars (0 to 100) is at most 40.5",
            },
        ],
    });
    assert_eq!(said["entry"], entry, "{said}");
    let exit = json!({
        "signal": "SELL", "when": "any",
        "conditions": [
            {
                "condition": "close > bb_upper",
                "meaning": "the close is above the upper Bollinger band (the average of 20 \
                            closes plus 2 standard deviations)",
            },
            {
                "condition": "macd_hist < -1",
                "meaning": "the MACD histogram (12, 26, 9), in units of the price, is below -1",
            },
        ],
    });
    assert_eq!(said["exit"], exit, "{said}");
    let rules = said["rules"].as_array().unwrap();
    assert!(rules.iter().all(Value::is_string), "{said}");
    let rules = said["rules"].to_string();
    for fact in [
        "SELL wins",
        "25 loaded bars",
        "shadow",
        "`risk`",
        "next bar",
    ] {
        assert!(rules.contains(fact), "{fact}: {rules}");
    }
    assert_eq!(
        daemon.asked(),
        [("system.health".to_owned(), json!({}))],
        "one question for access"
    );

    // What cannot be read cannot be explained, and nobody has to ask the daemon for that.
    let wrong = "name: x\nentry:\n  conditions: [go_up]\n";
    let answer = host
        .call("strategy_explain", json!({ "source": wrong }))
        .await;
    let said = failure(&answer);
    assert!(said.starts_with("VALIDATION_ERROR: "), "{said}");
    assert!(said.contains("2 problems"), "{said}");
    assert!(said.contains("`strategy_validate`"), "{said}");
    assert_eq!(daemon.asked(), []);
}

/// A short text can stand for a long one: here one condition of 4,500 digits, 230 times.
/// An answer to a host is never longer than a line of a host may be.
#[tokio::test]
async fn an_answer_that_is_too_long_is_refused() {
    let endpoint = endpoint("too-long");
    Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let digits = "0".repeat(4_500);
    let again = "*a,".repeat(230);
    let source = format!(
        "name: long\nentry: {{conditions: [&a rsi_14 > 1{digits}, {again}]}}\n\
         exit: {{conditions: [supertrend_down]}}\n"
    );
    assert!(parse_and_validate_yaml_strategy(&source).valid);
    for tool in ["strategy_validate", "strategy_explain"] {
        let answer = host.call(tool, json!({ "source": source })).await;
        let said = failure(&answer);
        assert!(said.starts_with("VALIDATION_ERROR: "), "{tool}: {said}");
        assert!(said.contains("1048576"), "{tool}: {said}");
        assert!(answer.to_string().len() < 600, "{tool}");
        // The connection goes on.
        assert_eq!(
            data(&host.call("daemon_health", json!({})).await)["ok"],
            true
        );
    }
}

/// The account in one answer. Every amount is the text of the daemon, digit for digit,
/// and what a host has no use for stays here.
#[tokio::test]
async fn the_portfolio_is_the_account_of_the_daemon() {
    let endpoint = endpoint("portfolio");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let answer = host.call("portfolio_state", json!({ "limit": 3 })).await;
    let expected = json!({
        "equity": "100014.690649", "cash": "100000", "lockedMargin": "0",
        "unrealizedPnl": "0", "grossExposure": "0", "killSwitch": "halt",
        "day": {
            "tradingDay": "2026-12-14", "timezone": "UTC", "startOfDayEquity": "100000",
            "dailyPnlPct": 0.0, "drawdownPct": 0.0,
        },
        "books": [{ "book": "MANUAL", "netPnl": "0" }],
        "positions": { "total": 7, "rows": [row("account.positions")] },
        "openOrders": { "total": 7, "rows": [row("account.orders")] },
        "fills": { "total": 7, "rows": [row("account.fills")] },
    });
    assert_eq!(data(&answer), &expected);
    assert!(!answer.to_string().contains("someone"), "{answer}");

    let list = json!({ "all": false, "limit": 3 });
    let expected = [
        ("risk.status", json!({})),
        ("account.positions", list.clone()),
        ("account.orders", list.clone()),
        ("account.fills", list),
    ];
    let expected = expected.map(|(method, params)| (method.to_owned(), params));
    assert_eq!(daemon.asked(), expected, "it reads and does nothing else");

    host.call("portfolio_state", json!({})).await;
    assert_eq!(daemon.asked()[1].1["limit"], 50, "the usual size");
}

/// The limits that decide about an order, and only those: a value that no check reads
/// would tell a host something that is not so.
#[tokio::test]
async fn the_risk_policy_has_the_limits_that_decide() {
    let endpoint = endpoint("policy");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let answer = host.call("risk_policy", json!({})).await;
    let expected = json!({
        "killSwitch": "halt", "policySource": "config", "blackoutProblem": null,
        "policy": {
            "maxOrderNotionalUsd": "25000", "maxPositionConcentrationPct": 35.0,
            "maxOpenPositions": 6, "maxGrossLeverage": 3.0, "maxNetLeverage": 3.0,
            "allowShorting": false, "maxDailyLossPct": 5.0, "maxAccountDrawdownPct": 12.0,
            "maxSpreadBps": 120.0, "maxDataAgeSeconds": 180, "freezeNewPositions": false,
            "reduceOnlyMode": false, "blackoutWindowEnabled": false,
            "blackoutMinutesBeforeAfter": 30,
        },
    });
    assert_eq!(data(&answer), &expected);
    assert_eq!(daemon.asked(), [("risk.status".to_owned(), json!({}))]);
}

/// Why the news blackout cannot be checked can name a file. That it cannot be checked
/// is what a host has to know, because new risk is refused meanwhile.
#[tokio::test]
async fn a_blackout_without_a_calendar_is_said_without_the_file() {
    let endpoint = endpoint("blackout");
    Daemon::start(&endpoint, |method, params| {
        let mut answer = working(method, params)?;
        answer["policy"]["blackoutWindowEnabled"] = json!(true);
        answer["blackoutProblem"] = json!(r"C:\Users\someone\calendar.json is too old");
        Ok(answer)
    });
    let mut host = Host::greeted(endpoint, VERSION).await;
    let answer = host.call("risk_policy", json!({})).await;
    let problem = data(&answer)["blackoutProblem"].as_str().unwrap();
    assert!(problem.contains("refused"), "{problem}");
    assert!(!answer.to_string().contains("someone"), "{answer}");
}

/// The history of the ledger, page by page. A cursor belongs to the filters that it
/// was given for, and the daemon gets the filters as they are.
#[tokio::test]
async fn the_history_comes_in_pages() {
    let endpoint = endpoint("history");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let answer = host.call("audit_query", json!({})).await;
    let whole = data(&answer);
    let asked = json!({ "fromSeq": 1, "limit": 50 });
    assert_eq!(daemon.asked(), [("audit.query".to_owned(), asked)]);
    let entries = whole["entries"].as_array().unwrap();
    assert_eq!(entries.len(), every_event().len(), "{whole}");
    assert_eq!(whole["headSeq"], entries.len(), "{whole}");
    assert_eq!(whole["next_cursor"], Value::Null, "{whole}");
    let first = json!({
        "seq": 1, "at": 1_767_225_600_001_i64, "actor": "USER", "callerClient": "cli",
        "book": null, "epoch": 1, "correlation": "01ARZ3NDEKTSV4RRFFQ69G5FAW",
        "causationSeq": 1, "eventType": "ACCOUNT_OPENED",
        "facts": {
            "currency": "USD", "timezone": "UTC",
            "startingCash": { "amount": "100000.00", "currency": "USD" },
        },
    });
    assert_eq!(entries[0], first);

    let (mut seen, mut ask) = (Vec::new(), json!({}));
    for size in [10, 3, 200] {
        ask["limit"] = json!(size);
        let answer = host.call("audit_query", ask.clone()).await;
        let page = data(&answer);
        seen.extend(page["entries"].as_array().unwrap().iter().cloned());
        assert_eq!(page["next_cursor"].is_null(), size == 200, "{page}");
        ask["cursor"] = page["next_cursor"].clone();
    }
    assert_eq!(&seen, entries);
    daemon.asked();

    let bot = "BOT:01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let filters = json!({
        "from_seq": 3, "to_seq": 9, "actor": "BOT", "caller_client": "mcp:hermes",
        "event_type": "ORDER_FILLED", "book": bot, "limit": 2,
    });
    let mut expected = json!({
        "fromSeq": 3, "toSeq": 9, "actor": "BOT", "client": "mcp:hermes",
        "kind": "ORDER_FILLED", "book": bot, "limit": 2,
    });
    let answer = host.call("audit_query", filters.clone()).await;
    let cursor = data(&answer)["next_cursor"].as_str().unwrap().to_owned();
    let mut next = filters.clone();
    next["cursor"] = json!(cursor);
    host.call("audit_query", next.clone()).await;
    let first = expected.clone();
    expected["fromSeq"] = json!(5);
    let asked: Vec<Value> = daemon.asked().into_iter().map(|(_, it)| it).collect();
    assert_eq!(asked, [first, expected]);

    // The position is in front of the line, in hex: 5. Before 3 and after 9 there is
    // nothing of this question.
    let at = |position: &str| cursor.replacen('5', position, 1);
    for (name, value) in [
        ("actor", json!("USER")),
        ("to_seq", json!(10)),
        ("from_seq", json!(1)),
        ("cursor", json!(at("2"))),
        ("cursor", json!(at("a"))),
        ("cursor", json!(at("05"))),
    ] {
        let mut wrong = next.clone();
        wrong[name] = value;
        let answer = host.call("audit_query", wrong.clone()).await;
        let said = failure(&answer);
        assert!(said.starts_with("VALIDATION_ERROR: "), "{wrong}: {said}");
        assert!(said.contains("cursor"), "{wrong}: {said}");
    }
    assert_eq!(daemon.asked(), [], "nobody asked the daemon");
}

/// What of an entry stays here: free texts, which can have anything in them, the names
/// that somebody else gave, and three values of the limits that decide nothing. The kind
/// and the book of an entry are beside its facts.
const WITHHELD: [&str; 12] = [
    "blockedReasons",
    "book",
    "clientOrderId",
    "detail",
    "exitReason",
    "kind",
    "liveTradingLocked",
    "maxLeverage",
    "reason",
    "rejectionReason",
    "tradingDayTimeZone",
    "venueOrderId",
];

/// The names of all fields in `value`, however deep.
fn names(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                found.insert(name.clone());
                names(value, found);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| names(item, found)),
        _ => {}
    }
}

/// Whether everything in `part` is in `whole` too, at the same place.
fn is_part(part: &Value, whole: &Value) -> bool {
    match (part, whole) {
        (Value::Object(part), Value::Object(whole)) => part
            .iter()
            .all(|(name, value)| whole.get(name).is_some_and(|it| is_part(value, it))),
        (Value::Array(part), Value::Array(whole)) => {
            part.len() == whole.len() && part.iter().zip(whole).all(|(a, b)| is_part(a, b))
        }
        _ => part == whole,
    }
}

/// Every field of every kind of entry goes to a host or is withheld, and somebody
/// decided which. A new one is not given by itself, and this test asks about it.
#[tokio::test]
async fn every_fact_is_given_or_withheld_on_purpose() {
    let endpoint = endpoint("facts");
    Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let answer = host.call("audit_query", json!({ "limit": 200 })).await;
    assert!(!answer.to_string().contains("someone"), "{answer}");
    let entries = data(&answer)["entries"].as_array().unwrap();
    let (mut stored, mut given) = (BTreeSet::new(), BTreeSet::new());
    for (entry, event) in entries.iter().zip(every_event()) {
        assert_eq!(entry["eventType"], event["kind"], "{entry}");
        assert!(is_part(&entry["facts"], &event), "{entry}: {event}");
        names(&entry["facts"], &mut given);
        names(&event, &mut stored);
    }
    let withheld: Vec<&str> = stored.difference(&given).map(String::as_str).collect();
    assert_eq!(withheld, WITHHELD);

    // Which checks an order failed is a fact, and what they said is not.
    let refused = entries
        .iter()
        .find(|it| it["facts"]["intent"]["riskEvaluation"]["approved"] == false);
    let evaluation = &refused.expect("a refused intent")["facts"]["intent"]["riskEvaluation"];
    let checks = json!([{ "rule": "MAX_ORDER_NOTIONAL", "passed": false }]);
    assert_eq!(evaluation["checks"], checks, "{evaluation}");
}

/// The price of the daemon, digit for digit, and no price is an answer too.
#[tokio::test]
async fn a_quote_is_the_price_of_the_daemon() {
    let there = endpoint("quote");
    let daemon = Daemon::start(&there, working);
    let mut host = Host::greeted(there, VERSION).await;
    let answer = host.call("market_quote", json!({ "symbol": "BTC" })).await;
    let expected = json!({
        "symbol": "BTC/USD", "price": "60000.5", "priceAt": 1_767_225_600_000_i64,
        "ageMs": 1250, "bid": "60000", "ask": "60001", "bookAt": 1_767_225_599_500_i64,
    });
    assert_eq!(data(&answer), &expected);
    let asked = json!({ "symbol": "BTC" });
    assert_eq!(daemon.asked(), [("market.quote".to_owned(), asked)]);

    let nothing = endpoint("quote-nothing");
    Daemon::start(&nothing, |_, _| {
        Ok(json!({
            "symbol": "XRP/USD", "price": null, "priceAt": null, "ageMs": null,
            "bid": null, "ask": null, "bookAt": null,
        }))
    });
    let mut host = Host::greeted(nothing, VERSION).await;
    let answer = host.call("market_quote", json!({ "symbol": "XRP" })).await;
    assert_eq!(data(&answer)["symbol"], "XRP/USD");
    assert_eq!(data(&answer)["price"], Value::Null);
}

/// Stored bars, page by page. The first page decides which venue they come from, and
/// the next ones stay with it.
#[tokio::test]
async fn bars_come_in_pages_of_one_venue() {
    let endpoint = endpoint("bars");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let asked = |daemon: &Daemon| -> Vec<Value> {
        let asked = daemon.asked().into_iter();
        asked
            .map(|(method, params)| {
                assert_eq!(method, "market.candles");
                params
            })
            .collect()
    };

    // The newest ones have no next page.
    let mut ask = json!({ "symbol": "BTC", "timeframe": "1h", "limit": 2 });
    let answer = host.call("market_bars", ask.clone()).await;
    let bar = |hour: i64| {
        json!({
            "time": OPEN_MS + hour * HOUR_MS, "open": "60000.10", "high": "60200",
            "low": "59800", "close": format!("6010{hour}"), "volume": "12.5", "trades": 340,
        })
    };
    let expected = json!({
        "symbol": "BTC/USD", "timeframe": "1h", "venue": "COINBASE",
        "bars": [bar(5), bar(6)], "asOf": OPEN_MS + 8 * HOUR_MS, "next_cursor": null,
    });
    assert_eq!(data(&answer), &expected);
    assert_eq!(
        asked(&daemon),
        [ask.clone()],
        "what is left out is not sent"
    );

    // The same moment, written with another offset.
    ask["start"] = json!("2026-01-01T01:00:00+01:00");
    ask["end"] = json!("2026-01-02T00:00:00Z");
    let (mut seen, mut next) = (Vec::new(), ask.clone());
    let mut cursors = Vec::new();
    for size in [2, 3, 200] {
        next["limit"] = json!(size);
        let answer = host.call("market_bars", next.clone()).await;
        let page = data(&answer);
        assert_eq!(page["venue"], "COINBASE", "{page}");
        seen.extend(page["bars"].as_array().unwrap().iter().cloned());
        assert_eq!(page["next_cursor"].is_null(), size == 200, "{page}");
        next["cursor"] = page["next_cursor"].clone();
        cursors.push(next["cursor"].clone());
    }
    assert_eq!(seen, (0..7).map(bar).collect::<Vec<Value>>());
    let page = |hour: i64, limit: u64| {
        json!({
            "symbol": "BTC", "timeframe": "1h", "limit": limit,
            "start": OPEN_MS + hour * HOUR_MS, "end": OPEN_MS + 24 * HOUR_MS,
        })
    };
    let mut expected = [page(0, 2), page(2, 3), page(5, 200)];
    expected[1]["venue"] = json!("COINBASE");
    expected[2]["venue"] = json!("COINBASE");
    assert_eq!(asked(&daemon), expected);

    // The position is in front of the line, in hex: a time and, in the last digit, a venue.
    let (place, question) = cursors[0].as_str().unwrap().split_once('-').unwrap();
    let place = u64::from_str_radix(place, 16).unwrap();
    let at = |place: u64| json!(format!("{place:x}-{question}"));
    let day = 16 * 24 * u64::try_from(HOUR_MS).unwrap();
    ask["cursor"] = cursors[0].clone();
    for (name, value) in [
        ("symbol", json!("ETH")),
        ("timeframe", json!("5m")),
        ("venue", json!("KRAKEN")),
        ("start", json!("2026-01-01T00:00:01Z")),
        ("end", json!("2026-01-03T00:00:00Z")),
        ("cursor", at(place - day)),
        ("cursor", at(place + day)),
        ("cursor", at(place | 0xf)),
        ("cursor", at(0)),
        ("cursor", at(u64::MAX - 0xf)),
    ] {
        let mut wrong = ask.clone();
        wrong[name] = value;
        let answer = host.call("market_bars", wrong.clone()).await;
        let said = failure(&answer);
        assert!(said.starts_with("VALIDATION_ERROR: "), "{wrong}: {said}");
        assert!(said.contains("cursor"), "{wrong}: {said}");
    }
    assert_eq!(daemon.asked(), [], "nobody asked the daemon");
}

/// Every one of `wrong` is refused with a word that says why.
async fn refused(host: &mut Host, wrong: Vec<(&str, Value, &str)>) {
    for (tool, ask, hint) in wrong {
        let answer = host.call(tool, ask.clone()).await;
        let said = failure(&answer);
        assert!(said.starts_with("VALIDATION_ERROR: "), "{ask}: {said}");
        assert!(said.contains(hint), "{tool} {ask}: {said}");
    }
}

/// What is wrong with the arguments is said before anybody asks the daemon.
#[tokio::test]
async fn arguments_that_do_not_fit_do_not_reach_the_daemon() {
    let endpoint = endpoint("arguments");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let mut wrong = vec![
        ("strategy_get", json!({}), "`id` is missing"),
        ("strategy_get", json!({ "id": "EMA_CROSSOVER" }), "one of"),
        ("strategy_get", json!({ "id": 3 }), "one of"),
        ("strategy_list", json!({ "category": "trend" }), "TREND"),
        ("strategy_list", json!({ "category": null }), "category"),
        ("strategy_list", json!({ "cursor": 7 }), "cursor"),
        (
            "strategy_list",
            json!({ "cursor": "x".repeat(2_000) }),
            "cursor",
        ),
        ("portfolio_state", json!({ "book": "MANUAL" }), "`book`"),
        ("strategy_validate", json!({}), "`source` is missing"),
        (
            "strategy_validate",
            json!({ "source": ["name: x"] }),
            "a text",
        ),
        ("strategy_explain", json!({ "file": "C:/x.yaml" }), "`file`"),
        (
            "strategy_explain",
            json!({ "source": "x".repeat(6_001) }),
            "at most 6000 characters",
        ),
        ("audit_query", json!({ "from_seq": 0 }), "from 1 to"),
        ("audit_query", json!({ "to_seq": "9" }), "from 1 to"),
        (
            "audit_query",
            json!({ "from_seq": 5, "to_seq": 4 }),
            "`to_seq`",
        ),
        ("audit_query", json!({ "actor": "ENGINE" }), "USER, SYSTEM"),
        ("audit_query", json!({ "event_type": "FILLED" }), "one of"),
        ("audit_query", json!({ "book": "manual" }), "MANUAL"),
        (
            "audit_query",
            json!({ "caller_client": "x".repeat(65) }),
            "at most 64 characters",
        ),
    ];
    for limit in [
        json!(0),
        json!(201),
        json!(-1),
        json!(1.5),
        json!("5"),
        json!(null),
    ] {
        for tool in [
            "strategy_list",
            "portfolio_state",
            "audit_query",
            "market_bars",
        ] {
            wrong.push((tool, json!({ "limit": limit }), "from 1 to 200"));
        }
    }
    for tool in host.tools().await {
        // The names of a host are cut, so an answer cannot be made long with them.
        let answer = host.call(&tool, json!({ "x".repeat(5_000): 1 })).await;
        let said = failure(&answer);
        assert!(said.starts_with("VALIDATION_ERROR: "), "{tool}: {said}");
        assert!(said.len() < 600, "{tool}: {said}");
    }
    refused(&mut host, wrong).await;
    assert_eq!(daemon.asked(), [], "nobody asked the daemon");
}

/// The same for the questions about prices and bars, which have symbols and times.
#[tokio::test]
async fn questions_about_the_market_that_do_not_fit_do_not_reach_the_daemon() {
    let endpoint = endpoint("market-arguments");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let mut wrong = vec![
        ("market_quote", json!({}), "`symbol` is missing"),
        (
            "market_bars",
            json!({ "symbol": "BTC" }),
            "`timeframe` is missing",
        ),
        ("market_bars", json!({ "timeframe": "1s" }), "1m, 5m"),
        ("market_bars", json!({ "venue": "kraken" }), "KRAKEN"),
        (
            "market_bars",
            json!({
                "symbol": "BTC", "timeframe": "1h",
                "start": "2026-01-01T01:00:00Z", "end": "2026-01-01T02:00:00+01:00",
            }),
            "`end` has to be after `start`",
        ),
    ];
    for symbol in [
        json!("btc/usd"),
        json!("B"),
        json!("B".repeat(25)),
        json!("BTC USD"),
        json!("BTC\n"),
        json!("\u{c9}UR/USD"),
        json!(7),
    ] {
        for tool in ["market_quote", "market_bars"] {
            wrong.push((tool, json!({ "symbol": symbol }), "2 to 24 characters"));
        }
    }
    for time in [
        json!("2026-01-01"),
        json!("2026-01-01T00:00:00"),
        json!("yesterday"),
        json!(""),
        json!(1_767_225_600_000_i64),
    ] {
        for name in ["start", "end"] {
            wrong.push(("market_bars", json!({ name: time }), "a date and time"));
        }
    }
    refused(&mut host, wrong).await;
    assert_eq!(daemon.asked(), [], "nobody asked the daemon");
}

/// No tool answers a client that the daemon does not let in, also when the answer is
/// built into the server. And no reason of the daemon goes to the host, for it can name
/// a file.
#[tokio::test]
async fn every_tool_fails_closed() {
    let nobody = endpoint("reads-nobody");
    let shut = endpoint("reads-shut");
    let listener = ipc::bind(&shut).unwrap();
    tokio::spawn(listener.run(Arc::new(Daemon {
        asked: Mutex::new(Vec::new()),
        answer: working,
    })));
    let broken = endpoint("reads-broken");
    Daemon::start(&broken, |_, _| {
        Err(RpcError::internal(
            r"C:\Users\someone\ledger.sqlite is locked",
        ))
    });
    let strange = endpoint("reads-strange");
    Daemon::start(&strange, |_, _| Ok(json!(["fine"])));
    // It answers, but a list of the account is refused.
    let refusing = endpoint("reads-refusing");
    Daemon::start(&refusing, |method, params| {
        if method.starts_with("account.") {
            return Ok(json!({
                "outcome": "failure", "exit": 1, "text": [], "data": null,
                "error": { "kind": "config", "message": r"C:\Users\someone is not there" },
            }));
        }
        working(method, params)
    });

    for (endpoint, code) in [
        (nobody, "DAEMON_UNAVAILABLE"),
        (shut, "FORBIDDEN_TIER"),
        (broken, "INTERNAL_ERROR"),
        (strange, "INTERNAL_ERROR"),
    ] {
        let mut host = Host::greeted(endpoint, VERSION).await;
        let tools = host.tools().await;
        assert!(tools.len() > 1, "{tools:?}");
        for tool in tools {
            let answer = host.call(&tool, smallest(&tool)).await;
            let said = failure(&answer);
            assert!(said.starts_with(&format!("{code}: ")), "{tool}: {said}");
            assert!(!said.contains("someone"), "{tool}: {said}");
            assert!(answer["result"]["structuredContent"].is_null(), "{answer}");
        }
    }
    let mut host = Host::greeted(refusing, VERSION).await;
    let answer = host.call("portfolio_state", json!({})).await;
    let said = failure(&answer);
    assert!(said.starts_with("INTERNAL_ERROR: "), "{said}");
    assert!(!said.contains("someone"), "{said}");
}

/// A backtest runs via the daemon's `research.backtest` method, validates inputs before
/// calling the daemon, and returns stated assumptions (closed bars, next-bar open fills,
/// fees, slippage, in-memory only) alongside metrics, equity curve, and trades.
#[tokio::test]
async fn a_backtest_runs_with_stated_assumptions() {
    let endpoint = endpoint("research-backtest");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    assert!(
        host.tools()
            .await
            .iter()
            .any(|name| name == "research_backtest"),
        "research_backtest must appear in tools/list"
    );
    let ask = json!({
        "strategy_ref": "ema_crossover",
        "symbol": "BTC/USD",
        "timeframe": "1h",
        "start": "2026-01-01T00:00:00Z",
        "end": "2026-01-10T00:00:00Z",
        "initial_cash": "50000.00",
        "fee_bps": "5.5",
        "slippage_bps": "2.25",
    });
    let answer = host.call("research_backtest", ask).await;
    let said = data(&answer);
    assert_eq!(said["strategyId"], "ema_crossover", "{said}");
    assert_eq!(said["symbol"], "BTC/USD", "{said}");
    assert_eq!(said["timeframe"], "1h", "{said}");
    assert_eq!(said["assumptions"]["bars"], "closed_only", "{said}");
    assert_eq!(said["assumptions"]["fillTiming"], "next_bar_open", "{said}");
    assert_eq!(said["assumptions"]["feeBps"], "5.5", "{said}");
    assert_eq!(said["assumptions"]["slippageBps"], "2.25", "{said}");
    assert_eq!(said["assumptions"]["inMemoryOnly"], true, "{said}");
    let asked = daemon.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].0, "research.backtest");
    assert_eq!(asked[0].1["strategyRef"], "ema_crossover");
    assert_eq!(asked[0].1["feeBps"], "5.5");
    assert_eq!(asked[0].1["slippageBps"], "2.25");
}

/// Bad `research_backtest` arguments are refused before touching the daemon.
#[tokio::test]
async fn bad_backtest_arguments_do_not_reach_the_daemon() {
    let endpoint = endpoint("backtest-arguments");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let base = || {
        json!({
            "strategy_ref": "ema_crossover",
            "symbol": "BTC/USD",
            "timeframe": "1h",
            "start": "2026-01-01T00:00:00Z",
            "end": "2026-01-03T02:00:00Z",
        })
    };
    let mut wrong = vec![
        ("research_backtest", json!({}), "`strategy_ref` is missing"),
        (
            "research_backtest",
            {
                let mut a = base();
                a["strategy_ref"] = json!("draft:momentum");
                a
            },
            "draft strategies",
        ),
        (
            "research_backtest",
            {
                let mut a = base();
                a["strategy_ref"] = json!("not_a_strategy");
                a
            },
            "built-in strategy id",
        ),
        (
            "research_backtest",
            {
                let mut a = base();
                a["end"] = json!("2026-01-01T00:00:00Z");
                a
            },
            "`end` has to be after `start`",
        ),
        (
            "research_backtest",
            {
                let mut a = base();
                a["initial_cash"] = json!("0");
                a
            },
            "`initial_cash`",
        ),
        (
            "research_backtest",
            {
                let mut a = base();
                a["fee_bps"] = json!("-1");
                a
            },
            "`fee_bps`",
        ),
        (
            "research_backtest",
            {
                let mut a = base();
                a["slippage_bps"] = json!("abc");
                a
            },
            "`slippage_bps`",
        ),
        (
            "research_backtest",
            {
                let mut a = base();
                a["params"] = json!({ "fast": 9 });
                a
            },
            "`params`",
        ),
    ];
    wrong.push((
        "research_backtest",
        {
            let mut a = base();
            a["timeframe"] = json!("2h");
            a
        },
        "1m, 5m",
    ));
    refused(&mut host, wrong).await;
    assert_eq!(daemon.asked(), [], "nobody asked the daemon");
}

/// `research_walk_forward`, `research_cpcv`, and `research_reality_check` appear in
/// `tools/list`, forward validated parameters to their daemon methods, and return
/// structured studies with closed-bar/next-open/in-memory assumptions.
#[tokio::test]
async fn research_studies_forward_parameters_and_return_structured_reports() {
    let endpoint = endpoint("research-studies");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let listed = host.tools().await;
    for name in [
        "research_walk_forward",
        "research_cpcv",
        "research_reality_check",
    ] {
        assert!(
            listed.iter().any(|it| it == name),
            "{name} must appear in tools/list"
        );
    }

    let wf_reply = host
        .call(
            "research_walk_forward",
            json!({
                "strategy_ref": "ema_crossover",
                "symbol": "BTC/USD",
                "timeframe": "1h",
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-02-01T00:00:00Z",
                "folds": 4,
                "train_ratio": 0.65,
                "fee_bps": "5.0",
            }),
        )
        .await;
    let wf = data(&wf_reply);
    assert_eq!(wf["assumptions"]["bars"], "closed_only", "{wf}");
    assert_eq!(wf["assumptions"]["fillTiming"], "next_bar_open", "{wf}");
    assert_eq!(wf["assumptions"]["inMemoryOnly"], true, "{wf}");
    assert_eq!(wf["assumptions"]["feeBps"], "5.0", "{wf}");
    assert_eq!(wf["trainRatio"], 0.65, "{wf}");

    let cpcv_reply = host
        .call(
            "research_cpcv",
            json!({
                "strategy_ref": "ema_crossover",
                "symbol": "BTC/USD",
                "timeframe": "1h",
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-02-01T00:00:00Z",
                "groups": 6,
                "test_groups": 2,
                "purge_bars": 2,
                "embargo_bars": 3,
                "n_trials": 20,
            }),
        )
        .await;
    let cpcv = data(&cpcv_reply);
    assert_eq!(cpcv["assumptions"]["inMemoryOnly"], true, "{cpcv}");
    assert_eq!(cpcv["trialCount"], 20, "{cpcv}");
    assert_eq!(cpcv["gridTrialCount"], 9, "{cpcv}");

    let rc_reply = host
        .call(
            "research_reality_check",
            json!({
                "strategy_ref": "ema_crossover",
                "symbol": "BTC/USD",
                "timeframe": "1h",
                "start": "2026-01-01T00:00:00Z",
                "end": "2026-02-01T00:00:00Z",
                "n_trials": 24,
                "cpcv_groups": 6,
                "cpcv_test_groups": 2,
                "purge_bars": 5,
                "embargo_bars": 5,
                "cost_multipliers": ["1.0", "2.0", "3.0"],
            }),
        )
        .await;
    let rc = data(&rc_reply);
    assert_eq!(rc["assumptions"]["inMemoryOnly"], true, "{rc}");
    assert_eq!(rc["reportedTrials"], 24, "{rc}");
    assert_eq!(rc["effectiveTrialCount"], 24, "{rc}");

    let asked = daemon.asked();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert_eq!(asked[0].0, "research.walk_forward");
    assert_eq!(asked[0].1["folds"], 4);
    assert_eq!(asked[0].1["trainRatio"], 0.65);
    assert_eq!(asked[1].0, "research.cpcv");
    assert_eq!(asked[1].1["groups"], 6);
    assert_eq!(asked[1].1["testGroups"], 2);
    assert_eq!(asked[1].1["nTrials"], 20);
    assert_eq!(asked[2].0, "research.reality_check");
    assert_eq!(asked[2].1["nTrials"], 24);
    assert_eq!(asked[2].1["costMultipliers"], json!(["1.0", "2.0", "3.0"]));
}

/// Bad study arguments (including missing `n_trials`, excessive CPCV combinations,
/// invalid `train_ratio`, and malformed `cost_multipliers`) are refused before touching
/// the daemon.
#[tokio::test]
async fn bad_study_arguments_do_not_reach_the_daemon() {
    let endpoint = endpoint("study-arguments");
    let daemon = Daemon::start(&endpoint, working);
    let mut host = Host::greeted(endpoint, VERSION).await;
    let base = || {
        json!({
            "strategy_ref": "ema_crossover",
            "symbol": "BTC/USD",
            "timeframe": "1h",
            "start": "2026-01-01T00:00:00Z",
            "end": "2026-02-01T00:00:00Z",
        })
    };
    let with = |mut obj: Value, pairs: &[(&str, Value)]| {
        for (key, value) in pairs {
            obj[*key] = value.clone();
        }
        obj
    };
    let rc_base = || with(base(), &[("n_trials", json!(18))]);
    let wrong = vec![
        (
            "research_walk_forward",
            with(base(), &[("folds", json!(1))]),
            "`folds`",
        ),
        (
            "research_walk_forward",
            with(base(), &[("train_ratio", json!(0.95))]),
            "`train_ratio`",
        ),
        (
            "research_cpcv",
            with(base(), &[("groups", json!(4)), ("test_groups", json!(4))]),
            "`test_groups`",
        ),
        (
            "research_cpcv",
            with(base(), &[("groups", json!(12)), ("test_groups", json!(4))]),
            "30 folds",
        ),
        (
            "research_cpcv",
            with(base(), &[("n_trials", json!(0))]),
            "`n_trials`",
        ),
        ("research_reality_check", base(), "`n_trials`"),
        (
            "research_reality_check",
            with(
                rc_base(),
                &[("cpcv_groups", json!(10)), ("cpcv_test_groups", json!(3))],
            ),
            "30 folds",
        ),
        (
            "research_reality_check",
            with(rc_base(), &[("cost_multipliers", json!([]))]),
            "`cost_multipliers`",
        ),
        (
            "research_reality_check",
            with(rc_base(), &[("cost_multipliers", json!(["0.1"]))]),
            "0.5 and 10.0",
        ),
        (
            "research_reality_check",
            with(
                rc_base(),
                &[(
                    "cost_multipliers",
                    json!(["1.0", "2.0", "3.0", "4.0", "5.0", "6.0"]),
                )],
            ),
            "`cost_multipliers`",
        ),
        (
            "research_reality_check",
            with(rc_base(), &[("cost_multipliers", json!(["not_a_number"]))]),
            "`cost_multipliers`",
        ),
    ];
    refused(&mut host, wrong).await;
    assert_eq!(daemon.asked(), [], "nobody asked the daemon");
}

/// The request of the list of the resources, or of the page after `cursor`.
fn resources_list(cursor: Option<&str>) -> Value {
    cursor.map_or_else(
        || json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }),
        |cursor| {
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "resources/list",
                "params": { "cursor": cursor },
            })
        },
    )
}

/// The request of the list of the templates of the resources, or of the page after
/// `cursor`.
fn resource_templates(cursor: Option<&str>) -> Value {
    cursor.map_or_else(
        || json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/templates/list" }),
        |cursor| {
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "resources/templates/list",
                "params": { "cursor": cursor },
            })
        },
    )
}

/// The request of one reading of the resource at `uri`.
fn reading(uri: &str) -> Value {
    json!({
        "jsonrpc": "2.0", "id": 4, "method": "resources/read", "params": { "uri": uri },
    })
}

/// The JSON document of a reading that worked, checked against the `uri` of it.
fn document(uri: &str, answer: &Value) -> Value {
    assert!(answer.get("error").is_none(), "{answer}");
    let contents = answer["result"]["contents"].as_array().unwrap();
    assert_eq!(contents.len(), 1, "{answer}");
    assert_eq!(contents[0]["uri"], uri, "{answer}");
    assert_eq!(contents[0]["mimeType"], "application/json", "{answer}");
    serde_json::from_str(contents[0]["text"].as_str().unwrap()).unwrap()
}

/// The code and the words of an error of the protocol.
fn protocol_error(answer: &Value) -> (i64, &str) {
    let error = &answer["error"];
    assert!(answer.get("result").is_none(), "{answer}");
    (
        error["code"].as_i64().unwrap(),
        error["message"].as_str().unwrap(),
    )
}

/// M-02: the resources and their templates are the recorded lists on each version of
/// the protocol, and each list is given in one page.
#[tokio::test]
async fn the_resources_and_their_templates_are_the_recorded_lists() {
    let listed: Value =
        serde_json::from_str(include_str!("golden/resources_list.response.json")).unwrap();
    let templated: Value =
        serde_json::from_str(include_str!("golden/resource_templates_list.response.json")).unwrap();
    for version in ["2025-06-18", "2025-11-25"] {
        let mut host = Host::greeted(endpoint("resource-lists"), version).await;
        assert_eq!(host.ask(resources_list(None)).await, listed, "{version}");
        assert_eq!(
            host.ask(resource_templates(None)).await,
            templated,
            "{version}"
        );
        for (request, said) in [
            (
                resources_list(Some("2")),
                "the list of resources has one page",
            ),
            (
                resource_templates(Some("2")),
                "the list of resource templates has one page",
            ),
        ] {
            let answer = host.ask(request).await;
            let (code, message) = protocol_error(&answer);
            assert_eq!(code, -32602, "{version}: {answer}");
            assert_eq!(message, said, "{version}: {answer}");
        }
    }
}

/// M-02: a reading gives the document of the tool of the same data, field for field.
#[tokio::test]
async fn a_reading_gives_the_document_of_the_tool_of_the_same_data() {
    let address = endpoint("resource-same");
    Daemon::start(&address, working);
    let mut host = Host::greeted(address, VERSION).await;

    let answer = host.call("daemon_health", json!({})).await;
    let health = data(&answer).clone();
    let answer = host.ask(reading("algopal://health")).await;
    assert_eq!(document("algopal://health", &answer), health);

    for (arguments, uri) in [
        (json!({}), "algopal://portfolio"),
        (json!({ "limit": 3 }), "algopal://portfolio?limit=3"),
    ] {
        let answer = host.call("portfolio_state", arguments).await;
        let tool = data(&answer).clone();
        let answer = host.ask(reading(uri)).await;
        assert_eq!(document(uri, &answer), tool, "{uri}");
    }

    let answer = host.call("portfolio_state", json!({ "limit": 4 })).await;
    let account = data(&answer).clone();
    for (uri, part) in [
        ("algopal://positions?limit=4", "positions"),
        ("algopal://orders/open?limit=4", "openOrders"),
    ] {
        let answer = host.ask(reading(uri)).await;
        assert_eq!(document(uri, &answer), account[part], "{uri}");
    }

    let answer = host
        .call("strategy_get", json!({ "id": "ema_crossover" }))
        .await;
    let strategy = data(&answer).clone();
    let uri = "algopal://strategies/ema_crossover";
    let answer = host.ask(reading(uri)).await;
    assert_eq!(document(uri, &answer), strategy);

    let arguments = json!({ "symbol": "BTC/USD", "timeframe": "1h", "limit": 4 });
    let answer = host.call("market_bars", arguments).await;
    let bars = data(&answer).clone();
    let uri = "algopal://market/BTC%2FUSD/1h/candles?limit=4";
    let answer = host.ask(reading(uri)).await;
    assert_eq!(document(uri, &answer), bars);
}

/// M-02: the candles of a resource go page by page with the cursors of `market_bars`,
/// and a cursor of either works in the other.
#[tokio::test]
async fn the_candles_of_a_resource_have_the_cursors_of_market_bars() {
    let address = endpoint("resource-candles");
    Daemon::start(&address, working);
    let mut host = Host::greeted(address, VERSION).await;
    let first = "algopal://market/BTC/USD/1h/candles?limit=2&start=2026-01-01T01:00:00%2B01:00";
    let answer = host.ask(reading(first)).await;
    let one = document(first, &answer);
    assert_eq!(one["bars"].as_array().unwrap().len(), 2, "{one}");
    let cursor = one["next_cursor"].as_str().unwrap().to_owned();
    let start = "2026-01-01T01:00:00+01:00";

    // The cursor of the resource in the tool.
    let second = format!("{first}&cursor={cursor}");
    let answer = host.ask(reading(&second)).await;
    let two = document(&second, &answer);
    assert!(two["next_cursor"].is_string(), "{two}");
    let answer = host
        .call(
            "market_bars",
            json!({
                "symbol": "BTC/USD", "timeframe": "1h", "limit": 2, "start": start,
                "cursor": cursor,
            }),
        )
        .await;
    assert_eq!(&two, data(&answer));

    // The cursor of the tool in the resource.
    let cursor = two["next_cursor"].as_str().unwrap().to_owned();
    let third = format!("{first}&cursor={cursor}");
    let answer = host
        .call(
            "market_bars",
            json!({
                "symbol": "BTC/USD", "timeframe": "1h", "limit": 2, "start": start,
                "cursor": cursor,
            }),
        )
        .await;
    let tool = data(&answer).clone();
    let answer = host.ask(reading(&third)).await;
    assert_eq!(document(&third, &answer), tool);

    // A cursor of another question is not this one.
    let answer = host
        .ask(reading(&format!("{first}&cursor=1-0000000000000000")))
        .await;
    let (code, message) = protocol_error(&answer);
    assert_eq!(code, -32602, "{answer}");
    assert!(message.contains("does not belong"), "{message}");
}

/// M-02: the tail of the ledger goes back from its newest entry, page by page, and every
/// entry is on exactly one page.
#[tokio::test]
async fn the_tail_goes_back_through_the_ledger_page_by_page() {
    let address = endpoint("resource-tail");
    let daemon = Daemon::start(&address, working);
    let mut host = Host::greeted(address, VERSION).await;
    let rows = u64::try_from(every_event().len()).unwrap();
    let mut uri = "algopal://audit/tail?limit=4".to_owned();
    let (mut pages, mut seen) = (Vec::new(), Vec::new());
    loop {
        let answer = host.ask(reading(&uri)).await;
        let page = document(&uri, &answer);
        assert_eq!(page["headSeq"], json!(rows), "{page}");
        let seqs: Vec<u64> = page["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["seq"].as_u64().unwrap())
            .collect();
        assert!(!seqs.is_empty(), "{page}");
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{seqs:?}");
        seen.extend(seqs.iter().copied());
        if let Some(cursor) = page["next_cursor"].as_str() {
            uri = format!("algopal://audit/tail?limit=4&cursor={cursor}");
        } else {
            pages.push(seqs);
            break;
        }
        pages.push(seqs);
        assert!(pages.len() <= 20, "the walk ends");
    }
    seen.sort_unstable();
    assert_eq!(seen, (1..=rows).collect::<Vec<u64>>(), "every entry once");
    assert_eq!(pages[0][0], rows - 3, "the newest page is the last four");

    let asked = daemon.asked();
    assert_eq!(asked.len(), pages.len() * 2, "{asked:#?}");
    for (at, seqs) in pages.iter().enumerate() {
        assert_eq!(
            asked[at * 2],
            (
                "audit.query".to_owned(),
                json!({ "fromSeq": 1, "limit": 1 })
            ),
            "the newest entry first"
        );
        assert_eq!(
            asked[at * 2 + 1],
            (
                "audit.query".to_owned(),
                json!({
                    "fromSeq": seqs.first().unwrap(),
                    "toSeq": seqs.last().unwrap(),
                    "limit": 4,
                }),
            ),
            "page {at}"
        );
    }

    // Only the entries that match the filters, and the page still ends at the newest.
    let filtered = "algopal://audit/tail?limit=5&actor=BOT&caller_client=mcp%3Ahermes\
                    &event_type=ORDER_FILLED&book=BOT%3A01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let answer = host.ask(reading(filtered)).await;
    let page = document(filtered, &answer);
    assert_eq!(page["entries"].as_array().unwrap().len(), 5, "{page}");
    assert_eq!(page["headSeq"], json!(rows), "{page}");
    let asked = daemon.asked();
    assert_eq!(asked.len(), 2, "{asked:#?}");
    assert_eq!(asked[0].1, json!({ "fromSeq": 1, "limit": 1 }));
    assert_eq!(
        asked[1].1,
        json!({
            "fromSeq": rows - 4, "toSeq": rows, "actor": "BOT", "client": "mcp:hermes",
            "kind": "ORDER_FILLED", "book": "BOT:01ARZ3NDEKTSV4RRFFQ69G5FAV", "limit": 5,
        })
    );

    // An empty ledger has a page and no cursor.
    let empty = endpoint("resource-tail-empty");
    Daemon::start(&empty, |_, _| Ok(json!({ "events": [], "headSeq": 0 })));
    let mut blank = Host::greeted(empty, VERSION).await;
    let uri = "algopal://audit/tail";
    let answer = blank.ask(reading(uri)).await;
    let page = document(uri, &answer);
    assert_eq!(
        page,
        json!({ "entries": [], "headSeq": 0, "next_cursor": null })
    );

    // A cursor of a longer ledger does not belong to this one.
    let answer = host.ask(reading("algopal://audit/tail?limit=4")).await;
    let cursor = document("algopal://audit/tail?limit=4", &answer)["next_cursor"]
        .as_str()
        .unwrap()
        .to_owned();
    let uri = format!("algopal://audit/tail?limit=4&cursor={cursor}");
    let answer = blank.ask(reading(&uri)).await;
    let (code, message) = protocol_error(&answer);
    assert_eq!(code, -32602, "{answer}");
    assert!(message.contains("does not belong"), "{message}");
}

/// M-02: a URI without a resource, and a query that does not fit, are refused before
/// the daemon is asked.
#[tokio::test]
async fn a_uri_without_a_resource_or_with_a_query_that_does_not_fit_is_refused() {
    let address = endpoint("resource-refused");
    let daemon = Daemon::start(&address, working);
    let mut host = Host::greeted(address, VERSION).await;
    for uri in [
        "algopal://nope",
        "algopal://",
        "algopal://market",
        "algopal://positions/2",
        "algopal://health/summary",
        "algopal://market/BTC/USD",
        "https://example.com/health",
        "file:///c:/algopal/health",
    ] {
        let answer = host.ask(reading(uri)).await;
        let (code, message) = protocol_error(&answer);
        assert_eq!(code, -32002, "{uri}: {answer}");
        assert!(message.contains("there is no resource"), "{uri}: {message}");
    }
    for (uri, said) in [
        (
            "algopal://positions?limit=0",
            "`limit` has to be a whole number from 1 to 200",
        ),
        (
            "algopal://orders/open?limit=201",
            "`limit` has to be a whole number from 1 to 200",
        ),
        (
            "algopal://portfolio?cursor=7-0000000000000000",
            "there is no query parameter `cursor`",
        ),
        (
            "algopal://health?limit=1",
            "there is no query parameter `limit`",
        ),
        (
            "algopal://audit/tail?book=NOPE",
            "`book` has to be MANUAL, or BOT: and the id of a bot",
        ),
        (
            "algopal://audit/tail?actor=SOMEONE",
            "`actor` has to be one of",
        ),
        (
            "algopal://audit/tail?from_seq=1",
            "there is no query parameter `from_seq`",
        ),
        (
            "algopal://audit/tail?limit=4&limit=5",
            "`limit` is given twice in the query",
        ),
        (
            "algopal://audit/tail?from_seq",
            "`from_seq` in the query of the URI has no value",
        ),
        ("algopal://strategies/unknown", "`id` has to be one of"),
        ("algopal://strategies/", "`id` has to be one of"),
        (
            "algopal://market/BTC%2FUSD/1h/candles?venue=NOPE",
            "`venue` has to be one of",
        ),
        (
            "algopal://market/BTC%2FUSD/nope/candles",
            "`timeframe` has to be one of",
        ),
        (
            "algopal://market/BTC%2FUSD/1h/candles?start=yesterday",
            "`start` has to be a date and time",
        ),
        (
            "algopal://market/BTC%2FUSD/1h/candles?symbol=ETH",
            "there is no query parameter `symbol`",
        ),
        (
            "algopal://market/BTC%2GUSD/1h/candles",
            "not percent-encoded properly",
        ),
    ] {
        let answer = host.ask(reading(uri)).await;
        let (code, message) = protocol_error(&answer);
        assert_eq!(code, -32602, "{uri}: {answer}");
        assert!(message.contains(said), "{uri}: {message}");
    }
    assert_eq!(daemon.asked(), [], "nobody asked the daemon");
}

/// M-02: a reading fails closed with the words of the failure and without a path, an
/// answer over one mebibyte is refused, and the connection goes on after either.
#[tokio::test]
async fn a_reading_that_fails_closed_leaks_nothing() {
    let nobody = endpoint("resource-nobody");
    let mut host = Host::greeted(nobody, VERSION).await;
    let answer = host.ask(reading("algopal://health")).await;
    let (code, message) = protocol_error(&answer);
    assert_eq!(code, -32603, "{answer}");
    assert!(message.starts_with("DAEMON_UNAVAILABLE: "), "{message}");
    assert!(!message.contains("resource-nobody"), "{message}");
    let listed = host.ask(resources_list(None)).await;
    assert!(listed["result"]["resources"].is_array(), "{listed}");

    let shut = endpoint("resource-shut");
    let listener = ipc::bind(&shut).unwrap();
    tokio::spawn(listener.run(Arc::new(Daemon {
        asked: Mutex::new(Vec::new()),
        answer: working,
    })));
    let mut host = Host::greeted(shut, VERSION).await;
    for uri in [
        "algopal://health",
        "algopal://portfolio",
        "algopal://positions",
        "algopal://orders/open",
        "algopal://audit/tail",
        "algopal://strategies/ema_crossover",
        "algopal://market/BTC%2FUSD/1h/candles",
    ] {
        let answer = host.ask(reading(uri)).await;
        let (code, message) = protocol_error(&answer);
        assert_eq!(code, -32603, "{uri}: {answer}");
        assert!(message.starts_with("FORBIDDEN_TIER: "), "{uri}: {message}");
        assert!(!message.contains("someone"), "{uri}: {message}");
    }
    let listed = host.ask(resources_list(None)).await;
    assert!(listed["result"]["resources"].is_array(), "{listed}");

    let huge = endpoint("resource-huge");
    Daemon::start(&huge, |method, params| {
        if method == "system.health" {
            return Ok(json!({ "ok": true, "version": "x".repeat(1_100_000) }));
        }
        working(method, params)
    });
    let mut host = Host::greeted(huge, VERSION).await;
    let answer = host.ask(reading("algopal://health")).await;
    let (code, message) = protocol_error(&answer);
    assert_eq!(code, -32602, "{code}: {message}");
    assert!(message.starts_with("VALIDATION_ERROR: "), "{message}");
    assert!(message.contains("1048576"), "{message}");
    assert!(answer.to_string().len() < 1024, "the answer is short");
    let listed = host.ask(resources_list(None)).await;
    assert!(listed["result"]["resources"].is_array(), "{listed}");
}
