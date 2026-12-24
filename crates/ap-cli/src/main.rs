//! Algo Pal's `algopal` binary.
//!
//! A bare start, `tui` and `live` open the app here, and `mcp serve` starts the MCP
//! server; every other command goes to [`commands::dispatch`]. `docs/COMMANDS.md` says
//! what works, what is only planned and what each command sends over the network, and
//! `public_docs` checks it.

mod cli;
mod commands;
mod error;
mod output;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod public_docs;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use ap_api::Monitor;
use ap_config::{AppPaths, load as load_config};
use ap_core::enums::ProviderId;
use ap_tui::preset::LayoutPreset;
use ap_tui::theme::ThemeName;
use ap_tui::{
    AppState, InProcessClient, Keymap, LiveFeedConfig, LiveVenue, LoopOptions, StartupOptions,
    WatchedLedger, apply_startup_to_state, reduce, render_plain, run_with_startup,
};
use clap::{ArgMatches, CommandFactory, FromArgMatches};

use crate::cli::{Cli, Command, LiveArgs, McpArgs, McpCommand, ModeChoice, TuiArgs};
use crate::error::CliError;
use crate::output::Output;

/// Phase of the roadmap this build implements (`PROGRESS.md`). `doctor` reports it.
pub const PHASE: u8 = 5;

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            // Best effort: a closed stderr must not hide the failure exit code.
            drop(output::write_stderr(&format!("error: {error}")));
            ExitCode::FAILURE
        }
    }
}

/// Parse the command line, dispatch it, and map the result to an exit code.
fn run() -> anyhow::Result<ExitCode> {
    let matches = match Cli::command().try_get_matches() {
        Ok(matches) => matches,
        // `--help`, `--version`, and usage errors arrive here. Clap has already
        // formatted the message and knows the right stream and exit code.
        Err(error) => {
            let code = error.exit_code();
            error.print()?;
            return Ok(exit_code(code));
        }
    };

    let command_name = command_path(&matches);
    let cli = Cli::from_arg_matches(&matches)?;
    let serves_mcp = matches!(&cli.command, Some(Command::Mcp(args)) if args.serves());

    let refusal = if cli.mode != ModeChoice::Paper {
        // Paper only: the mode flag exists so an explicit `--mode live` is refused
        // with an explanation instead of being ignored or rejected as a typo.
        Some(CliError::validation(
            "mode",
            format!(
                "{} is not available; this build is paper only and live trading is a compile-time feature that is off",
                cli.mode.as_str()
            ),
        ))
    } else if cli.store.is_some() && cli.command.is_some() {
        // In front of a command the option names the app's ledger, so the command
        // would run on the default one: `--store run.sqlite kill halt` would stop
        // the wrong account.
        Some(CliError::validation(
            "store",
            format!("write --store after the command: algopal {command_name} --store <PATH>"),
        ))
    } else if matches!(&cli.command, Some(Command::Backup(args)) if args.restores()) {
        // This one looks after the files it replaces, which can be elsewhere.
        None
    } else {
        // A stop on another ledger does not wait for this one. If it is for this
        // ledger, it is refused where the ledger is resolved.
        let stops = cli.command.as_ref().is_some_and(Command::only_stops);
        commands::settle_installation().err().filter(|_| !stops)
    };
    if let Some(error) = refusal {
        // An MCP host expects the protocol on the standard output and nothing else.
        let json = cli.json && !serves_mcp;
        let stdout = std::io::stdout();
        let mut out = Output::new(json, Box::new(stdout.lock()));
        out.fail(&command_name, &error)?;
        return Ok(ExitCode::FAILURE);
    }

    match cli.command {
        None => {
            // A bare start streams the whole universe: that is the reference
            // screen (D-089). `--plain` is one static snapshot, so only an
            // explicit `--live`/`--venue` opens a feed there, and `--offline`
            // always wins.
            let explicit_feed = cli.live || cli.universe || cli.venue.is_some();
            let startup = build_startup(
                !cli.offline && (explicit_feed || !cli.plain),
                !cli.offline && (cli.universe || (!explicit_feed && !cli.plain)),
                cli.venue.as_deref(),
                cli.symbol.map(|s| vec![s]).unwrap_or_default(),
                cli.mtf,
                cli.preset.as_deref(),
                cli.theme.as_deref(),
            )?;
            launch_tui(cli.plain, startup, cli.store.as_deref(), true)
        }
        Some(Command::Tui(args)) => launch_tui_from_args(cli.plain, &args),
        Some(Command::Live(args)) => launch_live_from_args(cli.plain, &args, cli.universe),
        // Not with the others: they hold the standard output while they run.
        Some(Command::Mcp(McpArgs {
            command: McpCommand::Serve(args),
        })) => {
            commands::serve_mcp(&args)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(other) => {
            let stdout = std::io::stdout();
            let mut out = Output::new(cli.json, Box::new(stdout.lock()));

            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;

            match runtime.block_on(commands::dispatch(&other, &mut out)) {
                Ok(dispatched) => {
                    let exit = dispatched.exit;
                    out.finish(&command_name, dispatched.outcome)?;
                    Ok(ExitCode::from(exit))
                }
                Err(error) => {
                    out.fail(&command_name, &error)?;
                    Ok(ExitCode::FAILURE)
                }
            }
        }
    }
}

fn launch_tui_from_args(plain: bool, args: &TuiArgs) -> anyhow::Result<ExitCode> {
    // Same defaults as a bare start: the tape unless a feed flag is explicit.
    let explicit_feed = args.live || args.venue.is_some();
    let startup = build_startup(
        !args.offline && (explicit_feed || !plain),
        !args.offline && !plain && !explicit_feed,
        args.venue.as_deref(),
        args.symbol
            .as_ref()
            .map(|s| vec![s.clone()])
            .unwrap_or_default(),
        args.mtf,
        args.preset.as_deref(),
        args.theme.as_deref(),
    )?;
    launch_tui(plain, startup, args.store.as_deref(), true)
}

fn launch_live_from_args(plain: bool, args: &LiveArgs, universe: bool) -> anyhow::Result<ExitCode> {
    let startup = build_startup(
        true,
        universe,
        args.venue.as_deref(),
        args.symbols.clone(),
        args.mtf,
        args.preset.as_deref(),
        args.theme.as_deref(),
    )?;
    launch_tui(plain, startup, args.store.as_deref(), !args.no_backfill)
}

fn build_startup(
    live: bool,
    universe: bool,
    venue: Option<&str>,
    symbols: Vec<String>,
    mtf: bool,
    preset: Option<&str>,
    theme: Option<&str>,
) -> anyhow::Result<StartupOptions> {
    // `algopal live` with no symbols streams the documented trio; an empty
    // subscription would open a chart with nothing behind it. The tape streams
    // the whole universe instead, so it never defaults to the trio (D-089).
    let symbols = if live && !universe && symbols.is_empty() {
        default_live_symbols()
    } else {
        symbols
    };
    let canonical_symbols: Vec<String> = symbols
        .into_iter()
        .map(|s| commands::canonical_symbol(&s))
        .collect();
    let parsed_preset = preset
        .map(|raw| raw.parse::<LayoutPreset>().map_err(anyhow::Error::msg))
        .transpose()?;
    let parsed_theme = theme
        .map(|raw| raw.parse::<ThemeName>().map_err(anyhow::Error::msg))
        .transpose()?;
    let live_config = if live {
        let chain = resolve_live_chain(venue, &canonical_symbols)?;
        let primary = chain.first().copied().unwrap_or_default();
        let mut config = LiveFeedConfig::for_venue(primary, canonical_symbols.clone())
            .with_failover(chain.iter().skip(1).copied().collect())
            .with_universe(universe);
        // The locally built 1 s series is saved into the same store the chart
        // reads (`InProcessClient` below), so `:candles … --tf 1s` opens with
        // what the last session built. A root that cannot be resolved already
        // fails the TUI start two lines later.
        if let Ok(root) = commands::discover_history_root() {
            // The chart reads the same store, so the venue bars the feed
            // streams for BTC/ETH/SOL are still there next session (D-088).
            config = config.with_bar_history(root.clone()).with_s1_history(root);
        }
        Some(config)
    } else {
        None
    };
    // `algopal live` with no `--symbol` opens the feed's first instrument: the
    // chart on screen is then the one the feed streams into.
    let mut symbols = canonical_symbols;
    if symbols.is_empty()
        && let Some(first) = live_config
            .as_ref()
            .and_then(|config| config.symbols.first())
    {
        symbols.push(first.clone());
    }
    Ok(StartupOptions {
        workspace: None,
        preset: parsed_preset,
        theme: parsed_theme,
        symbol: symbols.into_iter().next(),
        mtf,
        live: live_config,
        // `--plain` already bypasses the TUI entirely; the renderer keeps its
        // default glyph set for the interactive path.
        ascii: false,
        // `launch_tui` names the ledger.
        daemon: None,
    })
}

/// The chain a live preview should run: the explicit `--venue` alone, or the
/// configured `[data].streaming` order for the first symbol.
///
/// A missing or unreadable config is not fatal here: the preview falls back to
/// the default venue rather than refusing to start, and `config validate`
/// remains the place that reports a broken file.
fn resolve_live_chain(
    explicit: Option<&str>,
    symbols: &[String],
) -> anyhow::Result<Vec<LiveVenue>> {
    if let Some(raw) = explicit {
        let venue = LiveVenue::parse_id(raw).map_err(anyhow::Error::msg)?;
        return Ok(vec![venue]);
    }
    let configured = AppPaths::discover()
        .ok()
        .and_then(|paths| load_config(&paths).ok())
        .map(|config| {
            config
                .data
                .streaming_for(symbols.first().map_or("", String::as_str))
                .to_vec()
        })
        .unwrap_or_default();
    let chain: Vec<LiveVenue> = configured
        .iter()
        .filter_map(|provider| live_venue_for(*provider))
        .collect();
    if chain.is_empty() {
        Ok(vec![LiveVenue::default()])
    } else {
        Ok(chain)
    }
}

/// The symbols a live session streams when the user names none, matching
/// `algopal live --help`.
fn default_live_symbols() -> Vec<String> {
    ["BTC", "ETH", "SOL"].map(str::to_owned).to_vec()
}

/// The preview venue that speaks for `provider`, when one exists.
const fn live_venue_for(provider: ProviderId) -> Option<LiveVenue> {
    match provider {
        ProviderId::Hyperliquid => Some(LiveVenue::Hyperliquid),
        ProviderId::Kraken => Some(LiveVenue::Kraken),
        _ => None,
    }
}

fn launch_tui(
    plain: bool,
    mut startup: StartupOptions,
    store: Option<&Path>,
    backfill: bool,
) -> anyhow::Result<ExitCode> {
    startup.daemon = Some(WatchedLedger {
        path: commands::resolve_store_path(store)?,
        named: store.is_some(),
    });
    // Prime the chart's own series before the first frame: the venue's history
    // is what makes the open useful, and the TUI then draws one continuous
    // series that the live feed keeps appending to.
    if backfill && let Some(config) = startup.live.as_ref() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let budget = std::time::Duration::from_secs(20);
        let outcome = runtime.block_on(async {
            tokio::time::timeout(
                budget,
                commands::backfill_live_chart(config, startup.symbol.as_deref()),
            )
            .await
        });
        match outcome {
            Ok(Ok(summary)) => drop(output::write_stderr(&summary.line())),
            Ok(Err(error)) => drop(output::write_stderr(&format!(
                "history: skipped, opening with the stored bars only ({error})"
            ))),
            Err(_) => drop(output::write_stderr(&format!(
                "history: skipped, the venue did not answer within {}s",
                budget.as_secs()
            ))),
        }
    }
    if plain {
        let mut state = AppState::new();
        apply_startup_to_state(&mut state, &startup);
        // One look at the daemon: the snapshot then says what the app would open
        // on.
        if let Some(ledger) = &startup.daemon {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let mut monitor = Monitor::new(ledger.path.clone());
            let report = runtime.block_on(ap_tui::daemon::look(&mut monitor));
            let _ = reduce(&mut state, report);
        }
        output::write_stdout(&render_plain(&state))?;
        return Ok(ExitCode::SUCCESS);
    }
    let history_root = commands::discover_history_root()?;
    spawn_history_compact(history_root.clone());
    if startup.live.as_ref().is_some_and(|live| live.universe) {
        spawn_universe_warm(history_root.clone());
    }
    let client = Arc::new(InProcessClient::with_store(
        ap_data::HistoryStore::new(history_root)
            .with_sql_limits(commands::configured_sql_limits_or_default()),
    ));
    run_with_startup(client, Keymap::default(), LoopOptions::default(), startup)?;
    Ok(ExitCode::SUCCESS)
}

/// Fills `1m` history for every tape symbol behind the running TUI.
///
/// The tape makes every symbol live immediately, but a series with nothing
/// stored opens as one bar and grows a bar a minute. This thread asks each
/// venue for the day of `1m` bars behind every streamed symbol once, at venue
/// pace, so a click on any row finds a full window. It shares the process with
/// the TUI, writes straight to the same store (part names carry a process-wide
/// sequence), and never touches the terminal: the outcome lands in
/// `warm-universe.log` beside the history parts.
fn spawn_universe_warm(root: std::path::PathBuf) {
    if commands::warm_is_fresh(&root) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("ap-universe-warm".to_owned())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let line = match runtime
                .block_on(commands::warm_universe(root.clone(), commands::WARM_BARS))
            {
                Ok(summary) => {
                    let mut line = summary.line();
                    for (symbol, reason) in summary.skipped.iter().take(20) {
                        line.push('\n');
                        line.push_str(symbol);
                        line.push_str(": ");
                        line.push_str(reason);
                    }
                    line
                }
                Err(error) => format!("history warm failed: {error}"),
            };
            let _ = std::fs::write(root.join("warm-universe.log"), format!("{line}\n"));
        });
}

/// Compacts completed previous days' Parquet history parts on TUI startup
/// without blocking rendering or touching active/young parts (`T-05` / `B-64`).
fn spawn_history_compact(root: std::path::PathBuf) {
    let _ = std::thread::Builder::new()
        .name("ap-history-compact".to_owned())
        .spawn(move || {
            let options = ap_data::CompactionOptions::new(ap_core::Clock::now(&ap_core::WallClock));
            let _ = ap_data::HistoryStore::new(root).compact(&options);
        });
}

/// Map clap's exit code to a process exit code (0 success, 2 usage).
fn exit_code(code: i32) -> ExitCode {
    u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from)
}

/// Space-separated path of the selected nouns, for example `config path`.
///
/// A bare `algopal` invocation selects the TUI, so it reports `tui`.
fn command_path(matches: &ArgMatches) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut current = matches;
    while let Some((name, subcommand)) = current.subcommand() {
        parts.push(name);
        current = subcommand;
    }

    if parts.is_empty() {
        "tui".to_owned()
    } else {
        parts.join(" ")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{LiveVenue, build_startup, exit_code};

    #[test]
    fn exit_codes_follow_clap() {
        assert_eq!(exit_code(0), std::process::ExitCode::SUCCESS);
        assert_eq!(exit_code(2), std::process::ExitCode::from(2));
    }

    #[test]
    fn a_live_startup_without_a_symbol_opens_the_feeds_first_instrument() {
        let startup = build_startup(
            true,
            false,
            Some("hyperliquid"),
            Vec::new(),
            false,
            None,
            None,
        )
        .expect("startup");
        assert_eq!(
            startup.symbol.as_deref(),
            Some("BTC/USD"),
            "the chart on screen is the one the feed streams into"
        );
        assert!(startup.live.is_some());
    }

    #[test]
    fn an_explicit_venue_wins_and_keeps_a_single_member_chain() {
        let startup = build_startup(
            true,
            false,
            Some("kraken"),
            vec!["BTC".to_owned()],
            false,
            None,
            None,
        )
        .expect("startup");
        let live = startup.live.expect("live config");
        assert_eq!(live.venue, LiveVenue::Kraken);
        assert!(
            live.failover.is_empty(),
            "an explicit --venue must not be silently extended"
        );
    }

    #[test]
    fn a_live_startup_without_symbols_streams_the_documented_trio() {
        let startup = build_startup(true, false, Some("kraken"), Vec::new(), false, None, None)
            .expect("startup");
        let live = startup.live.expect("live config");
        assert_eq!(
            live.symbols,
            vec![
                "BTC/USD".to_owned(),
                "ETH/USD".to_owned(),
                "SOL/USD".to_owned()
            ],
            "the help promises BTC ETH SOL; an empty subscription would show nothing"
        );
        assert_eq!(startup.symbol.as_deref(), Some("BTC/USD"));
    }

    #[test]
    fn an_offline_startup_without_a_symbol_opens_no_chart() {
        let startup = build_startup(
            false,
            false,
            Some("hyperliquid"),
            Vec::new(),
            false,
            None,
            None,
        )
        .expect("startup");
        assert_eq!(startup.symbol, None);
        assert!(startup.live.is_none());
    }
}
