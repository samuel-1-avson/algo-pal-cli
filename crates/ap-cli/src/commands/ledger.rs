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
//! The one-shot commands have no market feed. [`StoreQuotes`] answers from the
//! account's latest `MARK_UPDATED` entries. A symbol without a mark has no quote,
//! and the service fails closed with `NoQuote` instead of inventing a price. The
//! mark's `observed_at` is the quote's timestamp, so the data-freshness rule
//! measures the age of the ledger's data, not the age of the process.
//!
//! A daemon with a live feed also has the venue's order book. While that is
//! recent the quote's bid and ask and the paper venue's depth come from it. When
//! only a price is known they come from [`ap_oms::assumed_book`]: a stated 3 basis
//! points worse than the mark on each side (AP-016).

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
use ap_data::{BookDelta, BookSnapshot};
use ap_oms::{
    ASSUMED_DEPTH, BlackoutSource, L2Book, NoCalendar, OmsConfig, OmsError, OmsService, PaperVenue,
    QuoteError, QuoteSource, assumed_book,
};
use ap_store::projection::{InstrumentSpec, ProjectionError};
use ap_store::switch::{self, SwitchError};
use ap_store::{EventStore, Projection};
use jiff::Timestamp;

use crate::error::{CliError, ErrorKind};
use crate::output::write_stderr;

use super::depth::Depth;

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
    /// mode is not `paper`, or the manual account id is not a valid ULID, or as
    /// [`settle_restore`] does.
    pub fn resolve(store: Option<&Path>) -> Result<Self, CliError> {
        let paths = AppPaths::discover()?;
        let store_path =
            store.map_or_else(|| paths.data_dir.join("ledger.sqlite"), Path::to_path_buf);
        // Before the configuration is read: a restore replaces that too.
        settle_restore(&store_path)?;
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
/// Returns a [`CliError`] when the platform directories cannot be resolved, or as
/// [`settle_restore`] does.
pub fn resolve_store_path(explicit: Option<&Path>) -> Result<PathBuf, CliError> {
    let path = match explicit {
        Some(path) => path.to_path_buf(),
        None => AppPaths::discover()?.data_dir.join("ledger.sqlite"),
    };
    settle_restore(&path)?;
    Ok(path)
}

/// Undoes a restore of `ledger` and what belongs to it that ended halfway (D-182).
///
/// Every command that uses a ledger comes through here, by [`resolve_store_path`]
/// or [`LedgerContext::resolve`], before it reads anything.
///
/// # Errors
///
/// Returns a [`CliError`] while a restore replaces the files, or when the files
/// that it replaced cannot be put back.
pub fn settle_restore(ledger: &Path) -> Result<(), CliError> {
    match switch::settle(ledger) {
        Ok(None) => Ok(()),
        Ok(Some(undone)) => {
            let words = format!(
                "the restore of {} at {} did not finish; the files from before it are back",
                path_text(&undone.from),
                undone.started
            );
            tracing::warn!("{words}");
            drop(write_stderr(&format!("note: {words}")));
            Ok(())
        }
        Err(error @ SwitchError::Running { .. }) => {
            Err(CliError::new(ErrorKind::Config, error.to_string()))
        }
        Err(error) => Err(CliError::new(
            ErrorKind::Config,
            format!(
                "a restore did not finish, and the files from before it cannot be put back yet: \
                 {error}. Nothing uses this ledger until they are; repeat the command after that"
            ),
        )),
    }
}

/// [`settle_restore`] for the default installation, whose configuration also the
/// commands without a ledger read.
///
/// # Errors
///
/// The same as [`settle_restore`].
pub fn settle_installation() -> Result<(), CliError> {
    // A command that needs the directories reports itself that there are none.
    let Ok(paths) = AppPaths::discover() else {
        return Ok(());
    };
    settle_restore(&paths.data_dir.join("ledger.sqlite"))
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
        | OmsError::Incomplete { .. }
        | OmsError::Unreconciled { .. } => EXIT_BLOCKED,
        OmsError::Expired { .. }
        | OmsError::UnknownIntent { .. }
        | OmsError::UnknownOrder { .. }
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
/// The store's parent directory is created, the projection is restored, its
/// latest marks seed [`StoreQuotes`], and the service is opened on it with the
/// configured risk policy and a [`PaperVenue`]. `override_quote`
/// replaces one symbol's quote for this opening only, which is how
/// `order preview --price` supplies a caller-chosen reference price.
///
/// # Errors
///
/// Returns a [`CliError`] when the parent directory cannot be created, the
/// registry or store cannot be read, the projection rejects the log, or
/// [`OmsService::open_restored`] refuses the account, snapshot cadence or history.
pub fn open_service_with_quotes(
    context: &LedgerContext,
    override_quote: Option<(&str, Price)>,
) -> Result<(OmsService, Arc<StoreQuotes>), CliError> {
    ensure_parent(&context.store_path)?;
    let registry = InstrumentRegistry::load().map_err(|error| {
        CliError::new(ErrorKind::Config, format!("instrument registry: {error}"))
    })?;
    let specs = registry_specs(&registry)?;

    let store = EventStore::open(&context.store_path).map_err(store_error)?;
    let restored = store.restore(specs).map_err(projection_error)?;
    let quotes = Arc::new(StoreQuotes::from_projection(
        &restored.projection,
        context.account,
        &registry,
        override_quote,
        now_ms(),
    ));

    let policy = context.policy_for(None);
    let mut service = OmsService::open_restored(
        store,
        restored,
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
    service.set_blackout_source(economic_calendar());
    service.set_caller_client(Some("cli"));
    Ok((service, quotes))
}

/// The economic calendar that every service, and every report about one, reads.
///
/// `calendar show` works on files named on its command line. Nothing keeps such
/// files or knows whether they are current, so there is no calendar yet that an
/// order could be judged by (F03).
pub fn economic_calendar() -> Arc<dyn BlackoutSource> {
    Arc::new(NoCalendar)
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

/// What an order in one instrument trades against now, for the health reply.
#[derive(Debug)]
pub struct BookState {
    pub symbol: String,
    /// Whether the book is assumed, because the venue published none or its last
    /// one is too old.
    pub assumed: bool,
    /// When the venue last published its book, if it ever did.
    pub published_at: Option<Timestamp>,
}

/// A book that orders trade against.
#[derive(Debug)]
struct TradedBook {
    book: L2Book,
    assumed: bool,
}

/// The quotes, books and overrides behind [`StoreQuotes`].
#[derive(Debug, Default)]
struct QuoteTable {
    quotes: BTreeMap<String, MarketQuote>,
    /// What an order trades against: published depth, or an assumed book.
    books: BTreeMap<String, TradedBook>,
    /// The books a live feed publishes, as they stand.
    depths: BTreeMap<String, Depth>,
    overrides: BTreeMap<String, (MarketQuote, L2Book)>,
}

impl QuoteTable {
    /// Sets the quote and the book of `instrument` for a mark of `price`.
    fn mark(&mut self, instrument: &Instrument, price: Price, at: Timestamp) {
        let published = self
            .depths
            .get(&instrument.symbol)
            .and_then(|depth| depth.tradable(at))
            .cloned();
        let assumed = published.is_none();
        let book = published.unwrap_or_else(|| assumed_book(instrument, price, at));
        self.quotes.insert(
            instrument.symbol.clone(),
            market_quote(instrument, price, at, &book),
        );
        self.books
            .insert(instrument.symbol.clone(), TradedBook { book, assumed });
    }

    /// Trades `symbol` against the depth just published, if it has a price. One
    /// that is crossed halfway through an update changes nothing.
    fn depth_changed(&mut self, symbol: &str, at: Timestamp) {
        let Some(book) = self.depths.get(symbol).and_then(|depth| depth.tradable(at)) else {
            return;
        };
        if let Some(quote) = self.quotes.get_mut(symbol) {
            quote.bid = book.bids.first().map(|level| level.price);
            quote.ask = book.asks.first().map(|level| level.price);
            let traded = TradedBook {
                book: book.clone(),
                assumed: false,
            };
            self.books.insert(symbol.to_owned(), traded);
        }
    }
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
                table.mark(instrument, mark.price, mark.observed_at);
            }
        }
        if let Some((symbol, price)) = override_quote
            && let Some(instrument) = registry.get(symbol)
        {
            table
                .overrides
                .insert(symbol.to_owned(), assumed_market(instrument, price, now));
        }
        Self {
            table: RwLock::new(table),
        }
    }

    /// Record `price` as the mark of `instrument`, observed at `at`.
    pub fn record_mark(&self, instrument: &Instrument, price: Price, at: Timestamp) {
        write_table(&self.table).mark(instrument, price, at);
    }

    /// Take a full image of a venue's order book.
    pub fn record_depth(&self, image: &BookSnapshot) {
        let mut table = write_table(&self.table);
        table
            .depths
            .insert(image.symbol.clone(), Depth::from_image(image));
        table.depth_changed(&image.symbol, image.received_at);
    }

    /// Apply a change to a venue's order book. A change without an image to apply
    /// it to says nothing and is ignored.
    pub fn change_depth(&self, change: &BookDelta) {
        let mut table = write_table(&self.table);
        if let Some(depth) = table.depths.get_mut(&change.symbol) {
            depth.apply(change);
            table.depth_changed(&change.symbol, change.received_at);
        }
    }

    /// What an order trades against in every instrument that has a price.
    pub fn book_states(&self) -> Vec<BookState> {
        let table = read_table(&self.table);
        table
            .books
            .iter()
            .map(|(symbol, traded)| BookState {
                symbol: symbol.clone(),
                assumed: traded.assumed,
                published_at: table.depths.get(symbol).map(Depth::published_at),
            })
            .collect()
    }

    /// The recorded quote of `symbol`, and when the venue published its bid and ask,
    /// or `None` for that when they are assumed.
    ///
    /// An override is not in it: that is the price of one order preview.
    pub fn recorded(&self, symbol: &str) -> Option<(MarketQuote, Option<Timestamp>)> {
        let table = read_table(&self.table);
        let quote = table.quotes.get(symbol)?.clone();
        let assumed = table.books.get(symbol).is_none_or(|traded| traded.assumed);
        let depth = table.depths.get(symbol).filter(|_| !assumed);
        Some((quote, depth.map(Depth::published_at)))
    }

    /// Replace the quote of `instrument` with `price`, stamped at `at`, until
    /// [`clear_override`](Self::clear_override) removes it.
    pub fn set_override(&self, instrument: &Instrument, price: Price, at: Timestamp) {
        write_table(&self.table).overrides.insert(
            instrument.symbol.clone(),
            assumed_market(instrument, price, at),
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
            .or_else(|| table.books.get(symbol).map(|traded| traded.book.clone())))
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

/// The quote and the book for a price that comes without depth.
fn assumed_market(instrument: &Instrument, price: Price, at: Timestamp) -> (MarketQuote, L2Book) {
    let book = assumed_book(instrument, price, at);
    (market_quote(instrument, price, at, &book), book)
}

/// The quote the risk checks see for one mark, with the bid and ask an order
/// would trade at.
fn market_quote(
    instrument: &Instrument,
    price: Price,
    at: Timestamp,
    book: &L2Book,
) -> MarketQuote {
    MarketQuote {
        symbol: instrument.symbol.clone(),
        name: instrument.name.clone(),
        asset_class: instrument.asset_class,
        instrument_type: instrument.instrument_type,
        exchange: instrument.exchange.clone(),
        provider: instrument.provider,
        price: Some(price),
        bid: book.bids.first().map(|level| level.price),
        ask: book.asks.first().map(|level| level.price),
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

/// The size of the trade an operator's mark stands for: the same depth an
/// assumed book has, enough for any order the default limits allow.
pub fn big_qty() -> ap_core::money::Qty {
    // `Qty`'s parser keeps this exact without linking rust_decimal in the CLI.
    ASSUMED_DEPTH
        .to_string()
        .parse()
        .unwrap_or(ap_core::money::Qty::ZERO)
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
    use super::{EXIT_BLOCKED, EXIT_STATE, MANUAL_ACCOUNT, big_qty, manual_account};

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
    fn an_operators_mark_stands_for_a_real_quantity() {
        assert_eq!(big_qty().to_string(), "1000000");
    }
}
