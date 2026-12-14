//! The app's connection to the daemon that owns its ledger (AP-012).
//!
//! It only reads. A background task asks the daemon for a
//! [`DaemonSnapshot`] once a second and sends each answer, or the reason there is
//! none, into the reducer as an [`Action`]. Nothing here can place an order,
//! change a bot or set the kill switch; the `[KILL]` control
//! ([`crate::kill`]) is the app's one way to change anything, and it can only
//! halt trading.
//!
//! [`DaemonState::link`] decides what a pane may claim:
//!
//! - [`DaemonLink::Absent`]: no daemon has answered in this session, so the app
//!   knows nothing about the account and says so;
//! - [`DaemonLink::Live`]: the values are at most a few seconds old;
//! - [`DaemonLink::Lost`]: there was a daemon and it stopped answering. The last
//!   values are still worth showing, but only as what they are.

use std::path::PathBuf;
use std::time::Duration;

use ap_api::ipc::IpcError;
use ap_api::{AlertView, BotView, DaemonSnapshot, Monitor};
use jiff::Timestamp;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::action::Action;

/// Pause between two looks at the daemon.
const PAUSE: Duration = Duration::from_secs(1);

/// Age in seconds after which an answer no longer describes the present, even
/// when nothing reported a failure.
const STALE_SECS: i64 = 10;

/// The ledger whose daemon a session watches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedLedger {
    /// Path of the ledger file.
    pub path: PathBuf,
    /// Whether it was named with `--store`. A shell command needs the same
    /// option then, or it acts on another account.
    pub named: bool,
}

/// What the session knows about the daemon.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DaemonState {
    ledger: Option<WatchedLedger>,
    last: Option<DaemonSnapshot>,
    problem: Option<String>,
}

/// What a pane may claim about the account right now.
#[derive(Debug, Clone, PartialEq)]
pub enum DaemonLink<'a> {
    /// No daemon has answered in this session.
    Absent,
    /// The daemon answers; these are its values.
    Live(&'a DaemonSnapshot),
    /// The daemon answered before and does not now.
    Lost {
        /// The last values it gave.
        last: &'a DaemonSnapshot,
        /// Why there are no newer ones.
        why: String,
    },
}

impl<'a> DaemonLink<'a> {
    /// The current values, when there are any.
    #[must_use]
    pub const fn live(&self) -> Option<&'a DaemonSnapshot> {
        match self {
            Self::Live(snapshot) => Some(snapshot),
            Self::Absent | Self::Lost { .. } => None,
        }
    }
}

impl DaemonState {
    /// The ledger being watched, when there is one.
    #[must_use]
    pub const fn ledger(&self) -> Option<&WatchedLedger> {
        self.ledger.as_ref()
    }

    /// Why the last look failed, when it did.
    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// What may be claimed at `now`, the session's clock.
    #[must_use]
    pub fn link(&self, now: Option<Timestamp>) -> DaemonLink<'_> {
        let Some(last) = &self.last else {
            return DaemonLink::Absent;
        };
        if let Some(problem) = &self.problem {
            return DaemonLink::Lost {
                last,
                why: problem.clone(),
            };
        }
        let age = now.map_or(0, |now| now.as_second() - last.read_at.as_second());
        if age > STALE_SECS {
            return DaemonLink::Lost {
                last,
                why: format!("nothing heard for {age} s"),
            };
        }
        DaemonLink::Live(last)
    }

    /// The option a shell command needs to reach the same ledger, with its leading
    /// space. Empty for the default ledger.
    #[must_use]
    pub fn store_option(&self) -> String {
        self.ledger
            .as_ref()
            .filter(|ledger| ledger.named)
            .map_or_else(String::new, |ledger| {
                format!(" --store \"{}\"", ledger.path.display())
            })
    }

    pub(crate) fn watch(&mut self, ledger: WatchedLedger) {
        *self = Self {
            ledger: Some(ledger),
            ..Self::default()
        };
    }

    /// Takes the answer in and returns the alerts that are new in it, or worse.
    pub(crate) fn heard(&mut self, snapshot: DaemonSnapshot) -> Vec<AlertView> {
        let known = self.last.as_ref();
        let known = known.and_then(|last| last.health.alerts.as_deref());
        let same = |alert: &AlertView| {
            known
                .unwrap_or_default()
                .iter()
                .any(|it| it.id == alert.id && it.critical >= alert.critical)
        };
        let alerts = snapshot.health.alerts.iter().flatten();
        let news = alerts.filter(|alert| !same(alert)).cloned().collect();
        self.last = Some(snapshot);
        self.problem = None;
        news
    }

    pub(crate) fn missed(&mut self, why: String) {
        self.problem = Some(why);
    }
}

/// Whether `bot` is evaluating bars.
#[must_use]
pub fn is_running(bot: &BotView) -> bool {
    bot.state == "running"
}

/// Takes one look and returns the action that reports it.
pub async fn look(monitor: &mut Monitor) -> Action {
    match monitor.read().await {
        Ok(snapshot) => Action::DaemonHeard(Box::new(snapshot)),
        Err(IpcError::NotRunning { .. }) => {
            Action::DaemonMissed("no daemon runs on this ledger".into())
        }
        Err(error) => Action::DaemonMissed(error.to_string().into_boxed_str()),
    }
}

/// Watches the daemon of `ledger` until `shutdown` turns `true` or the receiver
/// of `actions` is gone.
#[must_use]
pub fn spawn_daemon_watch(
    ledger: &WatchedLedger,
    actions: mpsc::Sender<Action>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    let mut monitor = Monitor::new(ledger.path.clone());
    tokio::spawn(async move {
        loop {
            let report = look(&mut monitor).await;
            if actions.send(report).await.is_err() {
                return;
            }
            tokio::select! {
                _ = shutdown.changed() => return,
                () = tokio::time::sleep(PAUSE) => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{DaemonState, WatchedLedger};

    #[test]
    fn a_named_ledger_is_named_in_every_command() {
        let mut state = DaemonState::default();
        assert_eq!(state.store_option(), "");
        for (named, expected) in [(false, ""), (true, " --store \"run 4/ledger.sqlite\"")] {
            state.watch(WatchedLedger {
                path: "run 4/ledger.sqlite".into(),
                named,
            });
            assert_eq!(state.store_option(), expected);
        }
    }
}
