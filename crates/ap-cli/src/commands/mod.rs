//! Command dispatch.
//!
//! Phase 1 implements `config path`, `config validate`, `completions`, and
//! `doctor`. Every other leaf returns [`Outcome::Stub`] with the phase from
//! `ROADMAP_AND_IMPLEMENTATION_PLAN` section 4. A stub performs no I/O: it does
//! not open a socket, start a daemon, place an order, or read a secret.

mod completions;
mod config;
mod doctor;

use crate::cli::Command;
use crate::error::CliError;
use crate::output::{Outcome, Output};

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

/// Run the selected command.
///
/// # Errors
///
/// Returns a [`CliError`] when the command fails. Unimplemented commands are
/// not errors: they return [`Outcome::Stub`] and exit zero.
pub fn dispatch(command: Option<&Command>, out: &mut Output) -> Result<Outcome, CliError> {
    match command {
        None => Ok(Outcome::Stub { phase: phase::TUI }),
        Some(Command::Config(args)) => config::run(args, out),
        Some(Command::Completions(args)) => completions::run(args, out),
        Some(Command::Doctor) => doctor::run(out),
        Some(other) => Ok(Outcome::Stub {
            phase: phase_of(other),
        }),
    }
}

/// Phase in which a stubbed noun becomes functional.
///
/// `Config`, `Completions`, and `Doctor` never reach this table through
/// [`dispatch`]; their arms keep the match exhaustive and document the phase of
/// the pieces that are still missing (`config edit`, the full doctor report).
const fn phase_of(command: &Command) -> u8 {
    match command {
        Command::Quote(_) | Command::Candles(_) | Command::Book(_) | Command::Data(_) => {
            phase::MARKET_DATA
        }
        Command::Backtest(_) | Command::Strategy(_) => phase::QUANT,
        Command::Daemon(_)
        | Command::Order(_)
        | Command::Bots(_)
        | Command::Risk(_)
        | Command::Kill(_)
        | Command::Audit(_) => phase::ENGINE,
        Command::Ask(_) | Command::Agent(_) | Command::Secrets(_) => phase::AI,
        Command::Mcp(_) | Command::Plugin(_) => phase::MCP,
        Command::Config(_) => phase::MARKET_DATA,
        Command::Doctor | Command::Completions(_) => crate::PHASE,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{phase, phase_of};
    use crate::cli::Cli;
    use clap::Parser;

    fn command(args: &[&str]) -> crate::cli::Command {
        let mut raw = vec!["algopal"];
        raw.extend_from_slice(args);
        let cli = Cli::try_parse_from(raw).unwrap();
        cli.command.unwrap()
    }

    #[test]
    fn every_stub_phase_matches_the_roadmap() {
        assert_eq!(phase_of(&command(&["quote", "BTC"])), phase::MARKET_DATA);
        assert_eq!(
            phase_of(&command(&[
                "backtest",
                "--strategy",
                "s",
                "--symbol",
                "BTC",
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
    fn no_stub_reports_a_phase_that_already_shipped() {
        for command in [
            command(&["daemon", "run"]),
            command(&["quote", "BTC"]),
            command(&["bots", "list"]),
            command(&["secrets", "list"]),
            command(&["mcp", "serve"]),
        ] {
            assert!(phase_of(&command) > crate::PHASE);
        }
    }
}
