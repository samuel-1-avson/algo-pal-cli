//! 24-hour market-data soak harness (`algopal.soak.v2`).
//!
//! This example subscribes the production `HyperliquidWs` adapter to the
//! default public channels (`fastAssetCtxs`, `trades`, and `l2Book` since
//! `B-07`; `allMids` before it) for BTC and ETH, counts
//! normalized events for a configured duration (24 hours by default), and
//! writes a JSON summary. It uses no credentials and places no orders.
//!
//! The Phase 2 exit criterion also requires automatic recovery from forced
//! disconnects. Unless `ALGOPAL_SOAK_DISCONNECT_EVERY_SECONDS=0`, the adapter
//! therefore connects to a loopback relay (`127.0.0.1`, ephemeral port). The
//! relay opens its own TLS connection to the venue and forwards text and
//! binary frames both ways. On a fixed schedule it drops both sockets without
//! a close frame, which the adapter must detect and recover from through its
//! own reconnect loop. A venue-initiated close is propagated the same way and
//! counted as a natural disconnect. A disconnect counts as recovered when the
//! first normalized event stamped after the relay reconnected to the venue
//! reaches the harness.
//!
//! Process memory is sampled outside the process by `scripts/soak/run-soak.ps1`;
//! the harness itself reports its event-queue high-water mark.
//!
//! Environment:
//! - `ALGOPAL_SOAK_SECONDS`: duration in seconds (default 86400).
//! - `ALGOPAL_SOAK_OUT`: summary path. The default is
//!   `%LOCALAPPDATA%\algopal\soak\soak-summary.json` on Windows, or the system
//!   temp directory elsewhere. A progress checkpoint with the same shape and
//!   `"final": false` is rewritten next to it as `<name>.progress.json`.
//! - `ALGOPAL_SOAK_DISCONNECT_EVERY_SECONDS`: forced-disconnect period
//!   (default 1800; `0` connects directly to the venue with no relay).
//! - `ALGOPAL_SOAK_RECOVERY_SECONDS`: recovery deadline (default 120).
//! - `ALGOPAL_SOAK_CHECKPOINT_SECONDS`: checkpoint period (default 300).
//!
//! Run:
//! `ALGOPAL_SOAK_SECONDS=86400 cargo run -p ap-data --example soak`

// A manual harness: it prints by design, and a few pedantic style lints are
// noise in an example whose only job is to observe events for 24 hours.
#![allow(
    clippy::ignored_unit_patterns,
    clippy::map_unwrap_or,
    clippy::print_stdout,
    clippy::unnested_or_patterns
)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use ap_data::hyperliquid::{HYPERLIQUID_WS_MAINNET, HyperliquidWs, WsChannels};
use ap_data::{MarketDataSource, MarketEvent};
use futures::{Sink, SinkExt, Stream, StreamExt};
use jiff::Timestamp;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{accept_async, connect_async};

/// Default soak duration: 24 hours.
const DEFAULT_DURATION_SECONDS: u64 = 86_400;

/// Default forced-disconnect period: every 30 minutes.
const DEFAULT_DISCONNECT_EVERY_SECONDS: u64 = 1_800;

/// Default recovery deadline after a disconnect.
const DEFAULT_RECOVERY_SECONDS: u64 = 120;

/// Default progress-checkpoint period.
const DEFAULT_CHECKPOINT_SECONDS: u64 = 300;

/// Counter log interval.
const LOG_INTERVAL: Duration = Duration::from_secs(60);

/// How long the relay waits for the venue handshake.
const VENUE_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// How long shutdown waits for the adapter task.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// Capacity of the adapter's event channel.
const QUEUE_CAPACITY: usize = 8_192;

/// At most this many resolved disconnects are kept in the summary log.
const MAX_LOGGED_DISCONNECTS: usize = 500;

/// Soaked symbols.
const SYMBOLS: [&str; 2] = ["BTC/USD", "ETH/USD"];

/// Run parameters read from the environment.
#[derive(Debug, Clone, Copy)]
struct Config {
    duration: Duration,
    disconnect_every: Option<Duration>,
    recovery: Duration,
    checkpoint: Duration,
}

impl Config {
    /// Reads the configuration; malformed values fall back to the defaults.
    fn from_env() -> Self {
        let positive = |name: &str, default: u64| {
            env_seconds(name)
                .filter(|seconds| *seconds > 0)
                .unwrap_or(default)
        };
        let every = env_seconds("ALGOPAL_SOAK_DISCONNECT_EVERY_SECONDS")
            .unwrap_or(DEFAULT_DISCONNECT_EVERY_SECONDS);
        Self {
            duration: Duration::from_secs(positive(
                "ALGOPAL_SOAK_SECONDS",
                DEFAULT_DURATION_SECONDS,
            )),
            disconnect_every: (every > 0).then(|| Duration::from_secs(every)),
            recovery: Duration::from_secs(positive(
                "ALGOPAL_SOAK_RECOVERY_SECONDS",
                DEFAULT_RECOVERY_SECONDS,
            )),
            checkpoint: Duration::from_secs(positive(
                "ALGOPAL_SOAK_CHECKPOINT_SECONDS",
                DEFAULT_CHECKPOINT_SECONDS,
            )),
        }
    }

    /// The recovery deadline in milliseconds.
    fn recovery_ms(&self) -> i64 {
        i64::try_from(self.recovery.as_millis()).unwrap_or(i64::MAX)
    }
}

/// Parses a whole number of seconds from `name`.
fn env_seconds(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
}

/// What the relay reports to the main loop.
#[derive(Debug)]
enum RelayNote {
    /// Both sockets are open and frames flow.
    Connected(Timestamp),
    /// The relay dropped both sockets on schedule.
    Forced(Timestamp),
    /// One side ended the session.
    Ended {
        at: Timestamp,
        by: &'static str,
        reason: String,
    },
    /// A session could not be established.
    ConnectFailed(String),
}

/// A failed forward, attributed to the read or the write side.
#[derive(Debug)]
enum Fault {
    Read(String),
    Write(String),
}

/// Accepts adapter connections and bridges each one to a fresh venue socket.
async fn relay(
    listener: TcpListener,
    period: Duration,
    stop_forcing_at: Instant,
    notes: mpsc::UnboundedSender<RelayNote>,
) {
    let mut next_force = Instant::now() + period;
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _peer)) => stream,
            Err(error) => {
                eprintln!("soak relay: accept failed: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Connect upstream before completing the adapter's handshake, so a
        // venue outage looks to the adapter exactly like a failed connect.
        let venue = match tokio::time::timeout(
            VENUE_CONNECT_TIMEOUT,
            connect_async(HYPERLIQUID_WS_MAINNET),
        )
        .await
        {
            Ok(Ok((socket, _response))) => socket,
            Ok(Err(error)) => {
                let _ = notes.send(RelayNote::ConnectFailed(format!("venue: {error}")));
                continue;
            }
            Err(_elapsed) => {
                let _ = notes.send(RelayNote::ConnectFailed(
                    "venue: connect timed out".to_owned(),
                ));
                continue;
            }
        };
        let adapter = match accept_async(stream).await {
            Ok(socket) => socket,
            Err(error) => {
                let _ = notes.send(RelayNote::ConnectFailed(format!("adapter: {error}")));
                continue;
            }
        };
        let _ = notes.send(RelayNote::Connected(Timestamp::now()));
        while next_force <= Instant::now() {
            next_force += period;
        }
        let force_at = (next_force < stop_forcing_at).then_some(next_force);
        let _ = notes.send(pump(adapter, venue, force_at).await);
    }
}

/// Forwards frames both ways until a side ends or the forced disconnect fires.
async fn pump<A, V>(adapter: A, venue: V, force_at: Option<Instant>) -> RelayNote
where
    A: Stream<Item = Result<Message, WsError>> + Sink<Message, Error = WsError> + Unpin,
    V: Stream<Item = Result<Message, WsError>> + Sink<Message, Error = WsError> + Unpin,
{
    let (mut to_adapter, mut from_adapter) = adapter.split();
    let (mut to_venue, mut from_venue) = venue.split();
    let force = async {
        match force_at {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(force);
    loop {
        tokio::select! {
            () = &mut force => return RelayNote::Forced(Timestamp::now()),
            message = from_adapter.next() => match forward(message, &mut to_venue).await {
                Ok(()) => {}
                Err(Fault::Read(reason)) => return ended("adapter", reason),
                Err(Fault::Write(reason)) => return ended("venue", reason),
            },
            message = from_venue.next() => match forward(message, &mut to_adapter).await {
                Ok(()) => {}
                Err(Fault::Read(reason)) => return ended("venue", reason),
                Err(Fault::Write(reason)) => return ended("adapter", reason),
            },
        }
    }
}

/// Forwards one data frame. Control frames are answered by tungstenite itself.
async fn forward<S>(message: Option<Result<Message, WsError>>, sink: &mut S) -> Result<(), Fault>
where
    S: Sink<Message, Error = WsError> + Unpin,
{
    match message {
        None => Err(Fault::Read("stream ended".to_owned())),
        Some(Err(error)) => Err(Fault::Read(format!("read failed: {error}"))),
        Some(Ok(Message::Close(frame))) => Err(Fault::Read(format!("close frame: {frame:?}"))),
        Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => sink
            .send(message)
            .await
            .map_err(|error| Fault::Write(format!("write failed: {error}"))),
        Some(Ok(_control)) => Ok(()),
    }
}

/// A session ended by one side.
fn ended(by: &'static str, reason: String) -> RelayNote {
    RelayNote::Ended {
        at: Timestamp::now(),
        by,
        reason,
    }
}

/// Normalized event counts.
#[derive(Debug, Default)]
struct Counters {
    ticks: u64,
    trades: u64,
    books: u64,
    bars: u64,
    health: u64,
    other: u64,
}

/// One disconnect and its recovery.
#[derive(Debug)]
struct Disconnect {
    forced: bool,
    at: Timestamp,
    by: &'static str,
    reason: String,
    reconnected_at: Option<Timestamp>,
    recovered_at: Option<Timestamp>,
}

impl Disconnect {
    /// Milliseconds from the disconnect to the first event after it.
    fn recovery_ms(&self) -> Option<i64> {
        self.recovered_at
            .map(|recovered| recovered.as_millisecond() - self.at.as_millisecond())
    }

    /// JSON form for the summary log.
    fn to_json(&self) -> Value {
        json!({
            "forced": self.forced,
            "at": self.at.to_string(),
            "by": self.by,
            "reason": self.reason,
            "reconnectedAt": self.reconnected_at.map(|at| at.to_string()),
            "recoveredAt": self.recovered_at.map(|at| at.to_string()),
            "recoveryMs": self.recovery_ms(),
        })
    }
}

/// Session, disconnect, and recovery bookkeeping.
#[derive(Debug, Default)]
struct Recovery {
    sessions: u64,
    connect_failures: u64,
    last_connect_failure: Option<String>,
    forced: u64,
    natural: u64,
    late: u64,
    durations_ms: Vec<i64>,
    open: Vec<Disconnect>,
    closed: Vec<Disconnect>,
}

impl Recovery {
    /// Applies one relay note.
    fn on_note(&mut self, note: RelayNote) {
        match note {
            RelayNote::Connected(at) => {
                self.sessions += 1;
                for entry in &mut self.open {
                    entry.reconnected_at.get_or_insert(at);
                }
            }
            RelayNote::Forced(at) => {
                self.forced += 1;
                self.open.push(Disconnect {
                    forced: true,
                    at,
                    by: "relay",
                    reason: "scheduled forced disconnect".to_owned(),
                    reconnected_at: None,
                    recovered_at: None,
                });
            }
            RelayNote::Ended { at, by, reason } => {
                self.natural += 1;
                self.open.push(Disconnect {
                    forced: false,
                    at,
                    by,
                    reason,
                    reconnected_at: None,
                    recovered_at: None,
                });
            }
            RelayNote::ConnectFailed(reason) => {
                self.connect_failures += 1;
                self.last_connect_failure = Some(reason);
            }
        }
    }

    /// Resolves every open disconnect whose new session produced this event.
    fn observe(&mut self, received_at: Timestamp, deadline_ms: i64) {
        for mut entry in std::mem::take(&mut self.open) {
            if entry
                .reconnected_at
                .is_some_and(|reconnected| received_at >= reconnected)
            {
                entry.recovered_at = Some(received_at);
                let elapsed = entry.recovery_ms().unwrap_or(i64::MAX);
                self.durations_ms.push(elapsed);
                if elapsed > deadline_ms {
                    self.late += 1;
                }
                if self.closed.len() < MAX_LOGGED_DISCONNECTS {
                    self.closed.push(entry);
                }
            } else {
                self.open.push(entry);
            }
        }
    }

    /// Whether every judged disconnect recovered within the deadline.
    ///
    /// A natural disconnect younger than the deadline at the end of the run
    /// cannot be judged yet and does not fail the run; a forced one always
    /// counts because the relay stops forcing before the final window.
    fn passed(&self, relay: bool, now: Timestamp, deadline_ms: i64) -> bool {
        let stale = self.open.iter().any(|entry| {
            entry.forced || now.as_millisecond() - entry.at.as_millisecond() > deadline_ms
        });
        (!relay || self.forced > 0) && self.late == 0 && !stale
    }

    /// JSON form for the summary.
    fn to_json(&self) -> Value {
        let mut sorted = self.durations_ms.clone();
        sorted.sort_unstable();
        let p50 = sorted.get(sorted.len() / 2).copied();
        json!({
            "sessions": self.sessions,
            "connectFailures": self.connect_failures,
            "lastConnectFailure": self.last_connect_failure,
            "forcedDisconnects": self.forced,
            "naturalDisconnects": self.natural,
            "recovered": self.durations_ms.len(),
            "recoveredLate": self.late,
            "pending": self.open.len(),
            "p50RecoveryMs": p50,
            "maxRecoveryMs": sorted.last().copied(),
            "log": self
                .closed
                .iter()
                .chain(self.open.iter())
                .map(Disconnect::to_json)
                .collect::<Vec<_>>(),
        })
    }
}

/// The whole run's state.
#[derive(Debug)]
struct Soak {
    config: Config,
    adapter_url: String,
    started_at: Timestamp,
    started: Instant,
    counters: Counters,
    queue_high_water: usize,
    recovery: Recovery,
    ended_early: Option<String>,
}

impl Soak {
    /// Counts one event and resolves pending recoveries.
    fn on_event(&mut self, event: &MarketEvent) {
        let counters = &mut self.counters;
        let received_at = match event {
            MarketEvent::Tick(tick) => {
                counters.ticks += 1;
                Some(tick.received_at)
            }
            MarketEvent::Trade(trade) => {
                counters.trades += 1;
                Some(trade.received_at)
            }
            MarketEvent::BookSnapshot(book) => {
                counters.books += 1;
                Some(book.received_at)
            }
            MarketEvent::BookDelta(_) => {
                counters.books += 1;
                None
            }
            MarketEvent::Bar(_) => {
                counters.bars += 1;
                None
            }
            MarketEvent::FeedHealth(_) => {
                counters.health += 1;
                None
            }
            _ => {
                counters.other += 1;
                None
            }
        };
        if let Some(at) = received_at
            && !self.recovery.open.is_empty()
        {
            self.recovery.observe(at, self.config.recovery_ms());
        }
    }

    /// One counter line for the log.
    fn status_line(&self) -> String {
        let c = &self.counters;
        let r = &self.recovery;
        format!(
            "soak {}s: ticks={} trades={} books={} bars={} health={} other={} sessions={} \
             forced={} natural={} connectFailures={} recovered={} late={} pending={} queueMax={}",
            self.started.elapsed().as_secs(),
            c.ticks,
            c.trades,
            c.books,
            c.bars,
            c.health,
            c.other,
            r.sessions,
            r.forced,
            r.natural,
            r.connect_failures,
            r.durations_ms.len(),
            r.late,
            r.open.len(),
            self.queue_high_water,
        )
    }

    /// The summary document; `is_final` is `false` for progress checkpoints.
    fn summary(&self, is_final: bool) -> Value {
        let now = Timestamp::now();
        let requested = self.config.duration.as_secs();
        let elapsed = self.started.elapsed().as_secs();
        let relay = self.config.disconnect_every.is_some();
        let c = &self.counters;
        json!({
            "schema": "algopal.soak.v2",
            "final": is_final,
            "startedAt": self.started_at.to_string(),
            "writtenAt": now.to_string(),
            "durationSecondsRequested": requested,
            "durationSecondsActual": elapsed,
            "symbols": SYMBOLS,
            "channels": WsChannels::defaults()
                .iter()
                .map(|channel| channel.as_str())
                .collect::<Vec<_>>(),
            "transport": {
                "mode": if relay { "relay" } else { "direct" },
                "venue": HYPERLIQUID_WS_MAINNET,
                "adapterUrl": self.adapter_url,
                "disconnectEverySeconds": self.config.disconnect_every.map(|every| every.as_secs()),
                "recoveryDeadlineSeconds": self.config.recovery.as_secs(),
                "checkpointSeconds": self.config.checkpoint.as_secs(),
            },
            "events": {
                "ticks": c.ticks,
                "trades": c.trades,
                "bookEvents": c.books,
                "bars": c.bars,
                "feedHealth": c.health,
                "other": c.other
            },
            "eventQueueHighWater": self.queue_high_water,
            "eventQueueCapacity": QUEUE_CAPACITY,
            "recovery": self.recovery.to_json(),
            "completed": is_final
                && self.ended_early.is_none()
                && elapsed >= requested.saturating_sub(5),
            "recoveryPassed": self.recovery.passed(relay, now, self.config.recovery_ms()),
            "endedEarly": self.ended_early,
        })
    }

    /// Runs the event loop until the deadline or an early end.
    async fn run(
        &mut self,
        deadline: Instant,
        task: &mut JoinHandle<Result<(), String>>,
        events: &mut mpsc::Receiver<MarketEvent>,
        notes: &mut Option<mpsc::UnboundedReceiver<RelayNote>>,
        progress: &Path,
    ) {
        let mut log = tokio::time::interval(LOG_INTERVAL);
        log.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut checkpoint = tokio::time::interval_at(
            Instant::now() + self.config.checkpoint,
            self.config.checkpoint,
        );
        checkpoint.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let finish = tokio::time::sleep_until(deadline);
        tokio::pin!(finish);

        loop {
            tokio::select! {
                () = &mut finish => break,
                _ = log.tick() => eprintln!("{}", self.status_line()),
                _ = checkpoint.tick() => {
                    if let Err(error) = write_json_atomic(progress, &self.summary(false)) {
                        eprintln!("soak: checkpoint write failed: {error}");
                    }
                }
                result = &mut *task => {
                    self.ended_early = Some(describe_end(result));
                    break;
                }
                note = next_note(notes) => {
                    if let Some(note) = note {
                        self.recovery.on_note(note);
                    } else {
                        self.ended_early = Some("relay task stopped".to_owned());
                        break;
                    }
                }
                event = events.recv() => {
                    if let Some(event) = event {
                        self.on_event(&event);
                        self.queue_high_water = self.queue_high_water.max(events.len());
                    } else {
                        self.ended_early = Some("event channel closed".to_owned());
                        break;
                    }
                }
            }
        }
    }
}

/// The next relay note, or never when no relay runs.
async fn next_note(notes: &mut Option<mpsc::UnboundedReceiver<RelayNote>>) -> Option<RelayNote> {
    match notes {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

/// Why the adapter task ended before the deadline.
fn describe_end(result: Result<Result<(), String>, JoinError>) -> String {
    match result {
        Ok(Ok(())) => "subscription returned".to_owned(),
        Ok(Err(error)) => format!("subscription error: {error}"),
        Err(error) => format!("task join error: {error}"),
    }
}

/// Writes `value` through a temporary file and a rename.
fn write_json_atomic(path: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&temporary, path)
}

/// Default summary path.
fn default_output_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("algopal")
        .join("soak")
        .join("soak-summary.json")
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env();
    let output = std::env::var_os("ALGOPAL_SOAK_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(default_output_path);
    let progress = output.with_extension("progress.json");
    let started_at = Timestamp::now();
    let started = Instant::now();
    let deadline = started + config.duration;

    let (adapter_url, mut notes, relay_task) = match config.disconnect_every {
        Some(period) => {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let url = format!("ws://{}/ws", listener.local_addr()?);
            let (sender, receiver) = mpsc::unbounded_channel();
            // No forced disconnect inside the final recovery window, so every
            // forced disconnect can be judged before the run ends.
            let stop_forcing_at = deadline
                .checked_sub(config.recovery + LOG_INTERVAL)
                .unwrap_or(started);
            let task = tokio::spawn(relay(listener, period, stop_forcing_at, sender));
            (url, Some(receiver), Some(task))
        }
        None => (HYPERLIQUID_WS_MAINNET.to_owned(), None, None),
    };

    let (sink, mut events) = mpsc::channel(QUEUE_CAPACITY);
    let (stop, stop_rx) = watch::channel(false);
    let symbols: Vec<String> = SYMBOLS.iter().map(|symbol| (*symbol).to_owned()).collect();
    let ws = HyperliquidWs::with_url(adapter_url.clone()).with_channels(WsChannels::defaults());
    let mut task = tokio::spawn(async move {
        ws.subscribe(&symbols, sink, stop_rx)
            .await
            .map_err(|error| error.to_string())
    });

    let mut soak = Soak {
        config,
        adapter_url,
        started_at,
        started,
        counters: Counters::default(),
        queue_high_water: 0,
        recovery: Recovery::default(),
        ended_early: None,
    };
    eprintln!(
        "soak started {started_at}: {}s, adapter -> {}",
        config.duration.as_secs(),
        soak.adapter_url
    );
    soak.run(deadline, &mut task, &mut events, &mut notes, &progress)
        .await;

    let _ = stop.send(true);
    if !task.is_finished() {
        let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut task).await;
    }
    if let Some(relay_task) = relay_task {
        relay_task.abort();
    }

    let summary = soak.summary(true);
    write_json_atomic(&output, &summary)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    eprintln!("soak summary written to {}", output.display());
    Ok(())
}
