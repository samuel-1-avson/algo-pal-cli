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

use ap_config::AppPaths;
use ap_tui::{AppState, InProcessClient, render_plain};
use clap::{ArgMatches, CommandFactory, FromArgMatches};

use crate::cli::Cli;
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

    if cli.command.is_none() {
        // A bare `algopal` is the TUI. `--plain` prints one linear snapshot
        // instead of entering the alternate screen.
        if cli.plain {
            let state = AppState::new();
            output::write_stdout(&render_plain(&state))?;
            return Ok(ExitCode::SUCCESS);
        }
        let paths = AppPaths::discover()?;
        let client = Arc::new(InProcessClient::new(paths.data_dir.join("history")));
        ap_tui::run(client)?;
        return Ok(ExitCode::SUCCESS);
    }

    let stdout = std::io::stdout();
    let mut out = Output::new(cli.json, Box::new(stdout.lock()));

    // Help and version already returned above, so a runtime exists only for a
    // command that will actually run. A current-thread runtime is enough for
    // the request/response market commands and keeps startup cheap.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    match runtime.block_on(commands::dispatch(cli.command.as_ref(), &mut out)) {
        Ok(outcome) => {
            out.finish(&command_name, outcome)?;
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            out.fail(&command_name, &error)?;
            Ok(ExitCode::FAILURE)
        }
    }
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
    use super::exit_code;

    #[test]
    fn exit_codes_follow_clap() {
        assert_eq!(exit_code(0), std::process::ExitCode::SUCCESS);
        assert_eq!(exit_code(2), std::process::ExitCode::from(2));
    }
}
