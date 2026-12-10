//! Direct read-only public WebSocket streaming preview for the Markets workspace.
//!
//! Used by `--live` / `--live-feed` / `algopal live` so operators can inspect
//! real-time ticks, L2 order books, and closed candles in Markets before the
//! Phase 5b background daemon is running. Strictly public and read-only: no API
//! keys, no account subscriptions, and no order placement paths exist here.

use std::fmt;

use ap_core::enums::{ProviderId, Timeframe};
use ap_data::hyperliquid::{HyperliquidWs, WsChannels as HyperliquidChannels};
use ap_data::kraken::KrakenWs;
use ap_data::{MarketDataSource, MarketEvent};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::action::Action;
use crate::preset::LayoutPreset;
use crate::state::Workspace;
use crate::theme::ThemeName;
use crate::widgets::status::{FeedHealth, FeedProvider};
use crate::widgets::toast::ToastSeverity;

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
    /// Normalized internal symbols to stream (e.g. `["BTC/USD", "ETH/USD", "SOL/USD"]`).
    pub symbols: Vec<String>,
    /// Book levels per side requested from the venue adapter.
    pub depth: usize,
    /// Candle interval subscribed on adapters that stream candles (Hyperliquid).
    pub candle_timeframe: Timeframe,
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
            symbols,
            depth: DEFAULT_LIVE_BOOK_DEPTH,
            candle_timeframe: DEFAULT_LIVE_CANDLE_TIMEFRAME,
        }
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
    tokio::spawn(async move {
        let feed_provider = config.venue.feed_provider();
        let _ = actions
            .send(Action::EnableLiveFeed(config.venue.provider_id()))
            .await;
        let _ = actions
            .send(Action::SetFeedHealth {
                provider: feed_provider,
                health: FeedHealth::Stale,
            })
            .await;
        let _ = actions
            .send(Action::Notify {
                severity: ToastSeverity::Info,
                message: format!(
                    "Live WS preview connecting to {} ({})…",
                    config.venue.label(),
                    config.symbols.join(", ")
                ),
            })
            .await;

        let (inner_tx, mut inner_rx) = mpsc::channel::<MarketEvent>(256);
        let symbols = config.symbols.clone();
        let venue = config.venue;
        let candle_tf = config.candle_timeframe;
        let sub_shutdown = shutdown.clone();

        let source_task = tokio::spawn(async move {
            match venue {
                LiveVenue::Hyperliquid => {
                    let channels = HyperliquidChannels::defaults().with_candle(candle_tf);
                    let ws = HyperliquidWs::new().with_channels(channels);
                    ws.subscribe(&symbols, inner_tx, sub_shutdown).await
                }
                LiveVenue::HyperliquidTestnet => {
                    let channels = HyperliquidChannels::defaults().with_candle(candle_tf);
                    let ws = HyperliquidWs::testnet().with_channels(channels);
                    ws.subscribe(&symbols, inner_tx, sub_shutdown).await
                }
                LiveVenue::Kraken => {
                    let ws = KrakenWs::new();
                    ws.subscribe(&symbols, inner_tx, sub_shutdown).await
                }
            }
        });

        let mut marked_live = false;
        while let Some(event) = inner_rx.recv().await {
            if !marked_live {
                marked_live = true;
                let _ = actions
                    .send(Action::SetFeedHealth {
                        provider: feed_provider,
                        health: FeedHealth::Live,
                    })
                    .await;
            }
            if actions
                .send(Action::LiveMarketEvent(Box::new(event)))
                .await
                .is_err()
            {
                break;
            }
        }

        if let Ok(Err(err)) = source_task.await
            && !*shutdown.borrow()
        {
            let _ = actions
                .send(Action::SetFeedHealth {
                    provider: feed_provider,
                    health: FeedHealth::Down,
                })
                .await;
            let _ = actions
                .send(Action::Notify {
                    severity: ToastSeverity::Warning,
                    message: format!("Live WS feed disconnected: {err}"),
                })
                .await;
        }
    })
}
