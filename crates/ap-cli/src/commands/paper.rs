//! `algopal paper`: move paper cash and start a fresh paper epoch.
//!
//! All three commands are operator controls over one immutable event log:
//! `deposit` appends `CASH_DEPOSITED`, `withdraw` appends `CASH_WITHDRAWN`,
//! and `reset` appends `PAPER_ACCOUNT_RESET` carrying the next epoch. A reset
//! never deletes earlier entries (audit M5); readers ignore events from an
//! older epoch through the projection.

use ap_core::BookId;
use ap_core::money::{Currency, Money};
use ap_oms::{DEFAULT_STARTING_CASH_USD, OmsService};
use rust_decimal::Decimal;

use crate::cli::{PaperArgs, PaperCashArgs, PaperCommand, PaperResetArgs};
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::ledger::{
    LedgerContext, cli_actor, now_ms, oms_failure, open_service, parse_book, path_text,
};

/// Run `paper deposit|withdraw|reset`.
///
/// # Errors
///
/// Returns a [`CliError`] for an unreadable configuration, a malformed book
/// or amount, or a ledger that cannot be read.
pub fn run(args: &PaperArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    match &args.command {
        PaperCommand::Deposit(args) => cash(args, true, out),
        PaperCommand::Withdraw(args) => cash(args, false, out),
        PaperCommand::Reset(args) => reset(args, out),
    }
}

/// Deposit or withdraw paper cash.
fn cash(args: &PaperCashArgs, deposit: bool, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let book = parse_book(&args.book)?;
    let mut service = open_service(&context, None)?;
    let currency = account_currency(&context, &service)?;
    let amount = parse_money(&args.amount, currency)?;
    let result = if deposit {
        service.deposit_cash(cli_actor(), book, amount, now_ms())
    } else {
        service.withdraw_cash(cli_actor(), book, amount, now_ms())
    };
    let seq = match result {
        Ok(seq) => seq,
        Err(error) => {
            let (error, exit) = oms_failure(error);
            return Ok(Dispatched::failure(error, exit));
        }
    };
    let cash = book_cash(&context, &service, book)?;
    let verb = if deposit { "deposited" } else { "withdrew" };
    out.text(&format!(
        "{verb} {} into {book}; {book} cash now {} (seq {seq})",
        amount.amount(),
        cash
    ))?;
    Ok(Dispatched::done(serde_json::json!({
        "store": path_text(&context.store_path),
        "account": context.account.to_string(),
        "book": book.to_string(),
        "amount": amount.amount().to_string(),
        "currency": currency.as_str(),
        "cash": cash.to_string(),
        "seq": seq,
    })))
}

/// Reset the paper account into a fresh epoch.
fn reset(args: &PaperResetArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    if !args.yes {
        return Err(CliError::validation(
            "yes",
            "resetting wipes positions and working orders of this epoch; pass --yes to confirm",
        ));
    }
    let context = LedgerContext::resolve(args.store.as_deref())?;
    let mut service = open_service(&context, None)?;
    let currency = account_currency(&context, &service)?;
    let starting_cash = match &args.amount {
        Some(text) => parse_money(text, currency)?,
        None => Money::new(DEFAULT_STARTING_CASH_USD, currency)
            .map_err(|error| CliError::new(ErrorKind::Config, error.to_string()))?,
    };
    let epoch = match service.reset_paper_account(cli_actor(), starting_cash, now_ms()) {
        Ok(epoch) => epoch,
        Err(error) => {
            let (error, exit) = oms_failure(error);
            return Ok(Dispatched::failure(error, exit));
        }
    };
    let cash = book_cash(&context, &service, BookId::Manual)?;
    let seq = service.projection().last_seq();
    out.text(&format!(
        "paper account reset to epoch {epoch}; manual cash {cash} (seq {seq})"
    ))?;
    Ok(Dispatched::done(serde_json::json!({
        "store": path_text(&context.store_path),
        "account": context.account.to_string(),
        "epoch": epoch.to_string(),
        "startingCash": starting_cash.amount().to_string(),
        "currency": currency.as_str(),
        "cash": cash.to_string(),
        "seq": seq,
    })))
}

/// The reporting currency of the open account.
fn account_currency(context: &LedgerContext, service: &OmsService) -> Result<Currency, CliError> {
    service
        .projection()
        .account(&context.account)
        .map(|account| account.currency)
        .ok_or_else(|| {
            CliError::new(
                ErrorKind::Config,
                format!("account {} is not open", context.account),
            )
        })
}

/// Parse a cash amount in the account's currency.
fn parse_money(text: &str, currency: Currency) -> Result<Money, CliError> {
    if text.trim().parse::<Decimal>().is_err() {
        return Err(CliError::validation(
            "amount",
            format!("expected a decimal amount such as 500 or 12.50, got {text:?}"),
        ));
    }
    Money::parse(text.trim(), currency)
        .map_err(|error| CliError::validation("amount", error.to_string()))
}

/// Current cash in `book`.
fn book_cash(
    context: &LedgerContext,
    service: &OmsService,
    book: BookId,
) -> Result<Decimal, CliError> {
    let account = service
        .projection()
        .account(&context.account)
        .ok_or_else(|| {
            CliError::new(
                ErrorKind::Config,
                format!("account {} is not open", context.account),
            )
        })?;
    Ok(account
        .ledger
        .books
        .get(&book)
        .map_or(Decimal::ZERO, |state| state.cash))
}
