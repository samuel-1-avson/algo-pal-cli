//! Canonical JSON: the exact bytes that are stored and hashed.
//!
//! A value is first serialized to a [`serde_json::Value`] tree, which is then
//! written recursively by this module:
//!
//! - object keys are sorted by their UTF-8 bytes, at every depth;
//! - there is no whitespace between tokens;
//! - strings, numbers, booleans and `null` are written exactly as
//!   `serde_json` writes them in compact form.
//!
//! The key order never depends on `serde_json`'s `Map` implementation, so the
//! output stays the same if feature unification ever enables
//! `preserve_order`. Equal values therefore always produce equal bytes, which
//! makes the hash chain reproducible.

use serde::Serialize;
use serde_json::Value;

/// Serializes `value` to canonical JSON.
///
/// Non-finite floats become `null`, as they do in `serde_json`. The event
/// store rejects such entries with a round-trip check, because `null` does
/// not parse back into the original value.
///
/// # Errors
///
/// Returns the `serde_json` error when `value` cannot be represented as JSON,
/// for example a map with non-string keys.
pub fn to_canonical_json<T>(value: &T) -> Result<String, serde_json::Error>
where
    T: Serialize + ?Sized,
{
    let tree = serde_json::to_value(value)?;
    let mut out = Vec::new();
    write_value(&tree, &mut out)?;
    // Every byte above comes from serde_json's writer or is ASCII punctuation,
    // so this conversion cannot fail. The error path exists only to avoid a
    // panic.
    String::from_utf8(out).map_err(|_| {
        <serde_json::Error as serde::ser::Error>::custom("canonical JSON is not UTF-8")
    })
}

/// Writes one node of the tree in canonical form.
fn write_value(value: &Value, out: &mut Vec<u8>) -> Result<(), serde_json::Error> {
    match value {
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_value(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_unstable_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
            out.push(b'{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key)?;
                out.push(b':');
                write_value(item, out)?;
            }
            out.push(b'}');
        }
        leaf => serde_json::to_writer(&mut *out, leaf)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use serde_json::json;

    use super::*;

    #[test]
    fn sorts_nested_keys_and_drops_whitespace() {
        let value = json!({
            "b": [ {"z": 1, "a": "x y"} ],
            "a": { "d": null, "c": true }
        });
        assert_eq!(
            to_canonical_json(&value).unwrap(),
            r#"{"a":{"c":true,"d":null},"b":[{"a":"x y","z":1}]}"#
        );
    }

    #[test]
    fn escapes_strings_like_serde_json() {
        let value = json!({ "k\"ey": "line\nbreak \u{e9}" });
        assert_eq!(
            to_canonical_json(&value).unwrap(),
            serde_json::to_string(&value).unwrap()
        );
    }

    #[test]
    fn sorts_keys_by_bytes_not_by_case_folding() {
        let value = json!({ "b": 1, "B": 2, "a": 3, "_": 4 });
        assert_eq!(
            to_canonical_json(&value).unwrap(),
            r#"{"B":2,"_":4,"a":3,"b":1}"#
        );
    }
}
