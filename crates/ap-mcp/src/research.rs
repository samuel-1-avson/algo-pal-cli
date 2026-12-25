//! `research_backtest`: bounded in-memory backtesting over stored closed bars.

use std::str::FromStr;

use ap_api::{ResearchBacktestParams, ResearchBacktestResponse};
use ap_core::enums::Timeframe;
use ap_strategy::StrategyId;
use jiff::Timestamp;
use rmcp::model::JsonObject;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::arguments::{A_TIME, TIME};
use crate::failure::Failure;
use crate::market;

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

/// Built-in strategy ids and schema properties for `research_backtest`.
pub fn backtest_properties() -> Vec<(&'static str, Value)> {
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

/// Validates and converts MCP arguments into a daemon [`ResearchBacktestParams`].
pub fn backtest_question(arguments: &JsonObject) -> Result<ResearchBacktestParams, Failure> {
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

    Ok(ResearchBacktestParams {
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

fn required_text<'a>(arguments: &'a JsonObject, field: &str) -> Result<&'a str, Failure> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| Failure::invalid(format!("`{field}` is missing")))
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
