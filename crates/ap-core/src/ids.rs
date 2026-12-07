//! ULID-backed identifier newtypes.
//!
//! Every entity identifier is a [`Ulid`]: a 128-bit value made of a 48-bit
//! millisecond timestamp and 80 random bits. ULIDs sort lexicographically in
//! creation order, which makes them good primary keys for the event store and
//! audit chain.
//!
//! `ap-core` never reads the system clock. Callers generate an identifier with
//! [`OrderId::from_timestamp`] or [`OrderId::from_parts`], supplying the timestamp
//! from a [`crate::clock::Clock`] and the random bits from their own source, or by
//! wrapping an existing [`Ulid`]. All identifier types share the same API.
//!
//! The wire format is a plain 26-character `Crockford` base32 string; serde is
//! transparent.

use std::{fmt, str::FromStr};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use crate::error::CoreError;

/// Largest timestamp representable in a ULID's 48-bit time field, in milliseconds.
pub const MAX_TIMESTAMP_MS: u64 = (1 << Ulid::TIME_BITS) - 1;

/// Largest random value representable in a ULID's 80-bit random field.
pub const MAX_RANDOM: u128 = (1 << Ulid::RAND_BITS) - 1;

macro_rules! define_id {
    (
        $(#[$meta:meta])*
        $name:ident,
        $label:literal
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Ulid);

        impl $name {
            /// Wraps an existing [`Ulid`].
            #[must_use]
            pub const fn from_ulid(ulid: Ulid) -> Self {
                Self(ulid)
            }

            /// Builds an identifier from a millisecond timestamp and 80 random bits.
            ///
            /// # Errors
            ///
            /// Returns [`CoreError::InvalidId`] when `timestamp_ms` does not fit in
            /// 48 bits or `random` does not fit in 80 bits. Out-of-range inputs are
            /// rejected instead of being silently truncated.
            pub fn from_parts(timestamp_ms: u64, random: u128) -> Result<Self, CoreError> {
                if timestamp_ms > MAX_TIMESTAMP_MS {
                    return Err(CoreError::InvalidId {
                        kind: $label,
                        value: timestamp_ms.to_string(),
                        reason: "timestamp does not fit in 48 bits",
                    });
                }
                if random > MAX_RANDOM {
                    return Err(CoreError::InvalidId {
                        kind: $label,
                        value: random.to_string(),
                        reason: "random bits do not fit in 80 bits",
                    });
                }
                Ok(Self(Ulid::from_parts(timestamp_ms, random)))
            }

            /// Builds an identifier from an instant and 80 random bits.
            ///
            /// The instant is truncated to whole milliseconds. Use a clock to obtain
            /// `timestamp` so tests stay deterministic.
            ///
            /// # Errors
            ///
            /// Returns [`CoreError::InvalidId`] when `timestamp` precedes the Unix
            /// epoch or does not fit in 48 bits.
            pub fn from_timestamp(timestamp: Timestamp, random: u128) -> Result<Self, CoreError> {
                let millis = timestamp.as_millisecond();
                let timestamp_ms = u64::try_from(millis).map_err(|_| CoreError::InvalidId {
                    kind: $label,
                    value: millis.to_string(),
                    reason: "timestamp precedes the Unix epoch",
                })?;
                Self::from_parts(timestamp_ms, random)
            }

            /// Builds an identifier from its 16 big-endian bytes.
            #[must_use]
            pub const fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(Ulid::from_bytes(bytes))
            }

            /// The wrapped [`Ulid`].
            #[must_use]
            pub const fn as_ulid(&self) -> Ulid {
                self.0
            }

            /// The 48-bit millisecond timestamp.
            #[must_use]
            pub const fn timestamp_ms(&self) -> u64 {
                self.0.timestamp_ms()
            }

            /// The 80-bit random component.
            #[must_use]
            pub const fn random(&self) -> u128 {
                self.0.random()
            }

            /// The 16 big-endian bytes.
            #[must_use]
            pub const fn to_bytes(&self) -> [u8; 16] {
                self.0.to_bytes()
            }
        }

        impl From<Ulid> for $name {
            fn from(ulid: Ulid) -> Self {
                Self(ulid)
            }
        }

        impl From<$name> for Ulid {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl TryFrom<&str> for $name {
            type Error = CoreError;

            /// Parses the 26-character `Crockford` base32 form.
            ///
            /// # Errors
            ///
            /// Returns [`CoreError::InvalidId`] when `raw` is not a valid ULID.
            fn try_from(raw: &str) -> Result<Self, Self::Error> {
                Ulid::from_string(raw).map(Self).map_err(|_| CoreError::InvalidId {
                    kind: $label,
                    value: raw.to_owned(),
                    reason: "not a 26-character Crockford base32 ULID",
                })
            }
        }

        impl FromStr for $name {
            type Err = CoreError;

            fn from_str(raw: &str) -> Result<Self, Self::Err> {
                Self::try_from(raw)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }
    };
}

define_id!(
    /// Identifier for an order.
    OrderId,
    "order"
);
define_id!(
    /// Identifier for an order intent (a request that may become one or more orders).
    IntentId,
    "intent"
);
define_id!(
    /// Identifier for a trading bot.
    BotId,
    "bot"
);
define_id!(
    /// Identifier for an AI agent.
    AgentId,
    "agent"
);
define_id!(
    /// Identifier for an MCP or API client.
    ClientId,
    "client"
);
define_id!(
    /// Identifier for a WASM plugin.
    PluginId,
    "plugin"
);
define_id!(
    /// Identifier for an alert rule.
    AlertRuleId,
    "alert rule"
);
define_id!(
    /// Identifier for a fill.
    FillId,
    "fill"
);
define_id!(
    /// Identifier for a position.
    PositionId,
    "position"
);
define_id!(
    /// Identifier for an audit entry.
    AuditId,
    "audit"
);
define_id!(
    /// Identifier for a trading account (the owner of a ledger and its epochs).
    AccountId,
    "account"
);
define_id!(
    /// Identifier that groups the ledger events caused by one request.
    CorrelationId,
    "correlation"
);

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    const SAMPLE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

    #[test]
    fn parses_and_displays_the_canonical_form() {
        let id: OrderId = SAMPLE.parse().expect("valid ULID");

        assert_eq!(id.to_string(), SAMPLE);
        assert_eq!(format!("{id:?}"), format!("OrderId({SAMPLE})"));
    }

    #[test]
    fn rejects_malformed_ids_with_a_typed_error() {
        match "BOT-AB12".parse::<BotId>() {
            Err(CoreError::InvalidId { kind, value, .. }) => {
                assert_eq!(kind, "bot");
                assert_eq!(value, "BOT-AB12");
            }
            other => panic!("expected InvalidId, got {other:?}"),
        }
    }

    #[test]
    fn different_id_types_do_not_mix() {
        let order: OrderId = SAMPLE.parse().expect("valid ULID");
        let fill = FillId::from_ulid(order.as_ulid());

        assert_eq!(fill.to_string(), order.to_string());
        assert_eq!(Ulid::from(order), fill.as_ulid());
    }

    #[test]
    fn same_timestamp_orders_by_random_bits() {
        let low = OrderId::from_parts(1_700_000_000_000, 1).expect("in range");
        let high = OrderId::from_parts(1_700_000_000_000, 2).expect("in range");

        assert!(low < high);
    }

    #[test]
    fn later_timestamp_orders_after_earlier_one() {
        let earlier = OrderId::from_parts(1_700_000_000_000, MAX_RANDOM).expect("in range");
        let later = OrderId::from_parts(1_700_000_000_001, 0).expect("in range");

        assert!(earlier < later);
    }

    #[test]
    fn from_parts_round_trips_its_components() {
        let id = PositionId::from_parts(1_700_000_000_123, 0x1234_5678_9abc).expect("in range");

        assert_eq!(id.timestamp_ms(), 1_700_000_000_123);
        assert_eq!(id.random(), 0x1234_5678_9abc);
        assert_eq!(PositionId::from_bytes(id.to_bytes()), id);
    }

    #[test]
    fn from_parts_rejects_out_of_range_components() {
        assert!(matches!(
            OrderId::from_parts(MAX_TIMESTAMP_MS + 1, 0),
            Err(CoreError::InvalidId { .. })
        ));
        assert!(matches!(
            OrderId::from_parts(0, MAX_RANDOM + 1),
            Err(CoreError::InvalidId { .. })
        ));
    }

    #[test]
    fn from_timestamp_rejects_pre_epoch_instants() {
        let before_epoch = Timestamp::from_millisecond(-1).expect("representable");

        assert!(matches!(
            OrderId::from_timestamp(before_epoch, 0),
            Err(CoreError::InvalidId { .. })
        ));
    }

    #[test]
    fn from_timestamp_uses_the_supplied_instant() {
        let instant = Timestamp::from_millisecond(1_700_000_000_000).expect("representable");
        let id = AuditId::from_timestamp(instant, 7).expect("in range");

        assert_eq!(id.timestamp_ms(), 1_700_000_000_000);
        assert_eq!(id.random(), 7);
    }

    #[test]
    fn serde_is_transparent_as_a_string() {
        let id: IntentId = SAMPLE.parse().expect("valid ULID");
        let json = serde_json::to_string(&id).expect("serializes");

        assert_eq!(json, format!("\"{SAMPLE}\""));
        let back: IntentId = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, id);
    }

    #[test]
    fn nil_ulid_is_valid_and_starts_at_the_epoch() {
        let id: ClientId = "00000000000000000000000000".parse().expect("nil ULID");

        assert_eq!(id.timestamp_ms(), 0);
        assert_eq!(id.random(), 0);
    }
}
