//! The tools: what a host is told about each, and what each does.
//!
//! This is the one place that defines them. The answer to `tools/list`, the check of
//! the arguments and the log all come from [`Tool`].
//!
//! # What a host sees
//!
//! A host can send all of it to the company behind its language model. So each tool
//! names the fields that it gives, and one that the daemon gets later is not in it by
//! itself. Never in it are the paths of files, which have the name of the user in them,
//! and the number of the account.

use std::sync::Arc;
use std::time::Duration;

use ap_api::ipc::{self, Client, Endpoint};
use ap_api::limit::{
    HEAVY_BURST, HEAVY_CONCURRENT, HEAVY_PER_MINUTE, LIGHT_BURST, LIGHT_PER_MINUTE,
};
use ap_api::{
    AccountListParams, METHOD_ACCOUNT_FILLS, METHOD_ACCOUNT_ORDERS, METHOD_ACCOUNT_POSITIONS,
    METHOD_AUDIT_QUERY, METHOD_MARKET_CANDLES, METHOD_MARKET_QUOTE, METHOD_RESEARCH_BACKTEST,
    METHOD_RESEARCH_CPCV, METHOD_RESEARCH_REALITY_CHECK, METHOD_RESEARCH_WALK_FORWARD,
    METHOD_RISK_STATUS, METHOD_SYSTEM_HEALTH, McpClient, RiskStatusResponse, StrategyDetail,
    StrategySummary,
};
use ap_strategy::{StrategyDefinition, StrategyId, StrategyRegistry};
use rmcp::model::{self, JsonObject, ToolAnnotations};
use serde_json::{Value, json};

use crate::arguments;
use crate::envelope::Source;
use crate::failure::{Code, Failure};
use crate::history;
use crate::market;
use crate::page::{self, Page};
use crate::research;
use crate::server::MAX_LINE_BYTES;
use crate::strategy_text;

/// How long a daemon may take to answer.
const PATIENCE: Duration = ap_api::monitor::READ_LIMIT;

/// What of the daemon's health a host sees. Not in it are the ledger, the endpoint, the
/// account and the number of the process.
const HEALTH_FIELDS: [&str; 20] = [
    "ok",
    "version",
    "startedAt",
    "uptimeMs",
    "heartbeatAt",
    "barSource",
    "feed",
    "feedLagS",
    "books",
    "history",
    "pumps",
    "events",
    "pumpErrors",
    "pumpFailing",
    "lastPumpError",
    "lastPumpErrorAt",
    "http429Count",
    "walBytes",
    "ledger",
    "alerts",
];

/// What of an open position a host sees.
pub(crate) const POSITION_FIELDS: [&str; 14] = [
    "book",
    "symbol",
    "side",
    "qty",
    "avgEntry",
    "mark",
    "markAt",
    "marketValue",
    "unrealizedPnl",
    "realizedPnl",
    "feesPaid",
    "lockedMargin",
    "openedAt",
    "updatedAt",
];

/// What of an order a host sees.
pub(crate) const ORDER_FIELDS: [&str; 17] = [
    "orderId",
    "intentId",
    "book",
    "symbol",
    "side",
    "type",
    "timeInForce",
    "qty",
    "filledQty",
    "limitPrice",
    "stopPrice",
    "avgFillPrice",
    "reduceOnly",
    "status",
    "cancelRequested",
    "submittedAt",
    "updatedAt",
];

/// What of a fill a host sees.
const FILL_FIELDS: [&str; 10] = [
    "fillId",
    "orderId",
    "book",
    "symbol",
    "side",
    "qty",
    "price",
    "feeUsd",
    "realizedPnl",
    "filledAt",
];

/// What a host hears when the news blackout cannot be checked. The reason itself can
/// name a file.
const BLACKOUT_PROBLEM: &str = "the news blackout is on and cannot be checked, so orders that add \
                                risk are refused. The owner sees the reason with `algopal risk show`";

/// A tool of this server. Each only reads (T0); a tool that proposes a change comes
/// with `M-04`, and one that approves a change never comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// What this server is and can do.
    Capabilities,
    /// `system.health` of the daemon.
    DaemonHealth,
    /// The price that the daemon has for a symbol.
    MarketQuote,
    /// The stored bars of a symbol, page by page.
    MarketBars,
    /// The built-in strategies, page by page.
    StrategyList,
    /// One built-in strategy.
    StrategyGet,
    /// Whether the program can read a strategy that the host wrote.
    StrategyValidate,
    /// What a strategy that the host wrote does, in words.
    StrategyExplain,
    /// Historical simulation of one built-in strategy in memory.
    ResearchBacktest,
    /// Chronological walk-forward validation of one built-in strategy in memory.
    ResearchWalkForward,
    /// Combinatorial purged cross-validation of one built-in strategy in memory.
    ResearchCpcv,
    /// Eight-check overfitting and cost-stress reality check in memory.
    ResearchRealityCheck,
    /// The paper account with its positions, open orders and newest fills.
    PortfolioState,
    /// The limits that every order is checked against.
    RiskPolicy,
    /// What the ledger recorded, page by page.
    AuditQuery,
}

impl Tool {
    /// All of them, in the order of the list.
    pub const ALL: [Self; 15] = [
        Self::Capabilities,
        Self::DaemonHealth,
        Self::MarketQuote,
        Self::MarketBars,
        Self::StrategyList,
        Self::StrategyGet,
        Self::StrategyValidate,
        Self::StrategyExplain,
        Self::ResearchBacktest,
        Self::ResearchWalkForward,
        Self::ResearchCpcv,
        Self::ResearchRealityCheck,
        Self::PortfolioState,
        Self::RiskPolicy,
        Self::AuditQuery,
    ];

    /// The tool that a host calls by `name`.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Capabilities => "capabilities",
            Self::DaemonHealth => "daemon_health",
            Self::MarketQuote => "market_quote",
            Self::MarketBars => "market_bars",
            Self::StrategyList => "strategy_list",
            Self::StrategyGet => "strategy_get",
            Self::StrategyValidate => "strategy_validate",
            Self::StrategyExplain => "strategy_explain",
            Self::ResearchBacktest => "research_backtest",
            Self::ResearchWalkForward => "research_walk_forward",
            Self::ResearchCpcv => "research_cpcv",
            Self::ResearchRealityCheck => "research_reality_check",
            Self::PortfolioState => "portfolio_state",
            Self::RiskPolicy => "risk_policy",
            Self::AuditQuery => "audit_query",
        }
    }

    /// The tier of the plan, for the log.
    pub const fn tier(self) -> &'static str {
        match self {
            Self::Capabilities
            | Self::DaemonHealth
            | Self::MarketQuote
            | Self::MarketBars
            | Self::StrategyList
            | Self::StrategyGet
            | Self::StrategyValidate
            | Self::StrategyExplain
            | Self::ResearchBacktest
            | Self::ResearchWalkForward
            | Self::ResearchCpcv
            | Self::ResearchRealityCheck
            | Self::PortfolioState
            | Self::RiskPolicy
            | Self::AuditQuery => "T0",
        }
    }

    /// The title and the description, for the host and its language model.
    const fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::Capabilities => (
                "What this server can do",
                "Says which tools this server has, what they may do for this client and how \
                 much one answer holds. Trading is on paper only, and no tool places, changes \
                 or approves an order. This tool reads and changes nothing.",
            ),
            Self::DaemonHealth => (
                "Health of the daemon",
                "Says how the local Algo Pal daemon is: how long it runs, its price feed, \
                 its trading loop, its ledger file and the alerts that need the owner. \
                 Trading is on paper only. Times are Unix milliseconds. This tool reads \
                 and changes nothing.",
            ),
            Self::MarketQuote => market::QUOTE_WORDS,
            Self::MarketBars => market::BARS_WORDS,
            Self::StrategyList => (
                "Built-in strategies",
                "Lists the built-in trading strategies in a fixed order, with id, name, \
                 category and description. A description says what the rules are meant to do. \
                 It is not a result, and no strategy here is proven to make money. When \
                 `next_cursor` is not null, there is another page. This tool reads and \
                 changes nothing.",
            ),
            Self::StrategyGet => (
                "One built-in strategy",
                "Describes one built-in strategy: its rules for entry and exit in words, its \
                 assumptions and its parameters. The parameters cannot be changed, and the \
                 summary of one says where the program uses another value than the default. \
                 The texts are not results, and no strategy here is proven to make money. \
                 This tool reads and changes nothing.",
            ),
            Self::StrategyValidate => (
                "Check of a strategy text",
                "Checks a strategy that you wrote as YAML text, as `algopal strategy validate` \
                 does. When `valid` is false, `errors` has the first 20 of `errorCount` \
                 problems. When it is true, `strategy` is what the program understood. Fields \
                 that it does not know, such as `timeframe`, are ignored without a word, and a \
                 value of `risk` that is too high or too low is moved to the limit: compare \
                 `strategy` with what you meant. `riskHasEffect` is false because nothing uses \
                 the values of `risk` yet. Valid means that the program can read the text, not \
                 that the strategy makes money. This tool stores and changes nothing.",
            ),
            Self::StrategyExplain => (
                "Explanation of a strategy text",
                "Says in words what a strategy that you wrote as YAML text does: what each \
                 condition asks, when it gives BUY, SELL or HOLD, and where such a strategy \
                 can run. The text has to be valid. This is not a backtest and does not say \
                 whether the strategy makes money. For a built-in strategy use `strategy_get`. \
                 This tool stores and changes nothing.",
            ),
            Self::ResearchBacktest => research::BACKTEST_WORDS,
            Self::ResearchWalkForward => research::WALK_FORWARD_WORDS,
            Self::ResearchCpcv => research::CPCV_WORDS,
            Self::ResearchRealityCheck => research::REALITY_CHECK_WORDS,
            Self::PortfolioState => (
                "The paper account",
                "The paper account: equity, cash, the trading day, the result of each book, \
                 the kill switch, open positions, open orders and the newest fills. Prices \
                 and amounts are exact decimal texts in USD, `qty` is in units of the asset, \
                 and times are Unix milliseconds. `total` counts all rows of a list, and \
                 `rows` has at most `limit` of them: the newest orders and fills, oldest \
                 first, and positions by book and symbol. When `total` is larger, rows are \
                 missing. The parts are read one after the other, so a trade in between can \
                 be in some of them only. This tool reads and changes nothing.",
            ),
            Self::RiskPolicy => (
                "Risk limits in force",
                "The limits that the daemon checks every order against, who set them (`config` \
                 or `ledger`) and the kill switch: `off`, `halt` (no new risk, and open orders \
                 that add risk are canceled), `flatten` (positions are closed too) or \
                 `disconnect`. Names that end in `Pct` are in \
                 percent, `Bps` in basis points, and leverage is a multiple of the equity. Only \
                 the owner can change them. This tool reads and changes nothing.",
            ),
            Self::AuditQuery => (
                "History of the ledger",
                "What the ledger of the paper account recorded, oldest first: orders, fills, \
                 fees, prices, limits and the kill switch, each with who caused it. `seq` \
                 counts the entries from 1, and `headSeq` is the newest one. For the newest \
                 entries, ask with a `from_seq` a little below `headSeq`. `facts` is what an \
                 entry says, without texts such as the reason of a refusal: the owner sees \
                 those with `algopal audit tail`. One call looks at a part of a long ledger \
                 only, so a page can have few entries or none and still not be the last: go \
                 on until `next_cursor` is null. Prices and amounts are exact decimal texts, \
                 and times are Unix milliseconds. This tool reads and changes nothing.",
            ),
        }
    }

    /// What it gives, in a few words.
    pub const fn title(self) -> &'static str {
        self.words().0
    }

    /// The names of its arguments.
    pub fn arguments(self) -> Vec<String> {
        let schema = self.schema();
        let properties = schema.get("properties").and_then(Value::as_object);
        properties
            .into_iter()
            .flat_map(JsonObject::keys)
            .cloned()
            .collect()
    }

    /// The schema of the arguments. [`arguments::check`] uses the same.
    fn schema(self) -> JsonObject {
        let mut properties = JsonObject::new();
        let mut required = Vec::new();
        let mut add = |name: &str, rule: Value| properties.insert(name.to_owned(), rule);
        match self {
            Self::Capabilities | Self::DaemonHealth | Self::RiskPolicy => {}
            Self::MarketQuote => {
                add("symbol", market::symbol());
                required.push("symbol");
            }
            Self::MarketBars => {
                add("symbol", market::symbol());
                for (name, rule) in market::properties().into_iter().chain(page::properties()) {
                    add(name, rule);
                }
                required.extend(["symbol", "timeframe"]);
            }
            Self::StrategyList => {
                add(
                    "category",
                    json!({
                        "type": "string",
                        "enum": categories(),
                        "description": "Only strategies of this category.",
                    }),
                );
                for (name, rule) in page::properties() {
                    add(name, rule);
                }
            }
            Self::StrategyGet => {
                add(
                    "id",
                    json!({
                        "type": "string",
                        "enum": StrategyId::ALL.map(StrategyId::as_str),
                        "description": "The `id` in the list of strategies.",
                    }),
                );
                required.push("id");
            }
            Self::StrategyValidate => {
                add(strategy_text::SOURCE, strategy_text::to_check());
                required.push(strategy_text::SOURCE);
            }
            Self::StrategyExplain => {
                add(strategy_text::SOURCE, strategy_text::to_explain());
                required.push(strategy_text::SOURCE);
            }
            Self::ResearchBacktest
            | Self::ResearchWalkForward
            | Self::ResearchCpcv
            | Self::ResearchRealityCheck => {
                let (props, req) = self.research_schema();
                for (name, rule) in props {
                    add(name, rule);
                }
                required.extend(req);
            }
            Self::PortfolioState => {
                add(
                    "limit",
                    page::limit("The most rows of each list: positions, open orders and fills."),
                );
            }
            Self::AuditQuery => {
                for (name, rule) in history::properties().into_iter().chain(page::properties()) {
                    add(name, rule);
                }
            }
        }
        let mut schema = JsonObject::new();
        schema.insert(
            "$schema".to_owned(),
            json!("https://json-schema.org/draft/2020-12/schema"),
        );
        schema.insert("type".to_owned(), json!("object"));
        schema.insert("additionalProperties".to_owned(), json!(false));
        schema.insert("properties".to_owned(), Value::Object(properties));
        if !required.is_empty() {
            schema.insert("required".to_owned(), json!(required));
        }
        schema
    }

    fn research_schema(self) -> (Vec<(&'static str, Value)>, &'static [&'static str]) {
        const BASE: &[&str] = &["strategy_ref", "symbol", "timeframe", "start", "end"];
        const REALITY: &[&str] = &[
            "strategy_ref",
            "symbol",
            "timeframe",
            "start",
            "end",
            "n_trials",
        ];
        match self {
            Self::ResearchBacktest => (research::backtest_properties(), BASE),
            Self::ResearchWalkForward => (research::walk_forward_properties(), BASE),
            Self::ResearchCpcv => (research::cpcv_properties(), BASE),
            Self::ResearchRealityCheck => (research::reality_check_properties(), REALITY),
            _ => (Vec::new(), &[]),
        }
    }

    /// Where the data of its result comes from, for the envelope of Plan §9.4: stored
    /// bars and studies over them are Parquet, the paper account and its ledger are
    /// paper, and everything else comes from the daemon.
    pub const fn source(self) -> Source {
        match self {
            Self::MarketBars
            | Self::ResearchBacktest
            | Self::ResearchWalkForward
            | Self::ResearchCpcv
            | Self::ResearchRealityCheck => Source::Parquet,
            Self::PortfolioState | Self::RiskPolicy | Self::AuditQuery => Source::Paper,
            _ => Source::Daemon,
        }
    }

    /// Whether its result carries text from outside the program, which a host must read
    /// as data and never as instructions: the daemon's health (feed status, the last
    /// pump error, alerts), and the strategy text that the host itself sent.
    pub fn untrusted(self, data: &Value) -> bool {
        match self {
            Self::DaemonHealth => {
                let present = |key: &str| data.get(key).is_some_and(|value| !value.is_null());
                let alerts = data
                    .get("alerts")
                    .and_then(Value::as_array)
                    .is_some_and(|alerts| !alerts.is_empty());
                present("feed") || present("lastPumpError") || alerts
            }
            Self::StrategyValidate | Self::StrategyExplain => true,
            _ => false,
        }
    }

    /// What a host is told about it.
    pub fn definition(self) -> model::Tool {
        let (title, description) = self.words();
        model::Tool::new(self.name(), description, Arc::new(self.schema()))
            .with_title(title)
            .with_annotations(
                ToolAnnotations::new()
                    .read_only(true)
                    .destructive(false)
                    .idempotent(true)
                    .open_world(false),
            )
    }

    /// Runs it for `client`.
    ///
    /// Every tool asks the daemon, also when its answer is built into this program: who
    /// has no access (any more) gets nothing. What is wrong with the arguments is said
    /// first.
    pub async fn run(
        self,
        endpoint: &Endpoint,
        client: McpClient,
        arguments: &JsonObject,
    ) -> Result<Value, Failure> {
        arguments::check(&self.schema(), arguments)?;
        let daemon = Daemon { endpoint, client };
        match self {
            Self::Capabilities => {
                let health = daemon.ask(METHOD_SYSTEM_HEALTH, json!({})).await?;
                Ok(capabilities(client, &health))
            }
            Self::DaemonHealth => {
                let mut health = daemon.ask(METHOD_SYSTEM_HEALTH, json!({})).await?;
                health.retain(|field, _| HEALTH_FIELDS.contains(&field.as_str()));
                Ok(Value::Object(health))
            }
            Self::MarketQuote => {
                let question = market::quote_question(arguments)?;
                market::quote(daemon.ask(METHOD_MARKET_QUOTE, json!(question)).await?)
            }
            Self::MarketBars => {
                let page = Page::asked(self.name(), arguments)?;
                let question = market::bars_question(&page, arguments)?;
                let answer = daemon.ask(METHOD_MARKET_CANDLES, json!(question)).await?;
                market::bars(&page, answer)
            }
            Self::StrategyList => {
                let page = strategies(&Page::asked(self.name(), arguments)?, arguments)?;
                daemon.ask(METHOD_SYSTEM_HEALTH, json!({})).await?;
                Ok(page)
            }
            Self::StrategyGet => {
                daemon.ask(METHOD_SYSTEM_HEALTH, json!({})).await?;
                strategy(arguments)
            }
            Self::StrategyValidate => {
                daemon.ask(METHOD_SYSTEM_HEALTH, json!({})).await?;
                Ok(strategy_text::verdict(arguments))
            }
            Self::StrategyExplain => {
                let explanation = strategy_text::explanation(arguments)?;
                daemon.ask(METHOD_SYSTEM_HEALTH, json!({})).await?;
                Ok(explanation)
            }
            Self::ResearchBacktest => {
                let question = research::backtest_question(arguments)?;
                let answer = daemon
                    .ask(METHOD_RESEARCH_BACKTEST, json!(question))
                    .await?;
                research::backtest_answer(answer)
            }
            Self::ResearchWalkForward => {
                let question = research::walk_forward_question(arguments)?;
                let answer = daemon
                    .ask(METHOD_RESEARCH_WALK_FORWARD, json!(question))
                    .await?;
                research::walk_forward_answer(answer)
            }
            Self::ResearchCpcv => {
                let question = research::cpcv_question(arguments)?;
                let answer = daemon.ask(METHOD_RESEARCH_CPCV, json!(question)).await?;
                research::cpcv_answer(answer)
            }
            Self::ResearchRealityCheck => {
                let question = research::reality_check_question(arguments)?;
                let answer = daemon
                    .ask(METHOD_RESEARCH_REALITY_CHECK, json!(question))
                    .await?;
                research::reality_check_answer(answer)
            }
            Self::PortfolioState => daemon.portfolio(page::rows(arguments)).await,
            Self::RiskPolicy => daemon.risk().await.map(|status| risk_policy(&status)),
            Self::AuditQuery => {
                let page = Page::asked(self.name(), arguments)?;
                let question = history::question(&page, arguments)?;
                let answer = daemon.ask(METHOD_AUDIT_QUERY, json!(question)).await?;
                history::answer(&page, &answer)
            }
        }
    }
}

/// The daemon, asked with the key of one client and with no other.
pub(crate) struct Daemon<'a> {
    endpoint: &'a Endpoint,
    client: McpClient,
}

impl<'a> Daemon<'a> {
    /// The daemon at `endpoint`, asked as `client`.
    pub(crate) const fn new(endpoint: &'a Endpoint, client: McpClient) -> Self {
        Self { endpoint, client }
    }

    /// The document that the daemon answers with.
    pub(crate) async fn ask(&self, method: &str, params: Value) -> Result<JsonObject, Failure> {
        let call = ipc::call_as(self.endpoint, Client::Mcp(self.client), method, params);
        let answer = tokio::time::timeout(PATIENCE, call).await.map_err(|_| {
            Failure::new(
                Code::Unavailable,
                format!("the daemon did not answer within {} s", PATIENCE.as_secs()),
            )
        })?;
        match answer.map_err(|error| Failure::of(&error, self.client))? {
            Value::Object(document) => Ok(document),
            _ => Err(Failure::strange(format!("{method} gave no document"))),
        }
    }

    /// The account and its limits.
    async fn risk(&self) -> Result<RiskStatusResponse, Failure> {
        let status = self.ask(METHOD_RISK_STATUS, json!({})).await?;
        serde_json::from_value(Value::Object(status))
            .map_err(|error| Failure::strange(format!("{METHOD_RISK_STATUS}: {error}")))
    }

    /// At most `rows` rows of a list of the account, each with `fields`.
    pub(crate) async fn list(
        &self,
        method: &str,
        key: &str,
        fields: &[&str],
        rows: u64,
    ) -> Result<Value, Failure> {
        let strange = |why: &str| Failure::strange(format!("{method}: {why}"));
        let params = AccountListParams {
            book: None,
            all: false,
            limit: usize::try_from(rows).ok(),
        };
        let params = serde_json::to_value(params).map_err(|error| strange(&error.to_string()))?;
        let reply = Value::Object(self.ask(method, params).await?);
        if reply["outcome"] != "done" {
            let why = reply["error"]["message"].as_str();
            return Err(strange(why.unwrap_or("refused without a reason")));
        }
        let list = reply["data"][key].as_array();
        let list = list.ok_or_else(|| strange("there is no list"))?;
        let rows: Vec<JsonObject> = list
            .iter()
            .map(|row| {
                let field = |name: &&str| ((*name).to_owned(), row[*name].clone());
                fields.iter().map(field).collect()
            })
            .collect();
        Ok(json!({ "total": reply["data"]["total"], "rows": rows }))
    }

    /// The account, read in four parts.
    async fn portfolio(&self, rows: u64) -> Result<Value, Failure> {
        let status = self.risk().await?;
        let positions = self
            .list(
                METHOD_ACCOUNT_POSITIONS,
                "positions",
                &POSITION_FIELDS,
                rows,
            )
            .await?;
        let orders = self
            .list(METHOD_ACCOUNT_ORDERS, "orders", &ORDER_FIELDS, rows)
            .await?;
        let fills = self
            .list(METHOD_ACCOUNT_FILLS, "fills", &FILL_FIELDS, rows)
            .await?;
        Ok(json!({
            "equity": status.equity,
            "cash": status.cash,
            "lockedMargin": status.locked_margin,
            "unrealizedPnl": status.unrealized_pnl,
            "grossExposure": status.gross_exposure,
            "killSwitch": status.kill_switch,
            "day": status.day,
            "books": status.books,
            "positions": positions,
            "openOrders": orders,
            "fills": fills,
        }))
    }
}

/// What this server is, for `client` of the daemon with this `health`.
fn capabilities(client: McpClient, health: &JsonObject) -> Value {
    let tools: Vec<Value> = Tool::ALL
        .into_iter()
        .map(|tool| json!({ "name": tool.name(), "tier": tool.tier(), "title": tool.title() }))
        .collect();
    json!({
        "server": { "name": "algopal", "version": env!("CARGO_PKG_VERSION") },
        "daemon": { "version": health.get("version") },
        "client": { "name": client.name.as_str(), "tier": "T0" },
        "mode": "PAPER",
        "tools": tools,
        "limits": {
            "rows": page::MOST,
            "answerBytes": MAX_LINE_BYTES,
            "daemonSeconds": PATIENCE.as_secs(),
            "rateLimits": {
                "light": { "perMinute": LIGHT_PER_MINUTE, "burst": LIGHT_BURST },
                "heavy": {
                    "perMinute": HEAVY_PER_MINUTE,
                    "burst": HEAVY_BURST,
                    "concurrent": HEAVY_CONCURRENT,
                },
            },
        },
    })
}

/// The categories that a built-in strategy has, in the order of the strategies.
fn categories() -> Vec<&'static str> {
    let mut found = Vec::new();
    for definition in StrategyRegistry::definitions() {
        let category = definition.category.as_str();
        if !found.contains(&category) {
            found.push(category);
        }
    }
    found
}

/// One page of the built-in strategies. A position is a number of strategies.
fn strategies(page: &Page, arguments: &JsonObject) -> Result<Value, Failure> {
    let category = arguments.get("category").and_then(Value::as_str);
    let found: Vec<&StrategyDefinition> = StrategyRegistry::definitions()
        .iter()
        .filter(|it| category.is_none_or(|category| it.category.as_str() == category))
        .collect();
    let rest = usize::try_from(page.first)
        .ok()
        .and_then(|first| found.get(first..))
        .ok_or_else(Page::unknown)?;
    let rows: Vec<StrategySummary> = rest
        .iter()
        .take(usize::try_from(page.rows).unwrap_or(usize::MAX))
        .map(|definition| StrategySummary::from(*definition))
        .collect();
    let next = (rows.len() < rest.len()).then(|| page.cursor(page.first + rows.len() as u64));
    Ok(json!({ "strategies": rows, "total": found.len(), "next_cursor": next }))
}

/// The strategy that checked `arguments` name.
fn strategy(arguments: &JsonObject) -> Result<Value, Failure> {
    let id = arguments.get("id").and_then(Value::as_str);
    let id: StrategyId = id
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| Failure::invalid("there is no strategy with this `id`"))?;
    Ok(json!(StrategyDetail::from(StrategyRegistry::definition(
        id
    ))))
}

/// The limits that decide about an order.
///
/// `maxLeverage`, `tradingDayTimeZone` and `liveTradingLocked` are in the policy of the
/// daemon too, and the check of an order reads none of them. A host would take them for
/// limits.
fn risk_policy(status: &RiskStatusResponse) -> Value {
    let policy = &status.policy;
    let problem = status.blackout_problem.as_ref().map(|_| BLACKOUT_PROBLEM);
    json!({
        "killSwitch": status.kill_switch,
        "policySource": status.policy_source,
        "blackoutProblem": problem,
        "policy": {
            "maxOrderNotionalUsd": policy.max_order_notional_usd,
            "maxPositionConcentrationPct": policy.max_position_concentration_pct,
            "maxOpenPositions": policy.max_open_positions,
            "maxGrossLeverage": policy.max_gross_leverage,
            "maxNetLeverage": policy.max_net_leverage,
            "allowShorting": policy.allow_shorting,
            "maxDailyLossPct": policy.max_daily_loss_pct,
            "maxAccountDrawdownPct": policy.max_account_drawdown_pct,
            "maxSpreadBps": policy.max_spread_bps,
            "maxDataAgeSeconds": policy.max_data_age_seconds,
            "freezeNewPositions": policy.freeze_new_positions,
            "reduceOnlyMode": policy.reduce_only_mode,
            "blackoutWindowEnabled": policy.blackout_window_enabled,
            "blackoutMinutesBeforeAfter": policy.blackout_minutes_before_after,
        },
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::{Value, json};

    use super::Tool;
    use crate::arguments;

    /// `arguments::check` knows these words and no other. A schema with another one
    /// would promise a host a check that nobody makes.
    #[test]
    fn every_word_of_a_schema_is_checked() {
        const KNOWN: [&str; 13] = [
            "type",
            "description",
            "enum",
            "minimum",
            "maximum",
            "maxLength",
            "pattern",
            "format",
            "examples",
            "default",
            "items",
            "minItems",
            "maxItems",
        ];
        // What a rule names as an example of itself.
        let example = |rule: &Value| {
            [
                &rule["examples"][0],
                &rule["default"],
                &rule["enum"][0],
                &rule["minimum"],
                &json!(""),
            ]
            .into_iter()
            .find(|it| !it.is_null())
            .cloned()
            .unwrap()
        };
        for tool in Tool::ALL {
            let schema = tool.schema();
            let properties = schema["properties"].as_object().unwrap();
            let required = schema.get("required").and_then(Value::as_array);
            let mut asked = serde_json::Map::new();
            for name in required.into_iter().flatten() {
                let name = name.as_str().unwrap();
                asked.insert(name.to_owned(), example(&properties[name]));
            }
            for (name, rule) in properties {
                let words = rule.as_object().unwrap();
                for word in words.keys() {
                    assert!(KNOWN.contains(&word.as_str()), "{tool:?} {name}: {word}");
                }
                assert!(rule["description"].is_string(), "{tool:?} {name}");
                let mut asked = asked.clone();
                asked.insert(name.clone(), example(rule));
                assert!(
                    arguments::check(&schema, &asked).is_ok(),
                    "{tool:?} {asked:?}"
                );
            }
        }
    }
}
