//! The `algopal` command tree.
//!
//! The help text of a command is also its line in `docs/COMMANDS.md`. A command that
//! is only planned says so at the end of its first line; what each command does is
//! decided in [`crate::commands`].

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;

/// Terminal-first quantitative research and paper-trading platform.
///
/// A bare `algopal` opens the terminal UI already streaming the whole public
/// universe: every symbol ticks, folds into one `1m` bar a minute, charts on
/// demand, and is saved to history. `--offline` opens it with no market feed.
///
/// Paper trading only: no command sends an order to an exchange. Live trading is a
/// compile-time feature that is never enabled in a released binary.
#[derive(Debug, Parser)]
#[allow(clippy::struct_excessive_bools)]
#[command(
    name = "algopal",
    bin_name = "algopal",
    version,
    about = "Quantitative research, backtesting, and paper trading",
    propagate_version = true,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Emit one versioned JSON object instead of human-readable text.
    #[arg(long, global = true)]
    pub json: bool,

    /// Linear, screen-reader-friendly output with no box drawing or colour.
    #[arg(long, global = true)]
    pub plain: bool,

    /// Execution mode. Only `paper` is available: live trading is never
    /// compiled into a released binary.
    #[arg(long, global = true, value_enum, default_value = "paper")]
    pub mode: ModeChoice,

    /// Stream the documented trio (`BTC`, `ETH`, `SOL`) instead of the tape.
    ///
    /// A bare start already streams the public tape (every compiled symbol), so
    /// this flag only narrows the feed; `algopal live` uses it for its symbols.
    #[arg(long = "live", alias = "live-feed")]
    pub live: bool,

    /// Stream the whole universe's public tape (the default; kept for scripts).
    #[arg(long)]
    pub universe: bool,

    /// Open the TUI with no market feed at all.
    ///
    /// Every TUI start streams the public tape — one quote per compiled symbol
    /// and a `1m` bar per symbol — unless this flag or `--venue` is given.
    #[arg(long)]
    pub offline: bool,

    /// Venue for `--live` WebSocket preview (`hyperliquid`, `hl-testnet`, `kraken`).
    /// Without it, the configured `[data].streaming` chain is used, in order.
    #[arg(long)]
    pub venue: Option<String>,

    /// Symbol to focus on TUI startup (for example `BTC` or `BTC/USD`).
    #[arg(short = 's', long)]
    pub symbol: Option<String>,

    /// Open the 2×2 synchronized MTF chart grid on TUI startup.
    #[arg(long)]
    pub mtf: bool,

    /// Apply a named layout preset on TUI startup (`default`, `scalping`, `swing`, `quant`, `ops`).
    #[arg(short = 'p', long)]
    pub preset: Option<String>,

    /// Apply a built-in TUI theme (`obsidian`, `alabaster`, `amber`, `green`, `mono`, `dos`, `cyber`, `contrast`).
    #[arg(long)]
    pub theme: Option<String>,

    /// Ledger whose daemon the app shows. The app can also stop its trading and give
    /// it paper orders. Defaults to `<data dir>/ledger.sqlite`.
    // An id of its own: `bots` and `engine` have a global `--store`, and clap
    // copies a global value into every argument with the same id, this one too.
    #[arg(id = "app_store", long = "store", value_name = "PATH")]
    pub store: Option<PathBuf>,

    /// Command to run. Without one, `algopal` opens the TUI.
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Top-level nouns.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Launch the interactive TUI with optional preset, MTF grid, and live WS flags.
    #[command(visible_alias = "ui")]
    Tui(TuiArgs),
    /// Open Markets directly with a read-only live WebSocket feed (`algopal --live`).
    Live(LiveArgs),
    /// Run a read-only `DuckDB` SQL query over local Parquet market history.
    #[command(visible_alias = "query")]
    Sql(SqlArgs),
    /// Run and control the local daemon.
    Daemon(DaemonArgs),
    /// Run the trading engine and control every bot at once.
    Engine(EngineArgs),
    /// Show the latest quote for one or more symbols.
    #[command(visible_alias = "q")]
    Quote(QuoteArgs),
    /// Print historical candles.
    #[command(visible_alias = "c")]
    Candles(CandlesArgs),
    /// Print the order book for a symbol.
    #[command(visible_alias = "ob")]
    Book(BookArgs),
    /// Stream one live public quote per symbol for the whole universe.
    Tape(TapeArgs),
    /// Download and inspect historical data.
    Data(DataArgs),
    /// Show scheduled macro releases from official ICS calendars.
    Calendar(CalendarArgs),
    /// Run a backtest over historical bars.
    #[command(visible_alias = "bt")]
    Backtest(BacktestArgs),
    /// Create, validate, and promote strategies.
    #[command(visible_alias = "strat")]
    Strategy(StrategyArgs),
    /// Rank every built-in strategy at the latest closed bar.
    #[command(visible_alias = "sc")]
    Scan(ScanArgs),
    /// Preview, confirm and cancel orders (paper only).
    Order(OrderArgs),
    /// Show every open position at its latest mark.
    Positions(PositionsArgs),
    /// List the orders that are still working.
    Orders(OrdersArgs),
    /// List executed trades.
    Fills(FillsArgs),
    /// Create and control trading bots.
    Bots(BotsArgs),
    /// Show and change risk limits.
    Risk(RiskArgs),
    /// Move paper cash and start a fresh paper epoch.
    Paper(PaperArgs),
    /// Import data from another application's storage.
    Import(ImportArgs),
    /// Run ledger retention and compaction governance.
    Ledger(LedgerArgs),
    /// Inspect and maintain the SQLite ledger file.
    Db(DbArgs),
    /// Manage the event-store schema (explicit migration with backup).
    Store(StoreArgs),
    /// Back up and restore the ledger, config, and bot registry.
    Backup(BackupArgs),
    /// Engage the kill switch.
    Kill(KillArgs),
    /// Record the price marks that paper orders are valued and confirmed at.
    Mark(MarkArgs),
    /// Ask the embedded agent a question (planned, not in this build).
    Ask(AskArgs),
    /// Run agents and manage the approval queue (planned, not in this build).
    Agent(AgentArgs),
    /// Let programs with a language model read from the daemon (MCP).
    Mcp(McpArgs),
    /// Search, install, and inspect WASM plugins (planned, not in this build).
    Plugin(PluginArgs),
    /// Tail, verify, and export the audit log.
    Audit(AuditArgs),
    /// Show where the configuration is, and validate it.
    Config(ConfigArgs),
    /// Read, write, and list OS keyring credentials (`creds` also works).
    #[command(visible_alias = "creds")]
    Secrets(SecretsArgs),
    /// Report build and environment health.
    Doctor(DoctorArgs),
    /// Manage price alert rules and read triggered events (never places orders).
    Alerts(AlertsArgs),
    /// Guided offline-first tour: backtest, Reality Check, tearsheet, paper bot and audit.
    Tour(TourArgs),
    /// Print shell completion scripts.
    Completions(CompletionsArgs),
}

impl Command {
    /// Whether this can only make trading less. Such a command has to work whatever
    /// happens to an installation that it does not concern.
    #[must_use]
    pub const fn only_stops(&self) -> bool {
        match self {
            Self::Kill(args) => {
                matches!(args.command, KillCommand::Halt(_) | KillCommand::Flatten(_))
            }
            Self::Bots(args) => matches!(
                args.command,
                BotsCommand::Pause(_) | BotsCommand::Stop(_) | BotsCommand::Halt(_)
            ),
            Self::Engine(args) => {
                matches!(args.command, EngineCommand::Pause | EngineCommand::Stop)
            }
            Self::Daemon(args) => matches!(args.command, DaemonCommand::Stop(_)),
            Self::Order(args) => matches!(args.command, OrderCommand::Cancel(_)),
            _ => false,
        }
    }
}

/// `algopal doctor`: system, configuration, ledger, daemon and clock checks.
#[derive(Debug, Clone, Args)]
pub struct DoctorArgs {
    /// Ledger store to inspect (defaults to `<data dir>/ledger.sqlite`).
    #[arg(long)]
    pub store: Option<PathBuf>,
    /// Compare the system clock with a public exchange time endpoint.
    #[arg(long)]
    pub online: bool,
    /// Time endpoint answering JSON with `epoch` (seconds) or `serverTimeMs`.
    #[arg(long, requires = "online")]
    pub time_url: Option<String>,
    /// Remove key files left behind by daemons that are not running.
    #[arg(long)]
    pub clean_tokens: bool,
}

/// `algopal alerts`: price alert rules and triggered events. Never places orders.
#[derive(Debug, Clone, Args)]
pub struct AlertsArgs {
    /// Alert action to run.
    #[command(subcommand)]
    pub command: AlertCommand,
    /// Ledger whose alerts these are (defaults to the configured data directory).
    #[arg(long, global = true)]
    pub store: Option<PathBuf>,
}

/// Price alert actions.
#[derive(Debug, Clone, Subcommand)]
pub enum AlertCommand {
    /// List configured alert rules.
    List,
    /// Add a price alert rule.
    Add(AlertsAddArgs),
    /// Enable a disabled alert rule.
    Enable(AlertsIdArgs),
    /// Disable an alert rule without deleting it.
    Disable(AlertsIdArgs),
    /// Delete an alert rule (its recorded events stay).
    Remove(AlertsIdArgs),
    /// List triggered alert events, newest first.
    Events(AlertsEventsArgs),
}

/// Fields of `algopal alerts add`.
#[derive(Debug, Clone, Args)]
pub struct AlertsAddArgs {
    /// Symbol to watch (for example `BTC` or `BTC/USD`).
    pub symbol: String,
    /// Condition: `price_above`, `price_below`, `rsi_above`, `rsi_below`, `drawdown_above`.
    pub condition: String,
    /// Threshold (price, RSI points, or drawdown percent).
    pub threshold: String,
    /// Severity: `info`, `warn`, or `critical`.
    #[arg(long, default_value = "warn")]
    pub severity: String,
    /// Seconds before the rule can trigger again (clamped to 30-86400; default 300).
    #[arg(long)]
    pub cooldown: Option<u32>,
    /// Webhook destination secret reference: `env:NAME` or `keyring:name`.
    #[arg(long = "webhook-ref")]
    pub webhook_ref: Option<String>,
}

/// Fields naming one alert rule.
#[derive(Debug, Clone, Args)]
pub struct AlertsIdArgs {
    /// Alert rule identifier.
    pub id: String,
}

/// Fields of `algopal alerts events`.
#[derive(Debug, Clone, Args)]
pub struct AlertsEventsArgs {
    /// Maximum events to return, newest first.
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
}

/// Fields of `algopal engine <action>`.
#[derive(Debug, Clone, Args)]
pub struct EngineArgs {
    /// Engine action to run.
    #[command(subcommand)]
    pub command: EngineCommand,
    /// Ledger file (defaults to the configured data directory).
    #[arg(long, global = true)]
    pub store: Option<PathBuf>,
}

/// Engine actions.
///
/// `run` and `stop` are the daemon's own lifecycle: the engine is the daemon's
/// trading half, not a second process.
#[derive(Debug, Clone, Subcommand)]
pub enum EngineCommand {
    /// Run the daemon (and its engine) in the foreground.
    Run,
    /// Stop the daemon that owns the engine.
    Stop,
    /// Pause every bot that can be paused.
    Pause,
    /// Resume every paused bot.
    Resume,
    /// Report the engine's counters and series.
    Status,
}

/// `algopal daemon <action>`.
#[derive(Debug, Clone, Args)]
pub struct DaemonArgs {
    /// Daemon action to run.
    #[command(subcommand)]
    pub command: DaemonCommand,
}

/// Daemon lifecycle actions.
#[derive(Debug, Clone, Subcommand)]
pub enum DaemonCommand {
    /// Run the daemon in the foreground.
    Run(DaemonRunArgs),
    /// Start the daemon in the background and return once it answers.
    ///
    /// It runs on when the terminal is closed, until `daemon stop`, until you sign
    /// out or until the computer shuts down. Start it again after that: the ledger,
    /// the bots and the open orders are picked up where they were.
    Start(DaemonRunArgs),
    /// Stop a running daemon.
    Stop(DaemonStoreArgs),
    /// Report daemon health.
    Status(DaemonStoreArgs),
    /// Report daemon health for monitoring: uptime, heartbeat age, kill switch
    /// and open orders in one document.
    Health(DaemonStoreArgs),
    /// Rotate every IPC client key; current callers drain during a grace period.
    RotateAuth(DaemonStoreArgs),
    /// Print or follow the daemon log.
    Logs(DaemonLogsArgs),
    /// Notify when the daemon should be running and is not.
    ///
    /// The daemon itself cannot say that it died or that the computer was off, so
    /// have the system's task scheduler run this, for example every hour. It stays
    /// quiet while the daemon answers and after `daemon stop`.
    Check(DaemonCheckArgs),
}

/// Options of `daemon check`.
#[derive(Debug, Clone, Args)]
pub struct DaemonCheckArgs {
    /// Ledger whose daemon is checked.
    #[command(flatten)]
    pub store: DaemonStoreArgs,
    /// Show a test notification instead, to see that alerts reach you.
    #[arg(long)]
    pub test_notification: bool,
}

/// Options of `daemon run` and `daemon status`.
#[derive(Debug, Clone, Args)]
pub struct DaemonStoreArgs {
    /// Event store the daemon owns; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Options of `daemon run` and `daemon start`: where the ledger is, and what it
/// streams.
#[derive(Debug, Clone, Args)]
pub struct DaemonRunArgs {
    /// Ledger file and data directory.
    #[command(flatten)]
    pub store: DaemonStoreArgs,
    /// Stream a public venue feed into the engine (paper only).
    #[arg(long = "live", alias = "live-feed")]
    pub live: bool,
    /// Public venue to stream: `hyperliquid`, `hl-testnet`, or `kraken`.
    #[arg(long, default_value = "hyperliquid", requires = "live")]
    pub venue: String,
    /// Symbols to stream; repeat the flag or separate with commas.
    #[arg(
        long = "symbols",
        value_delimiter = ',',
        default_value = "BTC/USD,ETH/USD,SOL/USD",
        requires = "live"
    )]
    pub symbols: Vec<String>,
    /// Set by `daemon start`: nobody reads the output, so log to the file only.
    #[arg(long, hide = true)]
    pub background: bool,
}

/// Options of `daemon logs`.
#[derive(Debug, Clone, Args)]
pub struct DaemonLogsArgs {
    /// Newest lines to print.
    #[arg(short = 'n', long, value_name = "N", default_value_t = 50)]
    pub lines: usize,
    /// Go on printing new lines until Ctrl-C.
    #[arg(short = 'f', long)]
    pub follow: bool,
}

/// `algopal quote <symbol>...`.
#[derive(Debug, Args)]
pub struct QuoteArgs {
    /// Instrument symbols, for example `BTC/USD`, `ETH/USD`, `EUR/USD`.
    #[arg(required = true, value_name = "SYMBOL")]
    pub symbols: Vec<String>,
    /// Provider to use instead of resolving one from the symbol.
    #[arg(long, value_enum, value_name = "PROVIDER")]
    pub provider: Option<ProviderChoice>,
}

/// Execution mode selected on the command line.
///
/// The ledger CLI is paper only. The variants exist so `--mode live` and
/// `--mode testnet` fail with an explanation instead of a clap typo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ModeChoice {
    /// Simulated trading in the local paper ledger.
    Paper,
    /// Venue testnet; not implemented by the ledger CLI yet.
    Testnet,
    /// Real-money trading; never compiled into a released binary.
    Live,
}

impl ModeChoice {
    /// The wire spelling used in messages.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Paper => "paper",
            Self::Testnet => "testnet",
            Self::Live => "live",
        }
    }
}

/// Market-data provider selection for a single request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProviderChoice {
    /// Kraken public Spot REST.
    Kraken,
    /// Hyperliquid public `POST /info`.
    Hyperliquid,
    /// Coinbase Exchange public candles; history seeding (`data backfill`) only.
    Coinbase,
    /// Yahoo Finance chart v8; requires a build with `unofficial-sources`.
    Yahoo,
}

/// `algopal candles <symbol>`.
#[derive(Debug, Args)]
pub struct CandlesArgs {
    /// Instrument symbol.
    pub symbol: String,
    /// Bar timeframe, for example `1m`, `1h`, or `1d`.
    #[arg(long, value_name = "TF", default_value = "1h")]
    pub tf: String,
    /// Maximum number of bars to print.
    #[arg(long, value_name = "N", default_value_t = 500)]
    pub limit: u32,
    /// Emit CSV instead of a table.
    #[arg(long)]
    pub csv: bool,
    /// Provider to use instead of resolving one from the symbol.
    #[arg(long, value_enum, value_name = "PROVIDER")]
    pub provider: Option<ProviderChoice>,
}

/// `algopal book <symbol>`.
#[derive(Debug, Args)]
pub struct BookArgs {
    /// Instrument symbol.
    pub symbol: String,
    /// Number of price levels per side.
    #[arg(long, value_name = "N", default_value_t = 20)]
    pub depth: u16,
    /// Provider to use instead of resolving one from the symbol.
    #[arg(long, value_enum, value_name = "PROVIDER")]
    pub provider: Option<ProviderChoice>,
}

/// `algopal calendar`.
#[derive(Debug, Args)]
pub struct CalendarArgs {
    /// First date to include, `YYYY-MM-DD`.
    #[arg(long, value_name = "DATE")]
    pub from: String,
    /// Exclusive last date, `YYYY-MM-DD`.
    #[arg(long, value_name = "DATE")]
    pub to: String,
    /// ICS schedule to import; repeatable. Prefix a locally downloaded BLS file
    /// with `bls:` (a bare path is read as a BEA schedule).
    #[arg(long = "ics", value_name = "SOURCE:PATH")]
    pub ics: Vec<String>,
    /// Override file; defaults to `<config dir>/calendar_overrides.toml` when present.
    #[arg(long, value_name = "PATH")]
    pub overrides: Option<PathBuf>,
    /// Maximum number of events to print.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
}

/// `algopal data <action>`.
#[derive(Debug, Args)]
pub struct DataArgs {
    /// Data action to run.
    #[command(subcommand)]
    pub command: DataCommand,
}

/// Data actions.
#[derive(Debug, Subcommand)]
pub enum DataCommand {
    /// Download historical bars into the local history store.
    Backfill(BackfillArgs),
    /// Compact partitioned Parquet history into one file per partition per UTC day.
    Compact(CompactArgs),
    /// List the symbol universe and the venue spellings of each symbol.
    Symbols(SymbolsArgs),
    /// Fill one day of `1m` history for every symbol the public tape streams.
    Warm(WarmArgs),
}

/// Options of `data compact`.
#[derive(Debug, Args)]
pub struct CompactArgs {
    /// Skip Parquet parts modified more recently than this many seconds (default 1 hour).
    #[arg(long, value_name = "SECONDS", default_value_t = 3_600)]
    pub min_age: u64,
    /// Optional retention window in UTC days; prune bars older than today - DAYS.
    #[arg(long, value_name = "DAYS")]
    pub retention_days: Option<u32>,
    /// Also compact aged parts belonging to today's still-open UTC day.
    #[arg(long)]
    pub include_today: bool,
    /// Report what compaction would change without writing or deleting files.
    #[arg(long)]
    pub dry_run: bool,
}

/// Options of `data warm`.
#[derive(Debug, Args)]
pub struct WarmArgs {
    /// Bars to ask each venue for per symbol.
    #[arg(long, value_name = "BARS", default_value_t = 1_440)]
    pub bars: u32,
    /// Warm even when a recent warm is still fresh.
    #[arg(long)]
    pub force: bool,
}

/// Options of `data symbols`.
#[derive(Debug, Args)]
pub struct SymbolsArgs {
    /// Only symbols this venue lists.
    #[arg(long, value_enum, value_name = "VENUE")]
    pub venue: Option<ProviderChoice>,
    /// Only symbols containing this text, ignoring case.
    #[arg(long, value_name = "TEXT")]
    pub search: Option<String>,
}

/// Options of `algopal tape`.
#[derive(Debug, Args)]
pub struct TapeArgs {
    /// Symbols to stream, comma separated; defaults to the whole universe.
    #[arg(long, value_delimiter = ',', value_name = "SYMBOLS")]
    pub symbols: Vec<String>,
    /// Seconds of ticks to collect before printing the snapshot.
    #[arg(long, value_name = "SECONDS", default_value_t = 10)]
    pub seconds: u64,
    /// Only print symbols carried by this venue.
    #[arg(long, value_enum, value_name = "VENUE")]
    pub venue: Option<ProviderChoice>,
}

/// Options of `data backfill`.
#[derive(Debug, Args)]
pub struct BackfillArgs {
    /// Instrument symbol.
    pub symbol: String,
    /// Bar timeframe.
    #[arg(long, value_name = "TF", default_value = "1m")]
    pub tf: String,
    /// First date to fetch, `YYYY-MM-DD`.
    #[arg(long, value_name = "DATE")]
    pub from: String,
    /// Exclusive last date, `YYYY-MM-DD`; defaults to now.
    #[arg(long, value_name = "DATE")]
    pub to: Option<String>,
    /// Provider to use instead of resolving one from the symbol.
    #[arg(long, value_enum, value_name = "PROVIDER")]
    pub provider: Option<ProviderChoice>,
}

/// `algopal backtest`.
#[derive(Debug, Args)]
pub struct BacktestArgs {
    /// Built-in strategy id, for example `ema_crossover`.
    #[arg(long)]
    pub strategy: String,
    /// Instrument symbol.
    #[arg(long)]
    pub symbol: String,
    /// Bar timeframe.
    #[arg(long, value_name = "TF", default_value = "1h")]
    pub tf: String,
    /// First date to test, `YYYY-MM-DD`.
    #[arg(long, value_name = "DATE")]
    pub from: String,
    /// Add walk-forward windows.
    #[arg(long)]
    pub wf: bool,
    /// Annualize as the reference web app does: as if every market were open 24
    /// hours a day, all year. The default counts the bars of the market's own
    /// session calendar.
    #[arg(long)]
    pub compat: bool,
    /// Request combinatorial purged cross-validation (`--cpcv`).
    #[arg(long)]
    pub cpcv: bool,
    /// Number of contiguous base groups for `--cpcv`.
    #[arg(long, value_name = "GROUPS", default_value_t = 6)]
    pub cpcv_groups: usize,
    /// Number of base groups held out per `--cpcv` split.
    #[arg(long, value_name = "TEST_GROUPS", default_value_t = 2)]
    pub cpcv_test_groups: usize,
    /// Bars purged on each side of every `--cpcv` test group.
    #[arg(long, value_name = "BARS", default_value_t = 1)]
    pub cpcv_purge: usize,
    /// Extra embargo bars after each `--cpcv` test group and purge window.
    #[arg(long, value_name = "BARS", default_value_t = 1)]
    pub cpcv_embargo: usize,
    /// Write an offline, self-contained HTML tearsheet to this path.
    ///
    /// The report includes the equity curve, drawdown, monthly returns,
    /// MAE/MFE excursions, the trade table and a Reality-Check block. It is
    /// additive and never changes the backtest result or the order path.
    #[arg(long, value_name = "PATH")]
    pub export_html: Option<PathBuf>,
}

/// `algopal strategy <action>`.
#[derive(Debug, Args)]
pub struct StrategyArgs {
    /// Strategy action to run.
    #[command(subcommand)]
    pub command: StrategyCommand,
}

/// Strategy actions.
#[derive(Debug, Subcommand)]
pub enum StrategyCommand {
    /// Scaffold a new strategy file.
    New(StrategyNewArgs),
    /// Validate a strategy file.
    Validate(StrategyFileArgs),
    /// List available strategies.
    List,
    /// Show a strategy's metadata and parameters.
    Show(StrategyIdArgs),
    /// Explain a strategy's signals bar by bar.
    Explain(StrategyExplainArgs),
    /// Move a strategy to its next lifecycle stage.
    Promote(StrategyIdArgs),
}

/// Arguments of `strategy new`.
#[derive(Debug, Args)]
pub struct StrategyNewArgs {
    /// Strategy name used in the scaffold; required in this non-interactive build.
    #[arg(value_name = "NAME")]
    pub name: Option<String>,
    /// Destination file; defaults to `<name>.yaml` in the current directory.
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
}

/// Arguments of `strategy validate`.
#[derive(Debug, Args)]
pub struct StrategyFileArgs {
    /// Strategy file to validate.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,
}

/// Arguments naming a strategy.
#[derive(Debug, Args)]
pub struct StrategyIdArgs {
    /// Strategy id, `draft:<name>`, or path to a YAML file.
    #[arg(value_name = "STRATEGY")]
    pub id: String,
}

/// Arguments of `strategy explain`.
#[derive(Debug, Args)]
pub struct StrategyExplainArgs {
    /// Strategy id.
    #[arg(value_name = "ID")]
    pub id: String,
    /// Instrument symbol.
    #[arg(long, value_name = "SYMBOL", default_value = "BTC/USD")]
    pub symbol: String,
    /// Bar timeframe.
    #[arg(long, value_name = "TF", default_value = "1h")]
    pub tf: String,
    /// First date to load, `YYYY-MM-DD`; defaults to the oldest stored bar.
    #[arg(long, value_name = "DATE")]
    pub from: Option<String>,
    /// Number of most recent bars to report; `0` reports every bar.
    #[arg(long, value_name = "N", default_value_t = 50)]
    pub limit: usize,
}

/// `algopal import <source>`: bring data in from an older application store.
#[derive(Debug, Args)]
pub struct ImportArgs {
    /// Import source to read.
    #[command(subcommand)]
    pub command: ImportCommand,
}

/// Import sources.
#[derive(Debug, Subcommand)]
pub enum ImportCommand {
    /// Import custom strategies and alert rules from a Quant//OS web SQLite DB.
    #[command(name = "web-sqlite")]
    WebSqlite(ImportWebSqliteArgs),
}

/// Arguments of `import web-sqlite`.
#[derive(Debug, Args)]
pub struct ImportWebSqliteArgs {
    /// Path to the old `.quant-os-data/quant-os.sqlite` file (read-only).
    #[arg(value_name = "PATH")]
    pub path: PathBuf,
    /// Report what the import would do, and write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Ledger that gets the alert rules (defaults to the configured data directory).
    #[arg(long)]
    pub store: Option<PathBuf>,
}

/// `algopal scan <symbol>`.
#[derive(Debug, Args)]
pub struct ScanArgs {
    /// Instrument symbol.
    #[arg(value_name = "SYMBOL")]
    pub symbol: String,
    /// Bar timeframe.
    #[arg(long, value_name = "TF", default_value = "1h")]
    pub tf: String,
    /// First date to load, `YYYY-MM-DD`; defaults to the oldest stored bar.
    #[arg(long, value_name = "DATE")]
    pub from: Option<String>,
    /// Maximum number of ranked rows to report.
    #[arg(long, value_name = "N", default_value_t = 14)]
    pub limit: usize,
}

/// `algopal order <action>`.
#[derive(Debug, Args)]
pub struct OrderArgs {
    /// Order action to run.
    #[command(subcommand)]
    pub command: OrderCommand,
}

/// Order actions.
#[derive(Debug, Subcommand)]
pub enum OrderCommand {
    /// Build an order intent and print its id.
    Preview(OrderPreviewArgs),
    /// Confirm a previewed intent (paper only).
    Confirm(OrderConfirmArgs),
    /// Cancel one working order. `algopal orders` lists them.
    Cancel(OrderCancelArgs),
}

/// Arguments of `order preview`.
#[derive(Debug, Args)]
pub struct OrderPreviewArgs {
    /// Instrument symbol, for example `BTC/USD` or the short form `BTC`.
    pub symbol: String,
    /// Side of the order.
    pub side: Side,
    /// Exact quantity as a decimal string, never a float.
    pub qty: String,
    /// Order type; `order preview` supports market and limit only.
    #[arg(long = "type", value_name = "TYPE", default_value = "market")]
    pub order_type: OrderKind,
    /// Reference price as an exact decimal string.
    ///
    /// Optional: the quote defaults to the symbol's latest mark in the event
    /// store. `--limit` is accepted as an alias because a limit order names
    /// its price with the same value. The OMS re-reads the store's mark when
    /// the intent is confirmed, so the override only applies to the preview.
    #[arg(long, value_name = "PRICE", alias = "limit")]
    pub price: Option<String>,
    /// Mark the intent reduce-only; a reducing order is exempt from the
    /// exposure checks.
    #[arg(long)]
    pub reduce_only: bool,
    /// Book the intent trades for: `manual` (the default) or `bot:<ulid>`.
    #[arg(long, value_name = "BOOK", default_value = "manual")]
    pub book: String,
    /// Event store to append the intent to; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Arguments of `order confirm`.
#[derive(Debug, Args)]
pub struct OrderConfirmArgs {
    /// Intent id printed by `order preview`.
    #[arg(value_name = "INTENT-ID")]
    pub intent_id: String,
    /// Event store holding the intent; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Arguments of `order cancel`.
#[derive(Debug, Args)]
pub struct OrderCancelArgs {
    /// Order id printed by `order confirm` and `orders`.
    #[arg(value_name = "ORDER-ID")]
    pub order_id: String,
    /// Event store holding the order; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Options of `positions`.
#[derive(Debug, Args)]
pub struct PositionsArgs {
    /// Only this book: `manual` or `bot:<ulid>`.
    #[arg(long, value_name = "BOOK")]
    pub book: Option<String>,
    /// Event store to read; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Options of `orders`.
#[derive(Debug, Args)]
pub struct OrdersArgs {
    /// Include filled, canceled, rejected and expired orders.
    #[arg(long)]
    pub all: bool,
    /// Only this book: `manual` or `bot:<ulid>`.
    #[arg(long, value_name = "BOOK")]
    pub book: Option<String>,
    /// How many of the newest orders to show.
    #[arg(long, value_name = "N", default_value_t = 100)]
    pub limit: usize,
    /// Event store to read; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Options of `fills`.
#[derive(Debug, Args)]
pub struct FillsArgs {
    /// Only this book: `manual` or `bot:<ulid>`.
    #[arg(long, value_name = "BOOK")]
    pub book: Option<String>,
    /// How many of the newest fills to show.
    #[arg(long, value_name = "N", default_value_t = 50)]
    pub limit: usize,
    /// Event store to read; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Side of an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Side {
    /// Buy.
    Buy,
    /// Sell.
    Sell,
}

/// Type of an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OrderKind {
    /// Market.
    Market,
    /// Limit.
    Limit,
    /// Stop.
    Stop,
    /// Stop-limit.
    StopLimit,
}

/// `algopal bots <action>`.
#[derive(Debug, Args)]
pub struct BotsArgs {
    /// Bot action to run.
    #[command(subcommand)]
    pub command: BotsCommand,
    /// Ledger file (defaults to the configured data directory).
    #[arg(long, global = true)]
    pub store: Option<PathBuf>,
}

/// Bot actions.
#[derive(Debug, Subcommand)]
pub enum BotsCommand {
    /// List configured bots.
    List,
    /// Create a bot.
    Create(BotCreateArgs),
    /// Compare what the bots did with a backtest of the same bars.
    Compare(BotCompareArgs),
    /// Show one bot.
    Info(BotIdArgs),
    /// Start a bot.
    Start(BotIdArgs),
    /// Pause a running bot.
    Pause(BotIdArgs),
    /// Resume a paused bot.
    Resume(BotIdArgs),
    /// Stop a bot for good.
    Stop(BotIdArgs),
    /// Halt a bot and record why.
    Halt(BotHaltArgs),
    /// Clear a bot's halt and leave it paused.
    ClearHalt(BotIdArgs),
    /// Print or follow a bot's log.
    Logs(BotLogsArgs),
}

/// Arguments of `bots create`.
#[derive(Debug, Args)]
pub struct BotCreateArgs {
    /// Bot name.
    pub name: String,
    /// Strategy the bot trades (`ema_crossover`, ...).
    #[arg(long)]
    pub strategy: Option<String>,
    /// Shadow candidate (built-in ID or `draft:<name>`). Repeat two to five times.
    #[arg(long, value_name = "STRATEGY")]
    pub shadow: Vec<String>,
    /// Instrument to trade.
    #[arg(long, default_value = "BTC/USD")]
    pub symbol: String,
    /// Bar size the bot evaluates (`1m`, `15m`, `1h`, ...).
    #[arg(long, default_value = "1m")]
    pub timeframe: String,
    /// Buy this fixed quantity at every entry (exact decimal; 0.01 unless
    /// `--capital` is given).
    #[arg(long, conflicts_with = "capital")]
    pub qty: Option<String>,
    /// Size every entry by risk instead, from this much capital in USD: reaching
    /// the stop loses `--risk-pct` percent of it. Use the same figures as the
    /// backtest to compare the two.
    #[arg(long, value_name = "USD")]
    pub capital: Option<String>,
    /// Percent of the capital one trade may lose (0.1 to 5; default 1).
    #[arg(long, value_name = "PCT", requires = "capital")]
    pub risk_pct: Option<String>,
    /// How far the protective stop sits from the entry, in ATRs (0.5 to 20;
    /// default 2).
    #[arg(long, value_name = "ATRS")]
    pub stop_atr: Option<String>,
    /// Closed bars kept in the bot's window.
    #[arg(long)]
    pub window: Option<usize>,
}

/// Arguments of `bots compare`.
#[derive(Debug, Args)]
pub struct BotCompareArgs {
    /// Bots to compare; every bot of the ledger when none is named.
    #[arg(value_name = "ID")]
    pub ids: Vec<String>,
    /// Venue the daemon streamed from. The backtest uses its candles; the ones the
    /// history store lacks are fetched and stored.
    #[arg(long, value_name = "VENUE", default_value = "hyperliquid")]
    pub venue: String,
}

/// Arguments of `bots halt`.
#[derive(Debug, Args)]
pub struct BotHaltArgs {
    /// Bot id.
    pub id: String,
    /// Why the bot is halted.
    #[arg(long, default_value = "operator")]
    pub reason: String,
}

/// Arguments naming a bot.
#[derive(Debug, Args)]
pub struct BotIdArgs {
    /// Bot id.
    pub id: String,
}

/// Arguments of `bots logs`.
#[derive(Debug, Args)]
pub struct BotLogsArgs {
    /// Bot id.
    pub id: String,
    /// Keep streaming new lines instead of printing the current tail.
    #[arg(long)]
    pub follow: bool,
    /// Most recent log events to print (1 to 1000; default 200).
    #[arg(long, value_name = "N", default_value_t = 200)]
    pub limit: usize,
}

/// `algopal risk <action>`.
#[derive(Debug, Args)]
pub struct RiskArgs {
    /// Risk action to run.
    #[command(subcommand)]
    pub command: RiskCommand,
}

/// Risk actions.
#[derive(Debug, Subcommand)]
pub enum RiskCommand {
    /// Show the account's portfolio, limits, and kill-switch level.
    Show(RiskShowArgs),
    /// Change one or more risk limits.
    Set(RiskSetArgs),
}

/// Options of `risk show`.
#[derive(Debug, Args)]
pub struct RiskShowArgs {
    /// Event store to read; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Arguments of `risk set`.
#[derive(Debug, Args)]
pub struct RiskSetArgs {
    /// Event store to write; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
    /// Assignments such as `max_daily_loss_pct=2.0`.
    #[arg(required = true, value_name = "KEY=VALUE")]
    pub assignments: Vec<String>,
}

/// `algopal paper <action>`: move paper cash or start a fresh paper epoch.
#[derive(Debug, Args)]
pub struct PaperArgs {
    /// Paper account action to run.
    #[command(subcommand)]
    pub command: PaperCommand,
}

/// Paper account actions.
#[derive(Debug, Subcommand)]
pub enum PaperCommand {
    /// Credit paper cash to a book (default: the manual book).
    Deposit(PaperCashArgs),
    /// Debit paper cash from a book (default: the manual book).
    Withdraw(PaperCashArgs),
    /// Start a new paper epoch with fresh starting cash; history is kept.
    Reset(PaperResetArgs),
}

/// Arguments of `paper deposit` and `paper withdraw`.
#[derive(Debug, Args)]
pub struct PaperCashArgs {
    /// Cash amount in the account's reporting currency, for example `500`.
    #[arg(allow_hyphen_values = true, value_name = "AMOUNT")]
    pub amount: String,
    /// Book to credit or debit: `manual` (the default) or `bot:<ulid>`.
    #[arg(long, value_name = "BOOK", default_value = "manual")]
    pub book: String,
    /// Event store to write; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Arguments of `paper reset`.
#[derive(Debug, Args)]
pub struct PaperResetArgs {
    /// Starting cash for the new epoch; defaults to the configured opening cash.
    #[arg(long, allow_hyphen_values = true, value_name = "AMOUNT")]
    pub amount: Option<String>,
    /// Event store to write; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
    /// Confirm discarding the current epoch's positions and orders.
    #[arg(long)]
    pub yes: bool,
}

/// `algopal kill <action>`.
#[derive(Debug, Args)]
pub struct KillArgs {
    /// Kill-switch action to run.
    #[command(subcommand)]
    pub command: KillCommand,
}

/// Kill-switch actions.
#[derive(Debug, Subcommand)]
pub enum KillCommand {
    /// Print the level recorded by the last kill-switch event.
    Status(KillStatusArgs),
    /// Halt new orders and keep positions.
    Halt(KillSetArgs),
    /// Flatten every open position.
    Flatten(KillSetArgs),
    /// Disengage the kill switch.
    Off(KillSetArgs),
}

/// Options shared by the state-changing kill-switch actions.
#[derive(Debug, Args)]
pub struct KillSetArgs {
    /// Why the level changed; recorded in the ledger with the change.
    #[arg(long, value_name = "TEXT", default_value = "cli")]
    pub reason: String,
    /// Book to report (and to flatten when present): `manual` (the default)
    /// or `bot:<ulid>`. The level itself is account-wide.
    #[arg(long, value_name = "BOOK", default_value = "manual")]
    pub book: String,
    /// Event store to append to; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Options of `kill status`.
#[derive(Debug, Args)]
pub struct KillStatusArgs {
    /// Event store to read; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// `algopal mark <action>`.
#[derive(Debug, Args)]
pub struct MarkArgs {
    /// Mark action to run.
    #[command(subcommand)]
    pub command: MarkCommand,
}

/// Mark actions.
#[derive(Debug, Subcommand)]
pub enum MarkCommand {
    /// Record the price for one symbol.
    Set(MarkSetArgs),
}

/// Arguments of `mark set`.
#[derive(Debug, Args)]
pub struct MarkSetArgs {
    /// Instrument symbol, for example `BTC/USD` or the short form `BTC`.
    pub symbol: String,
    /// Exact, strictly positive price as a decimal string, never a float.
    pub price: String,
    /// Event store to append to; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// `algopal ask <prompt>`.
#[derive(Debug, Args)]
pub struct AskArgs {
    /// Question for the embedded agent.
    #[arg(value_name = "PROMPT")]
    pub prompt: String,
}

/// `algopal agent <action>`.
#[derive(Debug, Args)]
pub struct AgentArgs {
    /// Agent action to run.
    #[command(subcommand)]
    pub command: AgentCommand,
}

/// Agent actions.
#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// Run a named agent routine (planned, not in this build).
    Run(AgentRunArgs),
    /// List pending approvals (planned, not in this build).
    Approvals,
    /// Approve a pending action (planned, not in this build).
    Approve(ApprovalIdArgs),
}

/// Arguments of `agent run`.
#[derive(Debug, Args)]
pub struct AgentRunArgs {
    /// Routine to run, for example `daily-brief`.
    pub name: String,
}

/// Arguments naming an approval.
#[derive(Debug, Args)]
pub struct ApprovalIdArgs {
    /// Approval id.
    pub id: String,
}

/// `algopal mcp <action>`.
#[derive(Debug, Args)]
pub struct McpArgs {
    /// MCP action to run.
    #[command(subcommand)]
    pub command: McpCommand,
}

impl McpArgs {
    /// Whether this is the server, whose standard output belongs to its host.
    #[must_use]
    pub const fn serves(&self) -> bool {
        matches!(self.command, McpCommand::Serve(_))
    }
}

/// MCP actions.
#[derive(Debug, Subcommand)]
pub enum McpCommand {
    /// Let an MCP host, such as Claude Code, ask the daemon. The host starts this.
    Serve(McpServeArgs),
    /// Decide which MCP clients may read from the daemon.
    Clients(McpClientsArgs),
}

/// Options of `mcp serve`.
#[derive(Debug, Args)]
pub struct McpServeArgs {
    /// Name of the client. Let it in first with `algopal mcp clients grant <NAME>`.
    #[arg(long, value_name = "NAME")]
    pub client: String,
    /// Serve over stdio (the default when no transport is given).
    #[arg(long, conflicts_with = "http")]
    pub stdio: bool,
    /// Serve HTTP on a loopback address (planned, not in this build).
    #[arg(long, value_name = "ADDR")]
    pub http: Option<String>,
    /// Ledger whose daemon to ask (defaults to the configured data directory).
    #[arg(long)]
    pub store: Option<PathBuf>,
}

/// `algopal mcp clients <action>`.
#[derive(Debug, Args)]
pub struct McpClientsArgs {
    /// Client action to run.
    #[command(subcommand)]
    pub command: McpClientsCommand,
    /// Ledger whose clients these are (defaults to the configured data directory).
    #[arg(long, global = true)]
    pub store: Option<PathBuf>,
}

/// MCP client actions.
#[derive(Debug, Subcommand)]
pub enum McpClientsCommand {
    /// List the MCP clients that have access.
    List,
    /// Let an MCP client read from the daemon.
    Grant(McpClientArgs),
    /// Take the access of an MCP client away, at once.
    Revoke(McpClientArgs),
}

/// Arguments naming an MCP client.
#[derive(Debug, Args)]
pub struct McpClientArgs {
    /// Client name: small letters, digits and `-`, for example `hermes`.
    pub name: String,
}

/// `algopal plugin <action>`.
#[derive(Debug, Args)]
pub struct PluginArgs {
    /// Plugin action to run.
    #[command(subcommand)]
    pub command: PluginCommand,
}

/// Plugin actions.
#[derive(Debug, Subcommand)]
pub enum PluginCommand {
    /// Search the plugin registry (planned, not in this build).
    Search(PluginSearchArgs),
    /// Install a plugin (planned, not in this build).
    Install(PluginInstallArgs),
    /// List installed plugins (planned, not in this build).
    List,
    /// Show a plugin's manifest and capabilities (planned, not in this build).
    Inspect(PluginIdArgs),
    /// Remove an installed plugin (planned, not in this build).
    Remove(PluginIdArgs),
}

/// Arguments of `plugin search`.
#[derive(Debug, Args)]
pub struct PluginSearchArgs {
    /// Search terms.
    pub query: String,
}

/// Arguments of `plugin install`.
#[derive(Debug, Args)]
pub struct PluginInstallArgs {
    /// Plugin source: a path or a registry id.
    pub source: String,
}

/// Arguments naming a plugin.
#[derive(Debug, Args)]
pub struct PluginIdArgs {
    /// Plugin id.
    pub id: String,
}

/// `algopal ledger <action>`.
#[derive(Debug, Clone, Args)]
pub struct LedgerArgs {
    /// Ledger action to run.
    #[command(subcommand)]
    pub command: LedgerCommand,
    /// Ledger file (defaults to the configured data directory).
    #[arg(long, global = true)]
    pub store: Option<PathBuf>,
}

/// Ledger governance actions.
#[derive(Debug, Clone, Subcommand)]
pub enum LedgerCommand {
    /// Trim old snapshots (retention) and checkpoint the WAL.
    Compact(LedgerCompactArgs),
}

/// Options of `ledger compact`.
#[derive(Debug, Clone, Args)]
pub struct LedgerCompactArgs {
    /// Number of newest snapshots to keep (at least 1).
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u64).range(1..))]
    pub keep_snapshots: u64,
}

/// `algopal db <action>`.
#[derive(Debug, Clone, Args)]
pub struct DbArgs {
    /// Database action to run.
    #[command(subcommand)]
    pub command: DbCommand,
    /// Ledger file (defaults to the configured data directory).
    #[arg(long, global = true)]
    pub store: Option<PathBuf>,
}

/// SQLite maintenance actions.
#[derive(Debug, Clone, Copy, Subcommand)]
pub enum DbCommand {
    /// Rebuild the database with VACUUM and checkpoint the WAL.
    Vacuum,
}

/// `algopal store <action>`.
#[derive(Debug, Clone, Args)]
pub struct StoreArgs {
    /// Store action to run.
    #[command(subcommand)]
    pub command: StoreCommand,
    /// Ledger file (defaults to the configured data directory).
    #[arg(long, global = true)]
    pub store: Option<PathBuf>,
}

/// Event-store schema actions.
#[derive(Debug, Clone, Subcommand)]
pub enum StoreCommand {
    /// Back up an older ledger and migrate its schema to v3.
    Migrate(StoreMigrateArgs),
}

/// Options of `store migrate`.
#[derive(Debug, Clone, Args)]
pub struct StoreMigrateArgs {
    /// Destination for the pre-migration backup (defaults beside the store).
    #[arg(long)]
    pub backup: Option<PathBuf>,
}

/// `algopal backup <action>`.
#[derive(Debug, Args)]
pub struct BackupArgs {
    /// Backup action to run.
    #[command(subcommand)]
    pub command: BackupCommand,
}

impl BackupArgs {
    /// Whether this replaces an installation.
    #[must_use]
    pub const fn restores(&self) -> bool {
        matches!(self.command, BackupCommand::Restore(_))
    }
}

/// Backup actions.
#[derive(Debug, Subcommand)]
pub enum BackupCommand {
    /// Snapshot the ledger, config, and bot registry into a checksummed directory.
    Create(BackupCreateArgs),
    /// Verify a backup, its ledger's hash chain included, and install all of it or nothing.
    Restore(BackupRestoreArgs),
}

/// Options of `backup create`.
#[derive(Debug, Args)]
pub struct BackupCreateArgs {
    /// Ledger file to back up (defaults to the configured data directory).
    #[arg(long)]
    pub store: Option<PathBuf>,
    /// Empty (or fresh) directory that receives the backup.
    #[arg(long)]
    pub out: PathBuf,
}

/// Options of `backup restore`.
#[derive(Debug, Args)]
pub struct BackupRestoreArgs {
    /// Backup directory produced by `backup create`.
    #[arg(long)]
    pub from: PathBuf,
    /// Destination directory for the restored files (defaults to the platform config and data directories).
    #[arg(long)]
    pub to: Option<PathBuf>,
    /// Replace files that already exist at the destination; they are moved to a folder beside it.
    #[arg(long)]
    pub force: bool,
}

/// `algopal audit <action>`.
#[derive(Debug, Args)]
pub struct AuditArgs {
    /// Audit action to run.
    #[command(subcommand)]
    pub command: AuditCommand,
}

/// Audit actions.
#[derive(Debug, Subcommand)]
pub enum AuditCommand {
    /// Print the audit log.
    Tail(AuditTailArgs),
    /// Verify the hash chain.
    Verify(AuditVerifyArgs),
    /// Export a signed audit bundle.
    Export(AuditExportArgs),
}

/// Arguments of `audit tail`.
#[derive(Debug, Args)]
pub struct AuditTailArgs {
    /// Keep streaming new events instead of printing the current tail.
    #[arg(long)]
    pub follow: bool,
    /// Maximum number of events to print; a value above 500 is capped at 500.
    #[arg(short = 'n', long, value_name = "N", default_value_t = 20)]
    pub limit: usize,
    /// Event store to read; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Options of `audit verify`.
#[derive(Debug, Args)]
pub struct AuditVerifyArgs {
    /// Event store to verify; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Options of `audit export`.
#[derive(Debug, Args)]
pub struct AuditExportArgs {
    /// Destination file; stdout when omitted.
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
    /// Event store to export; defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// `algopal config <action>`.
#[derive(Debug, Args)]
pub struct ConfigArgs {
    /// Configuration action to run.
    #[command(subcommand)]
    pub command: ConfigCommand,
}

/// Configuration actions.
#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Print the resolved configuration, data, cache, and log directories.
    Path,
    /// Open `config.toml` in `$EDITOR` (planned, not in this build).
    Edit,
    /// Load the layered configuration and validate it.
    Validate,
}

/// `algopal secrets <action>`.
#[derive(Debug, Args)]
pub struct SecretsArgs {
    /// Secret action to run.
    #[command(subcommand)]
    pub command: SecretsCommand,
}

/// Keyring actions. `get` is the only action that prints a value.
#[derive(Debug, Subcommand)]
pub enum SecretsCommand {
    /// Store a secret in the OS keyring (reads the value from the terminal or stdin).
    Set(SecretNameArgs),
    /// Print a secret from the OS keyring or the environment fallback.
    Get(SecretNameArgs),
    /// Delete a secret from the OS keyring.
    Delete(SecretNameArgs),
    /// List secret names (never values).
    List,
}

/// Arguments naming a secret.
#[derive(Debug, Args)]
pub struct SecretNameArgs {
    /// Secret name, for example `anthropic`.
    pub name: String,
}

/// Options for `algopal tui` (`ui`).
#[derive(Debug, Args)]
pub struct TuiArgs {
    /// Stream the documented trio (`BTC`, `ETH`, `SOL`) instead of the tape.
    #[arg(long = "live", alias = "live-feed")]
    pub live: bool,

    /// Open the TUI with no market feed at all.
    #[arg(long)]
    pub offline: bool,

    /// Venue for `--live` WebSocket preview (`hyperliquid`, `hl-testnet`, `kraken`).
    /// Without it, the configured `[data].streaming` chain is used, in order.
    #[arg(long)]
    pub venue: Option<String>,

    /// Symbol to focus on TUI startup (for example `BTC` or `BTC/USD`).
    #[arg(short = 's', long)]
    pub symbol: Option<String>,

    /// Open the 2×2 synchronized MTF chart grid on startup.
    #[arg(long)]
    pub mtf: bool,

    /// Named layout preset (`default`, `scalping`, `swing`, `quant`, `ops`).
    #[arg(short = 'p', long)]
    pub preset: Option<String>,

    /// Built-in TUI theme (`obsidian`, `alabaster`, `amber`, `green`, `mono`, `dos`, `cyber`, `contrast`).
    #[arg(long)]
    pub theme: Option<String>,

    /// Ledger whose daemon the app shows. The app can also stop its trading and give
    /// it paper orders. Defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Options for `algopal live`.
#[derive(Debug, Args)]
pub struct LiveArgs {
    /// Symbols to stream (`BTC`, `ETH`, `SOL`, ...). Defaults to `BTC ETH SOL`.
    #[arg(value_name = "SYMBOL")]
    pub symbols: Vec<String>,

    /// WebSocket venue (`hyperliquid`, `hl-testnet`, `kraken`). Without it, the
    /// configured `[data].streaming` chain is used, in order.
    #[arg(long)]
    pub venue: Option<String>,

    /// Open the 2×2 synchronized MTF chart grid alongside the live stream.
    #[arg(long)]
    pub mtf: bool,

    /// Named layout preset (`default`, `scalping`, `swing`, `quant`, `ops`).
    #[arg(short = 'p', long)]
    pub preset: Option<String>,

    /// Built-in TUI theme.
    #[arg(long)]
    pub theme: Option<String>,

    /// Skip the startup history backfill and chart whatever the store holds.
    ///
    /// The backfill fetches the missing tail of every series the chart can
    /// draw, so the first frame opens with the venue's own history instead of
    /// one live candle.
    #[arg(long)]
    pub no_backfill: bool,

    /// Ledger whose daemon the app shows. The app can also stop its trading and give
    /// it paper orders. Defaults to `<data dir>/ledger.sqlite`.
    #[arg(long, value_name = "PATH")]
    pub store: Option<PathBuf>,
}

/// Options for `algopal sql` (`query`).
#[derive(Debug, Args)]
pub struct SqlArgs {
    /// Single-statement read-only `DuckDB` SQL (`SELECT ... FROM candles`). Omit for inventory summary.
    #[arg(value_name = "QUERY")]
    pub query: Option<String>,

    /// Maximum rows returned (1..=2000).
    #[arg(short = 'n', long, default_value_t = 200)]
    pub limit: usize,
}

/// `algopal tour`: guided offline-first walk through the paper workflow.
#[derive(Debug, Args)]
pub struct TourArgs {
    /// Run every step without pausing for Enter (implied by `--json`).
    #[arg(long)]
    pub non_interactive: bool,
    /// Stay fully offline using the bundled BTC/USD sample dataset.
    #[arg(long)]
    pub offline: bool,
    /// Empty directory for the isolated sandbox; defaults to a new temp dir.
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// Where to write the HTML tearsheet (defaults to `<sandbox>/tearsheet.html`).
    #[arg(long, value_name = "PATH")]
    pub tearsheet: Option<PathBuf>,
    /// Keep the sandbox's transient config, data, cache and logs for inspection.
    #[arg(long)]
    pub keep: bool,
}

/// `algopal completions <shell>`.
#[derive(Debug, Args)]
pub struct CompletionsArgs {
    /// Shell to generate completions for.
    #[arg(value_name = "SHELL")]
    pub shell: Shell,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use clap::{CommandFactory, Parser};

    use super::{Cli, Command};

    /// Every top-level noun in `TARGET_ARCHITECTURE` section 10.2 plus the
    /// Phase 2 `calendar` noun.
    const NOUNS: [&str; 39] = [
        "tui",
        "tour",
        "alerts",
        "live",
        "sql",
        "daemon",
        "engine",
        "quote",
        "candles",
        "book",
        "tape",
        "data",
        "calendar",
        "backtest",
        "strategy",
        "scan",
        "order",
        "positions",
        "orders",
        "fills",
        "bots",
        "risk",
        "paper",
        "import",
        "kill",
        "ask",
        "agent",
        "mcp",
        "plugin",
        "audit",
        "config",
        "secrets",
        "doctor",
        "completions",
        "mark",
        "ledger",
        "db",
        "store",
        "backup",
    ];

    fn parse(args: &[&str]) -> Cli {
        let mut raw = vec!["algopal"];
        raw.extend_from_slice(args);
        Cli::try_parse_from(raw).unwrap()
    }

    #[test]
    fn the_live_venue_is_optional_so_the_chain_comes_from_config() {
        let cli = parse(&["live", "BTC/USD"]);
        assert!(
            matches!(&cli.command, Some(Command::Live(live)) if live.venue.is_none()),
            "omitting --venue must leave the chain to [data].streaming"
        );

        let cli = parse(&["live", "BTC/USD", "--venue", "kraken"]);
        assert!(
            matches!(&cli.command, Some(Command::Live(live)) if live.venue.as_deref() == Some("kraken")),
            "an explicit --venue must survive parsing"
        );

        let cli = parse(&["tui", "--live"]);
        assert!(
            matches!(&cli.command, Some(Command::Tui(tui)) if tui.venue.is_none()),
            "the TUI's --live must follow the same rule"
        );
    }

    #[test]
    fn exposes_every_top_level_noun() {
        let names: Vec<String> = Cli::command()
            .get_subcommands()
            .map(|command| command.get_name().to_owned())
            .collect();

        assert_eq!(names.len(), NOUNS.len(), "unexpected nouns: {names:?}");
        for noun in NOUNS {
            assert!(names.iter().any(|name| name == noun), "missing `{noun}`");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn parses_every_leaf_of_the_command_tree() {
        let samples: &[&[&str]] = &[
            &["daemon", "run"],
            &["daemon", "run", "--live"],
            &[
                "daemon",
                "run",
                "--live",
                "--venue",
                "kraken",
                "--symbols",
                "BTC/USD,ETH/USD",
            ],
            &["engine", "run", "--store", "ledger.sqlite"],
            &["engine", "stop"],
            &["engine", "pause"],
            &["engine", "resume"],
            &["engine", "status"],
            &["bots", "create", "alpha", "--strategy", "ema_crossover"],
            &["bots", "list"],
            &["bots", "info", "01ARZ3NDEKTSV4RRFFQ69G5FAV"],
            &["bots", "start", "01ARZ3NDEKTSV4RRFFQ69G5FAV"],
            &["bots", "resume", "01ARZ3NDEKTSV4RRFFQ69G5FAV"],
            &[
                "bots",
                "halt",
                "01ARZ3NDEKTSV4RRFFQ69G5FAV",
                "--reason",
                "drill",
            ],
            &["daemon", "start"],
            &["daemon", "stop"],
            &["daemon", "status"],
            &["daemon", "health"],
            &["daemon", "logs", "--follow"],
            &["quote", "BTC/USD", "ETH/USD", "SPY"],
            &["quote", "BTC/USD", "--provider", "hyperliquid"],
            &[
                "candles", "BTC/USD", "--tf", "1h", "--limit", "500", "--csv",
            ],
            &["book", "BTC/USD", "--depth", "20"],
            &[
                "data",
                "backfill",
                "BTC/USD",
                "--tf",
                "1m",
                "--from",
                "2022-01-01",
                "--to",
                "2022-02-01",
            ],
            &[
                "data",
                "backfill",
                "BTC/USD",
                "--tf",
                "1h",
                "--from",
                "2024-01-01",
                "--provider",
                "coinbase",
            ],
            &[
                "calendar",
                "--from",
                "2027-01-01",
                "--to",
                "2027-02-01",
                "--ics",
                "bea.ics",
                "--ics",
                "bls:bls.ics",
                "--overrides",
                "calendar_overrides.toml",
                "--limit",
                "10",
            ],
            &[
                "backtest",
                "--strategy",
                "ema_crossover",
                "--symbol",
                "BTC",
                "--tf",
                "1h",
                "--from",
                "2023-01-01",
                "--wf",
                "--cpcv",
            ],
            &["strategy", "new"],
            &["strategy", "new", "momentum"],
            &["strategy", "new", "momentum", "--out", "momentum.yaml"],
            &["strategy", "validate", "strategy.toml"],
            &["strategy", "list"],
            &["strategy", "show", "ema_crossover"],
            &[
                "strategy",
                "explain",
                "ema_crossover",
                "--symbol",
                "BTC/USD",
                "--tf",
                "1h",
                "--from",
                "2026-01-01",
                "--limit",
                "5",
            ],
            &["strategy", "promote", "ema_crossover"],
            &["scan", "BTC/USD"],
            &[
                "scan",
                "BTC/USD",
                "--tf",
                "1h",
                "--from",
                "2026-01-01",
                "--limit",
                "14",
            ],
            &[
                "order", "preview", "BTC", "buy", "0.01", "--type", "limit", "--price", "60000",
            ],
            &["order", "preview", "BTC", "sell", "1"],
            &["order", "confirm", "01J0INTENTID"],
            &["order", "cancel", "01J0ORDERID", "--store", "ledger.sqlite"],
            &["positions", "--book", "manual"],
            &["orders", "--all", "--limit", "5"],
            &["fills", "--limit", "5", "--store", "ledger.sqlite"],
            &["bots", "list"],
            &["bots", "create", "momentum"],
            &["bots", "create", "momentum", "--qty", "0.02"],
            &[
                "bots",
                "create",
                "momentum",
                "--capital",
                "5000",
                "--risk-pct",
                "0.5",
                "--stop-atr",
                "1.8",
            ],
            &["bots", "start", "01J0BOT"],
            &["bots", "pause", "01J0BOT"],
            &["bots", "stop", "01J0BOT"],
            &["bots", "logs", "01J0BOT", "--follow"],
            &["risk", "show"],
            &["risk", "set", "max_daily_loss_pct=2.0"],
            &[
                "risk",
                "set",
                "--store",
                "ledger.sqlite",
                "max_open_positions=4",
            ],
            &["paper", "deposit", "500"],
            &["paper", "withdraw", "100.25", "--book", "manual"],
            &["paper", "reset", "--yes", "--amount", "25000"],
            &["import", "web-sqlite", "old.sqlite"],
            &["import", "web-sqlite", "old.sqlite", "--dry-run"],
            &["kill", "status"],
            &["kill", "halt"],
            &[
                "kill",
                "halt",
                "--reason",
                "operator",
                "--store",
                "ledger.sqlite",
            ],
            &["kill", "flatten"],
            &["kill", "off"],
            &["ask", "summarize my risk and today's catalysts"],
            &["agent", "run", "daily-brief"],
            &["agent", "approvals"],
            &["agent", "approve", "01J0APPROVAL"],
            &["mcp", "serve", "--stdio", "--client", "hermes"],
            &["mcp", "serve", "--client", "hermes", "--store", "l.sqlite"],
            &["mcp", "clients", "list"],
            &["mcp", "clients", "grant", "hermes"],
            &["mcp", "clients", "revoke", "hermes"],
            &["plugin", "search", "ema"],
            &["plugin", "install", "./plugins/ema"],
            &["plugin", "list"],
            &["plugin", "inspect", "ema"],
            &["plugin", "remove", "ema"],
            &["audit", "tail", "--follow"],
            &["audit", "tail", "--limit", "5", "--store", "ledger.sqlite"],
            &["audit", "verify"],
            &["audit", "verify", "--store", "ledger.sqlite"],
            &["audit", "export", "--out", "audit.json"],
            &["backup", "create", "--out", "backups/2026-12-16"],
            &[
                "backup",
                "create",
                "--store",
                "ledger.sqlite",
                "--out",
                "backups/b1",
            ],
            &[
                "backup",
                "restore",
                "--from",
                "backups/2026-12-16",
                "--to",
                "restored",
                "--force",
            ],
            &["backup", "restore", "--from", "backups/2026-12-16"],
            &["config", "path"],
            &["config", "edit"],
            &["config", "validate"],
            &["secrets", "set", "anthropic"],
            &["secrets", "get", "anthropic"],
            &["secrets", "delete", "anthropic"],
            &["secrets", "list"],
            &["daemon", "rotate-auth"],
            &["tui", "--live", "--mtf", "-s", "BTC", "-p", "scalping"],
            &["ui", "--theme", "cyber"],
            &["live", "BTC", "ETH", "--venue", "kraken"],
            &["live", "BTC"],
            &["tui", "--live"],
            &["sql"],
            &["sql", "SELECT COUNT(*) FROM candles", "--limit", "50"],
            &["query", "SELECT * FROM bars LIMIT 5"],
            &["q", "BTC"],
            &["c", "BTC", "--tf", "1h"],
            &["ob", "BTC"],
            &[
                "bt",
                "--strategy",
                "ema_crossover",
                "--symbol",
                "BTC",
                "--from",
                "2023-01-01",
            ],
            &["strat", "list"],
            &["sc", "BTC"],
            &["doctor"],
            &["doctor", "--online"],
            &["alerts", "list"],
            &[
                "alerts",
                "add",
                "BTC/USD",
                "price_above",
                "65000",
                "--severity",
                "warn",
                "--cooldown",
                "300",
                "--webhook-ref",
                "env:DISCORD_WEBHOOK",
            ],
            &["alerts", "enable", "01ARZ3NDEKTSV4RRFFQ69G5FAV"],
            &["alerts", "disable", "01ARZ3NDEKTSV4RRFFQ69G5FAV"],
            &["alerts", "remove", "01ARZ3NDEKTSV4RRFFQ69G5FAV"],
            &["alerts", "events", "--limit", "10"],
            &["completions", "bash"],
            &["completions", "zsh"],
            &["completions", "fish"],
            &["completions", "powershell"],
            &["tour"],
            &["tour", "--offline", "--non-interactive", "--json"],
        ];

        for args in samples {
            parse(args);
        }
    }

    #[test]
    fn bare_invocation_selects_the_tui() {
        let cli = parse(&[]);

        assert!(cli.command.is_none());
        assert!(!cli.json);
        assert_eq!(cli.mode, super::ModeChoice::Paper);
    }

    #[test]
    fn the_mode_flag_defaults_to_paper_and_parses_live() {
        assert_eq!(parse(&[]).mode, super::ModeChoice::Paper);
        assert_eq!(
            parse(&["--mode", "live"]).mode,
            super::ModeChoice::Live,
            "the parser accepts the value so the binary can refuse it with a message"
        );
        assert_eq!(
            parse(&["--mode", "testnet"]).mode,
            super::ModeChoice::Testnet
        );
    }

    #[test]
    fn order_preview_accepts_limit_as_a_price_alias() {
        let cli = parse(&[
            "order", "preview", "BTC", "buy", "0.01", "--type", "limit", "--limit", "60000",
        ]);
        match cli.command {
            Some(Command::Order(args)) => match args.command {
                super::OrderCommand::Preview(preview) => {
                    assert_eq!(preview.price.as_deref(), Some("60000"));
                    assert_eq!(preview.order_type, super::OrderKind::Limit);
                }
                other => panic!("expected preview, got {other:?}"),
            },
            _ => panic!("expected order preview"),
        }
    }

    #[test]
    fn accepts_json_before_and_after_the_noun() {
        for args in [
            ["algopal", "--json", "config", "path"],
            ["algopal", "config", "path", "--json"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert!(cli.json);
            assert!(matches!(cli.command, Some(Command::Config(_))));
        }
    }

    #[test]
    fn rejects_an_unknown_noun() {
        let error = Cli::try_parse_from(["algopal", "teleport"]).unwrap_err();

        assert_eq!(error.kind(), clap::error::ErrorKind::InvalidSubcommand);
    }
}
