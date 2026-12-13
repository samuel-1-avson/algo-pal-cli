//! Shared ledger plumbing for the in-process CLI commands (P5-T15).
//!
//! The ledger commands open the SQLite event store the daemon owns
//! (`<data dir>/ledger.sqlite`, overridable with `--store`). While a daemon
//! listens on that store, `mark set`, `order preview` and `order confirm` are
//! routed to it, and every other writer refuses (see
//! [`refuse_while_daemon_owns`]). Without a daemon they run in the CLI process. This module is the
//! single place that decides which store, account and configuration those
//! commands use, and the single place that constructs an [`OmsService`], so a
//! command cannot invent a second writer or a second policy.
//!
//! # The account
//!
//! Account provisioning is not built yet: the ledger has no operator-facing
//! `AccountOpened` writer. The CLI therefore records under one stable manual
//! ULID ([`MANUAL_ACCOUNT`]) and fails with [`ap_oms::OmsError::AccountNotOpen`]
//! when the store holds a different account. A later account-provisioning task
//! can adopt or rename the id without breaking the hash chain.
//!
//! # Quotes
//!
//! There is no market feed in these commands. [`StoreQuotes`] answers from the
//! account's latest `MARK_UPDATED` entries: the mark becomes the quote's last,
//! bid and ask price, and a one-level book at the same price lets the paper
//! venue execute a confirmed market order. A symbol without a mark has no
//! quote, and the service fails closed with `NoQuote` instead of inventing a
//! price. The mark's `observed_at` is the quote's timestamp, so the
//! data-freshness rule measures the age of the ledger's data, not the age of
//! the process.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use ap_api::ipc::{self, Endpoint};
use ap_config::{AppConfig, AppPaths, Mode, load, to_policy_for};
use ap_core::enums::Actor;
use ap_core::enums::{FeedStatus, MarketSessionState};
use ap_core::instruments::InstrumentRegistry;
use ap_core::money::Price;
use ap_core::types::{Instrument, MarketQuote, RiskPolicy};
use ap_core::{AccountId, BookId};
use ap_oms::{L2Book, Level, OmsConfig, OmsError, OmsService, PaperVenue, QuoteError, QuoteSource};
use ap_store::projection::{InstrumentSpec, ProjectionError};
use ap_store::{EventStore, Projection};
use jiff::Timestamp;

use crate::error::{CliError, ErrorKind};

/// Exit status of a risk refusal: the command ran, and the answer is no.
pub const EXIT_BLOCKED: u8 = 2;

/// Exit status of a TTL or state error: the intent cannot be confirmed.
pub const EXIT_STATE: u8 = 3;

/// The account every CLI-written ledger entry belongs to.
///
/// Account provisioning is not built yet, so the manual book records under one
/// fixed ULID. It is stable across runs, which is what matters: a later
/// account-provisioning task can adopt or rename it without breaking the
/// chain.
pub const MANUAL_ACCOUNT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

/// Everything a ledger command needs from the environment and the store.
#[derive(Debug)]
pub struct LedgerContext {
    /// Loaded layered configuration (risk limits, time zone, mode).
    pub config: AppConfig,
    /// The one event store the command reads or writes.
    pub store_path: PathBuf,
    /// The account whose ledger this command writes.
    pub account: AccountId,
    /// IANA time zone of the trading-day boundary.
    pub timezone: String,
    /// Snapshot cadence, or `None` to never snapshot from the CLI.
    pub snapshot_every: Option<u64>,
}

impl LedgerContext {
    /// Resolve the configuration and the ledger path for one invocation.
    ///
    /// The ledger path is `--store` when given, otherwise
    /// `<data dir>/ledger.sqlite`, the default the CLI help promises. The
    /// account is [`MANUAL_ACCOUNT`].
    ///
    /// # Errors
    ///
    /// Returns a [`CliError`] when the platform directories cannot be
    /// resolved, the configuration does not load or validate, the configured
    /// mode is not `paper`, or the manual account id is not a valid ULID.
    pub fn resolve(store: Option<&Path>) -> Result<Self, CliError> {
        let paths = AppPaths::discover()?;
        let config = load(&paths)?;
        if config.mode != Mode::Paper {
            return Err(CliError::validation(
                "mode",
                format!(
                    "the ledger CLI is paper only; `mode = {:?}` in config.toml is not available",
                    config.mode
                ),
            ));
        }
        let store_path =
            store.map_or_else(|| paths.data_dir.join("ledger.sqlite"), Path::to_path_buf);
        Ok(Self {
            timezone: config.timezone.clone(),
            config,
            store_path,
            account: manual_account()?,
            snapshot_every: None,
        })
    }

    /// The effective risk policy: the ledger's `RISK_POLICY_SET` when one was
    /// recorded, otherwise the configuration's limits mapped by
    /// [`ap_config::to_policy_for`], so the configured IANA zone reaches the
    /// trading-day roll instead of the UTC default.
    #[must_use]
    pub fn policy_for(&self, stored: Option<&RiskPolicy>) -> RiskPolicy {
        stored
            .cloned()
            .unwrap_or_else(|| to_policy_for(&self.config))
    }
}

/// Resolve `--store`, or the default `<data dir>/ledger.sqlite`.
///
/// # Errors
///
/// Returns a [`CliError`] when the platform directories cannot be resolved.
pub fn resolve_store_path(explicit: Option<&Path>) -> Result<PathBuf, CliError> {
    match explicit {
        Some(path) => Ok(path.to_path_buf()),
        None => Ok(AppPaths::discover()?.data_dir.join("ledger.sqlite")),
    }
}

/// Create the store's parent directory so the first append can open the file.
///
/// # Errors
///
/// Returns a [`CliError`] when the directory cannot be created.
pub fn ensure_parent(path: &Path) -> Result<(), CliError> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() || parent.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(parent).map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!(
                "could not create the event-store directory `{}`: {error}",
                parent.display()
            ),
        )
    })
}

/// The manual account id as a typed [`AccountId`].
///
/// # Errors
///
/// Returns a [`CliError`] if [`MANUAL_ACCOUNT`] stops being a valid ULID;
/// that is a build-time constant, so the error is defensive.
pub fn manual_account() -> Result<AccountId, CliError> {
    MANUAL_ACCOUNT.parse().map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("internal: the manual account id is invalid: {error}"),
        )
    })
}

/// The current instant truncated to whole milliseconds.
///
/// `ap-store` rejects an entry whose serialized form does not round-trip, and
/// the wire form of an instant is whole milliseconds, so a writer must
/// truncate before building anything it will append.
#[must_use]
pub fn now_ms() -> Timestamp {
    let now = Timestamp::now();
    Timestamp::from_millisecond(now.as_millisecond()).unwrap_or(now)
}

/// Lossy UTF-8 rendering of a path for human and JSON output.
#[must_use]
pub fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Map a store failure onto the CLI error contract.
///
/// Store errors carry the `seq` and event kind, never payload contents, so the
/// message is safe to print and to put in the JSON envelope.
#[must_use]
#[allow(clippy::needless_pass_by_value)]
pub fn store_error(error: ap_store::StoreError) -> CliError {
    CliError::new(ErrorKind::Config, format!("event store: {error}"))
}

/// Map a projection failure onto the CLI error contract.
#[must_use]
#[allow(clippy::needless_pass_by_value)]
pub fn projection_error(error: ProjectionError) -> CliError {
    CliError::new(ErrorKind::Config, format!("ledger projection: {error}"))
}

/// Map an OMS refusal onto the CLI error contract and its exit status.
///
/// A kill-switch or flatten refusal is a risk block (`2`); an expired,
/// unknown or illegal intent transition is a state error (`3`); everything
/// else is a configuration or validation failure (`1`).
#[must_use]
#[allow(clippy::needless_pass_by_value)]
pub fn oms_failure(error: OmsError) -> (CliError, u8) {
    let exit = match &error {
        OmsError::KillSwitch { .. }
        | OmsError::FlattenRejected { .. }
        | OmsError::Incomplete { .. } => EXIT_BLOCKED,
        OmsError::Expired { .. }
        | OmsError::UnknownIntent { .. }
        | OmsError::Transition { .. }
        | OmsError::OrderNotOpen { .. } => EXIT_STATE,
        _ => 1,
    };
    (CliError::new(ErrorKind::Config, error.to_string()), exit)
}

/// Load the instrument specs the projection needs for every registry symbol.
///
/// # Errors
///
/// Returns a [`CliError`] when the compiled registry cannot be loaded or an
/// instrument's multiplier or leverage is not representable as an exact
/// spec.
pub fn registry_specs(registry: &InstrumentRegistry) -> Result<Vec<InstrumentSpec>, CliError> {
    registry
        .iter()
        .map(|instrument| {
            InstrumentSpec::from_instrument(instrument).map_err(|error| {
                CliError::new(ErrorKind::Config, format!("instrument registry: {error}"))
            })
        })
        .collect()
}

/// Open the one writing [`OmsService`] for `context`, unless a daemon owns the
/// store.
///
/// This is the door every direct ledger write goes through, so the check
/// against a live daemon lives here: a command that was not routed to the
/// daemon refuses while the daemon runs, rather than writing beside it.
///
/// # Errors
///
/// Returns a [`CliError`] when a daemon owns the store, or as
/// [`open_service_with_quotes`] does.
pub fn open_service(
    context: &LedgerContext,
    override_quote: Option<(&str, Price)>,
) -> Result<OmsService, CliError> {
    refuse_while_daemon_owns(context)?;
    open_service_with_quotes(context, override_quote).map(|(service, _)| service)
}

/// Refuse a direct ledger write while a daemon listens on `context`'s store.
///
/// # Errors
///
/// Returns a [`CliError`] naming the store when a daemon is listening on it.
pub fn refuse_while_daemon_owns(context: &LedgerContext) -> Result<(), CliError> {
    if ipc::is_live(&Endpoint::for_store(&context.store_path)) {
        return Err(CliError::new(
            ErrorKind::Config,
            format!(
                "a daemon owns {}; stop it, or run this command through it",
                path_text(&context.store_path)
            ),
        ));
    }
    Ok(())
}

/// Open the service and its quote source, without the daemon check.
///
/// The daemon calls this after it has bound its endpoint, and keeps the quote
/// source so that marks it writes are visible to the next preview.
///
/// The store's parent directory is created, the projection is restored once to
/// seed [`StoreQuotes`] from the account's latest marks, and the service is
/// opened with the configured risk policy and a [`PaperVenue`]. `override_quote`
/// replaces one symbol's quote for this opening only, which is how
/// `order preview --price` supplies a caller-chosen reference price.
///
/// # Errors
///
/// Returns a [`CliError`] when the parent directory cannot be created, the
/// registry or store cannot be read, the projection rejects the log, or
/// [`OmsService::open`] refuses the account, snapshot cadence or history.
pub fn open_service_with_quotes(
    context: &LedgerContext,
    override_quote: Option<(&str, Price)>,
) -> Result<(OmsService, Arc<StoreQuotes>), CliError> {
    ensure_parent(&context.store_path)?;
    let registry = InstrumentRegistry::load().map_err(|error| {
        CliError::new(ErrorKind::Config, format!("instrument registry: {error}"))
    })?;
    let specs = registry_specs(&registry)?;

    let read_store = EventStore::open(&context.store_path).map_err(store_error)?;
    let restored = read_store
        .restore(specs.clone())
        .map_err(projection_error)?;
    drop(read_store);
    let quotes = Arc::new(StoreQuotes::from_projection(
        &restored.projection,
        context.account,
        &registry,
        override_quote,
        now_ms(),
    ));

    let policy = context.policy_for(None);
    let service = OmsService::open(
        EventStore::open(&context.store_path).map_err(store_error)?,
        specs,
        registry,
        policy,
        PaperVenue::default(),
        quotes.clone(),
        OmsConfig::new(
            context.account,
            context.timezone.clone(),
            context.snapshot_every,
        )
        .opened_at(now_ms()),
    )
    .map_err(|error| oms_failure(error).0)?;
    Ok((service, quotes))
}

/// A [`QuoteSource`] backed by the account's marks in the ledger.
///
/// The one-shot CLI builds the source when its service opens, so the marks it
/// sees cannot change during one invocation. The daemon keeps the source for
/// its whole life and calls [`record_mark`](Self::record_mark) after every mark
/// it writes, so the next preview or confirm sees the new price.
///
/// An override replaces one symbol's quote without touching its mark.
/// `order preview --price` uses one, and the daemon sets and clears one around
/// each preview it runs.
#[derive(Debug, Default)]
pub struct StoreQuotes {
    table: RwLock<QuoteTable>,
}

/// The quotes, books and overrides behind [`StoreQuotes`].
#[derive(Debug, Default)]
struct QuoteTable {
    quotes: BTreeMap<String, MarketQuote>,
    books: BTreeMap<String, L2Book>,
    overrides: BTreeMap<String, (MarketQuote, L2Book)>,
}

impl StoreQuotes {
    /// Build the source from `projection`'s marks for `account`.
    ///
    /// `override_quote` replaces `(symbol, price)` with a quote stamped at
    /// `now`, used by `order preview --price`.
    pub fn from_projection(
        projection: &Projection,
        account: AccountId,
        registry: &InstrumentRegistry,
        override_quote: Option<(&str, Price)>,
        now: Timestamp,
    ) -> Self {
        let mut table = QuoteTable::default();
        if let Some(state) = projection.account(&account) {
            for (symbol, mark) in &state.marks {
                let Some(instrument) = registry.get(symbol) else {
                    continue;
                };
                table.quotes.insert(
                    symbol.clone(),
                    market_quote(instrument, mark.price, mark.observed_at),
                );
                table.books.insert(
                    symbol.clone(),
                    synthetic_book(instrument, mark.price, mark.observed_at),
                );
            }
        }
        if let Some((symbol, price)) = override_quote
            && let Some(instrument) = registry.get(symbol)
        {
            table.overrides.insert(
                symbol.to_owned(),
                (
                    market_quote(instrument, price, now),
                    synthetic_book(instrument, price, now),
                ),
            );
        }
        Self {
            table: RwLock::new(table),
        }
    }

    /// Record `price` as the mark of `instrument`, observed at `at`.
    pub fn record_mark(&self, instrument: &Instrument, price: Price, at: Timestamp) {
        let mut table = write_table(&self.table);
        table.quotes.insert(
            instrument.symbol.clone(),
            market_quote(instrument, price, at),
        );
        table.books.insert(
            instrument.symbol.clone(),
            synthetic_book(instrument, price, at),
        );
    }

    /// Replace the quote of `instrument` with `price`, stamped at `at`, until
    /// [`clear_override`](Self::clear_override) removes it.
    pub fn set_override(&self, instrument: &Instrument, price: Price, at: Timestamp) {
        write_table(&self.table).overrides.insert(
            instrument.symbol.clone(),
            (
                market_quote(instrument, price, at),
                synthetic_book(instrument, price, at),
            ),
        );
    }

    /// Remove the override of `symbol`, if there is one.
    pub fn clear_override(&self, symbol: &str) {
        write_table(&self.table).overrides.remove(symbol);
    }
}

impl QuoteSource for StoreQuotes {
    fn quote(&self, symbol: &str) -> Result<Option<MarketQuote>, QuoteError> {
        let table = read_table(&self.table);
        Ok(table
            .overrides
            .get(symbol)
            .map(|(quote, _)| quote.clone())
            .or_else(|| table.quotes.get(symbol).cloned()))
    }

    fn book(&self, symbol: &str) -> Result<Option<L2Book>, QuoteError> {
        let table = read_table(&self.table);
        Ok(table
            .overrides
            .get(symbol)
            .map(|(_, book)| book.clone())
            .or_else(|| table.books.get(symbol).cloned()))
    }
}

/// Shared read access to the quote table.
///
/// A poisoned lock still holds plain maps, and each entry is written whole, so
/// reading through it cannot observe a half-written quote.
fn read_table(lock: &RwLock<QuoteTable>) -> RwLockReadGuard<'_, QuoteTable> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

/// Exclusive access to the quote table, with the same poisoning rule.
fn write_table(lock: &RwLock<QuoteTable>) -> RwLockWriteGuard<'_, QuoteTable> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

/// The quote the risk checks see for one mark.
///
/// Bid and ask straddle the mark by one tick, so the quote carries a real
/// (small) spread instead of a crossed zero-spread book.
fn market_quote(instrument: &Instrument, price: Price, at: Timestamp) -> MarketQuote {
    let (bid, ask) = touch(instrument, price);
    MarketQuote {
        symbol: instrument.symbol.clone(),
        name: instrument.name.clone(),
        asset_class: instrument.asset_class,
        instrument_type: instrument.instrument_type,
        exchange: instrument.exchange.clone(),
        provider: instrument.provider,
        price: Some(price),
        bid: Some(bid),
        ask: Some(ask),
        prev_close: None,
        change_24h: None,
        change_pct_24h: None,
        high_24h: None,
        low_24h: None,
        volume_24h: None,
        open_interest: None,
        funding_rate: None,
        status: FeedStatus::Live,
        session_state: MarketSessionState::Open24x7,
        timestamp: at,
        received_at: at,
        latency_ms: 0,
        data_quality_score: 100.0,
        tradable_in_paper: instrument.tradable_in_paper,
        tradable_note: instrument.tradable_note.clone(),
        error: None,
    }
}

/// A one-level book around the mark, so a confirmed market order has a venue
/// book. The venue refuses a crossed book, so bid and ask differ by at least
/// one tick.
fn synthetic_book(instrument: &Instrument, price: Price, at: Timestamp) -> L2Book {
    let (bid, ask) = touch(instrument, price);
    L2Book {
        symbol: instrument.symbol.clone(),
        bids: vec![Level {
            price: bid,
            qty: big_qty(),
        }],
        asks: vec![Level {
            price: ask,
            qty: big_qty(),
        }],
        at,
    }
}

/// A bid/ask pair one tick around `mark`.
///
/// The tick comes from the registry, so the synthetic book is valid for every
/// instrument. If a one-sided adjustment would leave the exact range, the
/// other side is widened; if both fail the mark is returned unchanged (the
/// venue then rejects the book rather than inventing a price).
fn touch(instrument: &Instrument, mark: Price) -> (Price, Price) {
    match mark.checked_sub(instrument.tick_size) {
        Ok(bid) if bid.is_positive() => (bid, mark),
        _ => match mark.checked_add(instrument.tick_size) {
            Ok(ask) => (mark, ask),
            Err(_) => (mark, mark),
        },
    }
}

/// Depth the synthetic book advertises, and the size of the trade an operator's
/// mark stands for; enough for any single paper order the CLI can preview under
/// the default order-notional limit.
pub fn big_qty() -> ap_core::money::Qty {
    // A literal decimal string keeps this exact without linking rust_decimal
    // in the CLI; `Qty`'s parser is the public constructor.
    "1000000".parse().unwrap_or(ap_core::money::Qty::ZERO)
}

/// Parse a `--book` value: `manual` (any case) or a `bot:<ulid>` book (any
/// prefix case).
///
/// # Errors
///
/// Returns a validation error naming `book` when the text is not one of the
/// two forms or the ULID is invalid.
pub fn parse_book(raw: &str) -> Result<BookId, CliError> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("manual") {
        return Ok(BookId::Manual);
    }
    let normalized = match trimmed.get(..4) {
        Some(prefix) if prefix.eq_ignore_ascii_case("bot:") => format!("BOT:{}", &trimmed[4..]),
        _ => trimmed.to_owned(),
    };
    normalized.parse::<BookId>().map_err(|error| {
        CliError::validation(
            "book",
            format!("expected `manual` or `bot:<ulid>`: {error}"),
        )
    })
}

/// The actor every CLI command uses.
///
/// The operator is the human at the terminal; a later bot-control command can
/// pass `Actor::Bot(id)` through the same service contract.
#[must_use]
pub const fn cli_actor() -> Actor {
    Actor::Operator
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use ap_core::instruments::InstrumentRegistry;
    use ap_core::money::Price;

    use super::{EXIT_BLOCKED, EXIT_STATE, MANUAL_ACCOUNT, manual_account, touch};

    #[test]
    fn exit_statuses_match_the_cli_contract() {
        assert_eq!(EXIT_BLOCKED, 2);
        assert_eq!(EXIT_STATE, 3);
    }

    #[test]
    fn the_manual_account_is_a_stable_ulid() {
        let account = manual_account().unwrap();
        assert_eq!(account.to_string(), MANUAL_ACCOUNT);
    }

    #[test]
    fn the_synthetic_book_is_not_crossed() {
        let registry = InstrumentRegistry::load().unwrap();
        let instrument = registry.get("BTC/USD").unwrap();
        let (bid, ask) = touch(instrument, Price::try_from("60000").unwrap());

        assert!(bid < ask, "a venue book must not be crossed: {bid} / {ask}");
        assert!(bid.is_positive());
    }
}
