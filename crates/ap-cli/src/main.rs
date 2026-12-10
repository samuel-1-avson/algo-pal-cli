//! Algo Pal's `algopal` binary.
//!
//! Phase 1 shipped the complete command tree from `TARGET_ARCHITECTURE` section
//! 10.2. Phase 2 wired `quote`, `candles`, `book`, `data backfill`, and
//! `calendar` to `ap-data`. Phase 3 wires `backtest`, `strategy`, and `scan`
//! to `ap-strategy`/`ap-backtest` over the local history store. Every remaining
//! noun is a stub that reports the phase it lands in and performs no I/O beyond
//! printing. No stub touches the network, starts a daemon, places an order, or
//! reads a secret.

mod cli;
mod commands;
mod error;
mod output;

use std::process::ExitCode;
use std::sync::Arc;

use ap_tui::preset::LayoutPreset;
use ap_tui::theme::ThemeName;
use ap_tui::{
    AppState, InProcessClient, Keymap, LiveFeedConfig, LiveVenue, LoopOptions, StartupOptions,
    apply_startup_to_state, render_plain, run_with_startup,
};
use clap::{ArgMatches, CommandFactory, FromArgMatches};

use crate::cli::{Cli, Command, LiveArgs, ModeChoice, TuiArgs};
use crate::error::CliError;
use crate::output::Output;

/// Phase of the roadmap that this build implements (`PROGRESS.md`).
pub const PHASE: u8 = 4;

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

    // Paper only: the mode flag exists so an explicit `--mode live` is refused
    // with an explanation instead of being ignored or rejected as a typo.
    if cli.mode != ModeChoice::Paper {
        let stdout = std::io::stdout();
        let mut out = Output::new(cli.json, Box::new(stdout.lock()));
        let error = CliError::validation(
            "mode",
            format!(
                "{} is not available; this build is paper only and live trading is a compile-time feature that is off",
                cli.mode.as_str()
            ),
        );
        out.fail(&command_name, &error)?;
        return Ok(ExitCode::FAILURE);
    }

    match cli.command {
        None => {
            let startup = build_startup(
                cli.live,
                &cli.venue,
                cli.symbol.map(|s| vec![s]).unwrap_or_default(),
                cli.mtf,
                cli.preset.as_deref(),
                cli.theme.as_deref(),
            )?;
            launch_tui(cli.plain, startup, true)
        }
        Some(Command::Tui(args)) => launch_tui_from_args(cli.plain, &args),
        Some(Command::Live(args)) => launch_live_from_args(cli.plain, &args),
        Some(other) => {
            let stdout = std::io::stdout();
            let mut out = Output::new(cli.json, Box::new(stdout.lock()));

            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;

            match runtime.block_on(commands::dispatch(Some(&other), &mut out)) {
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
    let startup = build_startup(
        args.live,
        &args.venue,
        args.symbol
            .as_ref()
            .map(|s| vec![s.clone()])
            .unwrap_or_default(),
        args.mtf,
        args.preset.as_deref(),
        args.theme.as_deref(),
    )?;
    launch_tui(plain, startup, true)
}

fn launch_live_from_args(plain: bool, args: &LiveArgs) -> anyhow::Result<ExitCode> {
    let startup = build_startup(
        true,
        &args.venue,
        args.symbols.clone(),
        args.mtf,
        args.preset.as_deref(),
        args.theme.as_deref(),
    )?;
    launch_tui(plain, startup, !args.no_backfill)
}

fn build_startup(
    live: bool,
    venue: &str,
    symbols: Vec<String>,
    mtf: bool,
    preset: Option<&str>,
    theme: Option<&str>,
) -> anyhow::Result<StartupOptions> {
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
        let parsed_venue = LiveVenue::parse_id(venue).map_err(anyhow::Error::msg)?;
        Some(LiveFeedConfig::for_venue(
            parsed_venue,
            canonical_symbols.clone(),
        ))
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
    })
}

fn launch_tui(plain: bool, startup: StartupOptions, backfill: bool) -> anyhow::Result<ExitCode> {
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
        output::write_stdout(&render_plain(&state))?;
        return Ok(ExitCode::SUCCESS);
    }
    let history_root = commands::discover_history_root()?;
    let client = Arc::new(InProcessClient::new(history_root));
    run_with_startup(client, Keymap::default(), LoopOptions::default(), startup)?;
    Ok(ExitCode::SUCCESS)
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
    use super::{build_startup, exit_code};

    #[test]
    fn exit_codes_follow_clap() {
        assert_eq!(exit_code(0), std::process::ExitCode::SUCCESS);
        assert_eq!(exit_code(2), std::process::ExitCode::from(2));
    }

    #[test]
    fn a_live_startup_without_a_symbol_opens_the_feeds_first_instrument() {
        let startup =
            build_startup(true, "hyperliquid", Vec::new(), false, None, None).expect("startup");
        assert_eq!(
            startup.symbol.as_deref(),
            Some("BTC/USD"),
            "the chart on screen is the one the feed streams into"
        );
        assert!(startup.live.is_some());
    }

    #[test]
    fn an_offline_startup_without_a_symbol_opens_no_chart() {
        let startup =
            build_startup(false, "hyperliquid", Vec::new(), false, None, None).expect("startup");
        assert_eq!(startup.symbol, None);
        assert!(startup.live.is_none());
    }
}
