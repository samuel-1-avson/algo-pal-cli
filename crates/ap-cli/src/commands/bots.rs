//! `algopal bots ...`: bot definitions the daemon owns (P5b-E07).
//!
//! Every command here is a routed request. Bots live in the daemon's engine —
//! the registry is the daemon's state, its bars come from the marks it writes,
//! and its orders go through the one [`OmsService`](ap_oms::OmsService) it owns
//! — so a CLI that wrote `bots.json` itself would be describing a bot to
//! nobody. The daemon prints the human lines; this command replays them and
//! returns its `data` document for `--json`.
//!
//! `bots compare` is the exception: it only reads, and needs no daemon (see
//! `super::compare`).

use ap_api::{
    BotControlParams, BotCreateParams, BotInfoParams, METHOD_BOTS_CONTROL, METHOD_BOTS_CREATE,
    METHOD_BOTS_INFO, METHOD_BOTS_LIST,
};
use serde_json::json;

use crate::cli::{BotsArgs, BotsCommand};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::ledger::{EXIT_STATE, LedgerContext, path_text};
use super::{Dispatched, compare, daemon, phase};

/// The strategy `bots create` uses when `--strategy` is omitted.
const DEFAULT_STRATEGY: &str = "ema_crossover";

/// Run a `bots` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the ledger path cannot be resolved, the daemon
/// cannot be reached, or a reply cannot be replayed.
pub async fn run(args: &BotsArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    match &args.command {
        BotsCommand::Logs(_) => {
            // A bot's log is the ledger's actor-filtered event stream; that
            // view is not built yet, and an empty log would read as "nothing
            // happened" rather than "not implemented".
            Ok(Dispatched::stub(phase::ENGINE))
        }
        BotsCommand::Compare(args) => compare::run(&context, args, out).await,
        BotsCommand::List => routed(&context, METHOD_BOTS_LIST, &json!({}), out),
        BotsCommand::Create(args) => {
            let params = BotCreateParams {
                name: args.name.clone(),
                symbol: args.symbol.clone(),
                timeframe: args.timeframe.clone(),
                strategy: args
                    .strategy
                    .clone()
                    .unwrap_or_else(|| DEFAULT_STRATEGY.to_owned()),
                qty: args.qty.clone(),
                capital_usd: args.capital.clone(),
                risk_pct: args.risk_pct.clone(),
                stop_atr: args.stop_atr.clone(),
                window_bars: args.window,
            };
            routed(&context, METHOD_BOTS_CREATE, &json!(params), out)
        }
        BotsCommand::Info(args) => routed(
            &context,
            METHOD_BOTS_INFO,
            &json!(BotInfoParams {
                id: args.id.clone()
            }),
            out,
        ),
        BotsCommand::Start(args) => control(&context, &args.id, "start", None, out),
        BotsCommand::Pause(args) => control(&context, &args.id, "pause", None, out),
        BotsCommand::Resume(args) => control(&context, &args.id, "resume", None, out),
        BotsCommand::Stop(args) => control(&context, &args.id, "stop", None, out),
        BotsCommand::Halt(args) => {
            control(&context, &args.id, "halt", Some(args.reason.clone()), out)
        }
        BotsCommand::ClearHalt(args) => control(&context, &args.id, "clear_halt", None, out),
    }
}

/// One control request.
fn control(
    context: &LedgerContext,
    id: &str,
    action: &str,
    reason: Option<String>,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    routed(
        context,
        METHOD_BOTS_CONTROL,
        &json!(BotControlParams {
            id: id.to_owned(),
            control: action.to_owned(),
            reason,
        }),
        out,
    )
}

/// Route one request, refusing when no daemon owns the ledger.
fn routed(
    context: &LedgerContext,
    method: &str,
    params: &serde_json::Value,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    if !daemon::is_running(context) {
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
    daemon::route(context, method, params, out)
}
