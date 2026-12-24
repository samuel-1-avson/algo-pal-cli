//! The check of what a host sends, against the schema that the host was shown.
//!
//! There is one description of the arguments of a tool, its schema. So what a host is
//! told and what is checked cannot differ. The check knows the few words of JSON Schema
//! that the tools use, and a test in `tools.rs` fails when a tool uses another one.

use rmcp::model::JsonObject;
use serde_json::Value;

use crate::failure::{Failure, short};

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
            (Some("string"), None, None) => {
                let longest = bound("maxLength").unwrap_or(0);
                let length = value.as_str().map(|text| text.chars().count() as u64);
                (
                    length.is_some_and(|length| length <= longest),
                    format!("a text of at most {longest} characters"),
                )
            }
            _ => (false, "something that this server cannot check".to_owned()),
        }
    };
    (!fits).then_some(wish)
}
