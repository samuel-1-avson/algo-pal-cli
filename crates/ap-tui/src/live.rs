//! Direct read-only public WebSocket streaming preview for the Markets workspace.
//!
//! Used by `--live` / `--live-feed` / `algopal live` so operators can inspect
//! real-time ticks, L2 order books, and closed candles in Markets before the
//! Phase 5b background daemon is running. Strictly public and read-only: no API
//! keys, no account subscriptions, and no order placement paths exist here.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ap_core::enums::{ProviderId, Timeframe};
use ap_data::history::BarSource;
use ap_data::hyperliquid::{HyperliquidWs, WsChannels as HyperliquidChannels};
use ap_data::kraken::KrakenWs;
use ap_data::{
    ChainMember, DataError, FailoverPolicy, FailoverSource, MarketDataSource, MarketEvent,
    SwitchReason,
};
use jiff::Timestamp;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::action::Action;
use crate::daemon::WatchedLedger;
use crate::live_s1::{LocalS1, S1Writer};
use crate::preset::LayoutPreset;
use crate::state::Workspace;
use crate::tape_bars::TapeBars;
use crate::theme::ThemeName;
use crate::widgets::status::{FeedHealth, FeedProvider};
use crate::widgets::toast::ToastSeverity;

/// How often the tape's bar fold is asked to close finished minutes.
///
/// Once a second, so a bar lands in the chart within a second of its minute
/// ending even when that symbol never ticks again (D-089).
const TAPE_CLOCK: Duration = Duration::from_secs(1);

/// How long the tape's universe writer buffers before one store append.
///
/// The append path publishes one Parquet part per symbol partition, so a
/// second-by-second flush would write a thousand tiny files a second. An hour
/// keeps the part count to one per symbol per hour and loses at most an hour of
/// bars if the process dies without a graceful finish.
const TAPE_STORE_FLUSH: Duration = Duration::from_secs(3_600);

/// Default L2 book depth requested for live preview streams.
pub const DEFAULT_LIVE_BOOK_DEPTH: usize = 20;

/// Public market-data venue supported by direct `--live-feed` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum LiveVenue {
    /// Hyperliquid mainnet public WebSocket (`wss://api.hyperliquid.xyz/ws`).
    #[default]
    Hyperliquid,
    /// Hyperliquid testnet public WebSocket (`wss://api.hyperliquid-testnet.xyz/ws`).
    HyperliquidTestnet,
    /// Kraken Spot public WebSocket v2 (`wss://ws.kraken.com/v2`).
    Kraken,
}

impl LiveVenue {
    /// Parses a venue selector case-insensitively (`hl`, `hyperliquid`, `hl-testnet`, `kraken`).
    ///
    /// # Errors
    ///
    /// Returns a readable reason when `raw` does not match a supported live venue.
    pub fn parse_id(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hyperliquid" | "hl" => Ok(Self::Hyperliquid),
            "hyperliquid-testnet" | "hyperliquid_testnet" | "hl-testnet" | "testnet" => {
                Ok(Self::HyperliquidTestnet)
            }
            "kraken" | "krk" => Ok(Self::Kraken),
            other => Err(format!(
                "unsupported live venue `{other}`; expected hyperliquid, hl-testnet, or kraken"
            )),
        }
    }

    /// Human-readable display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hyperliquid => "Hyperliquid WS",
            Self::HyperliquidTestnet => "Hyperliquid Testnet WS",
            Self::Kraken => "Kraken WS v2",
        }
    }

    /// Underlying normalized [`ProviderId`].
    #[must_use]
    pub const fn provider_id(self) -> ProviderId {
        match self {
            Self::Hyperliquid | Self::HyperliquidTestnet => ProviderId::Hyperliquid,
            Self::Kraken => ProviderId::Kraken,
        }
    }

    /// Corresponding status-bar [`FeedProvider`].
    #[must_use]
    pub const fn feed_provider(self) -> FeedProvider {
        match self {
            Self::Hyperliquid | Self::HyperliquidTestnet => FeedProvider::Hyperliquid,
            Self::Kraken => FeedProvider::Kraken,
        }
    }
}

impl fmt::Display for LiveVenue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Configuration for a direct read-only WebSocket market-data preview stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveFeedConfig {
    /// Target public WebSocket venue.
    pub venue: LiveVenue,
    /// Members to promote to, in order, when [`Self::venue`] stops delivering.
    /// Empty means the preview has no failover (the historical behaviour).
    pub failover: Vec<LiveVenue>,
    /// Normalized internal symbols to stream (e.g. `["BTC/USD", "ETH/USD", "SOL/USD"]`).
    pub symbols: Vec<String>,
    /// Book levels per side requested from the venue adapter.
    pub depth: usize,
    /// Candle interval subscribed on adapters that stream candles (Hyperliquid).
    pub candle_timeframe: Timeframe,
    /// Stream one public quote per symbol for the whole compiled universe
    /// through [`ap_data::tape`], ignoring [`Self::symbols`] on the wire.
    pub universe: bool,
    /// History store the locally built 1 s bars are appended to.
    ///
    /// `None` keeps the series in memory only: the chart still grows a live
    /// `S1` bucket, but the next session starts empty. The TUI passes the same
    /// root its [`InProcessClient`](crate::InProcessClient) reads, so a saved
    /// bar reloads through `:candles … --tf 1s`.
    pub s1_history_root: Option<PathBuf>,
    /// History store the venue's own candle frames are appended to.
    ///
    /// The live feed subscribes a candle channel for [`Self::symbols`] only, so
    /// exactly those symbols accumulate bars here, and the chart reloads them
    /// next session through the history store. The multi-venue tape sets no
    /// root: it subscribes prices, never candles, and must not write bars.
    pub bar_history_root: Option<PathBuf>,
}

/// Candle interval subscribed on adapters that stream candles (Hyperliquid).
///
/// One interval for every live venue: the chart can only receive bars the feed
/// actually streams, so `LiveFeedConfig::for_venue` uses this value and the TUI
/// opens its chart on it while a feed runs.
pub const DEFAULT_LIVE_CANDLE_TIMEFRAME: Timeframe = Timeframe::M1;

impl LiveFeedConfig {
    /// Builds a default preview configuration for `venue` and `symbols`.
    #[must_use]
    pub fn for_venue(venue: LiveVenue, symbols: Vec<String>) -> Self {
        let symbols = if symbols.is_empty() {
            vec![
                "BTC/USD".to_owned(),
                "ETH/USD".to_owned(),
                "SOL/USD".to_owned(),
            ]
        } else {
            symbols
        };
        Self {
            venue,
            failover: Vec::new(),
            symbols,
            depth: DEFAULT_LIVE_BOOK_DEPTH,
            candle_timeframe: DEFAULT_LIVE_CANDLE_TIMEFRAME,
            universe: false,
            s1_history_root: None,
            bar_history_root: None,
        }
    }

    /// Saves the venue's candle frames under `root` as they close.
    ///
    /// Only the symbols the feed subscribes candles for reach this writer, so
    /// the store grows for the session's instruments and nothing else.
    #[must_use]
    pub fn with_bar_history(mut self, root: PathBuf) -> Self {
        self.bar_history_root = Some(root);
        self
    }

    /// Saves the locally built 1 s series under `root` so the next session
    /// reloads it through the history store instead of starting from zero.
    #[must_use]
    pub fn with_s1_history(mut self, root: PathBuf) -> Self {
        self.s1_history_root = Some(root);
        self
    }

    /// Streams every compiled symbol instead of the requested instruments.
    ///
    /// [`Self::symbols`] still names the chart's instruments; the tape carries
    /// the quotes for the watchlist.
    /// The tape folds its own 1 m bars from the quotes it already streams, so
    /// the tape keeps the store root instead of clearing it: every symbol's
    /// closed bar lands in the history store (D-089).
    #[must_use]
    pub fn with_universe(mut self, universe: bool) -> Self {
        self.universe = universe;
        self
    }

    /// Sets the venues to promote to, in order, after [`Self::venue`].
    #[must_use]
    pub fn with_failover(mut self, venues: Vec<LiveVenue>) -> Self {
        self.failover = venues;
        self
    }

    /// The full chain, primary first, without repeats.
    #[must_use]
    pub fn chain(&self) -> Vec<LiveVenue> {
        let mut chain = vec![self.venue];
        for venue in &self.failover {
            if !chain.contains(venue) {
                chain.push(*venue);
            }
        }
        chain
    }
}

/// Optional TUI startup directives supplied by CLI flags or launchers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StartupOptions {
    /// Workspace to open initially (`None` keeps the default workspace).
    pub workspace: Option<Workspace>,
    /// Named layout preset to apply at startup.
    pub preset: Option<LayoutPreset>,
    /// Initial color theme override.
    pub theme: Option<ThemeName>,
    /// Optional symbol to auto-load closed candles for (and anchor MTF grid).
    pub symbol: Option<String>,
    /// Enable the 2×2 synchronized MTF chart grid on startup.
    pub mtf: bool,
    /// Optional read-only public WebSocket live-preview stream.
    pub live: Option<LiveFeedConfig>,
    /// Strict 7-bit ASCII glyphs (`--ascii`).
    pub ascii: bool,
    /// Ledger whose daemon the session watches, read only.
    pub daemon: Option<WatchedLedger>,
}

/// Spawns the background read-only WebSocket stream task for `--live-feed`.
///
/// Streams ticks, trades, L2 book updates, and closed bars into the TUI's
/// bounded action channel until `shutdown` transitions to `true` or the
/// receiver drops.
#[must_use]
pub fn spawn_live_feed(
    config: LiveFeedConfig,
    actions: mpsc::Sender<Action>,
    shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(run_chain(config, actions, shutdown))
}

/// Folds one print into the local 1 s series.
///
/// A print inside the open bucket does nothing; a print that proves the bucket
/// is over closes it, and the finished bar goes both to the chart (which shows
/// it when the pane is on this symbol at `S1`) and to the writer, so the next
/// `:candles --tf 1s` reads it back. Returns `false` when the action channel
/// closed and the pump should stop.
async fn fold_s1_trade(
    trade: &ap_data::Trade,
    local_s1: &mut LocalS1,
    writer: Option<&S1Writer>,
    actions: &mpsc::Sender<Action>,
) -> bool {
    let Ok(Some(bar)) = local_s1.on_trade(trade) else {
        // `None` is a print inside the open bucket; `Err` is a print the
        // builder refuses. Either way the stream keeps running and the next
        // print re-anchors the bucket.
        return true;
    };
    if let Some(writer) = writer {
        writer.enqueue(bar.clone());
    }
    actions
        .send(Action::LiveMarketEvent(Box::new(MarketEvent::Bar(bar))))
        .await
        .is_ok()
}

/// Streams one public quote per symbol for the whole compiled universe, and
/// folds those quotes into a `1m` bar series per symbol.
///
/// The tape runs its venues in parallel (Kraken, Hyperliquid, Coinbase) and
/// merges them into one tick stream, so the watchlist fills without a venue
/// selector. No failover chain applies: the tape already spans venues.
///
/// Every closed bar reaches the chart as [`MarketEvent::Bar`] and, when the
/// session has a history root, the store on the writer thread. One clock tick a
/// second closes every bucket whose minute has passed, so a symbol that quotes
/// once and then goes quiet still delivers its bar on time (D-089).
async fn run_universe_tape(
    config: &LiveFeedConfig,
    actions: mpsc::Sender<Action>,
    shutdown: watch::Receiver<bool>,
) {
    let plan = ap_data::tape::universe_plan();
    let total = plan.routable();
    let _ = actions.send(Action::EnableTapeFeed).await;
    let _ = actions
        .send(Action::Notify {
            severity: ToastSeverity::Info,
            message: format!("Public tape: streaming {total} symbols, 1m bars for every one"),
        })
        .await;

    let (ticks, mut incoming) = mpsc::channel::<MarketEvent>(1024);
    let mut tape_shutdown = shutdown.clone();
    let worker = tokio::spawn(ap_data::tape::run(plan, ticks, shutdown));

    // One append writes one Parquet part per symbol partition, so the universe
    // writer buffers for an hour instead of a second: 759 symbols flushing
    // every second would publish 759 tiny files a second.
    let mut writer = config.bar_history_root.clone().map(|root| {
        S1Writer::spawn_for_with_flush(
            root,
            Some(actions.clone()),
            "Tape 1 m bars",
            TAPE_STORE_FLUSH,
            BarSource::Ticker,
        )
    });
    let mut bars = TapeBars::new();
    let mut clock = tokio::time::interval(TAPE_CLOCK);
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    // The strip has a chip for Kraken and Hyperliquid, and a reader who sees
    // `HYPERLIQUID` in a row under a dim chip reads the venue as offline. A
    // venue's first tick is what turns its chip on; the tape's own chip turns on
    // with the first tick of any venue.
    let mut tape_live = false;
    let mut venue_live: std::collections::BTreeSet<ProviderId> = std::collections::BTreeSet::new();
    'tape: loop {
        tokio::select! {
            event = incoming.recv() => {
                let Some(event) = event else { break };
                if !tape_live {
                    tape_live = true;
                    let _ = actions
                        .send(Action::SetFeedHealth {
                            provider: FeedProvider::Tape,
                            health: FeedHealth::Live,
                        })
                        .await;
                }
                if let Some((venue, provider)) = tape_feed_provider(&event)
                    && venue_live.insert(venue)
                {
                    let _ = actions
                        .send(Action::SetFeedHealth {
                            provider,
                            health: FeedHealth::Live,
                        })
                        .await;
                }
                if let MarketEvent::Tick(tick) = &event
                    && let Ok(Some(bar)) = bars.on_tick(tick)
                    && !emit_tape_bar(&actions, writer.as_ref(), bar).await
                {
                    break 'tape;
                }
                if actions
                    .send(Action::LiveMarketEvent(Box::new(event)))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            _ = clock.tick() => {
                for bar in bars.flush(Timestamp::now()) {
                    if !emit_tape_bar(&actions, writer.as_ref(), bar).await {
                        break 'tape;
                    }
                }
            }
            _ = tape_shutdown.changed() => {
                if *tape_shutdown.borrow() {
                    break;
                }
            }
        }
    }
    if let Some(writer) = writer.take() {
        writer.finish();
    }
    let _ = worker.await;
}

/// Shows one closed tape bar to the chart and queues it for the store.
///
/// Returns [`false`] when the action channel is closed and the tape should
/// stop; a missing writer (no history root) only skips the store.
async fn emit_tape_bar(
    actions: &mpsc::Sender<Action>,
    writer: Option<&S1Writer>,
    bar: ap_data::Bar,
) -> bool {
    if let Some(writer) = writer {
        writer.enqueue(bar.clone());
    }
    actions
        .send(Action::LiveMarketEvent(Box::new(MarketEvent::Bar(bar))))
        .await
        .is_ok()
}

/// The venue a tape event came from and the feed-provider chip it lights.
///
/// Coinbase streams on the tape but has no chip in the strip.
fn tape_feed_provider(event: &MarketEvent) -> Option<(ProviderId, FeedProvider)> {
    let venue = venue_of(event)?;
    let provider = match venue {
        ProviderId::Kraken => FeedProvider::Kraken,
        ProviderId::Hyperliquid => FeedProvider::Hyperliquid,
        _ => return None,
    };
    Some((venue, provider))
}

/// The venue a market event came from.
fn venue_of(event: &MarketEvent) -> Option<ProviderId> {
    match event {
        MarketEvent::Tick(tick) => Some(tick.venue),
        MarketEvent::Trade(trade) => Some(trade.venue),
        MarketEvent::BookSnapshot(snapshot) => Some(snapshot.venue),
        MarketEvent::BookDelta(delta) => Some(delta.venue),
        MarketEvent::Bar(bar) => Some(bar.venue),
        _ => None,
    }
}

/// The task body: announce the chain, subscribe through it, and report every
/// promotion the supervisor makes.
#[allow(clippy::too_many_lines)]
async fn run_chain(
    config: LiveFeedConfig,
    actions: mpsc::Sender<Action>,
    shutdown: watch::Receiver<bool>,
) {
    if config.universe {
        run_universe_tape(&config, actions, shutdown).await;
        return;
    }
    let venues = config.chain();
    let primary = venues[0];
    announce_start(&config, &venues, &actions).await;

    let policy = FailoverPolicy {
        boundary: boundary_for(config.candle_timeframe),
        ..FailoverPolicy::streaming()
    };
    let members = venues
        .iter()
        .map(|venue| ChainMember {
            venue: venue.provider_id(),
            source: live_source(*venue, config.candle_timeframe),
        })
        .collect();
    let chain = match FailoverSource::new(members, policy) {
        Ok(chain) => chain,
        Err(error) => {
            let _ = actions
                .send(Action::Notify {
                    severity: ToastSeverity::Error,
                    message: format!("Live WS feed not started: {error}"),
                })
                .await;
            return;
        }
    };
    let mut state = chain.state();

    let (inner_tx, mut inner_rx) = mpsc::channel::<MarketEvent>(256);
    let symbols = config.symbols.clone();
    let sub_shutdown = shutdown.clone();

    let source_task =
        tokio::spawn(async move { chain.subscribe(&symbols, inner_tx, sub_shutdown).await });

    let mut active = primary;
    let mut marked_live = false;
    // The 1 s series is built here, from the prints the preview already
    // streams: no venue serves `S1`, and a trade that opens the next second is
    // the only thing that closes a bucket (P5c-T06, D-074).
    let mut local_s1 = LocalS1::new();
    let writer = config
        .s1_history_root
        .clone()
        .map(|root| S1Writer::spawn(root, Some(actions.clone())));
    // The venue's own bars are the chart's only source for symbols the store
    // has never seen: saving them is what makes the next session's chart open
    // with history instead of an empty pane (D-088).
    let bar_writer = config
        .bar_history_root
        .clone()
        .filter(|_| !config.universe)
        .map(|root| S1Writer::spawn_for(root, Some(actions.clone()), "Live venue bars"));
    loop {
        // The select keeps the borrow of `state` inside the future, so the
        // branch only decides *what* woke the loop.
        let wake = tokio::select! {
            event = inner_rx.recv() => Wake::Event(event.map(Box::new)),
            changed = state.changed() => {
                let _ = changed;
                Wake::State
            }
        };

        match wake {
            Wake::Event(Some(event)) => {
                if !marked_live {
                    marked_live = true;
                    let _ = actions
                        .send(Action::SetFeedHealth {
                            provider: active.feed_provider(),
                            health: FeedHealth::Live,
                        })
                        .await;
                }
                if let MarketEvent::Trade(trade) = event.as_ref()
                    && !fold_s1_trade(trade, &mut local_s1, writer.as_ref(), &actions).await
                {
                    break;
                }
                if let MarketEvent::Bar(bar) = event.as_ref()
                    && let Some(sink) = bar_writer.as_ref()
                {
                    sink.enqueue(bar.clone());
                }
                if actions.send(Action::LiveMarketEvent(event)).await.is_err() {
                    break;
                }
            }
            Wake::Event(None) => break,
            Wake::State => {
                let now = *state.borrow_and_update();
                let Some(reason) = now.reason else { continue };
                let Some(next) = venues.get(now.active).copied() else {
                    continue;
                };
                if next == active {
                    continue;
                }
                announce_promotion(active, next, reason, &actions).await;
                active = next;
                marked_live = false;
            }
        }
    }

    if let Some(writer) = writer {
        writer.finish();
    }
    if let Some(sink) = bar_writer {
        sink.finish();
    }
    if let Ok(Err(err)) = source_task.await
        && !*shutdown.borrow()
    {
        announce_disconnect(&err, active, &actions).await;
    }
}

/// Announces the chain the task is about to run.
async fn announce_start(
    config: &LiveFeedConfig,
    venues: &[LiveVenue],
    actions: &mpsc::Sender<Action>,
) {
    let primary = venues[0];
    let _ = actions
        .send(Action::EnableLiveFeed(primary.provider_id()))
        .await;
    let _ = actions
        .send(Action::SetFeedHealth {
            provider: primary.feed_provider(),
            health: FeedHealth::Stale,
        })
        .await;
    let failover_note = if venues.len() > 1 {
        format!(
            ", failing over to {}",
            venues[1..]
                .iter()
                .map(|venue| venue.label())
                .collect::<Vec<_>>()
                .join(" then ")
        )
    } else {
        String::new()
    };
    let _ = actions
        .send(Action::Notify {
            severity: ToastSeverity::Info,
            message: format!(
                "Live WS preview connecting to {} ({}){failover_note}…",
                primary.label(),
                config.symbols.join(", ")
            ),
        })
        .await;
}

/// Reports one promotion: the status pair, the chip, and the reason.
async fn announce_promotion(
    from: LiveVenue,
    to: LiveVenue,
    reason: SwitchReason,
    actions: &mpsc::Sender<Action>,
) {
    let _ = actions
        .send(Action::SetFeedFailover {
            from: from.feed_provider(),
            to: to.feed_provider(),
        })
        .await;
    let _ = actions.send(Action::EnableLiveFeed(to.provider_id())).await;
    let _ = actions
        .send(Action::SetFeedHealth {
            provider: to.feed_provider(),
            health: FeedHealth::Stale,
        })
        .await;
    let _ = actions
        .send(Action::Notify {
            severity: ToastSeverity::Warning,
            message: format!(
                "Live WS feed failed over to {} ({})",
                to.label(),
                switch_reason_text(reason)
            ),
        })
        .await;
}

/// Reports the chain ending while the session is still running.
async fn announce_disconnect(error: &DataError, active: LiveVenue, actions: &mpsc::Sender<Action>) {
    let _ = actions
        .send(Action::SetFeedHealth {
            provider: active.feed_provider(),
            health: FeedHealth::Down,
        })
        .await;
    let _ = actions
        .send(Action::Notify {
            severity: ToastSeverity::Warning,
            message: format!("Live WS feed disconnected: {error}"),
        })
        .await;
}

/// What woke the feed loop.
enum Wake {
    /// A market event arrived, or the stream closed.
    ///
    /// Boxed so the enum stays small: `MarketEvent` carries a whole `Tick`,
    /// and the loop moves one event at a time anyway.
    Event(Option<Box<MarketEvent>>),
    /// The chain reported a promotion.
    State,
}
/// Builds the adapter for one chain member.
fn live_source(venue: LiveVenue, candle_timeframe: Timeframe) -> Arc<dyn MarketDataSource> {
    match venue {
        LiveVenue::Hyperliquid => {
            let channels = HyperliquidChannels::defaults().with_candle(candle_timeframe);
            Arc::new(HyperliquidWs::new().with_channels(channels))
        }
        LiveVenue::HyperliquidTestnet => {
            let channels = HyperliquidChannels::defaults().with_candle(candle_timeframe);
            Arc::new(HyperliquidWs::testnet().with_channels(channels))
        }
        LiveVenue::Kraken => Arc::new(KrakenWs::new()),
    }
}

/// The bar grid a silent-but-alive member may finish on before it is dropped.
fn boundary_for(timeframe: Timeframe) -> Option<Duration> {
    let millis = ap_data::types::timeframe_millis(timeframe);
    if millis <= 0 || millis == i64::MAX {
        return None;
    }
    Some(Duration::from_millis(u64::try_from(millis).ok()?))
}

/// One readable clause per switch reason, for the toast.
fn switch_reason_text(reason: SwitchReason) -> String {
    match reason {
        SwitchReason::Died(venue) => format!("{venue:?} closed the stream"),
        SwitchReason::Silent(venue) => format!("{venue:?} went silent"),
        SwitchReason::Exhausted(venue) => format!("{venue:?} was the last member"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn the_chain_starts_at_the_primary_and_drops_repeats() {
        let config = LiveFeedConfig::for_venue(LiveVenue::Kraken, Vec::new()).with_failover(vec![
            LiveVenue::Hyperliquid,
            LiveVenue::Kraken,
            LiveVenue::Hyperliquid,
        ]);
        assert_eq!(
            config.chain(),
            vec![LiveVenue::Kraken, LiveVenue::Hyperliquid],
            "the primary leads and no venue appears twice"
        );
    }

    #[test]
    fn a_venue_without_failover_is_a_chain_of_one() {
        let config = LiveFeedConfig::for_venue(LiveVenue::HyperliquidTestnet, Vec::new());
        assert!(config.failover.is_empty());
        assert_eq!(config.chain(), vec![LiveVenue::HyperliquidTestnet]);
    }

    #[test]
    fn the_boundary_follows_the_subscribed_timeframe() {
        assert_eq!(boundary_for(Timeframe::M1), Some(Duration::from_mins(1)));
        assert_eq!(boundary_for(Timeframe::H1), Some(Duration::from_hours(1)));
        assert_eq!(boundary_for(Timeframe::D1), Some(Duration::from_hours(24)));
    }
}
