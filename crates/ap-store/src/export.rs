//! Signed audit bundles for offline evidence (P5-T16, `T-03a`).
//!
//! A bundle is one JSON object carrying every stored event, the chain head, a
//! manifest with the canonical payload hash, and a keyed BLAKE3-256 signature.
//! The signing key never leaves the OS keyring or environment; only its keyed
//! hash of the payload is written. Export refuses to sign a broken chain.

use ap_core::LedgerEntry;
use serde_json::{Value, json};

use crate::canonical::to_canonical_json;
use crate::log::EventStore;

/// Schema identifier of an audit bundle.
pub const AUDIT_BUNDLE_SCHEMA: &str = "algopal.audit.bundle.v1";

/// Secret-store name holding the 64-hex-character signing key.
pub const AUDIT_SIGNING_KEY_NAME: &str = "audit_signing_key";

/// Signature algorithm named in every manifest.
pub const AUDIT_SIGNATURE_ALGORITHM: &str = "BLAKE3-keyed-256";

/// Why a bundle could not be signed or verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleError {
    /// The log's chain is broken, so signing would attest to corrupt history.
    ChainBroken {
        /// First broken sequence number.
        seq: u64,
        /// Human-readable break reason.
        reason: String,
    },
    /// The signing key is not 32 bytes.
    BadKey,
    /// The bundle is malformed or its signature does not verify.
    Invalid(String),
    /// The signing key is missing from the secret store.
    MissingKey,
    /// The event store could not be read while building the bundle.
    Store(String),
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ChainBroken { seq, reason } => write!(
                f,
                "the ledger hash chain is broken at seq {seq} ({reason}); refusing to export"
            ),
            Self::BadKey => f.write_str(
                "the audit signing key must be exactly 64 hexadecimal characters (32 bytes)",
            ),
            Self::Invalid(reason) => write!(f, "audit bundle is invalid: {reason}"),
            Self::MissingKey => write!(
                f,
                "no audit signing key is stored; set `{AUDIT_SIGNING_KEY_NAME}` with `algopal secrets set {AUDIT_SIGNING_KEY_NAME}` or ALGOPAL_SECRET_AUDIT_SIGNING_KEY"
            ),
            Self::Store(reason) => write!(f, "cannot read the event store: {reason}"),
        }
    }
}

impl std::error::Error for BundleError {}

/// Parse a 64-hex-character signing key into 32 bytes.
///
/// # Errors
///
/// Returns [`BundleError::BadKey`] for any other shape.
pub fn parse_signing_key(text: &str) -> Result<[u8; 32], BundleError> {
    let trimmed = text.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(BundleError::BadKey);
    }
    let mut key = [0u8; 32];
    for (index, slot) in key.iter_mut().enumerate() {
        let pair = &trimmed[index * 2..index * 2 + 2];
        *slot = u8::from_str_radix(pair, 16).map_err(|_| BundleError::BadKey)?;
    }
    Ok(key)
}

/// Build and sign a bundle from the whole event log.
///
/// # Errors
///
/// Returns [`BundleError::ChainBroken`] when verification finds a break,
/// [`BundleError::BadKey`] for a malformed key, or [`StoreError`] when the
/// store cannot be read.
pub fn export_audit_bundle(
    store: &EventStore,
    key: &[u8; 32],
    exported_at_ms: i64,
) -> Result<Value, BundleError> {
    let report = store
        .verify()
        .map_err(|error| BundleError::Store(error.to_string()))?;
    if !report.is_intact() {
        let (seq, reason) = report
            .first_break
            .as_ref()
            .map_or((0, "unknown".to_owned()), |b| (b.seq, b.reason.to_string()));
        return Err(BundleError::ChainBroken { seq, reason });
    }
    let mut events = Vec::new();
    let mut next = 1u64;
    loop {
        let page = store
            .read_range(next, 1_000)
            .map_err(|error| BundleError::Store(error.to_string()))?;
        if page.is_empty() {
            break;
        }
        next = page
            .last()
            .map_or(next, |event| event.seq.saturating_add(1));
        for event in page {
            events.push(stored_event_json(
                event.seq,
                &event.prev_hash,
                &event.hash,
                &event.entry,
            ));
        }
    }
    let event_count = u64::try_from(events.len()).unwrap_or(u64::MAX);
    if event_count != report.head.seq {
        return Err(BundleError::Invalid(format!(
            "log reported head seq {} but exported {event_count} events",
            report.head.seq
        )));
    }
    let content = content_json(
        exported_at_ms,
        event_count,
        report.head.seq,
        &report.head.hash_hex(),
        &events,
    );
    let payload = to_canonical_json(&content)
        .map_err(|error| BundleError::Invalid(format!("payload is not canonical: {error}")))?;
    let payload_bytes = payload.into_bytes();
    let signature = blake3::keyed_hash(key, &payload_bytes);
    let payload_hash = blake3::hash(&payload_bytes);
    Ok(json!({
        "schema": AUDIT_BUNDLE_SCHEMA,
        "exportedAtMs": exported_at_ms,
        "eventCount": event_count,
        "head": {
            "seq": report.head.seq,
            "hash": report.head.hash_hex(),
        },
        "events": events,
        "manifest": {
            "algorithm": AUDIT_SIGNATURE_ALGORITHM,
            "payloadHash": payload_hash.to_hex().to_string(),
            "keyId": blake3::hash(key).to_hex().to_string()[..16],
        },
        "signature": signature.to_hex().to_string(),
    }))
}

fn stored_event_json(
    seq: u64,
    prev_hash: &[u8; 32],
    hash: &[u8; 32],
    entry: &LedgerEntry,
) -> Value {
    json!({
        "seq": seq,
        "prevHash": hex32(prev_hash),
        "hash": hex32(hash),
        "entry": serde_json::to_value(entry).unwrap_or(Value::Null),
    })
}

fn hex32(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

fn content_json(
    exported_at_ms: i64,
    event_count: u64,
    head_seq: u64,
    head_hash: &str,
    events: &[Value],
) -> Value {
    json!({
        "schema": AUDIT_BUNDLE_SCHEMA,
        "exportedAtMs": exported_at_ms,
        "eventCount": event_count,
        "head": { "seq": head_seq, "hash": head_hash },
        "events": events,
    })
}

/// Verify an audit bundle's shape, manifest hash and signature.
///
/// # Errors
///
/// Returns [`BundleError::Invalid`] with a reason when anything disagrees, or
/// [`BundleError::BadKey`] for a malformed key.
pub fn verify_audit_bundle(bundle: &Value, key: &[u8; 32]) -> Result<(), BundleError> {
    let object = bundle
        .as_object()
        .ok_or_else(|| BundleError::Invalid("bundle must be a JSON object".to_owned()))?;
    let schema = object
        .get("schema")
        .and_then(Value::as_str)
        .ok_or_else(|| BundleError::Invalid("missing schema".to_owned()))?;
    if schema != AUDIT_BUNDLE_SCHEMA {
        return Err(BundleError::Invalid(format!(
            "unexpected schema {schema:?}"
        )));
    }
    let exported_at_ms = object
        .get("exportedAtMs")
        .and_then(Value::as_i64)
        .ok_or_else(|| BundleError::Invalid("missing exportedAtMs".to_owned()))?;
    let event_count = object
        .get("eventCount")
        .and_then(Value::as_u64)
        .ok_or_else(|| BundleError::Invalid("missing eventCount".to_owned()))?;
    let head = object
        .get("head")
        .and_then(Value::as_object)
        .ok_or_else(|| BundleError::Invalid("missing head".to_owned()))?;
    let head_seq = head
        .get("seq")
        .and_then(Value::as_u64)
        .ok_or_else(|| BundleError::Invalid("missing head.seq".to_owned()))?;
    let head_hash = head
        .get("hash")
        .and_then(Value::as_str)
        .ok_or_else(|| BundleError::Invalid("missing head.hash".to_owned()))?;
    let events = object
        .get("events")
        .and_then(Value::as_array)
        .ok_or_else(|| BundleError::Invalid("missing events".to_owned()))?;
    if event_count != events.len() as u64 || head_seq != event_count {
        return Err(BundleError::Invalid(
            "eventCount, events length and head.seq disagree".to_owned(),
        ));
    }
    let content = content_json(exported_at_ms, event_count, head_seq, head_hash, events);
    let payload = to_canonical_json(&content)
        .map_err(|error| BundleError::Invalid(format!("payload is not canonical: {error}")))?;
    let payload_bytes = payload.into_bytes();
    let manifest = object
        .get("manifest")
        .and_then(Value::as_object)
        .ok_or_else(|| BundleError::Invalid("missing manifest".to_owned()))?;
    let algorithm = manifest
        .get("algorithm")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if algorithm != AUDIT_SIGNATURE_ALGORITHM {
        return Err(BundleError::Invalid(format!(
            "unsupported signature algorithm {algorithm:?}"
        )));
    }
    let expected_hash = blake3::hash(&payload_bytes).to_hex().to_string();
    if manifest.get("payloadHash").and_then(Value::as_str) != Some(expected_hash.as_str()) {
        return Err(BundleError::Invalid(
            "manifest payloadHash does not match content".to_owned(),
        ));
    }
    let expected_key_id = blake3::hash(key).to_hex().to_string();
    let key_id = manifest
        .get("keyId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if key_id != &expected_key_id[..16] {
        return Err(BundleError::Invalid(
            "bundle was signed with another key".to_owned(),
        ));
    }
    let signature_hex = object
        .get("signature")
        .and_then(Value::as_str)
        .ok_or_else(|| BundleError::Invalid("missing signature".to_owned()))?;
    let signature_bytes = parse_hex32(signature_hex)
        .ok_or_else(|| BundleError::Invalid("signature is not 64 hex characters".to_owned()))?;
    let expected_signature = blake3::keyed_hash(key, &payload_bytes);
    if signature_bytes != *expected_signature.as_bytes() {
        return Err(BundleError::Invalid(
            "signature does not verify for this content and key".to_owned(),
        ));
    }
    Ok(())
}

fn parse_hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}
