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
//! The command fails closed when the store has no account or the account has
//! no `DAY_ROLLED`: a risk view without a start-of-day equity would be a
//! different, invented baseline.

use ap_core::KillSwitchLevel;
use ap_core::instruments::InstrumentRegistry;
use ap_core::types::{PortfolioState, RiskPolicy};
use ap_store::projection::DayState;
use ap_store::{EventStore, RestorePath};

use crate::cli::{RiskArgs, RiskCommand, RiskShowArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::kill::level_name;
use super::ledger::{LedgerContext, path_text, projection_error, registry_specs, store_error};

/// Run a `risk` subcommand.
///
/// # Errors
///
/// Returns a [`CliError`] when the store cannot be read, the account or its
/// trading day is missing, or the projection rejects the log.
pub fn run(args: &RiskArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        RiskCommand::Show(args) => show(args, out),
        // Changing limits writes `RISK_POLICY_SET`; not part of P5-T15.
        RiskCommand::Set(_) => Ok(Dispatched::stub(super::phase::ENGINE)),
    }
}

/// Restore the projection and print the account's risk view.
fn show(args: &RiskShowArgs, out: &mut Output) -> Result<Dispatched, CliError> {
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
    let day = account.ledger.day.as_ref().ok_or_else(|| {
        CliError::new(
            ErrorKind::Config,
            format!(
                "account {} has no trading day in {}: the ledger has no DAY_ROLLED entry, so there is no start-of-day equity",
                context.account,
                path_text(path)
            ),
        )
    })?;

    let valuation = projection
        .valuation(&context.account)
        .map_err(projection_error)?;
    let portfolio = projection
        .to_portfolio_state(&context.account)
        .map_err(projection_error)?;
    let policy = context.policy_for(account.risk_policy.as_ref());
    let policy_source = if account.risk_policy.is_some() {
        "ledger"
    } else {
        "config"
    };
    let (kill_switch, kill_source) = kill_switch_view(account.kill_switch, &policy);
    let gross = ratio(
        &valuation.total.gross_exposure.to_string(),
        &portfolio.equity_usd.to_string(),
    );
    let net = ratio(
        &valuation.total.net_exposure.to_string(),
        &portfolio.equity_usd.to_string(),
    );
    let gross_exposure = valuation.total.gross_exposure.to_string();
    let net_exposure = valuation.total.net_exposure.to_string();
    let equity = valuation.total.equity.to_string();
    let locked_margin = valuation.total.locked_margin.to_string();

    print_human(
        out,
        &context,
        &portfolio,
        &policy,
        kill_switch,
        day,
        gross,
        net,
    )?;

    Ok(Dispatched::done(json_view(&JsonView {
        store: path_text(path),
        account: context.account.to_string(),
        restore: restore_path(&restored.path),
        portfolio: &portfolio,
        policy: &policy,
        policy_source,
        kill_switch,
        kill_source,
        day,
        gross,
        net,
        gross_exposure: &gross_exposure,
        net_exposure: &net_exposure,
        equity: &equity,
        locked_margin: &locked_margin,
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

/// Print the one-screen human view.
#[allow(clippy::too_many_arguments)]
fn print_human(
    out: &mut Output,
    context: &LedgerContext,
    portfolio: &PortfolioState,
    policy: &RiskPolicy,
    kill: Option<KillSwitchLevel>,
    day: &DayState,
    gross: f64,
    net: f64,
) -> Result<(), CliError> {
    out.text(&format!("account      {}", context.account))?;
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
    out.text(&format!("kill switch  {}", level_name(kill)))?;
    out.text(&format!(
        "policy       max order ${}   daily loss {}%   drawdown {}%   gross {}x   net {}x",
        policy.max_order_notional_usd,
        policy.max_daily_loss_pct,
        policy.max_account_drawdown_pct,
        policy.max_gross_leverage,
        policy.max_net_leverage
    ))?;
    Ok(())
}

/// Borrowed inputs of the JSON payload, so the shape is written in one place.
struct JsonView<'a> {
    store: String,
    account: String,
    restore: serde_json::Value,
    portfolio: &'a PortfolioState,
    policy: &'a RiskPolicy,
    policy_source: &'a str,
    kill_switch: Option<KillSwitchLevel>,
    kill_source: &'a str,
    day: &'a DayState,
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
        "killSwitch": {
            "level": level_name(view.kill_switch),
            "source": view.kill_source,
        },
        "day": {
            "tradingDay": view.day.trading_day.to_string(),
            "timezone": view.day.timezone,
            "startOfDayEquity": view.day.start_of_day_equity.to_string(),
            "rolledAt": view.day.rolled_at.as_millisecond(),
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
