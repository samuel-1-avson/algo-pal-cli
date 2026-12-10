//! Wire vocabulary for the Kraken WebSocket v2 adapter.
//!
//! Channel sets and their subscribe semantics, the reconnect policy and its
//! attempt counter, the outcome of one parsed frame, and the number-preserving
//! JSON reader every frame is decoded with. Nothing here owns a socket or
//! performs I/O: this module defines what a message *is*.

use std::fmt;
use std::time::Duration;

use crate::source::DataError;
use crate::symbols::kraken_pair_for_symbol;
use crate::types::MarketEvent;

/// Public WebSocket v2 endpoint of Kraken Spot.
pub const KRAKEN_WS_PUBLIC: &str = "wss://ws.kraken.com/v2";

/// Default `book` depth: the top 10 levels per side.
///
/// The checksum is always computed over the top 10 levels regardless of this
/// value; the depth only controls how many levels the venue pushes and keeps.
pub const WS_BOOK_DEPTH: usize = 10;

/// No-message deadline after the first subscription.
///
/// The venue sends `heartbeat` roughly once a second, so 5 s of silence is a
/// dead socket (P2-venues §2.4).
pub const WS_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);

/// `book` depths the venue accepts; only one depth per symbol may be subscribed.
const BOOK_DEPTHS: [usize; 5] = [10, 25, 100, 500, 1000];

/// Cap on how much of a transport error is carried into [`DataError`].
const MAX_ERROR_SNIPPET_CHARS: usize = 200;

/// One Kraken WebSocket v2 market-data channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WsChannel {
    /// `ticker`: best bid/ask, last trade, and their sizes, pushed on trades.
    Ticker,
    /// `book`: L2 snapshots and updates for the top `depth` levels per side.
    Book {
        /// Levels per side the venue pushes; one of 10, 25, 100, 500, 1000.
        depth: usize,
    },
    /// `trade`: every executed print, with the aggressor side and trade id.
    Trade,
}

/// The channel family, without its parameters.
///
/// Used to keep [`WsChannels`] free of duplicates: the venue allows exactly one
/// `book` depth per symbol, so adding a book channel replaces the previous one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChannelKind {
    /// See [`WsChannel::Ticker`].
    Ticker,
    /// See [`WsChannel::Book`].
    Book,
    /// See [`WsChannel::Trade`].
    Trade,
}

impl WsChannel {
    /// The venue channel name, as it appears in the frame and in logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ticker => "ticker",
            Self::Book { .. } => "book",
            Self::Trade => "trade",
        }
    }

    /// The channel family, dropping the depth.
    #[must_use]
    pub const fn kind(self) -> ChannelKind {
        match self {
            Self::Ticker => ChannelKind::Ticker,
            Self::Book { .. } => ChannelKind::Book,
            Self::Trade => ChannelKind::Trade,
        }
    }

    /// The configured book depth, or `None` for a non-book channel.
    #[must_use]
    pub const fn depth(self) -> Option<usize> {
        match self {
            Self::Book { depth } => Some(depth),
            _ => None,
        }
    }
}

impl fmt::Display for WsChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The set of channels a [`crate::kraken::ws::KrakenWs`] subscribes to.
///
/// [`WsChannels::defaults`] is `ticker` + `book` (depth 10) + `trade`, which is
/// what the engine wants for live quotes and paper fills. Insertion order is
/// preserved and the set is duplicate-free by channel family, so the subscribe
/// frames are deterministic and a test can assert them byte for byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsChannels {
    channels: Vec<WsChannel>,
}

impl WsChannels {
    /// An empty set. [`KrakenWs::subscribe`] rejects it.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            channels: Vec::new(),
        }
    }

    /// `ticker` + `book` (depth [`WS_BOOK_DEPTH`]) + `trade`.
    #[must_use]
    pub fn defaults() -> Self {
        Self::empty()
            .with(WsChannel::Ticker)
            .with(WsChannel::Book {
                depth: WS_BOOK_DEPTH,
            })
            .with(WsChannel::Trade)
    }

    /// Adds `channel`, replacing any channel of the same family.
    ///
    /// A second `book` channel therefore changes the depth instead of asking the
    /// venue for an illegal second depth on the same symbol.
    #[must_use]
    pub fn with(mut self, channel: WsChannel) -> Self {
        self.channels
            .retain(|present| present.kind() != channel.kind());
        self.channels.push(channel);
        self
    }

    /// Removes the channel of `channel`'s family, if present.
    #[must_use]
    pub fn without(mut self, channel: WsChannel) -> Self {
        self.channels
            .retain(|present| present.kind() != channel.kind());
        self
    }

    /// Whether a channel of `channel`'s family is configured.
    #[must_use]
    pub fn contains(&self, channel: WsChannel) -> bool {
        self.has(channel.kind())
    }

    /// Whether a channel of `kind` is configured.
    #[must_use]
    pub fn has(&self, kind: ChannelKind) -> bool {
        self.channels.iter().any(|channel| channel.kind() == kind)
    }

    /// The configured book depth, or `None` when no book channel is configured.
    #[must_use]
    pub fn book_depth(&self) -> Option<usize> {
        self.channels.iter().find_map(|channel| channel.depth())
    }

    /// Number of configured channels.
    #[must_use]
    pub fn len(&self) -> usize {
        self.channels.len()
    }

    /// Whether no channel is configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    /// Iterates the configured channels in insertion order.
    pub fn iter(&self) -> std::slice::Iter<'_, WsChannel> {
        self.channels.iter()
    }
}

impl Default for WsChannels {
    fn default() -> Self {
        Self::defaults()
    }
}

impl<'a> IntoIterator for &'a WsChannels {
    type Item = &'a WsChannel;
    type IntoIter = std::slice::Iter<'a, WsChannel>;

    fn into_iter(self) -> Self::IntoIter {
        self.channels.iter()
    }
}

/// Exponential backoff with bounded jitter for reconnect attempts.
///
/// The policy is data, not behaviour: [`ReconnectPolicy::next_delay`] is pure and
/// deterministic in `(attempt, entropy)`, so tests pin every bound without a
/// clock. [`Backoff`] adds the attempt counter and the reset rule.
///
/// The delay for attempt `n` is `base * 2^n`, capped at `max`, then scaled by
/// `1 - jitter_ratio + jitter_ratio * entropy`. With the default
/// `jitter_ratio = 0.5` a delay lands in `[raw/2, raw]`: jitter spreads reconnect
/// storms without ever producing a zero delay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReconnectPolicy {
    /// Delay for attempt 0.
    pub base: Duration,
    /// Upper bound on any delay.
    pub max: Duration,
    /// Fraction of the delay that may be removed by jitter, in `0..=1`.
    pub jitter_ratio: f64,
}

impl ReconnectPolicy {
    /// Creates a policy, clamping impossible values instead of panicking.
    ///
    /// `base` is at least 1 ms, `max` is at least `base`, and `jitter_ratio` is
    /// clamped to `0..=1` (`NaN` becomes `0`).
    #[must_use]
    pub fn new(base: Duration, max: Duration, jitter_ratio: f64) -> Self {
        let base = clamp_base(base);
        Self {
            base,
            max: max.max(base),
            jitter_ratio: clamp_ratio(jitter_ratio),
        }
    }

    /// The delay before reconnect attempt `attempt` (0-based), given `entropy` in
    /// `0..=1`.
    ///
    /// `entropy` outside the range is clamped; a non-finite value is treated as
    /// `0`. The result is always at least 1 ms and never above `max`.
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )] // every value is bounded by `max`, whose millisecond count fits a u64
    pub fn next_delay(&self, attempt: u32, entropy: f64) -> Duration {
        let base = clamp_base(self.base);
        let max = self.max.max(base);
        let base_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX).max(1);
        let max_ms = u64::try_from(max.as_millis())
            .unwrap_or(u64::MAX)
            .max(base_ms);

        let raw_ms = base_ms
            .saturating_mul(1u64.checked_shl(attempt.min(63)).unwrap_or(u64::MAX))
            .min(max_ms);

        let ratio = clamp_ratio(self.jitter_ratio);
        let entropy = if entropy.is_finite() {
            entropy.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let lowest = raw_ms as f64 * (1.0 - ratio);
        let jittered = lowest + (raw_ms as f64 - lowest) * entropy;
        Duration::from_millis((jittered.round() as u64).max(1))
    }
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self::new(Duration::from_millis(500), Duration::from_secs(30), 0.5)
    }
}

/// The reconnect attempt counter and its reset rule.
///
/// [`Backoff::next_delay`] returns the delay for the current attempt and then
/// advances. [`Backoff::reset`] is called once a session has delivered data, so
/// the next disconnect starts again at `base`.
#[derive(Debug, Clone)]
pub struct Backoff {
    policy: ReconnectPolicy,
    attempt: u32,
}

impl Backoff {
    /// Starts at attempt 0.
    #[must_use]
    pub fn new(policy: ReconnectPolicy) -> Self {
        Self { policy, attempt: 0 }
    }

    /// The attempt index the next delay is computed for.
    #[must_use]
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// Returns the delay for the current attempt and advances the counter.
    pub fn next_delay(&mut self, entropy: f64) -> Duration {
        let delay = self.policy.next_delay(self.attempt, entropy);
        self.attempt = self.attempt.saturating_add(1);
        delay
    }

    /// Resets to attempt 0 after a session that delivered data.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// What one parsed frame produced.
#[derive(Debug, Default)]
pub struct ParseOutcome {
    /// Events to publish, in venue order.
    pub events: Vec<MarketEvent>,
    /// Symbols whose local book was discarded because its checksum failed; the
    /// session must unsubscribe and resubscribe them for a fresh snapshot.
    pub resubscribe: Vec<String>,
}

impl ParseOutcome {
    /// An outcome carrying only events.
    pub(super) fn events(events: Vec<MarketEvent>) -> Self {
        Self {
            events,
            resubscribe: Vec::new(),
        }
    }
}

/// The WebSocket v2 symbol for an internal symbol.
///
/// Kraken v2 switched from `XBT` to `BTC` and uses the slash form, which is
/// exactly the registry symbol; the lookup is the explicit table, never a string
/// transformation. The returned value is re-inserted into the parser's map, so a
/// venue payload can only ever match a symbol the caller asked for.
pub(super) fn ws_symbol_for_symbol(symbol: &str) -> Result<&'static str, DataError> {
    kraken_pair_for_symbol(symbol).map(|pair| pair.symbol)
}

/// Rejects a book depth the venue does not offer.
pub(super) fn validate_book_depth(depth: usize) -> Result<(), DataError> {
    if BOOK_DEPTHS.contains(&depth) {
        return Ok(());
    }
    Err(DataError::InvalidRequest {
        field: "depth",
        reason: format!("Kraken book depth must be one of {BOOK_DEPTHS:?}, got {depth}"),
    })
}

/// A JSON value decoded without ever converting a number to a binary float.
///
/// `serde_json` decodes JSON numbers into `f64`, which loses the trailing zeros
/// (`0.00006000` becomes `0.00006`). Kraken's book checksum is defined over the
/// digits the venue wrote, so the book channel cannot be decoded that way, and
/// prices must not travel through `f64` anyway (golden rule 3). This tree keeps
/// every number as its literal text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RawValue {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number, exactly as the venue wrote it.
    Number(String),
    /// A string, with escapes decoded.
    Text(String),
    /// An array.
    Array(Vec<Self>),
    /// An object; duplicate keys are kept in order and the first one wins.
    Object(Vec<(String, Self)>),
}

impl RawValue {
    /// The value of `key` when this is an object.
    pub(super) fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(fields) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// This value's text, when it is a string.
    pub(super) fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    /// This value's literal text, when it is a number.
    pub(super) fn as_number(&self) -> Option<&str> {
        match self {
            Self::Number(text) => Some(text),
            _ => None,
        }
    }

    /// This value's items, when it is an array.
    pub(super) fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    /// This value's boolean, when it is one.
    pub(super) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// The JSON kind, for error messages that must not echo a whole payload.
    pub(super) const fn kind(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::Text(_) => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
        }
    }
}

/// Hard cap on JSON nesting in one websocket frame.
///
/// A frame deeper than this is rejected with [`DataError::Protocol`] instead of
/// recursing until the stack overflows.
const MAX_JSON_DEPTH: usize = 64;

/// A recursive-descent JSON reader that preserves number text.
pub(super) struct RawReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> RawReader<'a> {
    /// Starts at the beginning of `text`.
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    /// Parses exactly one JSON value and rejects trailing content.
    pub(super) fn parse_frame(mut self) -> Result<RawValue, DataError> {
        let value = self.parse_value(0)?;
        self.skip_whitespace();
        if self.pos != self.bytes.len() {
            return Err(protocol(format!(
                "websocket frame has {} trailing bytes",
                self.bytes.len() - self.pos
            )));
        }
        Ok(value)
    }

    /// Skips ASCII whitespace.
    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    /// The byte at the cursor, without consuming it.
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// Consumes and returns the byte at the cursor.
    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    /// Consumes `expected`, or fails.
    fn expect(&mut self, expected: u8) -> Result<(), DataError> {
        self.skip_whitespace();
        match self.bump() {
            Some(byte) if byte == expected => Ok(()),
            Some(byte) => Err(protocol(format!(
                "expected {:?} in a websocket frame, found {:?}",
                char::from(expected),
                char::from(byte)
            ))),
            None => Err(protocol(format!(
                "websocket frame ended before {:?}",
                char::from(expected)
            ))),
        }
    }

    /// Parses one JSON value at `depth`.
    ///
    /// The depth is checked at entry, before any recursion, so a payload nested
    /// thousands of levels deep fails without growing the stack past the cap.
    fn parse_value(&mut self, depth: usize) -> Result<RawValue, DataError> {
        if depth > MAX_JSON_DEPTH {
            return Err(protocol(format!(
                "websocket frame exceeds the maximum JSON nesting depth of {MAX_JSON_DEPTH}"
            )));
        }
        self.skip_whitespace();
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => Ok(RawValue::Text(self.parse_text()?)),
            Some(b't') => {
                self.expect_keyword(b"true")?;
                Ok(RawValue::Bool(true))
            }
            Some(b'f') => {
                self.expect_keyword(b"false")?;
                Ok(RawValue::Bool(false))
            }
            Some(b'n') => {
                self.expect_keyword(b"null")?;
                Ok(RawValue::Null)
            }
            Some(b'-' | b'0'..=b'9') => Ok(RawValue::Number(self.parse_number()?)),
            Some(byte) => Err(protocol(format!(
                "unexpected {:?} in a websocket frame",
                char::from(byte)
            ))),
            None => Err(protocol("websocket frame ended before a value")),
        }
    }

    /// Parses `{...}` at `depth`.
    fn parse_object(&mut self, depth: usize) -> Result<RawValue, DataError> {
        self.expect(b'{')?;
        let mut fields = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(RawValue::Object(fields));
        }
        loop {
            self.skip_whitespace();
            let name = self.parse_text()?;
            self.expect(b':')?;
            let value = self.parse_value(depth + 1)?;
            fields.push((name, value));
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => {}
                Some(b'}') => return Ok(RawValue::Object(fields)),
                Some(byte) => {
                    return Err(protocol(format!(
                        "unexpected {:?} in a websocket object",
                        char::from(byte)
                    )));
                }
                None => return Err(protocol("websocket object ended early")),
            }
        }
    }

    /// Parses `[...]` at `depth`.
    fn parse_array(&mut self, depth: usize) -> Result<RawValue, DataError> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(RawValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth + 1)?);
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => {}
                Some(b']') => return Ok(RawValue::Array(items)),
                Some(byte) => {
                    return Err(protocol(format!(
                        "unexpected {:?} in a websocket array",
                        char::from(byte)
                    )));
                }
                None => return Err(protocol("websocket array ended early")),
            }
        }
    }

    /// Parses a string literal, decoding escapes but never a number.
    fn parse_text(&mut self) -> Result<String, DataError> {
        self.expect(b'"')?;
        let mut bytes = Vec::new();
        loop {
            let Some(byte) = self.bump() else {
                return Err(protocol("websocket string ended early"));
            };
            match byte {
                b'"' => {
                    return String::from_utf8(bytes)
                        .map_err(|_| protocol("websocket string is not valid UTF-8"));
                }
                b'\\' => self.parse_escape(&mut bytes)?,
                byte if byte < 0x20 => {
                    return Err(protocol("websocket string contains a control byte"));
                }
                byte => bytes.push(byte),
            }
        }
    }

    /// Decodes one backslash escape into `bytes`.
    fn parse_escape(&mut self, bytes: &mut Vec<u8>) -> Result<(), DataError> {
        let Some(escape) = self.bump() else {
            return Err(protocol("websocket string escape ended early"));
        };
        match escape {
            b'"' => bytes.push(b'"'),
            b'\\' => bytes.push(b'\\'),
            b'/' => bytes.push(b'/'),
            b'b' => bytes.push(0x08),
            b'f' => bytes.push(0x0c),
            b'n' => bytes.push(b'\n'),
            b'r' => bytes.push(b'\r'),
            b't' => bytes.push(b'\t'),
            b'u' => {
                let code = self.parse_hex4()?;
                let character = char::from_u32(code).ok_or_else(|| {
                    protocol("websocket string escape is not a Unicode scalar value")
                })?;
                let mut buffer = [0u8; 4];
                bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            }
            other => {
                return Err(protocol(format!(
                    "unsupported websocket string escape {:?}",
                    char::from(other)
                )));
            }
        }
        Ok(())
    }

    /// Parses the four hex digits of a `\uXXXX` escape.
    fn parse_hex4(&mut self) -> Result<u32, DataError> {
        let mut code = 0u32;
        for _ in 0..4 {
            let Some(byte) = self.bump() else {
                return Err(protocol("websocket unicode escape ended early"));
            };
            let digit = char::from(byte)
                .to_digit(16)
                .ok_or_else(|| protocol("websocket unicode escape is not hexadecimal"))?;
            code = code * 16 + digit;
        }
        Ok(code)
    }

    /// Parses a number literal and returns it verbatim.
    fn parse_number(&mut self) -> Result<String, DataError> {
        let start = self.pos;
        while matches!(
            self.peek(),
            Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        ) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(protocol("websocket number has no digits"));
        }
        let bytes = self
            .bytes
            .get(start..self.pos)
            .ok_or_else(|| protocol("websocket number is out of bounds"))?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| protocol("websocket number is not valid UTF-8"))
    }

    /// Consumes a literal keyword such as `true`.
    fn expect_keyword(&mut self, keyword: &[u8]) -> Result<(), DataError> {
        for expected in keyword {
            match self.bump() {
                Some(byte) if byte == *expected => {}
                Some(byte) => {
                    return Err(protocol(format!(
                        "expected {:?} in a websocket keyword, found {:?}",
                        char::from(*expected),
                        char::from(byte)
                    )));
                }
                None => return Err(protocol("websocket keyword ended early")),
            }
        }
        Ok(())
    }
}

/// Builds a protocol error.
pub(super) fn protocol(message: impl Into<String>) -> DataError {
    DataError::Protocol {
        message: message.into(),
    }
}

/// Collapses a message into a single bounded, control-free line.
pub(super) fn sanitize(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut characters = collapsed.chars();
    let head: String = characters
        .by_ref()
        .take(MAX_ERROR_SNIPPET_CHARS)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    if head.is_empty() {
        return "<no detail>".to_owned();
    }
    if characters.next().is_some() {
        return format!("{head}…");
    }
    head
}

/// Clamps a base delay to at least one millisecond.
fn clamp_base(base: Duration) -> Duration {
    base.max(Duration::from_millis(1))
}

/// Clamps a jitter ratio into `0..=1`, mapping `NaN` to `0`.
fn clamp_ratio(ratio: f64) -> f64 {
    if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn rejects_a_payload_nested_far_past_the_depth_cap() {
        // 10,000 levels: without a depth guard this overflows the stack.
        let payload = format!("{}1{}", "[".repeat(10_000), "]".repeat(10_000));
        let error = RawReader::new(&payload)
            .parse_frame()
            .expect_err("deep nesting must be rejected");

        assert!(matches!(error, DataError::Protocol { .. }));
        assert!(
            error.to_string().contains("nesting depth"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn accepts_nesting_at_the_cap_and_rejects_one_level_past_it() {
        let at_cap = format!(
            "{}1{}",
            "[".repeat(MAX_JSON_DEPTH),
            "]".repeat(MAX_JSON_DEPTH)
        );
        assert!(RawReader::new(&at_cap).parse_frame().is_ok());

        let over = format!(
            "{}1{}",
            "[".repeat(MAX_JSON_DEPTH + 1),
            "]".repeat(MAX_JSON_DEPTH + 1)
        );
        assert!(RawReader::new(&over).parse_frame().is_err());
    }
}
