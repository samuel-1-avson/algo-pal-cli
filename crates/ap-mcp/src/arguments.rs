//! The check of what a host sends, against the schema that the host was shown.
//!
//! There is one description of the arguments of a tool, its schema. So what a host is
//! told and what is checked cannot differ. The check knows the few words of JSON Schema
//! that the tools use, and a test in `tools.rs` fails when a tool uses another one.

use jiff::Timestamp;
use rmcp::model::JsonObject;
use serde_json::Value;

use crate::failure::{Failure, short};

/// The `pattern` of a symbol (§9.2 of the plan). No other pattern can be checked.
pub const SYMBOL: &str = "^[A-Z0-9._/-]{2,24}$";

/// The `format` of a time: RFC 3339, with `Z` or an offset. No other format can be
/// checked. The check also takes a few other ways to write the same time, such as one
/// without seconds.
pub const TIME: &str = "date-time";

/// A time in this format.
pub const A_TIME: &str = "2026-01-31T00:00:00Z";

/// Refuses `arguments` that do not fit `schema`, and says what is wrong with them.
pub fn check(schema: &JsonObject, arguments: &JsonObject) -> Result<(), Failure> {
    let known = schema.get("properties").and_then(Value::as_object);
    for (name, value) in arguments {
        let Some(rule) = known.and_then(|known| known.get(name)) else {
            let known: Vec<&str> = known
                .into_iter()
                .flat_map(JsonObject::keys)
                .map(String::as_str)
                .collect();
            let known = if known.is_empty() {
                "this tool takes none".to_owned()
            } else {
                format!("this tool takes `{}`", known.join("`, `"))
            };
            return Err(Failure::invalid(format!(
                "there is no argument `{}`; {known}",
                short(name)
            )));
        };
        if let Some(wish) = mismatch(rule, value) {
            return Err(Failure::invalid(format!("`{name}` has to be {wish}")));
        }
    }
    let required = schema.get("required").and_then(Value::as_array);
    for name in required.into_iter().flatten().filter_map(Value::as_str) {
        if !arguments.contains_key(name) {
            return Err(Failure::invalid(format!("`{name}` is missing")));
        }
    }
    Ok(())
}

/// What `value` would have to be, when it does not fit `rule`.
///
/// A rule that this function cannot read lets nothing pass.
fn mismatch(rule: &Value, value: &Value) -> Option<String> {
    let bound = |name: &str| rule[name].as_u64();
    let (fits, wish) = if let Some(words) = rule["enum"].as_array() {
        let all: Vec<&str> = words.iter().filter_map(Value::as_str).collect();
        (words.contains(value), format!("one of {}", all.join(", ")))
    } else {
        match (rule["type"].as_str(), bound("minimum"), bound("maximum")) {
            (Some("integer"), Some(least), Some(most)) => (
                value
                    .as_u64()
                    .is_some_and(|it| (least..=most).contains(&it)),
                format!("a whole number from {least} to {most}"),
            ),
            (Some("string"), None, None) => text(rule, value.as_str()),
            _ => unknown(),
        }
    };
    (!fits).then_some(wish)
}

/// Whether `text` fits a `rule` for a text, and what it would have to be.
fn text(rule: &Value, text: Option<&str>) -> (bool, String) {
    let word = |name: &str| rule[name].as_str();
    match (word("pattern"), word("format"), rule["maxLength"].as_u64()) {
        (Some(SYMBOL), None, None) => (
            text.is_some_and(is_symbol),
            "2 to 24 characters out of A-Z, 0-9 and ._/-".to_owned(),
        ),
        (None, Some(TIME), None) => (
            text.is_some_and(|text| text.parse::<Timestamp>().is_ok()),
            format!("a date and time with `Z` or an offset, for example {A_TIME}"),
        ),
        (None, None, Some(longest)) => (
            text.is_some_and(|text| text.chars().count() as u64 <= longest),
            format!("a text of at most {longest} characters"),
        ),
        _ => unknown(),
    }
}

fn unknown() -> (bool, String) {
    (false, "something that this server cannot check".to_owned())
}

/// Whether `text` fits [`SYMBOL`].
fn is_symbol(text: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit();
    let fits = |byte: u8| plain(byte) || b"._/-".contains(&byte);
    (2..=24).contains(&text.len()) && text.bytes().all(fits)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{SYMBOL, mismatch};

    #[test]
    fn a_rule_that_cannot_be_read_lets_nothing_pass() {
        for rule in [
            json!({}),
            json!({ "type": "number" }),
            json!({ "type": "integer", "minimum": 0 }),
            json!({ "type": "string" }),
            json!({ "type": "string", "pattern": "^.*$" }),
            json!({ "type": "string", "pattern": SYMBOL, "maxLength": 9 }),
            json!({ "type": "string", "format": "date" }),
        ] {
            for value in [json!("AB"), json!("2026-01-31"), json!(1), json!(null)] {
                assert!(mismatch(&rule, &value).is_some(), "{rule} {value}");
            }
        }
    }
}
