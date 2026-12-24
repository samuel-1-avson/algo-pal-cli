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

/// The tools of the T0 row that do not exist yet. Each slice of `M-02` takes some away.
const MISSING: [&str; 7] = [
    "market_quote",
    "market_bars",
    "research_backtest",
    "research_walk_forward",
    "research_cpcv",
    "research_reality_check",
    "audit_query",
];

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

/// A daemon with one position, one open order and one fill, as the real one answers.
/// To each document it adds a field that nobody has looked at yet.
fn working(method: &str, _params: &Value) -> Result<Value, RpcError> {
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
        other => Err(RpcError::internal(format!("nobody asks for {other}"))),
    }
}

/// The smallest arguments that `tool` takes.
fn smallest(tool: &str) -> Value {
    match tool {
        "strategy_get" => json!({ "id": "ema_crossover" }),
        "strategy_validate" | "strategy_explain" => json!({ "source": WRITTEN }),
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
    let limits = json!({ "rows": 200, "answerBytes": 1_048_576, "daemonSeconds": 5 });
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
            assert_eq!(answer, again, "the same page twice");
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
    ];
    for limit in [
        json!(0),
        json!(201),
        json!(-1),
        json!(1.5),
        json!("5"),
        json!(null),
    ] {
        for tool in ["strategy_list", "portfolio_state"] {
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
    for (tool, ask, hint) in wrong {
        let answer = host.call(tool, ask.clone()).await;
        let said = failure(&answer);
        assert!(said.starts_with("VALIDATION_ERROR: "), "{ask}: {said}");
        assert!(said.contains(hint), "{tool} {ask}: {said}");
    }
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
