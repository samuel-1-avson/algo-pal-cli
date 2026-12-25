//! `research_*`: bounded in-memory backtesting and validation studies over stored closed
//! bars (`research_backtest`, `research_walk_forward`, `research_cpcv`,
//! `research_reality_check`).

use std::str::FromStr;

use ap_api::{
    ResearchBacktestParams, ResearchBacktestResponse, ResearchCpcvParams, ResearchCpcvResponse,
    ResearchRealityCheckParams, ResearchRealityCheckResponse, ResearchStudyAssumptions,
    ResearchWalkForwardParams, ResearchWalkForwardResponse,
};
use ap_core::enums::Timeframe;
use ap_strategy::StrategyId;
use jiff::Timestamp;
use rmcp::model::JsonObject;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::arguments::{A_TIME, TIME};
use crate::failure::Failure;
use crate::market;

/// Maximum CPCV fold combinations `C(groups, test_groups)` admitted by daemon studies.
const MAX_CPCV_FOLDS: usize = 30;
/// Maximum session-wide trial count admitted for Deflated Sharpe adjustments.
const MAX_TRIALS: usize = 10_000;

/// Title and description of `research_backtest`.
pub const BACKTEST_WORDS: (&str, &str) = (
    "Backtest one built-in strategy",
    "Runs an in-memory historical backtest of one built-in strategy over stored closed bars in \
     the daemon, without writing to the ledger or disk. Signals observe closed bars only and \
     fill at the next bar's open, with the stated fee and slippage assumptions. At most 20,000 \
     bars may be tested per run, within a 4 s compute budget (at most 2 concurrent runs and 10 \
     per minute). Equity curves are downsampled to at most 500 points and trade lists are \
     capped at 200 entries; totals and truncation flags are included. Built-in strategy \
     parameters are fixed, and draft strategies (`draft:<name>`) are not enabled yet. \
     Historical simulation is not indicative of future performance. This tool reads and \
     changes nothing.",
);

/// Title and description of `research_walk_forward`.
pub const WALK_FORWARD_WORDS: (&str, &str) = (
    "Walk-forward validate one built-in strategy",
    "Runs in-memory chronological walk-forward validation of one built-in strategy over stored \
     closed bars in the daemon, without writing to the ledger or disk. Each fold optimizes the \
     built-in 9-candidate risk/stop grid on its training slice and evaluates frozen parameters \
     out of sample at next-bar-open fills, reporting per-window metrics, degradation ratio, and \
     verdict (`ROBUST`, `MODERATE`, `OVERFIT_WARNING`). At most 5,000 bars may be tested per \
     study, sharing the daemon 4 s research budget (at most 2 concurrent runs and 10 per \
     minute). Draft strategies (`draft:<name>`) are not enabled yet. Historical simulation is \
     not indicative of future performance. This tool reads and changes nothing.",
);

/// Title and description of `research_cpcv`.
pub const CPCV_WORDS: (&str, &str) = (
    "Run CPCV over one built-in strategy",
    "Runs in-memory combinatorial purged cross-validation (CPCV) with purge and embargo gaps \
     over stored closed bars in the daemon, without writing to the ledger or disk. Evaluates \
     `C(groups, test_groups)` folds (capped at 30 folds and 5,000 bars) and reports \
     Probability of Backtest Overfitting (`pbo`), Probabilistic Sharpe Ratio (`psr`), Deflated \
     Sharpe Ratio (`dsr`), Minimum Track Record Length (`minTrackRecordLength`), and per-fold \
     out-of-sample metrics. Passing session-wide `n_trials` adjusts `dsr` honestly (floored at \
     the 9-candidate internal grid). Shares the daemon 4 s research budget (at most 2 \
     concurrent runs and 10 per minute). Draft strategies (`draft:<name>`) are not enabled yet. \
     Historical simulation is not indicative of future performance. This tool reads and \
     changes nothing.",
);

/// Title and description of `research_reality_check`.
pub const REALITY_CHECK_WORDS: (&str, &str) = (
    "Run 8-check reality check on one built-in strategy",
    "Runs the in-memory eight-check overfitting and cost-stress gate (CPCV, PBO, DSR, minimum \
     track record length, out-of-sample Sharpe/return, and canonical 1x/2x/3x transaction-cost \
     survival) over stored closed bars in the daemon, without writing to the ledger or disk. \
     Requires `n_trials` (the honest count of variations tried so far in the research session; \
     floored at the 9-candidate internal grid) and returns structured `verdict` (`PASS`, \
     `WARN`, `FAIL`), `nextAction` (`PROCEED_TO_PAPER`, `REVIEW`, `REJECT`), all eight checks, \
     and cost-stress results. At most 5,000 bars and 30 CPCV folds may be tested per study, \
     sharing the daemon 4 s research budget (at most 2 concurrent runs and 10 per minute). \
     Draft strategies (`draft:<name>`) are not enabled yet. Historical simulation is not \
     indicative of future performance. This tool reads and changes nothing.",
);

/// Common schema properties shared by all four `research_*` tools.
fn base_properties() -> Vec<(&'static str, Value)> {
    vec![
        (
            "strategy_ref",
            json!({
                "type": "string",
                "maxLength": 64,
                "examples": ["ema_crossover"],
                "description": "Built-in strategy id from `strategy_list` (for example \
                                `ema_crossover`). Draft references (`draft:<name>`) are not \
                                enabled yet.",
            }),
        ),
        ("symbol", market::symbol()),
        (
            "timeframe",
            json!({
                "type": "string",
                "enum": ["1m", "5m", "15m", "1h", "4h", "1d"],
                "examples": ["1h"],
                "description": "Bar width of stored closed candles to simulate.",
            }),
        ),
        (
            "start",
            json!({
                "type": "string",
                "format": TIME,
                "examples": ["2026-01-01T00:00:00Z"],
                "description": "Inclusive start of the historical window, in RFC 3339 with `Z` \
                                or an offset.",
            }),
        ),
        (
            "end",
            json!({
                "type": "string",
                "format": TIME,
                "examples": [A_TIME],
                "description": "Inclusive end of the historical window, in RFC 3339 with `Z` \
                                or an offset. Has to be after `start` and is clamped at the \
                                current time so only closed bars are tested.",
            }),
        ),
        (
            "initial_cash",
            json!({
                "type": "string",
                "maxLength": 32,
                "default": "100000.00",
                "examples": ["100000.00"],
                "description": "Starting cash in exact decimal text (default `100000.00`, \
                                greater than 0 and at most 1000000000000).",
            }),
        ),
        (
            "fee_bps",
            json!({
                "type": "string",
                "maxLength": 16,
                "default": "4.0",
                "examples": ["4.0"],
                "description": "Taker fee per fill in basis points as decimal text (default \
                                `4.0`, between 0 and 10000).",
            }),
        ),
        (
            "slippage_bps",
            json!({
                "type": "string",
                "maxLength": 16,
                "default": "3.0",
                "examples": ["3.0"],
                "description": "Adverse slippage per fill in basis points as decimal text \
                                (default `3.0`, between 0 and 10000).",
            }),
        ),
    ]
}

/// Built-in strategy ids and schema properties for `research_backtest`.
pub fn backtest_properties() -> Vec<(&'static str, Value)> {
    base_properties()
}

/// Schema properties for `research_walk_forward`.
pub fn walk_forward_properties() -> Vec<(&'static str, Value)> {
    let mut props = base_properties();
    props.extend([
        (
            "folds",
            json!({
                "type": "integer",
                "minimum": 2,
                "maximum": 12,
                "default": 3,
                "examples": [5],
                "description": "Number of chronological expanding walk-forward folds (`2..=12`). \
                                Omit both `folds` and `train_ratio` for the reference 3-window \
                                schedule.",
            }),
        ),
        (
            "train_ratio",
            json!({
                "type": "number",
                "minimum": 0.5,
                "maximum": 0.85,
                "default": 0.7,
                "examples": [0.7],
                "description": "Fraction of history assigned to the first expanding training \
                                window (`0.5..=0.85`, default `0.7` when custom folding is set).",
            }),
        ),
    ]);
    props
}

/// Schema properties for `research_cpcv`.
pub fn cpcv_properties() -> Vec<(&'static str, Value)> {
    let mut props = base_properties();
    props.extend([
        (
            "groups",
            json!({
                "type": "integer",
                "minimum": 4,
                "maximum": 12,
                "default": 6,
                "examples": [6],
                "description": "Number of contiguous chronological groups (`4..=12`, default `6`).",
            }),
        ),
        (
            "test_groups",
            json!({
                "type": "integer",
                "minimum": 1,
                "maximum": 4,
                "default": 2,
                "examples": [2],
                "description": "Number of groups held out per split (`1..=4`, default `2`, \
                                strictly less than `groups`, with `C(groups, test_groups) <= 30`).",
            }),
        ),
        (
            "purge_bars",
            json!({
                "type": "integer",
                "minimum": 0,
                "maximum": 500,
                "default": 1,
                "examples": [1],
                "description": "Bars dropped from training on each side of a test group \
                                (`0..=500`, default `1`).",
            }),
        ),
        (
            "embargo_bars",
            json!({
                "type": "integer",
                "minimum": 0,
                "maximum": 500,
                "default": 1,
                "examples": [1],
                "description": "Additional embargo bars dropped after a test group (`0..=500`, \
                                default `1`).",
            }),
        ),
        (
            "n_trials",
            json!({
                "type": "integer",
                "minimum": 1,
                "maximum": 10000,
                "examples": [18],
                "description": "Optional session-wide trial count for Deflated Sharpe Ratio \
                                (`1..=10000`; floored at the 9-candidate internal grid).",
            }),
        ),
    ]);
    props
}

/// Schema properties for `research_reality_check`.
pub fn reality_check_properties() -> Vec<(&'static str, Value)> {
    let mut props = base_properties();
    props.extend([
        (
            "n_trials",
            json!({
                "type": "integer",
                "minimum": 1,
                "maximum": 10000,
                "examples": [24],
                "description": "Required count of strategy/parameter variations tested in this \
                                research session (`1..=10000`; floored at the 9-candidate \
                                internal grid so DSR cannot be gamed).",
            }),
        ),
        (
            "cpcv_groups",
            json!({
                "type": "integer",
                "minimum": 4,
                "maximum": 12,
                "default": 6,
                "examples": [6],
                "description": "Number of contiguous CPCV groups (`4..=12`, default `6`).",
            }),
        ),
        (
            "cpcv_test_groups",
            json!({
                "type": "integer",
                "minimum": 1,
                "maximum": 4,
                "default": 2,
                "examples": [2],
                "description": "Number of CPCV groups held out per split (`1..=4`, default `2`, \
                                strictly less than `cpcv_groups`, with `C(cpcv_groups, \
                                cpcv_test_groups) <= 30`).",
            }),
        ),
        (
            "purge_bars",
            json!({
                "type": "integer",
                "minimum": 0,
                "maximum": 500,
                "default": 5,
                "examples": [5],
                "description": "Bars dropped from training on each side of a test group \
                                (`0..=500`, default `5`).",
            }),
        ),
        (
            "embargo_bars",
            json!({
                "type": "integer",
                "minimum": 0,
                "maximum": 500,
                "default": 5,
                "examples": [5],
                "description": "Additional embargo bars dropped after a test group (`0..=500`, \
                                default `5`).",
            }),
        ),
        (
            "cost_multipliers",
            json!({
                "type": "array",
                "items": { "type": "string", "maxLength": 16 },
                "minItems": 1,
                "maxItems": 5,
                "default": ["1.0", "2.0", "3.0"],
                "examples": [["1.0", "2.0", "3.0"]],
                "description": "Fee and slippage multipliers as exact decimal texts (`1..=5` \
                                entries, each `0.5..=10.0`, default `[\"1.0\", \"2.0\", \"3.0\"]`). \
                                Canonical 1x/2x/3x stress is always evaluated for the verdict.",
            }),
        ),
    ]);
    props
}

/// Validates and converts MCP arguments into a daemon [`ResearchBacktestParams`].
pub fn backtest_question(arguments: &JsonObject) -> Result<ResearchBacktestParams, Failure> {
    let base = parse_base_arguments(arguments)?;
    Ok(ResearchBacktestParams {
        strategy_ref: base.strategy_ref,
        symbol: base.symbol,
        timeframe: base.timeframe,
        start: base.start,
        end: base.end,
        initial_cash: base.initial_cash,
        fee_bps: base.fee_bps,
        slippage_bps: base.slippage_bps,
    })
}

/// Validates and converts MCP arguments into a daemon [`ResearchWalkForwardParams`].
pub fn walk_forward_question(arguments: &JsonObject) -> Result<ResearchWalkForwardParams, Failure> {
    let base = parse_base_arguments(arguments)?;
    let folds = optional_usize(arguments, "folds", 2, 12)?;
    let train_ratio = optional_f64(arguments, "train_ratio", 0.5, 0.85)?;
    Ok(ResearchWalkForwardParams {
        strategy_ref: base.strategy_ref,
        symbol: base.symbol,
        timeframe: base.timeframe,
        start: base.start,
        end: base.end,
        initial_cash: base.initial_cash,
        fee_bps: base.fee_bps,
        slippage_bps: base.slippage_bps,
        folds,
        train_ratio,
    })
}

/// Validates and converts MCP arguments into a daemon [`ResearchCpcvParams`].
pub fn cpcv_question(arguments: &JsonObject) -> Result<ResearchCpcvParams, Failure> {
    let base = parse_base_arguments(arguments)?;
    let groups = optional_usize(arguments, "groups", 4, 12)?;
    let test_groups = optional_usize(arguments, "test_groups", 1, 4)?;
    validate_cpcv_pair(
        groups.unwrap_or(6),
        test_groups.unwrap_or(2),
        "groups",
        "test_groups",
    )?;
    let purge_bars = optional_usize(arguments, "purge_bars", 0, 500)?;
    let embargo_bars = optional_usize(arguments, "embargo_bars", 0, 500)?;
    let n_trials = optional_usize(arguments, "n_trials", 1, MAX_TRIALS)?;
    Ok(ResearchCpcvParams {
        strategy_ref: base.strategy_ref,
        symbol: base.symbol,
        timeframe: base.timeframe,
        start: base.start,
        end: base.end,
        initial_cash: base.initial_cash,
        fee_bps: base.fee_bps,
        slippage_bps: base.slippage_bps,
        groups,
        test_groups,
        purge_bars,
        embargo_bars,
        n_trials,
    })
}

/// Validates and converts MCP arguments into a daemon [`ResearchRealityCheckParams`].
pub fn reality_check_question(
    arguments: &JsonObject,
) -> Result<ResearchRealityCheckParams, Failure> {
    let base = parse_base_arguments(arguments)?;
    let n_trials = required_usize(arguments, "n_trials", 1, MAX_TRIALS)?;
    let cpcv_groups = optional_usize(arguments, "cpcv_groups", 4, 12)?;
    let cpcv_test_groups = optional_usize(arguments, "cpcv_test_groups", 1, 4)?;
    validate_cpcv_pair(
        cpcv_groups.unwrap_or(6),
        cpcv_test_groups.unwrap_or(2),
        "cpcv_groups",
        "cpcv_test_groups",
    )?;
    let purge_bars = optional_usize(arguments, "purge_bars", 0, 500)?;
    let embargo_bars = optional_usize(arguments, "embargo_bars", 0, 500)?;
    let cost_multipliers = optional_cost_multipliers(arguments)?;
    Ok(ResearchRealityCheckParams {
        strategy_ref: base.strategy_ref,
        symbol: base.symbol,
        timeframe: base.timeframe,
        start: base.start,
        end: base.end,
        n_trials,
        initial_cash: base.initial_cash,
        fee_bps: base.fee_bps,
        slippage_bps: base.slippage_bps,
        cpcv_groups,
        cpcv_test_groups,
        purge_bars,
        embargo_bars,
        cost_multipliers,
    })
}

/// Validates and returns the structured daemon reply for `research_backtest`.
pub fn backtest_answer(reply: JsonObject) -> Result<Value, Failure> {
    let response: ResearchBacktestResponse = serde_json::from_value(Value::Object(reply))
        .map_err(|error| Failure::strange(format!("research.backtest: {error}")))?;
    if response.assumptions.bars != "closed_only"
        || response.assumptions.fill_timing != "next_bar_open"
        || !response.assumptions.in_memory_only
    {
        return Err(Failure::strange(
            "research.backtest reply omitted required closed-bar, next-open, or in-memory assumptions",
        ));
    }
    serde_json::to_value(response)
        .map_err(|error| Failure::strange(format!("research.backtest encode: {error}")))
}

/// Validates and returns the structured daemon reply for `research_walk_forward`.
pub fn walk_forward_answer(reply: JsonObject) -> Result<Value, Failure> {
    let response: ResearchWalkForwardResponse = serde_json::from_value(Value::Object(reply))
        .map_err(|error| Failure::strange(format!("research.walk_forward: {error}")))?;
    verify_study_assumptions("research.walk_forward", &response.assumptions)?;
    serde_json::to_value(response)
        .map_err(|error| Failure::strange(format!("research.walk_forward encode: {error}")))
}

/// Validates and returns the structured daemon reply for `research_cpcv`.
pub fn cpcv_answer(reply: JsonObject) -> Result<Value, Failure> {
    let response: ResearchCpcvResponse = serde_json::from_value(Value::Object(reply))
        .map_err(|error| Failure::strange(format!("research.cpcv: {error}")))?;
    verify_study_assumptions("research.cpcv", &response.assumptions)?;
    serde_json::to_value(response)
        .map_err(|error| Failure::strange(format!("research.cpcv encode: {error}")))
}

/// Validates and returns the structured daemon reply for `research_reality_check`.
pub fn reality_check_answer(reply: JsonObject) -> Result<Value, Failure> {
    let response: ResearchRealityCheckResponse = serde_json::from_value(Value::Object(reply))
        .map_err(|error| Failure::strange(format!("research.reality_check: {error}")))?;
    verify_study_assumptions("research.reality_check", &response.assumptions)?;
    serde_json::to_value(response)
        .map_err(|error| Failure::strange(format!("research.reality_check encode: {error}")))
}

fn verify_study_assumptions(
    method: &str,
    assumptions: &ResearchStudyAssumptions,
) -> Result<(), Failure> {
    if assumptions.bars != "closed_only"
        || assumptions.fill_timing != "next_bar_open"
        || !assumptions.in_memory_only
    {
        return Err(Failure::strange(format!(
            "{method} reply omitted required closed-bar, next-open, or in-memory assumptions"
        )));
    }
    Ok(())
}

struct BaseArguments {
    strategy_ref: String,
    symbol: String,
    timeframe: Timeframe,
    start: Timestamp,
    end: Timestamp,
    initial_cash: Option<Decimal>,
    fee_bps: Option<Decimal>,
    slippage_bps: Option<Decimal>,
}

fn parse_base_arguments(arguments: &JsonObject) -> Result<BaseArguments, Failure> {
    let strategy_ref = required_text(arguments, "strategy_ref")?.trim();
    if strategy_ref.is_empty() {
        return Err(Failure::invalid("`strategy_ref` must not be empty"));
    }
    if strategy_ref.starts_with("draft:") {
        return Err(Failure::invalid(
            "draft strategies (`draft:<name>`) are not enabled yet; pass a built-in strategy id \
             from `strategy_list`",
        ));
    }
    if strategy_ref.parse::<StrategyId>().is_err() {
        let known: Vec<&str> = StrategyId::ALL
            .into_iter()
            .map(StrategyId::as_str)
            .collect();
        return Err(Failure::invalid(format!(
            "`strategy_ref` is not a built-in strategy id; known ids: {}",
            known.join(", ")
        )));
    }

    let symbol = required_text(arguments, "symbol")?.to_owned();
    let timeframe = parse_timeframe(required_text(arguments, "timeframe")?)?;
    let start = parse_time(arguments, "start")?;
    let end = parse_time(arguments, "end")?;
    if end <= start {
        return Err(Failure::invalid("`end` has to be after `start`"));
    }

    let initial_cash = optional_decimal(arguments, "initial_cash")?;
    if let Some(cash) = initial_cash {
        let max_cash = Decimal::from(1_000_000_000_000_i64);
        if cash <= Decimal::ZERO || cash > max_cash {
            return Err(Failure::invalid(
                "`initial_cash` has to be greater than 0 and at most 1000000000000",
            ));
        }
    }
    let fee_bps = optional_bps(arguments, "fee_bps")?;
    let slippage_bps = optional_bps(arguments, "slippage_bps")?;

    Ok(BaseArguments {
        strategy_ref: strategy_ref.to_owned(),
        symbol,
        timeframe,
        start,
        end,
        initial_cash,
        fee_bps,
        slippage_bps,
    })
}

fn validate_cpcv_pair(
    groups: usize,
    test_groups: usize,
    groups_field: &str,
    test_field: &str,
) -> Result<(), Failure> {
    if test_groups >= groups {
        return Err(Failure::invalid(format!(
            "`{test_field}` has to be strictly less than `{groups_field}`"
        )));
    }
    let k = test_groups.min(groups - test_groups);
    let mut folds: usize = 1;
    for i in 0..k {
        folds = folds.saturating_mul(groups - i) / (i + 1);
        if folds > MAX_CPCV_FOLDS {
            return Err(Failure::invalid(format!(
                "CPCV combination count C({groups}, {test_groups}) exceeds the server limit of \
                 {MAX_CPCV_FOLDS} folds; reduce `{groups_field}` or `{test_field}`"
            )));
        }
    }
    Ok(())
}

fn required_text<'a>(arguments: &'a JsonObject, field: &str) -> Result<&'a str, Failure> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| Failure::invalid(format!("`{field}` is missing")))
}

fn required_usize(
    arguments: &JsonObject,
    field: &str,
    min: usize,
    max: usize,
) -> Result<usize, Failure> {
    optional_usize(arguments, field, min, max)?
        .ok_or_else(|| Failure::invalid(format!("`{field}` is missing")))
}

fn optional_usize(
    arguments: &JsonObject,
    field: &str,
    min: usize,
    max: usize,
) -> Result<Option<usize>, Failure> {
    let Some(value) = arguments.get(field) else {
        return Ok(None);
    };
    let parsed = value
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| {
            Failure::invalid(format!(
                "`{field}` has to be a whole number from {min} to {max}"
            ))
        })?;
    Ok(Some(parsed))
}

fn optional_f64(
    arguments: &JsonObject,
    field: &str,
    min: f64,
    max: f64,
) -> Result<Option<f64>, Failure> {
    let Some(value) = arguments.get(field) else {
        return Ok(None);
    };
    let parsed = value
        .as_f64()
        .filter(|n| n.is_finite() && (min..=max).contains(n))
        .ok_or_else(|| {
            Failure::invalid(format!("`{field}` has to be a number from {min} to {max}"))
        })?;
    Ok(Some(parsed))
}

fn optional_cost_multipliers(arguments: &JsonObject) -> Result<Option<Vec<Decimal>>, Failure> {
    let Some(value) = arguments.get("cost_multipliers") else {
        return Ok(None);
    };
    let entries = value.as_array().ok_or_else(|| {
        Failure::invalid("`cost_multipliers` has to be a list of 1 to 5 decimal texts")
    })?;
    if entries.is_empty() || entries.len() > 5 {
        return Err(Failure::invalid(
            "`cost_multipliers` has to contain between 1 and 5 entries",
        ));
    }
    let min_mult = Decimal::new(5, 1);
    let max_mult = Decimal::from(10);
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let text = entry.as_str().ok_or_else(|| {
            Failure::invalid("every `cost_multipliers` entry has to be a decimal text")
        })?;
        let trimmed = text.trim();
        let parsed = Decimal::from_str(trimmed).map_err(|_| {
            Failure::invalid(
                "every `cost_multipliers` entry has to be a finite decimal text, for example `2.0`",
            )
        })?;
        if parsed < min_mult || parsed > max_mult {
            return Err(Failure::invalid(
                "every `cost_multipliers` entry has to be between 0.5 and 10.0",
            ));
        }
        out.push(parsed);
    }
    Ok(Some(out))
}

fn parse_timeframe(text: &str) -> Result<Timeframe, Failure> {
    match text {
        "1m" => Ok(Timeframe::M1),
        "5m" => Ok(Timeframe::M5),
        "15m" => Ok(Timeframe::M15),
        "1h" => Ok(Timeframe::H1),
        "4h" => Ok(Timeframe::H4),
        "1d" => Ok(Timeframe::D1),
        _ => Err(Failure::invalid(
            "`timeframe` has to be one of 1m, 5m, 15m, 1h, 4h, 1d",
        )),
    }
}

fn parse_time(arguments: &JsonObject, field: &str) -> Result<Timestamp, Failure> {
    required_text(arguments, field)?
        .parse::<Timestamp>()
        .map_err(|_| {
            Failure::invalid(format!(
                "`{field}` has to be a date and time with `Z` or an offset, for example {A_TIME}"
            ))
        })
}

fn optional_decimal(arguments: &JsonObject, field: &str) -> Result<Option<Decimal>, Failure> {
    let Some(value) = arguments.get(field) else {
        return Ok(None);
    };
    let text = value
        .as_str()
        .ok_or_else(|| Failure::invalid(format!("`{field}` has to be a decimal text")))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(Failure::invalid(format!(
            "`{field}` has to be a decimal text"
        )));
    }
    let parsed = Decimal::from_str(trimmed).map_err(|_| {
        Failure::invalid(format!(
            "`{field}` has to be a finite decimal text, for example `100.00`"
        ))
    })?;
    Ok(Some(parsed))
}

fn optional_bps(arguments: &JsonObject, field: &str) -> Result<Option<Decimal>, Failure> {
    let Some(bps) = optional_decimal(arguments, field)? else {
        return Ok(None);
    };
    let max_bps = Decimal::from(10_000_i64);
    if bps < Decimal::ZERO || bps > max_bps {
        return Err(Failure::invalid(format!(
            "`{field}` has to be between 0 and 10000"
        )));
    }
    Ok(Some(bps))
}
