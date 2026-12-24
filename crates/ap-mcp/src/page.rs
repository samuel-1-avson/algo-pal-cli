//! Pages of a long list, and the cursor that says where the next one begins (§9.4).
//!
//! A cursor is a position and a checksum of the question that it belongs to. It gives
//! no right: the daemon decides about every call, whatever cursor comes with it. The
//! checksum is there because a position in one list means nothing in another.

use std::collections::BTreeMap;

use ap_api::ipc::fnv1a;
use rmcp::model::JsonObject;
use serde_json::{Value, json};

use crate::failure::Failure;

/// The most rows of one page.
pub const MOST: u64 = 200;

/// The rows of a page when a host does not say how many it wants.
pub const USUAL: u64 = 50;

/// The longest cursor: two numbers of 64 bits in hex, and the line between them.
const LONGEST: usize = 16 + 1 + 16;

/// The schema of the arguments `limit` and `cursor`.
pub fn properties() -> [(&'static str, Value); 2] {
    let cursor = json!({
        "type": "string",
        "maxLength": LONGEST,
        "description": "`next_cursor` of the page before. The other arguments have to \
                        stay the same; only `limit` may change.",
    });
    [
        ("limit", limit("The most rows of one page.")),
        ("cursor", cursor),
    ]
}

/// The schema of a `limit`.
pub fn limit(description: &str) -> Value {
    json!({
        "type": "integer",
        "minimum": 1,
        "maximum": MOST,
        "default": USUAL,
        "description": description,
    })
}

/// The `limit` of checked arguments.
pub fn rows(arguments: &JsonObject) -> u64 {
    let limit = arguments.get("limit").and_then(Value::as_u64);
    limit.unwrap_or(USUAL)
}

/// The part of a list that a host asks for.
#[derive(Debug)]
pub struct Page {
    /// Where it begins. What that counts is up to the tool.
    pub first: u64,
    /// The most rows of it.
    pub rows: u64,
    question: u64,
}

impl Page {
    /// The page that `arguments` of `tool` ask for.
    pub fn asked(tool: &str, arguments: &JsonObject) -> Result<Self, Failure> {
        // Sorted, so the order in which a host sends the arguments does not matter.
        let question: BTreeMap<&str, &Value> = arguments
            .iter()
            .map(|(name, value)| (name.as_str(), value))
            .filter(|(name, _)| !["limit", "cursor"].contains(name))
            .collect();
        let mut page = Self {
            first: 0,
            rows: rows(arguments),
            question: fnv1a(&format!("{tool} {}", json!(question))),
        };
        if let Some(cursor) = arguments.get("cursor").and_then(Value::as_str) {
            let first = cursor.split_once('-').map_or("", |(first, _)| first);
            page.first = u64::from_str_radix(first, 16).map_err(|_| Self::unknown())?;
            // The checksum, and the one spelling of the position.
            if page.cursor(page.first) != cursor {
                return Err(Self::unknown());
            }
        }
        Ok(page)
    }

    /// The cursor of the page of the same list that begins at `first`.
    pub fn cursor(&self, first: u64) -> String {
        format!("{first:x}-{:016x}", self.question)
    }

    /// A cursor that this server did not give, or gave for something else.
    pub fn unknown() -> Failure {
        Failure::invalid(
            "`cursor` does not belong to these arguments. Send it with the ones that it came \
             from, or leave it out to begin again",
        )
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::{LONGEST, Page};

    /// A cursor that a host kept has to work in the next build too.
    #[test]
    fn a_cursor_is_the_same_in_every_build() {
        let arguments = json!({ "category": "TREND", "limit": 5 });
        let page = Page::asked("strategy_list", arguments.as_object().unwrap()).unwrap();
        assert_eq!(page.cursor(0x2a), "2a-bbc2f86afe0c55c2");
        assert!(page.cursor(u64::MAX).len() <= LONGEST);
    }
}
