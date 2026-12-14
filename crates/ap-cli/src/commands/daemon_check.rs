//! `algopal daemon check`: say so when the daemon of a ledger is gone.
//!
//! A daemon that died cannot alert anybody, and neither can one whose computer was
//! off. This command looks from outside. It is meant to be run by the system's
//! task scheduler, for example at sign-in and every hour after that, and shows a
//! desktop notification when a daemon should be running and is not.
//!
//! "Should be running" means that nothing recorded its stop, see
//! [`super::daemon_record`]. After `daemon stop` it stays quiet, so a schedule need
//! not be changed for a pause.

use ap_api::ipc::IpcError;
use ap_api::{DaemonHealth, daemon_health};
use serde_json::json;

use crate::cli::DaemonCheckArgs;
use crate::error::{CliError, ErrorKind};
use crate::output::Output;

use super::Dispatched;
use super::daemon_record::Ending;
use super::desktop::{self, Message};
use super::ledger::{EXIT_STATE, LedgerContext, path_text};

/// Run `daemon check`.
///
/// # Errors
///
/// Returns a [`CliError`] when the ledger cannot be resolved, or when a test
/// notification was asked for and cannot be shown. A daemon that should run and
/// does not is a [`Dispatched::failure`] with the exit status of a state refusal.
pub async fn check(args: &DaemonCheckArgs, out: &mut Output) -> Result<Dispatched, CliError> {
    let context = LedgerContext::resolve(args.store.store.as_deref())?;
    let ledger = path_text(&context.store_path);
    let desktop = context.config.alerts.desktop;
    if args.test_notification {
        return test(desktop, ledger, out).await;
    }

    let (title, why) = match daemon_health(&context.store_path).await {
        Ok(health) => return works(&health, &ledger, out),
        Err(IpcError::NotRunning { .. }) => {
            let ending = Ending::of(&context.store_path);
            let words = ending.words();
            if let (Ending::Stopped(_), Some(words)) = (ending, &words) {
                out.text(&format!("no daemon runs on {ledger}: {words}"))?;
                return Ok(Dispatched::done(
                    json!({ "running": false, "missing": false }),
                ));
            }
            let words = words.unwrap_or_else(|| "nothing says that it was stopped".to_owned());
            (
                "the daemon is gone",
                format!("no daemon runs on this ledger, so no bot trades: {words}"),
            )
        }
        // It may be busy or it may hang. What its bots do, nobody knows.
        Err(error) => (
            "the daemon does not answer",
            format!("there is a daemon on this ledger and it does not answer: {error}"),
        ),
    };
    if desktop {
        let message = Message {
            title: title.to_owned(),
            text: why.clone(),
            ledger: ledger.clone(),
        };
        if let Err(error) = show(message).await {
            out.text(&format!("no notification could be shown: {error}"))?;
        }
    }
    let error = CliError::new(ErrorKind::Config, format!("{why} ({ledger})"));
    Ok(Dispatched::failure(error, EXIT_STATE))
}

/// Reports a daemon that answers. What is wrong with it, it has told itself.
fn works(health: &DaemonHealth, ledger: &str, out: &mut Output) -> Result<Dispatched, CliError> {
    let count = health.alerts.as_ref().map(Vec::len);
    let alerts = match count {
        None => "alerts unknown: it is from an older version".to_owned(),
        Some(0) => "no alerts".to_owned(),
        Some(1) => "1 alert, see daemon status".to_owned(),
        Some(count) => format!("{count} alerts, see daemon status"),
    };
    let pid = health.pid;
    out.text(&format!("a daemon runs on {ledger}  pid {pid}  {alerts}"))?;
    Ok(Dispatched::done(json!({
        "running": true,
        "missing": false,
        "pid": pid,
        "alerts": count,
    })))
}

/// Shows a notification that says that notifications arrive.
async fn test(desktop: bool, ledger: String, out: &mut Output) -> Result<Dispatched, CliError> {
    if !desktop {
        return Err(CliError::new(
            ErrorKind::Config,
            "desktop notifications are off; set desktop = true under [alerts] in config.toml",
        ));
    }
    let message = Message {
        title: "test".to_owned(),
        text: "Alerts of the daemon reach you like this.".to_owned(),
        ledger,
    };
    show(message).await.map_err(|error| {
        CliError::new(
            ErrorKind::Config,
            format!("the notification could not be shown: {error}"),
        )
    })?;
    out.text(
        "a test notification was handed to the system. If it does not appear, look in the \
         notification centre and whether the system is set not to disturb you",
    )?;
    Ok(Dispatched::done(json!({ "notified": true })))
}

/// Shows `message` without holding up this thread's runtime.
async fn show(message: Message) -> Result<(), String> {
    tokio::task::spawn_blocking(move || desktop::show(&message))
        .await
        .unwrap_or_else(|error| Err(error.to_string()))
}
