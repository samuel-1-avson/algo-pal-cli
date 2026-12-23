//! One read-only look at a running daemon, for a screen to show.
//!
//! [`Monitor::read`] asks the daemon that owns a ledger for its health, bots,
//! positions, orders, fills and limits and returns them as one
//! [`DaemonSnapshot`]. It calls reading methods only, with the app's key. The
//! daemon allows that key to read and to stop trading, nothing else (AP-023,
//! D-111, D-112).
//!
//! # A part that could not be read is not an empty part
//!
//! Every part of the snapshot is a [`Part`]: the rows, or why there are none. A
//! screen that showed "no positions" because the daemon refused to list them would
//! be wrong in the one case that matters (AP-012).
//!
//! # Older daemons
//!
//! A daemon keeps running while the app beside it is updated, so a method it does
//! not serve is an answer, not a failure. [`METHOD_RISK_STATUS`] is the one such
//! method today. Without it the kill switch comes from [`METHOD_KILL_STATUS`],
//! which reads the whole log while it holds the ledger's lock. The monitor then
//! waits [`KILL_REST`] times as long as that read took before it asks again, so
//! watching a daemon never takes more than one percent of its time.
//!
//! A daemon from before the app had a key of its own, such as version 0.1.0, is
//! not read. It would take the app for the command line (D-193). The error says
//! to start it again with this version.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::ipc::{self, Client, Endpoint, IpcError, METHOD_NOT_FOUND};
use crate::types::{
    AccountListParams, AlertView, BotView, FillView, METHOD_ACCOUNT_FILLS, METHOD_ACCOUNT_ORDERS,
    METHOD_ACCOUNT_POSITIONS, METHOD_BOTS_LIST, METHOD_KILL_STATUS, METHOD_RISK_STATUS,
    METHOD_SYSTEM_HEALTH, OrderView, PositionView, RiskStatusResponse,
};

/// How long a daemon may take to answer one whole look.
pub const READ_LIMIT: Duration = Duration::from_secs(5);

/// Finished orders and fills a look carries, newest first in time.
const RECENT: usize = 50;

/// Rest after a slow kill-switch read, as a multiple of how long it took.
const KILL_REST: u32 = 100;

/// One part of a [`DaemonSnapshot`], or why the daemon did not give it.
pub type Part<T> = Result<T, String>;

/// What a daemon said about itself (`system.health`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonHealth {
    /// Process id.
    pub pid: u32,
    /// When it started, Unix milliseconds.
    #[serde(default)]
    pub started_at: Option<i64>,
    /// State of its market feed, when it has one.
    #[serde(default)]
    pub feed: Option<String>,
    /// Why some bots lack history, when they do.
    #[serde(default)]
    pub history: Option<String>,
    /// The last fault of its trading loop.
    #[serde(default)]
    pub last_pump_error: Option<String>,
    /// Faults since it started.
    #[serde(default)]
    pub pump_errors: u64,
    /// Whether the loop is failing right now.
    #[serde(default)]
    pub pump_failing: bool,
    /// What needs a person now, the most urgent first. `None` from a daemon that
    /// is too old to look for it: that is not the same as nothing.
    #[serde(default)]
    pub alerts: Option<Vec<AlertView>>,
}

/// One look at a daemon.
#[derive(Debug, Clone, PartialEq)]
pub struct DaemonSnapshot {
    /// When the look finished.
    pub read_at: Timestamp,
    /// The process and its feed.
    pub health: DaemonHealth,
    /// Every bot.
    pub bots: Part<Vec<BotView>>,
    /// Every open position.
    pub positions: Part<Vec<PositionView>>,
    /// Every order that is still working, oldest first.
    pub working: Part<Vec<OrderView>>,
    /// The newest orders of any status, oldest first.
    pub recent: Part<Vec<OrderView>>,
    /// The newest fills, oldest first.
    pub fills: Part<Vec<FillView>>,
    /// The account and the limits in force.
    pub risk: Part<RiskStatusResponse>,
    /// The kill switch: `off`, `halt`, `flatten` or `disconnect`.
    pub kill_switch: Part<String>,
}

/// Reads the daemon that owns one ledger, again and again.
#[derive(Debug)]
pub struct Monitor {
    store: PathBuf,
    /// The last slow kill-switch read, and when the next one may start.
    kill: Option<(Part<String>, Instant)>,
}

impl Monitor {
    /// A monitor for the daemon that owns the ledger at `store`, running or not.
    #[must_use]
    pub const fn new(store: PathBuf) -> Self {
        Self { store, kill: None }
    }

    /// Takes one look.
    ///
    /// # Errors
    ///
    /// [`IpcError::NotRunning`] when no daemon owns the ledger,
    /// [`IpcError::Io`] when it does not answer within [`READ_LIMIT`], and the
    /// errors of [`ipc::call_as`].
    pub async fn read(&mut self) -> Result<DaemonSnapshot, IpcError> {
        // The name is derived again for every look: a ledger whose folder did not
        // exist yet resolves differently once a daemon has created it.
        let endpoint = Endpoint::for_store(&self.store);
        let look = in_time(self.look(&endpoint)).await;
        if look.is_err() {
            // Whoever answers next may be another process.
            self.kill = None;
        }
        look
    }

    async fn look(&mut self, endpoint: &Endpoint) -> Result<DaemonSnapshot, IpcError> {
        let health = health(endpoint, Client::App).await?;
        let list = |all, limit| AccountListParams {
            book: None,
            all,
            limit,
        };
        let bots = routed(endpoint, METHOD_BOTS_LIST, &json!({}), "bots").await?;
        let every = list(false, None);
        let positions = routed(endpoint, METHOD_ACCOUNT_POSITIONS, &every, "positions").await?;
        // Working orders are asked for on their own and without a limit: an old
        // one must not fall off the end of the recent ones.
        let working = routed(endpoint, METHOD_ACCOUNT_ORDERS, &every, "orders").await?;
        let newest = list(true, Some(RECENT));
        let recent = routed(endpoint, METHOD_ACCOUNT_ORDERS, &newest, "orders").await?;
        let fills = routed(endpoint, METHOD_ACCOUNT_FILLS, &newest, "fills").await?;
        let risk = risk(endpoint, Client::App).await?;
        let kill_switch = match &risk {
            Ok(risk) => Ok(risk.kill_switch.clone()),
            Err(_) => self.kill_status(endpoint).await?,
        };
        Ok(DaemonSnapshot {
            read_at: Timestamp::now(),
            health,
            bots,
            positions,
            working,
            recent,
            fills,
            risk,
            kill_switch,
        })
    }

    /// The kill switch from a daemon that cannot say it with the limits.
    async fn kill_status(&mut self, endpoint: &Endpoint) -> Result<Part<String>, IpcError> {
        if let Some((level, again_at)) = &self.kill
            && Instant::now() < *again_at
        {
            return Ok(level.clone());
        }
        let started = Instant::now();
        let level = routed(endpoint, METHOD_KILL_STATUS, &json!({}), "level").await?;
        let rest = started.elapsed().saturating_mul(KILL_REST);
        self.kill = Some((level.clone(), Instant::now() + rest));
        Ok(level)
    }
}

/// Asks the daemon that owns `store` how it is.
///
/// # Errors
///
/// As for [`Monitor::read`].
pub async fn daemon_health(store: &Path) -> Result<DaemonHealth, IpcError> {
    let endpoint = Endpoint::for_store(store);
    in_time(health(&endpoint, Client::CommandLine)).await
}

async fn health(endpoint: &Endpoint, client: Client) -> Result<DaemonHealth, IpcError> {
    let reply = ipc::call_as(endpoint, client, METHOD_SYSTEM_HEALTH, json!({})).await?;
    serde_json::from_value(reply).map_err(|error| IpcError::Protocol {
        message: error.to_string(),
    })
}

/// Asks the daemon that owns `store` for the account and the limits it enforces.
///
/// # Errors
///
/// As for [`Monitor::read`].
pub async fn risk_status(store: &Path) -> Result<Part<RiskStatusResponse>, IpcError> {
    let endpoint = Endpoint::for_store(store);
    in_time(risk(&endpoint, Client::CommandLine)).await
}

/// `ask`, or an error once [`READ_LIMIT`] has passed: a frozen daemon accepts a
/// connection and never answers.
async fn in_time<T>(ask: impl Future<Output = Result<T, IpcError>>) -> Result<T, IpcError> {
    tokio::time::timeout(READ_LIMIT, ask)
        .await
        .unwrap_or_else(|_| {
            Err(IpcError::Io {
                message: format!("no answer within {} s", READ_LIMIT.as_secs()),
            })
        })
}

/// The account and its limits, or why this daemon does not give them.
async fn risk(endpoint: &Endpoint, client: Client) -> Result<Part<RiskStatusResponse>, IpcError> {
    match ipc::call_as(endpoint, client, METHOD_RISK_STATUS, json!({})).await {
        Ok(reply) => Ok(serde_json::from_value(reply).map_err(|error| error.to_string())),
        Err(IpcError::Rpc(error)) if error.code == METHOD_NOT_FOUND => {
            Ok(Err("this daemon is from an older version".to_owned()))
        }
        Err(IpcError::Rpc(error)) => Ok(Err(error.message)),
        Err(error) => Err(error),
    }
}

/// What a routed command answers the app under `key`.
///
/// Its reply is an envelope: `outcome`, and then `data` or `error`.
async fn routed<T: DeserializeOwned>(
    endpoint: &Endpoint,
    method: &str,
    params: &impl Serialize,
    key: &str,
) -> Result<Part<T>, IpcError> {
    let params = serde_json::to_value(params).map_err(|error| IpcError::Protocol {
        message: error.to_string(),
    })?;
    let mut reply = match ipc::call_as(endpoint, Client::App, method, params).await {
        Ok(reply) => reply,
        Err(IpcError::Rpc(error)) => return Ok(Err(error.message)),
        Err(error) => return Err(error),
    };
    if reply["outcome"] != "done" {
        let why = reply["error"]["message"]
            .as_str()
            .unwrap_or("the daemon refused the request");
        return Ok(Err(why.to_owned()));
    }
    Ok(serde_json::from_value(reply["data"][key].take())
        .map_err(|error| format!("{method} answered in an unknown form: {error}")))
}
