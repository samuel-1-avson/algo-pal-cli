//! Venue data adapters, normalization, bar building, quality, and history.
//!
//! Phase 2 starts with the contract every adapter shares: normalized record types
//! in [`types`] and the object-safe [`MarketDataSource`] trait in [`source`].
//! Adapters (`hyperliquid`, `kraken`, `fx`, `yahoo`) land in later tasks and must
//! convert venue payloads into these types at the crate boundary.
//!
//! The invariants are enforced by construction:
//!
//! - Money and quantities are exact [`ap_core::Price`]/[`ap_core::Qty`] values,
//!   never `f64`.
//! - Instants are `jiff::Timestamp` values and serialize as Unix milliseconds.
//! - A bar is published only when closed; the caller supplies "now".
//! - Venue and protocol errors are typed [`DataError`]s that carry no secrets.

#![warn(missing_docs)]

pub mod bar_builder;
pub mod coinbase;
pub mod coinbase_ws;
pub mod failover;
pub mod families;
pub mod fx;
pub mod history;
pub mod hyperliquid;
pub mod kraken;
pub mod macro_calendar;
pub mod pacing;
pub mod quality;
pub mod session;
pub mod source;
pub mod symbols;
pub mod tables;
pub mod tape;
pub mod types;

#[cfg(feature = "unofficial-sources")]
pub mod yahoo;

/// Fuzz-only parser entrypoints behind the off-by-default `fuzz-parsers` feature.
#[cfg(feature = "fuzz-parsers")]
pub mod fuzz_parsers;

pub use bar_builder::{BarBuilder, BarBuilderConfig, build_bars};
pub use coinbase::{COINBASE_EXCHANGE, COINBASE_PRODUCTS, CoinbaseRest, MAX_COINBASE_PAGES};
pub use failover::{ChainMember, FailoverPolicy, FailoverSource, FailoverState, SwitchReason};
pub use families::{FamilyError, InstrumentFamily, family_for, resolve_chain_family};
pub use fx::{FxCache, FxClient, FxProvider, FxRate, FxSnapshot, FxStatus, convert};
pub use history::{
    BarSource, CompactionOptions, CompactionReport, DEFAULT_COMPACT_MIN_AGE,
    DEFAULT_SQL_MAX_MEMORY_MB, DEFAULT_SQL_MAX_ROWS, DEFAULT_SQL_THREADS, DEFAULT_SQL_TIMEOUT_MS,
    HistoryError, HistoryQuery, HistorySeries, HistoryStore, MAX_BACKFILL_PAGES, MAX_SQL_ROWS,
    PageEnd, SqlLimits, SqlTable, StoredOpen, backfill_paged, validate_read_only_sql,
};
pub use hyperliquid::{AssetContext, HYPERLIQUID_MAINNET, HYPERLIQUID_TESTNET, HyperliquidRest};
pub use kraken::{KRAKEN_PUBLIC, KrakenRest};
pub use macro_calendar::{
    BlackoutWindow, Country, MacroCalendar, MacroCalendarError, MacroEvent, MacroImpact,
    MacroSource, OVERRIDES_SCHEMA_VERSION, blackout_windows, import_ics_file, import_ics_str,
    load_overrides_file, load_overrides_str,
};
pub use pacing::RatePolicy;
pub use quality::{QualityConfig, QualityConfigError, QualityMonitor};
pub use session::{
    ClosureKind, DataExpectation, EarlyClose, SessionCalendar, SessionCalendarError, SessionId,
    SessionPhase, SessionWindow, SessionWindowSpec, WeekdayMask,
};
pub use source::{DataError, MarketDataSource, validate_depth, validate_symbols};
pub use symbols::{
    KRAKEN_PAIRS, KrakenPair, UNIVERSE, UniverseEntry, kraken_pair_for_symbol,
    symbol_for_kraken_pair, universe_entry,
};
pub use types::{
    BackfillRequest, Bar, BookDelta, BookLevel, BookSnapshot, Capabilities, Capability, FeedHealth,
    MAX_FUTURE_SKEW, MarketEvent, Tick, Trade, timeframe_millis,
};

#[cfg(feature = "unofficial-sources")]
pub use yahoo::{SessionSpec, YahooChart, YahooInstrument, YahooPacing, YahooRange, YahooSession};
