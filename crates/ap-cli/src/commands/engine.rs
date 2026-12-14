//! `algopal engine ...`: the daemon's trading half (P5b-E07).
//!
//! `engine run` and `engine stop` are the daemon's lifecycle — the engine is
//! not a second process, it is the part of the daemon that turns marks into
//! closed bars and closed bars into orders. `pause`, `resume` and `status`
//! address the daemon that owns the ledger; a pause is engine-wide and skips
//! the bots the lifecycle table refuses, which the reply names.

use ap_api::{EngineControlParams, METHOD_ENGINE_CONTROL, METHOD_ENGINE_STATUS};
use serde_json::json;

use crate::cli::{
    DaemonArgs, DaemonCommand, DaemonRunArgs, DaemonStoreArgs, EngineArgs, EngineCommand,
};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::ledger::{EXIT_STATE, LedgerContext, path_text};
use super::{Dispatched, daemon};

/// Run an `engine` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the ledger path cannot be resolved, the daemon
/// cannot be reached, or a reply cannot be replayed.
pub async fn run(args: &EngineArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        EngineCommand::Run => {
            let daemon = DaemonArgs {
                command: DaemonCommand::Run(DaemonRunArgs {
                    store: DaemonStoreArgs {
                        store: args.store.clone(),
                    },
                    live: false,
                    venue: "hyperliquid".to_owned(),
                    symbols: Vec::new(),
                    background: false,
                }),
            };
            daemon::run(&daemon, out).await
        }
        EngineCommand::Stop => {
            let daemon = DaemonArgs {
                command: DaemonCommand::Stop(DaemonStoreArgs {
                    store: args.store.clone(),
                }),
            };
            daemon::run(&daemon, out).await
        }
        command => {
            let context = LedgerContext::resolve(args.store.as_deref())?;
            if !daemon::is_running(&context) {
                return Ok(Dispatched::failure(
                    CliError::new(
                        ErrorKind::Config,
                        format!(
                            "no daemon owns {}; start it with `algopal daemon start`",
                            path_text(&context.store_path)
                        ),
                    ),
                    EXIT_STATE,
                ));
            }
            match command {
                EngineCommand::Pause => daemon::route(
                    &context,
                    METHOD_ENGINE_CONTROL,
                    &json!(EngineControlParams {
                        control: "pause".to_owned()
                    }),
                    out,
                ),
                EngineCommand::Resume => daemon::route(
                    &context,
                    METHOD_ENGINE_CONTROL,
                    &json!(EngineControlParams {
                        control: "resume".to_owned()
                    }),
                    out,
                ),
                EngineCommand::Status => {
                    daemon::route(&context, METHOD_ENGINE_STATUS, &json!({}), out)
                }
                EngineCommand::Run | EngineCommand::Stop => {
                    unreachable!("run and stop are handled above")
                }
            }
        }
    }
}
