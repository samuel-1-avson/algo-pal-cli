//! Command dispatch and the market-data provider factory.
//!
//! Phase 1 implements `config path`, `config validate`, `completions`, and
//! `doctor`. Phase 2 adds `quote`, `candles`, `book`, `data backfill`, and
//! `calendar`. Phase 3 adds `backtest`, `strategy`, and `scan`, which read the
//! local history store and the pure research crates (no network, no order
//! path). Every other leaf returns [`Outcome::Stub`] with the phase from
//! `ROADMAP_AND_IMPLEMENTATION_PLAN` section 4. A stub performs no I/O: it does
//! not open a socket, start a daemon, place an order, or read a secret.
//!
//! # Providers
//!
//! Market commands resolve a symbol through an explicit table, never a fuzzy
//! match (audit finding L3):
//!
//! 1. [`ap_data::kraken_pair_for_symbol`] (Kraken spot/FX, public REST);
//! 2. [`ap_data::HyperliquidRest::coin_for_symbol`] (Hyperliquid perps);
//! 3. Coinbase Exchange, only when requested explicitly and only through
//!    `data backfill` (D-016): it is a history seeder, never a quote source or
//!    trading venue, so [`ProviderSet::resolve`] never picks it by default;
//! 4. Yahoo Finance only when the build enables `unofficial-sources`.
//!
//! Base URLs are injectable through [`ENV_KRAKEN_BASE_URL`],
//! [`ENV_HYPERLIQUID_BASE_URL`], and [`ENV_COINBASE_BASE_URL`] (and through
//! [`ProviderSet::with_base_urls`] in tests) so wiremock can serve the CLI
//! without any live network call.
//!
//! Yahoo has no adapter compiled into this build: `ap-data` gates it behind its
//! `unofficial-sources` feature and `ap-cli` does not enable that feature. A
//! Yahoo request therefore fails closed with a typed error instead of silently
//! falling back to another venue.

mod account;
mod alert_file;
mod alerts;
mod audit;
mod backtest;
mod backup;
mod book;
mod bots;
mod calendar;
mod candles;
mod compare;
mod completions;
mod config;
mod daemon;
mod daemon_alerts;
mod daemon_check;
mod daemon_health;
mod daemon_logs;
mod daemon_record;
mod daemon_start;
mod data;
mod depth;
mod desktop;
mod doctor;
mod engine;
mod feed;
mod governance;
mod import;
mod kill;
mod ledger;
mod live_history;
mod mark;
mod order;
mod paper;
mod quote;
mod risk;
mod scan;
mod secrets;
mod sql;
mod strategy;
mod sysinfo;
mod tape;
mod tour;
mod windows;

pub use ledger::{resolve_store_path, settle_installation};
pub use live_history::{WARM_BARS, backfill_live_chart, warm_is_fresh, warm_universe};
pub use sql::configured_sql_limits_or_default;

use std::path::PathBuf;
use std::time::Duration;

use ap_config::AppPaths;
use ap_core::enums::{ProviderId, Timeframe};
use ap_data::{
    BackfillRequest, Bar, BookSnapshot, COINBASE_EXCHANGE, CoinbaseRest, DataError,
    HYPERLIQUID_MAINNET, HyperliquidRest, KRAKEN_PAIRS, KRAKEN_PUBLIC, KrakenRest,
    MarketDataSource, Tick, kraken_pair_for_symbol,
};
use jiff::SignedDuration;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::Value;

use crate::cli::{Command, ProviderChoice};
use crate::error::{CliError, ErrorKind};

/// Exit status for a command this build does not implement (sysexits
/// `EX_UNAVAILABLE`).
///
/// A stub performs no work, so it must not exit `0`. Scripts that probe a
/// command's availability can test this status instead of parsing the
/// envelope.
pub const EXIT_UNAVAILABLE: u8 = 69;
use crate::output::{Outcome, Output};

/// Environment variable overriding the Kraken public REST base URL.
///
/// Used by UAT endpoints and by tests; production uses [`KRAKEN_PUBLIC`].
pub const ENV_KRAKEN_BASE_URL: &str = "ALGOPAL_KRAKEN_BASE_URL";

/// Environment variable overriding the Hyperliquid `POST /info` base URL.
///
/// Used by testnet, UAT, and wiremock; production uses
/// [`HYPERLIQUID_MAINNET`].
pub const ENV_HYPERLIQUID_BASE_URL: &str = "ALGOPAL_HYPERLIQUID_BASE_URL";

/// Environment variable overriding the Coinbase Exchange public base URL.
///
/// Used by wiremock; production uses [`COINBASE_EXCHANGE`]. Coinbase is a
/// history seeder only (D-016), so this override affects `data backfill`.
pub const ENV_COINBASE_BASE_URL: &str = "ALGOPAL_COINBASE_BASE_URL";

/// Minimum spacing between two Kraken public REST calls.
///
/// Kraken documents that public endpoints stay within the rate limit at one
/// call per second or less (`P2-venues.md` section 2.5).
pub const KRAKEN_CALL_SPACING: Duration = Duration::from_secs(1);

/// Minimum spacing [`ap_data::backfill_paged`] applies between page requests.
pub const BACKFILL_PAGE_SPACING: Duration = Duration::from_secs(1);

/// Phases from `ROADMAP_AND_IMPLEMENTATION_PLAN` section 4, used by the stubs.
mod phase {
    /// Market data, the history store, and the first market commands.
    pub const MARKET_DATA: u8 = 2;
    /// Indicators, strategies, and the backtester.
    pub const QUANT: u8 = 3;
    /// The TUI, opened by a bare `algopal` invocation.
    pub const TUI: u8 = 4;
    /// Event store, OMS, risk, bots, and the daemon.
    pub const ENGINE: u8 = 5;
    /// AI providers, agents, and approvals.
    pub const AI: u8 = 6;
    /// MCP server and WASM plugins.
    pub const MCP: u8 = 7;
}

/// A dispatched command's outcome and the process exit status it asks for.
///
/// Most commands exit zero and carry [`Outcome::Done`]. The ledger commands
/// also use non-zero statuses that mean "the command ran correctly and the
/// answer is no": `2` for a risk block or a broken hash chain, `3` for a TTL
/// or state error.
#[derive(Debug)]
pub struct Dispatched {
    /// What the command produced.
    pub outcome: Outcome,
    /// Process exit status.
    pub exit: u8,
}

impl Dispatched {
    /// A successful result.
    #[must_use]
    pub const fn done(data: Value) -> Self {
        Self {
            outcome: Outcome::Done { data },
            exit: 0,
        }
    }

    /// A completed command whose requested action was refused; exits `2`.
    #[must_use]
    pub const fn blocked(data: Value) -> Self {
        Self {
            outcome: Outcome::Blocked { data },
            exit: 2,
        }
    }

    /// A typed failure with an explicit exit status.
    #[must_use]
    pub const fn failure(error: CliError, exit: u8) -> Self {
        Self {
            outcome: Outcome::Failure { error },
            exit,
        }
    }

    /// A command planned for a later phase.
    ///
    /// Exits [`EXIT_UNAVAILABLE`], not `0`: a command that does nothing must
    /// never look like a success to a script.
    #[must_use]
    pub const fn stub(phase: u8) -> Self {
        Self {
            outcome: Outcome::Stub { phase },
            exit: EXIT_UNAVAILABLE,
        }
    }

    /// Overrides the exit status.
    #[must_use]
    pub const fn with_exit(mut self, exit: u8) -> Self {
        self.exit = exit;
        self
    }
}

impl From<Outcome> for Dispatched {
    fn from(outcome: Outcome) -> Self {
        // A stub did no work, so it must not exit zero, however it was built.
        let exit = if matches!(outcome, Outcome::Stub { .. }) {
            EXIT_UNAVAILABLE
        } else {
            0
        };
        Self { outcome, exit }
    }
}

/// Run the selected command.
///
/// # Errors
///
/// Returns a [`CliError`] when the command fails. Unimplemented commands are
/// not errors: they return [`Outcome::Stub`] and exit [`EXIT_UNAVAILABLE`].
/// Ledger commands return non-zero [`Dispatched::exit`] values for a refusal or
/// a state error without turning the answer into a transport failure.
pub async fn dispatch(command: Option<&Command>, out: &mut Output) -> Result<Dispatched, CliError> {
    match command {
        None | Some(Command::Tui(_) | Command::Live(_)) => Ok(Dispatched::stub(phase::TUI)),
        Some(Command::Quote(args)) => quote::run(args, out).await.map(Dispatched::from),
        Some(Command::Candles(args)) => candles::run(args, out).await.map(Dispatched::from),
        Some(Command::Book(args)) => book::run(args, out).await.map(Dispatched::from),
        Some(Command::Tape(args)) => tape::run(args, out).await.map(Dispatched::from),
        Some(Command::Data(args)) => data::run(args, out).await.map(Dispatched::from),
        Some(Command::Calendar(args)) => calendar::run(args, out).map(Dispatched::from),
        Some(Command::Backtest(args)) => backtest::run(args, out).await.map(Dispatched::from),
        Some(Command::Strategy(args)) => strategy::run(args, out).await.map(Dispatched::from),
        Some(Command::Scan(args)) => scan::run(args, out).await.map(Dispatched::from),
        Some(Command::Sql(args)) => sql::run(args, out).await.map(Dispatched::from),
        Some(Command::Daemon(args)) => daemon::run(args, out).await,
        Some(Command::Engine(args)) => engine::run(args, out).await,
        Some(Command::Bots(args)) => bots::run(args, out).await,
        Some(Command::Order(args)) => order::run(args, out),
        Some(Command::Positions(args)) => account::positions(args, out),
        Some(Command::Orders(args)) => account::orders(args, out),
        Some(Command::Fills(args)) => account::fills(args, out),
        Some(Command::Risk(args)) => risk::run(args, out).await,
        Some(Command::Paper(args)) => paper::run(args, out),
        Some(Command::Import(args)) => import::run(args, out),
        Some(Command::Ledger(args)) => governance::run_ledger(args, out),
        Some(Command::Db(args)) => governance::run_db(args, out),
        Some(Command::Store(args)) => governance::run_store(args, out),
        Some(Command::Backup(args)) => backup::run(args, out),
        Some(Command::Kill(args)) => kill::run(args, out),
        Some(Command::Mark(args)) => mark::run(args, out),
        Some(Command::Audit(args)) => audit::run(args, out),
        Some(Command::Config(args)) => config::run(args, out).map(Dispatched::from),
        Some(Command::Secrets(args)) => secrets::run(args, out),
        Some(Command::Completions(args)) => completions::run(args, out).map(Dispatched::from),
        Some(Command::Doctor(args)) => doctor::run(args, out).await.map(Dispatched::from),
        Some(Command::Alerts(args)) => alerts::run(args, out).map(Dispatched::from),
        Some(Command::Tour(args)) => tour::run(args, out),
        Some(other) => Ok(Dispatched::stub(phase_of(other))),
    }
}

/// Resolves the local Parquet history store root (`ALGOPAL_HISTORY_DIR` or `<data_dir>/history`).
///
/// # Errors
///
/// Returns [`CliError`] if OS directory discovery fails or `ALGOPAL_HISTORY_DIR` is empty.
pub fn discover_history_root() -> Result<PathBuf, CliError> {
    if let Some(raw) = std::env::var_os(backtest::ENV_HISTORY_DIR) {
        let path = PathBuf::from(raw);
        if path.as_os_str().is_empty() {
            return Err(CliError::validation(
                "historyDir",
                format!("{} must not be empty", backtest::ENV_HISTORY_DIR),
            ));
        }
        return Ok(path);
    }
    let paths = AppPaths::discover()
        .map_err(|error| CliError::new(ErrorKind::Config, error.to_string()))?;
    Ok(paths.history_dir)
}

/// Phase in which a stubbed noun becomes functional.
///
/// Implemented commands never reach this table through [`dispatch`]; their arms
/// keep the match exhaustive and document the phase of the pieces that are
/// still missing (`config edit`, `data status`).
const fn phase_of(command: &Command) -> u8 {
    match command {
        Command::Tui(_) | Command::Live(_) | Command::Sql(_) => phase::TUI,
        Command::Quote(_)
        | Command::Candles(_)
        | Command::Book(_)
        | Command::Tape(_)
        | Command::Data(_)
        | Command::Calendar(_)
        | Command::Config(_) => phase::MARKET_DATA,
        Command::Backtest(_) | Command::Strategy(_) | Command::Scan(_) => phase::QUANT,
        Command::Daemon(_)
        | Command::Engine(_)
        | Command::Order(_)
        | Command::Positions(_)
        | Command::Orders(_)
        | Command::Fills(_)
        | Command::Bots(_)
        | Command::Risk(_)
        | Command::Paper(_)
        | Command::Import(_)
        | Command::Ledger(_)
        | Command::Db(_)
        | Command::Store(_)
        | Command::Backup(_)
        | Command::Kill(_)
        | Command::Mark(_)
        | Command::Audit(_) => phase::ENGINE,
        Command::Ask(_) | Command::Agent(_) | Command::Secrets(_) => phase::AI,
        Command::Mcp(_) | Command::Plugin(_) => phase::MCP,
        Command::Doctor(_) | Command::Alerts(_) | Command::Tour(_) | Command::Completions(_) => {
            crate::PHASE
        }
    }
}

/// A venue selected for one market-data request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// Kraken public Spot REST.
    Kraken,
    /// Hyperliquid public `POST /info`.
    Hyperliquid,
    /// Coinbase Exchange public candles; `data backfill` only (D-016).
    Coinbase,
    /// Yahoo Finance chart v8 (compiled only with `unofficial-sources`).
    Yahoo,
}

impl Provider {
    /// Stable wire name used in the CLI JSON payload.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kraken => "KRAKEN",
            Self::Hyperliquid => "HYPERLIQUID",
            Self::Coinbase => "COINBASE",
            Self::Yahoo => "YAHOO_FINANCE",
        }
    }

    /// Endpoint family that produced a record, for the provenance block.
    #[must_use]
    pub const fn endpoint(self) -> &'static str {
        match self {
            Self::Kraken => "/0/public",
            Self::Hyperliquid => "/info",
            Self::Coinbase => "/products",
            Self::Yahoo => "/v8/finance/chart",
        }
    }

    /// Whether the source is unofficial and feature-gated.
    #[must_use]
    pub const fn unofficial(self) -> bool {
        matches!(self, Self::Yahoo)
    }
}

/// Constructed venue adapters shared by the market commands.
///
/// Construction reads only the three base-URL environment overrides; it
/// performs no I/O, holds no credentials, and starts no background task.
#[derive(Debug)]
pub struct ProviderSet {
    kraken: KrakenRest,
    hyperliquid: HyperliquidRest,
    coinbase: CoinbaseRest,
}

impl ProviderSet {
    /// Builds the production adapters, honoring the base-URL overrides.
    ///
    /// # Errors
    ///
    /// Returns a config error when an adapter's HTTP client cannot be built
    /// (for example a broken TLS backend). A missing client is never replaced by
    /// one without timeouts.
    pub fn from_env() -> Result<Self, CliError> {
        let kraken = base_url(ENV_KRAKEN_BASE_URL).unwrap_or_else(|| KRAKEN_PUBLIC.to_owned());
        let hyperliquid =
            base_url(ENV_HYPERLIQUID_BASE_URL).unwrap_or_else(|| HYPERLIQUID_MAINNET.to_owned());
        let coinbase =
            base_url(ENV_COINBASE_BASE_URL).unwrap_or_else(|| COINBASE_EXCHANGE.to_owned());
        Self::with_base_urls(kraken, hyperliquid)?.with_coinbase_base_url(coinbase)
    }

    /// Builds Kraken and Hyperliquid adapters for explicit base URLs; the seam
    /// wiremock uses. Coinbase keeps its production base URL.
    ///
    /// # Errors
    ///
    /// Returns a config error when an adapter's HTTP client cannot be built.
    pub fn with_base_urls(
        kraken: impl Into<String>,
        hyperliquid: impl Into<String>,
    ) -> Result<Self, CliError> {
        Ok(Self {
            kraken: KrakenRest::with_base_url(kraken).map_err(data_error)?,
            hyperliquid: HyperliquidRest::with_base_url(hyperliquid).map_err(data_error)?,
            coinbase: CoinbaseRest::new().map_err(data_error)?,
        })
    }

    /// Replaces the Coinbase base URL, the seam the Coinbase CLI tests use.
    ///
    /// # Errors
    ///
    /// Returns a config error when the Coinbase HTTP client cannot be built.
    pub fn with_coinbase_base_url(mut self, coinbase: impl Into<String>) -> Result<Self, CliError> {
        self.coinbase = CoinbaseRest::with_base_url(coinbase).map_err(data_error)?;
        Ok(self)
    }

    /// Resolves the provider for `symbol`.
    ///
    /// An explicit `choice` must support the symbol; without one, Kraken wins
    /// for every symbol in its table, then Hyperliquid. Coinbase is never
    /// selected implicitly (it is a history seeder, D-016); unknown symbols
    /// fail closed instead of being guessed.
    ///
    /// # Errors
    ///
    /// Returns a typed validation error naming `symbol` (or `provider`) when
    /// no compiled provider supports the request, and a provider error when
    /// Yahoo is selected in a build without `unofficial-sources`.
    pub fn resolve(symbol: &str, choice: Option<ProviderChoice>) -> Result<Provider, CliError> {
        match choice {
            Some(ProviderChoice::Kraken) => {
                kraken_pair_for_symbol(symbol).map_err(data_error)?;
                Ok(Provider::Kraken)
            }
            Some(ProviderChoice::Hyperliquid) => {
                HyperliquidRest::coin_for_symbol(symbol).map_err(data_error)?;
                Ok(Provider::Hyperliquid)
            }
            Some(ProviderChoice::Coinbase) => {
                CoinbaseRest::product_for_symbol(symbol).map_err(data_error)?;
                Ok(Provider::Coinbase)
            }
            Some(ProviderChoice::Yahoo) => Ok(Provider::Yahoo),
            None => {
                if kraken_pair_for_symbol(symbol).is_ok() {
                    Ok(Provider::Kraken)
                } else if HyperliquidRest::coin_for_symbol(symbol).is_ok() {
                    Ok(Provider::Hyperliquid)
                } else {
                    Err(unsupported_symbol(symbol))
                }
            }
        }
    }

    /// Resolves the provider for a historical backfill.
    ///
    /// Same rule as [`Self::resolve`], plus one fallback: a symbol only
    /// Coinbase lists seeds from Coinbase instead of failing, because Coinbase
    /// exists here to seed history (D-016) and `data backfill` is its one
    /// supported surface. An explicit `--provider` still decides alone.
    ///
    /// # Errors
    ///
    /// Returns the [`Self::resolve`] error when the fallback does not apply.
    pub fn resolve_backfill(
        symbol: &str,
        choice: Option<ProviderChoice>,
    ) -> Result<Provider, CliError> {
        match Self::resolve(symbol, choice) {
            Ok(provider) => Ok(provider),
            Err(error) => {
                if choice.is_some() {
                    return Err(error);
                }
                CoinbaseRest::product_for_symbol(symbol)
                    .map(|_| Provider::Coinbase)
                    .map_err(|_| error)
            }
        }
    }

    /// Fetches a top-of-book quote for `symbol`.
    ///
    /// Hyperliquid publishes no ticker endpoint; its quote is one `l2Book`
    /// snapshot, so `last` stays `None` rather than inventing a trade price.
    ///
    /// # Errors
    ///
    /// Returns the mapped [`DataError`] for the selected venue, or a typed error
    /// when Yahoo is selected in a build without `unofficial-sources`.
    pub async fn ticker(&self, provider: Provider, symbol: &str) -> Result<Tick, CliError> {
        match provider {
            Provider::Kraken => self.kraken.ticker(symbol).await.map_err(data_error),
            Provider::Hyperliquid => {
                let book = self
                    .hyperliquid
                    .snapshot_book(symbol, 1)
                    .await
                    .map_err(data_error)?;
                Ok(Tick {
                    symbol: symbol.to_owned(),
                    venue: ProviderId::Hyperliquid,
                    last: None,
                    bid: book.best_bid(),
                    ask: book.best_ask(),
                    bid_qty: book.bids.first().map(|level| level.qty),
                    ask_qty: book.asks.first().map(|level| level.qty),
                    open_24h: None,
                    venue_time: book.venue_time,
                    received_at: book.received_at,
                    sequence: book.sequence,
                })
            }
            Provider::Yahoo => Err(yahoo_unavailable(symbol)),
            Provider::Coinbase => Err(history_seeder_only(symbol)),
        }
    }

    /// Fetches closed bars for `request` from one provider.
    ///
    /// Coinbase is rejected here on purpose: D-016 scopes it to `data
    /// backfill`, not to the `candles`/quote surface.
    ///
    /// # Errors
    ///
    /// Returns the mapped [`DataError`] for the selected venue, or a typed error
    /// for an unsupported provider.
    pub async fn bars(
        &self,
        provider: Provider,
        request: &BackfillRequest,
    ) -> Result<Vec<Bar>, CliError> {
        match provider {
            Provider::Kraken => self.kraken.backfill(request).await.map_err(data_error),
            Provider::Hyperliquid => self.hyperliquid.backfill(request).await.map_err(data_error),
            Provider::Yahoo => Err(yahoo_unavailable(&request.symbol)),
            Provider::Coinbase => Err(history_seeder_only(&request.symbol)),
        }
    }

    /// Fetches the current book for `symbol` at `depth` levels per side.
    ///
    /// # Errors
    ///
    /// Returns a typed validation error for a depth the venue cannot serve, the
    /// mapped [`DataError`] for the selected venue, or a typed error for an
    /// unsupported provider.
    pub async fn book(
        &self,
        provider: Provider,
        symbol: &str,
        depth: usize,
    ) -> Result<BookSnapshot, CliError> {
        match provider {
            Provider::Kraken => {
                if depth > ap_data::kraken::MAX_DEPTH {
                    return Err(CliError::validation(
                        "depth",
                        format!(
                            "Kraken Depth returns at most {} levels per side",
                            ap_data::kraken::MAX_DEPTH
                        ),
                    ));
                }
                self.kraken
                    .snapshot_book(symbol, depth)
                    .await
                    .map_err(data_error)
            }
            Provider::Hyperliquid => {
                if depth > HYPERLIQUID_BOOK_DEPTH {
                    return Err(CliError::validation(
                        "depth",
                        format!(
                            "Hyperliquid l2Book returns at most {HYPERLIQUID_BOOK_DEPTH} levels per side"
                        ),
                    ));
                }
                self.hyperliquid
                    .snapshot_book(symbol, depth)
                    .await
                    .map_err(data_error)
            }
            Provider::Yahoo => Err(yahoo_unavailable(symbol)),
            Provider::Coinbase => Err(history_seeder_only(symbol)),
        }
    }

    /// Fetches `request` one page at a time and merges the results.
    ///
    /// This is the one market path Coinbase serves: `data backfill` seeds
    /// local Parquet history through it (D-016).
    ///
    /// # Errors
    ///
    /// Returns the mapped [`DataError`] from [`ap_data::backfill_paged`], or a
    /// typed error for an unsupported provider.
    pub async fn backfill_paged(
        &self,
        provider: Provider,
        request: BackfillRequest,
        page: SignedDuration,
    ) -> Result<Vec<Bar>, CliError> {
        match provider {
            Provider::Kraken => {
                ap_data::backfill_paged(&self.kraken, request, page, BACKFILL_PAGE_SPACING)
                    .await
                    .map_err(data_error)
            }
            Provider::Hyperliquid => {
                ap_data::backfill_paged(&self.hyperliquid, request, page, BACKFILL_PAGE_SPACING)
                    .await
                    .map_err(data_error)
            }
            Provider::Coinbase => {
                ap_data::backfill_paged(&self.coinbase, request, page, BACKFILL_PAGE_SPACING)
                    .await
                    .map_err(data_error)
            }
            Provider::Yahoo => Err(yahoo_unavailable(&request.symbol)),
        }
    }
}

/// Hyperliquid `l2Book` returns at most 20 levels per side.
const HYPERLIQUID_BOOK_DEPTH: usize = 20;

/// Reads a non-empty base-URL override.
fn base_url(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Maps an [`ap_data`] failure onto the CLI error contract.
///
/// User-input failures become `validation` errors with the offending field;
/// venue, transport, and protocol failures become `config` errors because the
/// Phase 1 error kinds predate market data. Messages carry no URL or credential.
#[must_use]
pub fn data_error(error: DataError) -> CliError {
    match error {
        DataError::InvalidRequest { field, reason } => CliError::validation(field, reason),
        DataError::UnsupportedCapability { capability } => CliError::validation(
            "provider",
            format!("the selected provider does not support {capability}"),
        ),
        DataError::Venue { venue, message } => {
            CliError::new(ErrorKind::Config, format!("{venue:?} venue: {message}"))
        }
        DataError::Protocol { message } => CliError::new(
            ErrorKind::Config,
            format!("market-data protocol: {message}"),
        ),
        DataError::Shutdown => {
            CliError::new(ErrorKind::Config, "market-data source is shutting down")
        }
        other => CliError::new(ErrorKind::Config, other.to_string()),
    }
}

/// Typed failure for a symbol no compiled provider lists.
fn unsupported_symbol(symbol: &str) -> CliError {
    CliError::validation(
        "symbol",
        format!(
            "{symbol:?} is not mapped to a compiled provider; Yahoo Finance requires a build with the `unofficial-sources` feature"
        ),
    )
}

/// Typed failure for an explicitly requested Yahoo quote in this build.
fn yahoo_unavailable(symbol: &str) -> CliError {
    CliError::validation(
        "provider",
        format!(
            "Yahoo Finance is not compiled into this build (`unofficial-sources` is off); {symbol:?} has no available provider"
        ),
    )
}

/// Typed failure for a Coinbase request outside the history seeder.
///
/// D-016 approves Coinbase public candles for seeding local history only, so
/// the quote, book, and `candles` paths must point the caller at `data
/// backfill` instead of quietly trading a research source for a quote source.
fn history_seeder_only(symbol: &str) -> CliError {
    CliError::validation(
        "provider",
        format!(
            "Coinbase is a history seeder only (D-016), never a quote or book source; {symbol:?} can be seeded with `algopal data backfill --provider coinbase`"
        ),
    )
}

/// Resolves the CLI's short ticker form to an exact registry symbol.
///
/// The command surface in `TARGET_ARCHITECTURE` section 10.2 uses `BTC` and
/// `EURUSD`, while the registry and every venue adapter use `BTC/USD` and
/// `EUR/USD`. This alias is derived from the explicit Kraken table itself — the
/// slash-stripped form (`EURUSD`) and the base ticker (`BTC`) of each registry
/// symbol — so it can only ever point at an instrument that already exists. It
/// never guesses a quote currency, never folds case, and leaves an unknown
/// spelling untouched for `resolve` to reject.
#[must_use]
pub fn canonical_symbol(input: &str) -> String {
    if kraken_pair_for_symbol(input).is_ok() || HyperliquidRest::coin_for_symbol(input).is_ok() {
        return input.to_owned();
    }
    KRAKEN_PAIRS
        .iter()
        .find(|pair| {
            pair.symbol
                .split_once('/')
                .is_some_and(|(base, quote)| format!("{base}{quote}") == input || base == input)
        })
        .map_or_else(|| input.to_owned(), |pair| pair.symbol.to_owned())
}

/// Parses an `YYYY-MM-DD` date as midnight UTC.
///
/// # Errors
///
/// Returns a typed validation error naming `field` when the text is not an ISO
/// date or the midnight instant is not representable.
pub fn parse_date(text: &str, field: &'static str) -> Result<Timestamp, CliError> {
    let trimmed = text.trim();
    let date = trimmed.parse::<Date>().map_err(|error| {
        CliError::validation(field, format!("expected YYYY-MM-DD, got {text:?}: {error}"))
    })?;
    date.to_zoned(TimeZone::UTC)
        .map(|zoned| zoned.timestamp())
        .map_err(|error| CliError::validation(field, format!("{text:?}: {error}")))
}

/// Parses the CLI timeframe spelling into a [`Timeframe`].
///
/// # Errors
///
/// Returns a typed validation error naming `tf` for an unsupported spelling.
pub fn parse_timeframe(text: &str) -> Result<Timeframe, CliError> {
    match text.trim() {
        "1m" => Ok(Timeframe::M1),
        "5m" => Ok(Timeframe::M5),
        "15m" => Ok(Timeframe::M15),
        "1h" => Ok(Timeframe::H1),
        "4h" => Ok(Timeframe::H4),
        "1d" => Ok(Timeframe::D1),
        other => Err(CliError::validation(
            "tf",
            format!("unsupported timeframe {other:?}; expected 1m, 5m, 15m, 1h, 4h or 1d"),
        )),
    }
}

/// Wire spelling of a [`Timeframe`], for the JSON payload.
#[must_use]
pub const fn timeframe_name(timeframe: Timeframe) -> &'static str {
    match timeframe {
        Timeframe::S1 => "1s",
        Timeframe::M1 => "1m",
        Timeframe::M5 => "5m",
        Timeframe::M15 => "15m",
        Timeframe::H1 => "1h",
        Timeframe::H4 => "4h",
        Timeframe::D1 => "1d",
        _ => "unknown",
    }
}

/// Sensible `backfill_paged` window for a timeframe.
///
/// Kraken only serves the most recent ~720 OHLC entries and Hyperliquid weights
/// a candle request by the bars returned, so a long backfill must be split into
/// bounded pages: one day for `1m`, one week for `5m`/`15m`, one month for
/// `1h`, and one quarter for `4h`/`1d`.
#[must_use]
pub const fn backfill_page(timeframe: Timeframe) -> SignedDuration {
    let hours = match timeframe {
        Timeframe::M1 => 24,
        Timeframe::M5 | Timeframe::M15 => 24 * 7,
        Timeframe::H4 | Timeframe::D1 => 24 * 90,
        // `1h` and any variant added later: one month.
        _ => 24 * 30,
    };
    SignedDuration::from_hours(hours)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use ap_core::enums::Timeframe;
    use clap::Parser;
    use jiff::SignedDuration;

    use super::{
        Provider, ProviderSet, backfill_page, canonical_symbol, parse_date, parse_timeframe, phase,
        phase_of,
    };
    use crate::cli::{Cli, ProviderChoice};

    fn command(args: &[&str]) -> crate::cli::Command {
        let mut raw = vec!["algopal"];
        raw.extend_from_slice(args);
        let cli = Cli::try_parse_from(raw).unwrap();
        cli.command.unwrap()
    }

    #[test]
    fn every_stub_phase_matches_the_roadmap() {
        assert_eq!(phase_of(&command(&["book", "BTC/USD"])), phase::MARKET_DATA);
        assert_eq!(
            phase_of(&command(&[
                "backtest",
                "--strategy",
                "s",
                "--symbol",
                "BTC/USD",
                "--from",
                "x"
            ])),
            phase::QUANT
        );
        assert_eq!(
            phase_of(&command(&["order", "confirm", "id"])),
            phase::ENGINE
        );
        assert_eq!(phase_of(&command(&["agent", "approvals"])), phase::AI);
        assert_eq!(phase_of(&command(&["plugin", "list"])), phase::MCP);
    }

    #[test]
    fn a_stub_may_name_the_current_phase_but_never_an_earlier_one() {
        // `bots` is a Phase 5 noun whose engine half is still in progress, so a
        // stub for it may say "available in Phase 5" while `PHASE` is 5.
        assert!(phase_of(&command(&["bots", "list"])) >= crate::PHASE);
        // Implemented nouns share the ENGINE arm only to keep the table
        // exhaustive; they never reach it through `dispatch`.
        assert_eq!(phase_of(&command(&["daemon", "run"])), phase::ENGINE);
        // Later-phase stubs must stay strictly ahead of the build.
        for command in [command(&["secrets", "list"]), command(&["mcp", "serve"])] {
            assert!(phase_of(&command) > crate::PHASE);
        }
    }

    #[test]
    fn resolves_kraken_before_hyperliquid_and_rejects_unknown_symbols() {
        for symbol in ["BTC/USD", "ETH/USD", "EUR/USD", "GBP/USD", "PAXG/USD"] {
            assert_eq!(
                ProviderSet::resolve(symbol, None).unwrap(),
                Provider::Kraken,
                "{symbol} is a Kraken symbol"
            );
        }
        let error = ProviderSet::resolve("SPY", None).unwrap_err();
        assert_eq!(error.field(), Some("symbol"));
        assert!(error.to_string().contains("unofficial-sources"));
    }

    #[test]
    fn backfill_falls_back_to_coinbase_for_coinbase_only_symbols() {
        let only_coinbase = ap_data::UNIVERSE
            .iter()
            .find(|entry| {
                entry.kraken.is_none() && entry.hyperliquid.is_none() && entry.coinbase.is_some()
            })
            .expect("the universe carries a Coinbase-only symbol");
        assert!(
            ProviderSet::resolve(only_coinbase.symbol, None).is_err(),
            "{} must stay unsupported for quote/candles",
            only_coinbase.symbol
        );
        assert_eq!(
            ProviderSet::resolve_backfill(only_coinbase.symbol, None).unwrap(),
            Provider::Coinbase
        );
        assert!(
            ProviderSet::resolve_backfill(only_coinbase.symbol, Some(ProviderChoice::Kraken))
                .is_err(),
            "an explicit venue decides alone"
        );
    }

    #[test]
    fn explicit_provider_must_support_the_symbol() {
        assert_eq!(
            ProviderSet::resolve("BTC/USD", Some(ProviderChoice::Hyperliquid)).unwrap(),
            Provider::Hyperliquid
        );
        assert!(ProviderSet::resolve("EUR/USD", Some(ProviderChoice::Hyperliquid)).is_err());
        assert!(ProviderSet::resolve("SPY", Some(ProviderChoice::Kraken)).is_err());
        assert_eq!(
            ProviderSet::resolve("SPY", Some(ProviderChoice::Yahoo)).unwrap(),
            Provider::Yahoo
        );
        assert_eq!(
            ProviderSet::resolve("BTC/USD", Some(ProviderChoice::Coinbase)).unwrap(),
            Provider::Coinbase
        );
        assert!(
            ProviderSet::resolve("EUR/USD", Some(ProviderChoice::Coinbase)).is_err(),
            "Coinbase does not list a EUR/USD product"
        );
    }

    #[test]
    fn coinbase_is_never_resolved_implicitly() {
        for symbol in ["BTC/USD", "ETH/USD", "SOL/USD", "PAXG/USD"] {
            assert_eq!(
                ProviderSet::resolve(symbol, None).unwrap(),
                Provider::Kraken,
                "{symbol} must stay on the default Kraken path"
            );
        }
    }

    #[test]
    fn provider_names_are_stable() {
        assert_eq!(Provider::Kraken.as_str(), "KRAKEN");
        assert_eq!(Provider::Hyperliquid.as_str(), "HYPERLIQUID");
        assert_eq!(Provider::Coinbase.as_str(), "COINBASE");
        assert_eq!(Provider::Yahoo.as_str(), "YAHOO_FINANCE");
        assert!(!Provider::Kraken.unofficial());
        assert!(!Provider::Coinbase.unofficial());
        assert!(Provider::Yahoo.unofficial());
    }

    #[test]
    fn short_tickers_resolve_to_registry_symbols() {
        assert_eq!(canonical_symbol("BTC"), "BTC/USD");
        assert_eq!(canonical_symbol("ETH"), "ETH/USD");
        assert_eq!(canonical_symbol("EURUSD"), "EUR/USD");
        assert_eq!(canonical_symbol("EUR"), "EUR/USD");
        assert_eq!(canonical_symbol("BTCUSD"), "BTC/USD");
        assert_eq!(canonical_symbol("BTC/USD"), "BTC/USD");
        assert_eq!(canonical_symbol("NOPE"), "NOPE");
        assert_eq!(canonical_symbol("btc"), "btc");
    }

    #[test]
    fn parses_dates_and_timeframes() {
        let instant = parse_date("2027-01-13", "from").unwrap();
        assert_eq!(instant.to_string(), "2027-01-13T00:00:00Z");
        assert!(parse_date("13/01/2027", "from").is_err());
        assert_eq!(parse_timeframe("4h").unwrap(), Timeframe::H4);
        assert!(parse_timeframe("2h").is_err());
    }

    #[test]
    fn page_spans_follow_the_timeframe() {
        assert_eq!(backfill_page(Timeframe::M1), SignedDuration::from_hours(24));
        assert_eq!(
            backfill_page(Timeframe::M15),
            SignedDuration::from_hours(24 * 7)
        );
        assert_eq!(
            backfill_page(Timeframe::H1),
            SignedDuration::from_hours(720)
        );
        assert_eq!(
            backfill_page(Timeframe::D1),
            SignedDuration::from_hours(2160)
        );
    }
}
