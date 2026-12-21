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

use std::collections::VecDeque;
use std::path::Path;

use ap_api::{
    BotControlParams, BotCreateParams, BotInfoParams, METHOD_BOTS_CONTROL, METHOD_BOTS_CREATE,
    METHOD_BOTS_INFO, METHOD_BOTS_LIST,
};
use ap_core::BookId;
use ap_core::enums::Actor;
use ap_core::ids::BotId;
use ap_store::{EventStore, StoredEvent};
use serde_json::json;

use crate::cli::{BotLogsArgs, BotsArgs, BotsCommand};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::ledger::{EXIT_STATE, LedgerContext, path_text, store_error};
use super::{Dispatched, audit, compare, daemon};

/// Largest number of bot log events `bots logs` prints or follows in a poll.
const MAX_BOT_LOGS: usize = 1_000;
/// Events read per page while scanning the ledger for a bot's history.
const LOG_SCAN_PAGE: usize = 1_000;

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
        BotsCommand::Logs(args) => logs(&context, args, out),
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
                shadow: args.shadow.clone(),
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

/// Print (and optionally follow) one bot's slice of the ledger.
///
/// A bot's log is every ledger event it caused or that landed on its book
/// (`BOT:<id>`), in sequence order. The ledger stays the one source of truth;
/// this view never creates a second log file.
fn logs(
    context: &LedgerContext,
    args: &BotLogsArgs,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    if args.limit == 0 {
        return Err(CliError::validation("limit", "must be at least 1 event"));
    }
    let limit = args.limit.min(MAX_BOT_LOGS);
    let bot: BotId = args
        .id
        .parse()
        .map_err(|error| CliError::validation("id", format!("not a bot id: {error}")))?;
    let path = &context.store_path;
    if !path.exists() {
        out.text(&format!("no ledger at {}", path.display()))?;
        return Ok(Dispatched::done(json!({
            "botId": bot.to_string(),
            "store": path_text(path),
            "present": false,
            "limit": limit,
            "follow": args.follow,
            "events": [],
        })));
    }

    let store = EventStore::open(path).map_err(store_error)?;
    let mut last_seq = 0;
    let mut matched = VecDeque::new();
    scan_bot_logs(&store, bot, limit, &mut matched, &mut last_seq)?;
    for event in &matched {
        audit::print_event(out, event)?;
    }
    if args.follow {
        return follow_bot_logs(&store, bot, out, limit, last_seq, path);
    }

    Ok(Dispatched::done(json!({
        "botId": bot.to_string(),
        "store": path_text(path),
        "present": true,
        "limit": limit,
        "follow": false,
        "events": matched.iter().map(audit::event_json).collect::<Vec<_>>(),
    })))
}

/// Read the whole ledger once, keeping the newest `limit` events for `bot`.
fn scan_bot_logs(
    store: &EventStore,
    bot: BotId,
    limit: usize,
    matched: &mut VecDeque<StoredEvent>,
    last_seq: &mut u64,
) -> Result<(), CliError> {
    let mut from_seq = 1;
    loop {
        let page = store
            .read_range(from_seq, LOG_SCAN_PAGE)
            .map_err(store_error)?;
        if page.is_empty() {
            break;
        }
        let page_len = page.len();
        for event in page {
            *last_seq = event.seq;
            if is_bot_event(&event, bot) {
                matched.push_back(event);
                if matched.len() > limit {
                    matched.pop_front();
                }
            }
        }
        if page_len < LOG_SCAN_PAGE {
            break;
        }
        from_seq = last_seq.saturating_add(1);
    }
    Ok(())
}

/// Poll for new events belonging to `bot` until the reader closes (B-70).
fn follow_bot_logs(
    store: &EventStore,
    bot: BotId,
    out: &mut Output,
    limit: usize,
    mut last_seq: u64,
    path: &Path,
) -> Result<Dispatched, CliError> {
    loop {
        if out.is_closed() {
            return Ok(bot_logs_closed(path, bot, last_seq));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        let mut next = last_seq.saturating_add(1);
        loop {
            let page = store
                .read_range(next, limit.min(LOG_SCAN_PAGE))
                .map_err(store_error)?;
            if page.is_empty() {
                break;
            }
            let page_len = page.len();
            for event in page {
                last_seq = event.seq;
                if is_bot_event(&event, bot) {
                    audit::print_event(out, &event)?;
                }
                if out.is_closed() {
                    return Ok(bot_logs_closed(path, bot, last_seq));
                }
            }
            if page_len < limit.min(LOG_SCAN_PAGE) {
                break;
            }
            next = last_seq.saturating_add(1);
        }
    }
}

fn bot_logs_closed(path: &Path, bot: BotId, last_seq: u64) -> Dispatched {
    Dispatched::done(json!({
        "botId": bot.to_string(),
        "store": path_text(path),
        "present": true,
        "follow": true,
        "closed": true,
        "lastSeq": last_seq,
    }))
}

/// True when the bot caused the event or the event belongs to its book.
fn is_bot_event(event: &StoredEvent, bot: BotId) -> bool {
    event.entry.actor == Actor::Bot(bot) || event.entry.event.book() == Some(BookId::Bot(bot))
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
