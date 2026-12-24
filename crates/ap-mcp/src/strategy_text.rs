//! A strategy that a host sends as text: whether the program can read it, and what it
//! does.
//!
//! The language is version 1, because it is the one that the program runs. The verdict is
//! that of `algopal strategy validate` and of `strategy promote`. A host sends the text
//! and never the name of a file, so it cannot read files with these tools.

use ap_strategy::dsl::{
    EVALUATION_WARMUP_BARS, MAX_YAML_SOURCE_LEN, NUMERIC_METRICS, SUPPORTED_YAML_PREDICATES,
    YamlStrategyParse, explain_condition, parse_and_validate_yaml_strategy,
};
use rmcp::model::JsonObject;
use serde_json::{Value, json};

use crate::failure::Failure;

/// How many problems of a text a host is told.
const MOST_ERRORS: usize = 20;

/// The argument that both tools take.
pub const SOURCE: &str = "source";

/// The rule for [`SOURCE`], with `words` about it.
fn text(words: &str) -> Value {
    json!({ "type": "string", "maxLength": MAX_YAML_SOURCE_LEN, "description": words })
}

/// A text that may be wrong. The words teach the language: a host has no other place
/// where it is written.
pub fn to_check() -> Value {
    let compared = |predicate: &str| {
        NUMERIC_METRICS
            .iter()
            .any(|metric| predicate.starts_with(metric))
    };
    let named: Vec<&str> = SUPPORTED_YAML_PREDICATES
        .iter()
        .copied()
        .filter(|predicate| !compared(predicate))
        .collect();
    text(&format!(
        "The strategy as YAML text, with `name`, `entry.conditions` and `exit.conditions`, and \
         if you like `description` and `risk`. The conditions are lists of texts. A condition \
         is one of `{}`, or one of `{}` with `>`, `<`, `>=` or `<=` and a number, for example \
         `rsi_14 < 35`. The numbers in the names are periods and cannot be changed.",
        named.join("`, `"),
        NUMERIC_METRICS.join("`, `"),
    ))
}

/// A text that has to be right.
pub fn to_explain() -> Value {
    text("The strategy as YAML text that `strategy_validate` finds valid.")
}

/// The text in checked `arguments`, as the program reads it.
fn read(arguments: &JsonObject) -> YamlStrategyParse {
    let source = arguments.get(SOURCE).and_then(Value::as_str);
    parse_and_validate_yaml_strategy(source.unwrap_or_default())
}

/// The verdict on a text. A wrong text is a result and not a failure of the tool.
pub fn verdict(arguments: &JsonObject) -> Value {
    let read = read(arguments);
    json!({
        "valid": read.valid,
        "errorCount": read.errors.len(),
        "errors": read.errors.iter().take(MOST_ERRORS).collect::<Vec<_>>(),
        "strategy": read.strategy,
        "riskHasEffect": false,
    })
}

/// What a text does, condition by condition.
pub fn explanation(arguments: &JsonObject) -> Result<Value, Failure> {
    let read = read(arguments);
    let Some(strategy) = read.strategy else {
        let problems = match read.errors.len() {
            1 => "1 problem".to_owned(),
            count => format!("{count} problems"),
        };
        return Err(Failure::invalid(format!(
            "`{SOURCE}` is not a strategy that the program can read: it has {problems}; \
             `strategy_validate` names them"
        )));
    };
    let part = |signal: &str, when: &str, conditions: &[String]| {
        let conditions: Vec<Value> = conditions
            .iter()
            .map(|it| json!({ "condition": it, "meaning": explain_condition(it) }))
            .collect();
        json!({ "signal": signal, "when": when, "conditions": conditions })
    };
    Ok(json!({
        "name": strategy.name,
        "description": strategy.description,
        "entry": part("BUY", "all", &strategy.entry_conditions),
        "exit": part("SELL", "any", &strategy.exit_conditions),
        "rules": rules(),
    }))
}

/// How the program treats every strategy text. Each sentence holds for the shadow trial
/// (`ap-engine`), where a test fails when the last one is no longer true.
fn rules() -> [String; 4] {
    [
        "Each bar is judged once, when it has closed, with that bar and the bars before it."
            .to_owned(),
        "One condition of `exit` is enough for SELL. All conditions of `entry` together give \
         BUY. SELL wins when both hold, and everything else is HOLD."
            .to_owned(),
        format!(
            "The first {EVALUATION_WARMUP_BARS} loaded bars are HOLD, and a condition does not hold \
             while its indicator has too few bars."
        ),
        "Such a strategy can run only as a candidate in a shadow trial beside a paper bot, \
         which simulates its trades and sends no order. There BUY opens a position and SELL \
         closes it, at the open of the next bar. Size and stop come from the bot: the values \
         under `risk` are read and have no effect."
            .to_owned(),
    ]
}
