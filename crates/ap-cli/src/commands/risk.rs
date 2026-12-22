//! `algopal risk show` over the local event store (P5-T15).
//!
//! The command is read only: it restores the projection from the store
//! (`EventStore::restore`), refuses to open a ledger that does not exist, and
//! prints the account's portfolio, the effective risk policy, the kill-switch
//! level and the current trading day.
//!
//! "Effective" follows the OMS: a `RISK_POLICY_SET` recorded in the ledger
//! wins over `config.toml`, and an account `KILL_SWITCH_SET` wins over the
//! policy's static level (D-049 (5)). Both sources are reported so an operator
//! can tell which one is in force.
//!
//! A daemon keeps the limits it started with, so while one owns the store the
//! limits come from it and not from the file, which may have been edited since
//! (B-69). When it does not name them the file's are shown, with a note that the
//! daemon may enforce others.
//!
//! # A never-rolled account
//!
//! A fresh store (for example right after the first `mark set`) has an
//! `ACCOUNT_OPENED` but no `DAY_ROLLED`: the OMS rolls the day lazily on the
//! first `order preview`, `order confirm` or tick, so that is a normal state,
//! not a broken ledger. The projection still refuses to invent a
//! [`PortfolioState`] without a day, so the command reports an explicit
//! baseline instead of failing: the current valuation, the trading day the
//! same [`ap_risk::day_roll`] decision the OMS uses would open, and
//! `dayRolled: false` with `dailyPnl: 0`. Nothing is written and no persisted
//! day is fabricated; the `portfolio` object is `null` in that one case.

use std::path::Path;

use ap_api::ipc::IpcError;
use ap_api::{BookResult, RiskDay, RiskStatusResponse, risk_status};
use ap_core::KillSwitchLevel;
use ap_core::instruments::InstrumentRegistry;
use ap_core::types::{PortfolioState, RiskPolicy};
use ap_oms::{OmsError, OmsService};
use ap_risk::day_roll::{self, DayRoll};
use ap_store::projection::{AccountState, AccountValuation, DayState, OrderPhase, Projection};
use ap_store::{EventStore, RestorePath};

use rust_decimal::Decimal;

use crate::cli::{RiskArgs, RiskCommand, RiskSetArgs, RiskShowArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::kill::level_name;
use super::ledger::{
    LedgerContext, cli_actor, economic_calendar, now_ms, oms_failure, open_service, path_text,
    projection_error, registry_specs, store_error,
};

/// Run a `risk` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the store cannot be read, the account or its
/// trading day is missing, or the projection rejects the log.
pub async fn run(args: &RiskArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        RiskCommand::Show(args) => show(args, out).await,
        RiskCommand::Set(args) => set(args, out),
    }
}

/// `risk set`: validate assignments, append one `RISK_POLICY_SET`, and report
/// the policy now in force.
///
/// The current effective policy is the starting point, so setting one limit
/// leaves every other limit unchanged. Values are parsed and the whole policy
/// is validated before anything is written; a refused assignment appends
/// nothing. CLI callers are operator-tier (`Access::CommandLine` maps to
/// `Tier::Operator`), matching the service's operator-only rule.
fn set(args: &RiskSetArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let mut service = open_service(&context, None)?;
    let mut policy = service
        .effective_policy()
        .map_err(|error| oms_failure(error).0)?;
    let changed = apply_assignments(&mut policy, &args.assignments)?;
    if let Err(error) = policy.validate() {
        return Err(CliError::validation(
            error.field(),
            format!("{} ({})", error.reason(), error.field()),
        ));
    }
    match service.set_risk_policy(cli_actor(), policy.clone(), now_ms()) {
        Ok(()) => {}
        Err(error @ OmsError::BlackoutNotEnabled { .. }) => {
            let field = "blackout_window_enabled";
            return Err(CliError::validation(field, error.to_string()));
        }
        Err(error) => {
            let (error, exit) = oms_failure(error);
            return Ok(Dispatched::failure(error, exit));
        }
    }
    let seq = service.store().head().map_err(store_error)?.seq;
    out.text(&format!(
        "risk policy updated in {} (seq {seq})",
        path_text(&context.store_path)
    ))?;
    for key in &changed {
        out.text(&format!("  {key}"))?;
    }
    Ok(Dispatched::done(serde_json::json!({
        "store": path_text(&context.store_path),
        "seq": seq,
        "changed": changed,
        "policy": policy,
        "policySource": "ledger",
    })))
}

/// Applies `key=value` assignments to `policy`, returning the canonical names
/// of the fields that were set.
fn apply_assignments(
    policy: &mut RiskPolicy,
    assignments: &[String],
) -> Result<Vec<String>, CliError> {
    let mut changed = Vec::with_capacity(assignments.len());
    for assignment in assignments {
        let Some((raw_key, raw_value)) = assignment.split_once('=') else {
            return Err(CliError::validation(
                "assignment",
                format!("expected KEY=VALUE, got {assignment:?}"),
            ));
        };
        let key = raw_key.trim().replace('-', "_");
        let value = raw_value.trim();
        if key.is_empty() || value.is_empty() {
            return Err(CliError::validation(
                "assignment",
                format!("expected KEY=VALUE, got {assignment:?}"),
            ));
        }
        match key.as_str() {
            "max_order_notional_usd" => {
                policy.max_order_notional_usd = value.parse::<Decimal>().map_err(|_| {
                    CliError::validation(&key, format!("expected a decimal amount, got {value:?}"))
                })?;
            }
            "max_position_concentration_pct" => {
                policy.max_position_concentration_pct = parse_float(&key, value)?;
            }
            "max_daily_loss_pct" => policy.max_daily_loss_pct = parse_float(&key, value)?,
            "max_account_drawdown_pct" => {
                policy.max_account_drawdown_pct = parse_float(&key, value)?;
            }
            "max_leverage" => policy.max_leverage = parse_float(&key, value)?,
            "max_spread_bps" => policy.max_spread_bps = parse_float(&key, value)?,
            "max_gross_leverage" => policy.max_gross_leverage = parse_float(&key, value)?,
            "max_net_leverage" => policy.max_net_leverage = parse_float(&key, value)?,
            "max_data_age_seconds" => {
                policy.max_data_age_seconds = parse_u32(&key, value)?;
            }
            "max_open_positions" => policy.max_open_positions = parse_u32(&key, value)?,
            "blackout_minutes_before_after" => {
                policy.blackout_minutes_before_after = parse_u32(&key, value)?;
            }
            "kill_switch_active" => policy.kill_switch_active = parse_bool(&key, value)?,
            "freeze_new_positions" => policy.freeze_new_positions = parse_bool(&key, value)?,
            "reduce_only_mode" => policy.reduce_only_mode = parse_bool(&key, value)?,
            "blackout_window_enabled" => {
                policy.blackout_window_enabled = parse_bool(&key, value)?;
            }
            "allow_shorting" => policy.allow_shorting = parse_bool(&key, value)?,
            "trading_day_time_zone" => value.clone_into(&mut policy.trading_day_time_zone),
            "live_trading_locked" => {
                return Err(CliError::validation(
                    &key,
                    "the live-trading lock is not operator-settable; it must stay true",
                ));
            }
            "kill_switch_level" => {
                return Err(CliError::validation(
                    &key,
                    "use `algopal kill halt|flatten|off` to change the kill switch",
                ));
            }
            other => {
                return Err(CliError::validation(
                    other,
                    "unknown risk limit; use a RiskPolicy field name such as max_daily_loss_pct or max_open_positions",
                ));
            }
        }
        if !changed.iter().any(|name| name == &key) {
            changed.push(key);
        }
    }
    Ok(changed)
}

fn parse_float(key: &str, value: &str) -> Result<f64, CliError> {
    let parsed = value.parse::<f64>().map_err(|_| {
        CliError::validation(key, format!("expected a finite number, got {value:?}"))
    })?;
    if !parsed.is_finite() {
        return Err(CliError::validation(
            key,
            format!("expected a finite number, got {value:?}"),
        ));
    }
    Ok(parsed)
}

fn parse_u32(key: &str, value: &str) -> Result<u32, CliError> {
    value.parse::<u32>().map_err(|_| {
        CliError::validation(
            key,
            format!("expected a non-negative whole number, got {value:?}"),
        )
    })
}

fn parse_bool(key: &str, value: &str) -> Result<bool, CliError> {
    match value.to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(CliError::validation(
            key,
            format!("expected `true` or `false`, got {value:?}"),
        )),
    }
}

/// The account and the limits in force, for the daemon's `risk.status`.
///
/// It reads the projection `service` already holds and the policy `service`
/// checks orders against, so it costs the same however long the ledger is.
///
/// # Errors
///
/// Returns a [`CliError`] when the account is not open or a position cannot be
/// valued.
pub fn status(service: &OmsService) -> Result<RiskStatusResponse, CliError> {
    let account_id = *service.account();
    let policy = service
        .effective_policy()
        .map_err(|error| oms_failure(error).0)?;
    // A policy written before the levels existed halts with its boolean.
    let kill_switch = policy.kill_switch_level.or_else(|| {
        policy
            .kill_switch_active
            .then_some(KillSwitchLevel::HaltNew)
    });
    let blackout_problem = service
        .blackout_problem(now_ms())
        .map_err(|error| oms_failure(error).0)?
        .map(|problem| problem.to_string());
    let projection = service.projection();
    let account = projection.account(&account_id).ok_or_else(|| {
        CliError::new(
            ErrorKind::Config,
            format!("account {account_id} is not open"),
        )
    })?;
    let valuation = projection
        .valuation(&account_id)
        .map_err(projection_error)?;
    let day = match &account.ledger.day {
        Some(day) => {
            let portfolio = projection
                .to_portfolio_state(&account_id)
                .map_err(projection_error)?;
            Some(RiskDay {
                trading_day: day.trading_day.to_string(),
                timezone: day.timezone.clone(),
                start_of_day_equity: day.start_of_day_equity,
                daily_pnl_pct: portfolio.daily_pnl_pct,
                drawdown_pct: portfolio.drawdown_pct,
            })
        }
        None => None,
    };
    let books = valuation
        .books
        .iter()
        .map(|(book, value)| {
            let net_pnl = value.equity.checked_sub(value.contributions);
            Ok(BookResult {
                book: book.to_string(),
                net_pnl: net_pnl.ok_or_else(|| {
                    CliError::new(
                        ErrorKind::Config,
                        format!("the result of book {book} is out of range"),
                    )
                })?,
            })
        })
        .collect::<Result<_, CliError>>()?;
    Ok(RiskStatusResponse {
        equity: valuation.total.equity,
        cash: valuation.total.cash,
        locked_margin: valuation.total.locked_margin,
        unrealized_pnl: valuation.total.unrealized_pnl,
        gross_exposure: valuation.total.gross_exposure,
        day,
        kill_switch: level_name(kill_switch).to_owned(),
        policy_source: if account.risk_policy.is_some() {
            "ledger"
        } else {
            "config"
        }
        .to_owned(),
        blackout_problem,
        policy,
        books,
    })
}

/// Everything `show` reports besides the day itself.
struct View<'a> {
    context: &'a LedgerContext,
    path: &'a Path,
    restore: &'a RestorePath,
    policy: RiskPolicy,
    policy_source: &'static str,
    /// What to know about the limits besides their values.
    policy_note: Option<String>,
    kill_switch: Option<KillSwitchLevel>,
    kill_source: &'static str,
}

/// The limits in force for `account`, and what to know about them.
///
/// A policy recorded in the ledger is the same for everybody. Otherwise a running
/// daemon enforces the configuration it started with, so it is asked.
async fn policy_in_force(
    context: &LedgerContext,
    account: &AccountState,
) -> (RiskPolicy, Option<String>) {
    let file = context.policy_for(account.risk_policy.as_ref());
    if account.risk_policy.is_some() {
        return (file, None);
    }
    let why = match risk_status(&context.store_path).await {
        Ok(Ok(status)) => {
            let mut enforced = status.policy;
            if account.kill_switch.is_some() {
                // The daemon reports the account's switch inside its policy. It is
                // ledger state with a line of its own here, not a limit.
                enforced.kill_switch_level = file.kill_switch_level;
            }
            let note = (enforced != file).then(|| {
                "the configuration now differs from the one the daemon started with; restart the \
                 daemon to apply it"
                    .to_owned()
            });
            return (enforced, note);
        }
        // Nothing enforces anything: these are the limits of the next daemon.
        Err(IpcError::NotRunning { .. }) => return (file, None),
        Ok(Err(why)) => why,
        Err(error) => error.to_string(),
    };
    let note = format!(
        "these limits are the configuration's; the running daemon may enforce other limits ({why})"
    );
    (file, Some(note))
}

/// What to know about a blackout window that no calendar can check (F03).
///
/// Only a ledger can hold one: the configuration has no such setting, and
/// `risk set` refuses it. The answer is therefore the same with and without a
/// daemon.
fn calendar_note(policy: &RiskPolicy) -> Option<String> {
    if !policy.blackout_window_enabled {
        return None;
    }
    let problem = economic_calendar().events(now_ms()).err()?;
    Some(format!(
        "the news blackout cannot be checked: {problem}. Orders that add risk are refused, orders \
         that close a position pass; `algopal risk set blackout_window_enabled=false` switches it off"
    ))
}

/// Restore the projection and dispatch on whether a day has rolled.
async fn show(args: &RiskShowArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let path = &context.store_path;
    if !path.exists() {
        return Err(CliError::new(
            ErrorKind::Config,
            format!(
                "account {} is not open: no ledger at {}",
                context.account,
                path_text(path)
            ),
        ));
    }

    let registry = InstrumentRegistry::load().map_err(|error| {
        CliError::new(ErrorKind::Config, format!("instrument registry: {error}"))
    })?;
    let specs = registry_specs(&registry)?;
    let store = EventStore::open(path).map_err(store_error)?;
    let restored = store.restore(specs).map_err(projection_error)?;
    let projection = &restored.projection;

    let account = projection.account(&context.account).ok_or_else(|| {
        CliError::new(
            ErrorKind::Config,
            format!(
                "account {} is not open in {}: the ledger has no ACCOUNT_OPENED entry for it",
                context.account,
                path_text(path)
            ),
        )
    })?;
    let valuation = projection
        .valuation(&context.account)
        .map_err(projection_error)?;
    let (policy, policy_note) = policy_in_force(&context, account).await;
    let policy_note = calendar_note(&policy).or(policy_note);
    let policy_source = if account.risk_policy.is_some() {
        "ledger"
    } else {
        "config"
    };
    let (kill_switch, kill_source) = kill_switch_view(account.kill_switch, &policy);
    let view = View {
        context: &context,
        path,
        restore: &restored.path,
        policy,
        policy_source,
        policy_note,
        kill_switch,
        kill_source,
    };

    match &account.ledger.day {
        Some(day) => show_rolled(&view, projection, day, &valuation, out),
        None => show_baseline(&view, account, &valuation, out),
    }
}

/// The persisted-day view: the store has a `DAY_ROLLED` baseline.
fn show_rolled(
    view: &View<'_>,
    projection: &Projection,
    day: &DayState,
    valuation: &AccountValuation,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let account_id = view.context.account;
    let portfolio = projection
        .to_portfolio_state(&account_id)
        .map_err(projection_error)?;
    // The projection already produced `daily_pnl_pct`, so this subtraction
    // cannot overflow; it is exact and kept as a decimal string in the payload.
    let daily_pnl = portfolio
        .equity_usd
        .checked_sub(day.start_of_day_equity)
        .ok_or_else(|| {
            CliError::new(
                ErrorKind::Config,
                format!(
                    "account {account_id} equity minus its start-of-day baseline is out of range"
                ),
            )
        })?
        .to_string();
    let gross = ratio(
        &valuation.total.gross_exposure.to_string(),
        &portfolio.equity_usd.to_string(),
    );
    let net = ratio(
        &valuation.total.net_exposure.to_string(),
        &portfolio.equity_usd.to_string(),
    );

    print_human(out, view, &portfolio, day, gross, net)?;

    let gross_exposure = valuation.total.gross_exposure.to_string();
    let net_exposure = valuation.total.net_exposure.to_string();
    let equity = valuation.total.equity.to_string();
    let locked_margin = valuation.total.locked_margin.to_string();

    Ok(Dispatched::done(json_view(&JsonView {
        store: path_text(view.path),
        account: account_id.to_string(),
        restore: restore_path(view.restore),
        portfolio: &portfolio,
        policy: &view.policy,
        policy_source: view.policy_source,
        policy_note: view.policy_note.as_deref(),
        kill_switch: view.kill_switch,
        kill_source: view.kill_source,
        day,
        day_rolled: true,
        daily_pnl: &daily_pnl,
        gross,
        net,
        gross_exposure: &gross_exposure,
        net_exposure: &net_exposure,
        equity: &equity,
        locked_margin: &locked_margin,
    })))
}

/// The never-rolled view: an honest baseline derived from current equity.
///
/// The baseline is what the OMS's next `ensure_day_rolled` would persist
/// (`ap_risk::day_roll::roll` with no last day), but it is reported only:
/// `risk show` never writes to the ledger.
fn show_baseline(
    view: &View<'_>,
    account: &AccountState,
    valuation: &AccountValuation,
    out: &mut Output,
) -> Result<Dispatched, CliError> {
    let equity = valuation.total.equity;
    let baseline =
        day_roll::roll(now_ms(), &account.timezone, None, equity, equity).map_err(|error| {
            CliError::new(
                ErrorKind::Config,
                format!(
                    "account {} has an invalid time zone {:?}: {error}",
                    view.context.account, account.timezone
                ),
            )
        })?;
    let gross = ratio(
        &valuation.total.gross_exposure.to_string(),
        &equity.to_string(),
    );
    let net = ratio(
        &valuation.total.net_exposure.to_string(),
        &equity.to_string(),
    );
    let open_orders = account
        .ledger
        .orders
        .values()
        .filter(|order| order.phase.is_open())
        .count();
    let filled_orders = account
        .ledger
        .orders
        .values()
        .filter(|order| order.phase == OrderPhase::Filled)
        .count();

    print_baseline_human(
        out,
        view,
        valuation,
        &baseline,
        gross,
        net,
        (open_orders, filled_orders),
    )?;

    let cash = valuation.total.cash.to_string();
    let locked_margin = valuation.total.locked_margin.to_string();
    let free_margin = valuation.total.free_margin.to_string();
    let gross_exposure = valuation.total.gross_exposure.to_string();
    let net_exposure = valuation.total.net_exposure.to_string();
    let realized_pnl = valuation.total.realized_pnl.to_string();
    let unrealized_pnl = valuation.total.unrealized_pnl.to_string();
    let fees = valuation.total.fees.to_string();

    Ok(Dispatched::done(serde_json::json!({
        "store": path_text(view.path),
        "account": view.context.account.to_string(),
        "restorePath": restore_path(view.restore),
        // The store refuses to fabricate a portfolio without a trading day;
        // the baseline valuation below is the honest substitute.
        "portfolio": serde_json::Value::Null,
        "valuation": {
            "equity": equity.to_string(),
            "cash": cash,
            "lockedMargin": locked_margin,
            "freeMargin": free_margin,
            "grossExposure": gross_exposure,
            "netExposure": net_exposure,
            "realizedPnl": realized_pnl,
            "unrealizedPnl": unrealized_pnl,
            "fees": fees,
        },
        "leverage": {
            "gross": gross,
            "net": net,
        },
        "policy": serde_json::to_value(&view.policy).unwrap_or(serde_json::Value::Null),
        "policySource": view.policy_source,
        "policyNote": view.policy_note,
        "killSwitch": {
            "level": level_name(view.kill_switch),
            "source": view.kill_source,
        },
        "dayRolled": false,
        "dailyPnl": "0",
        "day": {
            "tradingDay": baseline.trading_day.to_string(),
            "timezone": baseline.time_zone,
            "startOfDayEquity": baseline.new_start_equity.to_string(),
            "rolledAt": serde_json::Value::Null,
            "dayRolled": false,
        },
    })))
}

/// The effective kill-switch level and where it came from.
fn kill_switch_view(
    account_level: Option<KillSwitchLevel>,
    policy: &RiskPolicy,
) -> (Option<KillSwitchLevel>, &'static str) {
    if account_level.is_some() {
        (account_level, "account")
    } else if policy.kill_switch_level.is_some() {
        (policy.kill_switch_level, "policy")
    } else {
        (None, "none")
    }
}

/// A ratio for display only; money stays exact everywhere else.
fn ratio(numerator: &str, denominator: &str) -> f64 {
    let Ok(numerator) = numerator.parse::<f64>() else {
        return 0.0;
    };
    let Ok(denominator) = denominator.parse::<f64>() else {
        return 0.0;
    };
    if denominator.abs() <= f64::EPSILON {
        0.0
    } else {
        numerator / denominator
    }
}

/// Print the one-screen human view of a persisted day.
fn print_human(
    out: &mut Output,
    view: &View<'_>,
    portfolio: &PortfolioState,
    day: &DayState,
    gross: f64,
    net: f64,
) -> Result<(), CliError> {
    out.text(&format!("account      {}", view.context.account))?;
    out.text(&format!(
        "equity       ${}   cash ${}   locked margin ${}",
        portfolio.equity_usd, portfolio.cash_balance_usd, portfolio.locked_margin_usd
    ))?;
    out.text(&format!(
        "pnl          daily {:.2}%   drawdown {:.2}%   realized ${}   unrealized ${}",
        portfolio.daily_pnl_pct,
        portfolio.drawdown_pct,
        portfolio.realized_pnl_usd,
        portfolio.unrealized_pnl_usd
    ))?;
    out.text(&format!("leverage     gross {gross:.2}x   net {net:.2}x"))?;
    out.text(&format!(
        "orders       open {}   filled {}",
        portfolio.open_orders_count, portfolio.filled_orders_count
    ))?;
    out.text(&format!(
        "day          {} {}   start-of-day equity ${}",
        day.trading_day, day.timezone, day.start_of_day_equity
    ))?;
    out.text(&format!("kill switch  {}", level_name(view.kill_switch)))?;
    out.text(&format!(
        "policy       max order ${}   daily loss {}%   drawdown {}%   gross {}x   net {}x",
        view.policy.max_order_notional_usd,
        view.policy.max_daily_loss_pct,
        view.policy.max_account_drawdown_pct,
        view.policy.max_gross_leverage,
        view.policy.max_net_leverage
    ))?;
    print_note(out, view)
}

/// Print what to know about the limits, under the line that holds them.
fn print_note(out: &mut Output, view: &View<'_>) -> Result<(), CliError> {
    if let Some(note) = &view.policy_note {
        out.text(&format!("note         {note}"))?;
    }
    Ok(())
}

/// Print the one-screen human view of a never-rolled account.
fn print_baseline_human(
    out: &mut Output,
    view: &View<'_>,
    valuation: &AccountValuation,
    baseline: &DayRoll,
    gross: f64,
    net: f64,
    orders: (usize, usize),
) -> Result<(), CliError> {
    out.text(&format!("account      {}", view.context.account))?;
    out.text(&format!(
        "equity       ${}   cash ${}   locked margin ${}",
        valuation.total.equity, valuation.total.cash, valuation.total.locked_margin
    ))?;
    // No baseline has been persisted, so today's start-of-day equity is the
    // current equity and both the daily `PnL` and the drawdown are zero.
    out.text(&format!(
        "pnl          daily $0   drawdown 0.00%   realized ${}   unrealized ${}",
        valuation.total.realized_pnl, valuation.total.unrealized_pnl
    ))?;
    out.text(&format!("leverage     gross {gross:.2}x   net {net:.2}x"))?;
    out.text(&format!(
        "orders       open {}   filled {}",
        orders.0, orders.1
    ))?;
    out.text(&format!(
        "day          {} {}   start-of-day equity ${}  (baseline; no DAY_ROLLED yet)",
        baseline.trading_day, baseline.time_zone, baseline.new_start_equity
    ))?;
    out.text(&format!("kill switch  {}", level_name(view.kill_switch)))?;
    out.text(&format!(
        "policy       max order ${}   daily loss {}%   drawdown {}%   gross {}x   net {}x",
        view.policy.max_order_notional_usd,
        view.policy.max_daily_loss_pct,
        view.policy.max_account_drawdown_pct,
        view.policy.max_gross_leverage,
        view.policy.max_net_leverage
    ))?;
    print_note(out, view)
}

/// Borrowed inputs of the JSON payload, so the shape is written in one place.
struct JsonView<'a> {
    store: String,
    account: String,
    restore: serde_json::Value,
    portfolio: &'a PortfolioState,
    policy: &'a RiskPolicy,
    policy_source: &'a str,
    policy_note: Option<&'a str>,
    kill_switch: Option<KillSwitchLevel>,
    kill_source: &'a str,
    day: &'a DayState,
    day_rolled: bool,
    daily_pnl: &'a str,
    gross: f64,
    net: f64,
    gross_exposure: &'a str,
    net_exposure: &'a str,
    equity: &'a str,
    locked_margin: &'a str,
}

/// Build the machine payload.
fn json_view(view: &JsonView<'_>) -> serde_json::Value {
    serde_json::json!({
        "store": view.store,
        "account": view.account,
        "restorePath": view.restore,
        "portfolio": serde_json::to_value(view.portfolio).unwrap_or(serde_json::Value::Null),
        "valuation": {
            "equity": view.equity,
            "lockedMargin": view.locked_margin,
            "grossExposure": view.gross_exposure,
            "netExposure": view.net_exposure,
        },
        "leverage": {
            "gross": view.gross,
            "net": view.net,
        },
        "policy": serde_json::to_value(view.policy).unwrap_or(serde_json::Value::Null),
        "policySource": view.policy_source,
        "policyNote": view.policy_note,
        "killSwitch": {
            "level": level_name(view.kill_switch),
            "source": view.kill_source,
        },
        "dayRolled": view.day_rolled,
        "dailyPnl": view.daily_pnl,
        "day": {
            "tradingDay": view.day.trading_day.to_string(),
            "timezone": view.day.timezone,
            "startOfDayEquity": view.day.start_of_day_equity.to_string(),
            "rolledAt": view.day.rolled_at.as_millisecond(),
            "dayRolled": view.day_rolled,
        },
    })
}

/// Machine description of how the projection was restored.
fn restore_path(path: &RestorePath) -> serde_json::Value {
    match path {
        RestorePath::Snapshot { seq, tail_events } => serde_json::json!({
            "kind": "snapshot",
            "seq": seq,
            "tailEvents": tail_events,
        }),
        RestorePath::Replay { events, reason } => serde_json::json!({
            "kind": "replay",
            "events": events,
            "reason": format!("{reason:?}"),
        }),
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]
mod tests {
    use ap_core::KillSwitchLevel;
    use ap_core::types::RiskPolicy;

    use super::{kill_switch_view, ratio};

    #[test]
    fn account_level_wins_over_the_policy_level() {
        let policy = RiskPolicy {
            kill_switch_level: Some(KillSwitchLevel::HaltNew),
            ..RiskPolicy::default()
        };
        let (level, source) = kill_switch_view(Some(KillSwitchLevel::Flatten), &policy);
        assert_eq!(level, Some(KillSwitchLevel::Flatten));
        assert_eq!(source, "account");

        let (level, source) = kill_switch_view(None, &policy);
        assert_eq!(level, Some(KillSwitchLevel::HaltNew));
        assert_eq!(source, "policy");

        let (level, source) = kill_switch_view(None, &RiskPolicy::default());
        assert_eq!(level, None);
        assert_eq!(source, "none");
    }

    #[test]
    fn a_zero_denominator_does_not_divide() {
        assert_eq!(ratio("10", "0"), 0.0);
        assert_eq!(ratio("10", "100000"), 0.0001);
        assert_eq!(ratio("bad", "100000"), 0.0);
    }
}
