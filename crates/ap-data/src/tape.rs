//! The public tape: one live quote per symbol across the whole compiled universe.
//!
//! Every venue in the compiled universe streams its own subset on one socket:
//! `Kraken` `ticker` (620 symbols), `Hyperliquid` `allMids` (179 coins), and the
//! Coinbase `ticker` channel (398 products). The tape routes each symbol to
//! exactly one venue — Kraken first, then Hyperliquid, then Coinbase — so a
//! symbol never flips between two venues' slightly different prices.
//!
//! The merged stream is plain [`MarketEvent::Tick`]s on one channel; consumers
//! decide what to keep. Nothing here subscribes books or trades: this is a quote
//! tape, not the trading feed.

use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tracing::{info, warn};

use ap_core::enums::ProviderId;

use crate::coinbase_ws::CoinbaseWs;
use crate::hyperliquid::ws::{
    HyperliquidWs, WsChannel as HyperliquidChannel, WsChannels as HyperliquidChannels,
};
use crate::kraken::ws::{KrakenWs, WsChannel as KrakenChannel, WsChannels as KrakenChannels};
use crate::source::{DataError, MarketDataSource};
use crate::tables::UNIVERSE;
use crate::types::MarketEvent;

/// One venue's share of the tape.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TapePlan {
    /// Symbols streamed by Kraken's `ticker` channel.
    pub kraken: Vec<String>,
    /// Symbols streamed by Hyperliquid's `allMids` channel.
    pub hyperliquid: Vec<String>,
    /// Symbols streamed by Coinbase's `ticker` channel.
    pub coinbase: Vec<String>,
    /// Symbols the compiled venues cannot stream, for example `XAU/USD`.
    pub unrouted: Vec<String>,
}

impl TapePlan {
    /// Symbols this plan will stream.
    #[must_use]
    pub fn routable(&self) -> usize {
        self.kraken.len() + self.hyperliquid.len() + self.coinbase.len()
    }

    /// Whether no venue was asked to stream anything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.routable() == 0
    }
}

/// Routes `symbols` to the first compiled venue that lists them.
///
/// Order is Kraken, Hyperliquid, Coinbase: Kraken lists the most USD pairs, so it
/// carries the bulk; Hyperliquid is next; Coinbase covers what neither lists.
/// Symbols the universe does not contain, or that no compiled venue lists, end up
/// in [`TapePlan::unrouted`] rather than being silently dropped.
#[must_use]
pub fn plan(symbols: &[String]) -> TapePlan {
    let mut plan = TapePlan::default();
    for symbol in symbols {
        let Some(entry) = UNIVERSE
            .iter()
            .find(|entry| entry.symbol == symbol.as_str())
        else {
            plan.unrouted.push(symbol.clone());
            continue;
        };
        if entry.kraken.is_some() {
            plan.kraken.push(symbol.clone());
        } else if entry.hyperliquid.is_some() {
            plan.hyperliquid.push(symbol.clone());
        } else if entry.coinbase.is_some() {
            plan.coinbase.push(symbol.clone());
        } else {
            plan.unrouted.push(symbol.clone());
        }
    }
    plan
}

/// The venue the tape streams `symbol` from, if the universe lists it.
///
/// Mirrors [`plan`]'s precedence (Kraken, then Hyperliquid, then Coinbase) so a
/// chart pinned to a symbol reads the same venue the tape quotes it from.
#[must_use]
pub fn venue_for(symbol: &str) -> Option<ProviderId> {
    let entry = UNIVERSE.iter().find(|entry| entry.symbol == symbol)?;
    if entry.kraken.is_some() {
        Some(ProviderId::Kraken)
    } else if entry.hyperliquid.is_some() {
        Some(ProviderId::Hyperliquid)
    } else if entry.coinbase.is_some() {
        Some(ProviderId::Coinbase)
    } else {
        None
    }
}

/// Routes every symbol in the compiled universe.
#[must_use]
pub fn universe_plan() -> TapePlan {
    let symbols: Vec<String> = UNIVERSE
        .iter()
        .map(|entry| entry.symbol.to_owned())
        .collect();
    plan(&symbols)
}

/// Runs the tape until `shutdown` or until the consumer drops the sink.
///
/// Each venue runs as its own task and reconnects on its own; one venue failing
/// does not stop the others. Errors are logged with the venue attached and the
/// task ends, so a permanently broken adapter does not spin.
///
/// # Errors
///
/// Returns [`DataError::InvalidRequest`] when the plan asks a venue for a symbol
/// it cannot map, and [`DataError::Shutdown`] when `shutdown` is already set.
pub async fn run(
    plan: TapePlan,
    sink: mpsc::Sender<MarketEvent>,
    shutdown: watch::Receiver<bool>,
) -> Result<(), DataError> {
    if *shutdown.borrow() {
        return Err(DataError::Shutdown);
    }
    if plan.is_empty() {
        return Ok(());
    }

    let mut tasks: JoinSet<(ProviderId, Result<(), DataError>)> = JoinSet::new();

    if !plan.kraken.is_empty() {
        let ws = KrakenWs::new().with_channels(KrakenChannels::empty().with(KrakenChannel::Ticker));
        let symbols = plan.kraken.clone();
        let sink = sink.clone();
        let shutdown = shutdown.clone();
        tasks.spawn(async move {
            let result = ws.subscribe(&symbols, sink, shutdown).await;
            (ProviderId::Kraken, result)
        });
    }
    if !plan.hyperliquid.is_empty() {
        let ws = HyperliquidWs::new()
            .with_channels(HyperliquidChannels::empty().with(HyperliquidChannel::AllMids));
        let symbols = plan.hyperliquid.clone();
        let sink = sink.clone();
        let shutdown = shutdown.clone();
        tasks.spawn(async move {
            let result = ws.subscribe(&symbols, sink, shutdown).await;
            (ProviderId::Hyperliquid, result)
        });
    }
    if !plan.coinbase.is_empty() {
        let ws = CoinbaseWs::new();
        let symbols = plan.coinbase.clone();
        let sink = sink.clone();
        let shutdown = shutdown.clone();
        tasks.spawn(async move {
            let result = ws.subscribe(&symbols, sink, shutdown).await;
            (ProviderId::Coinbase, result)
        });
    }
    drop(sink);

    info!(
        kraken = plan.kraken.len(),
        hyperliquid = plan.hyperliquid.len(),
        coinbase = plan.coinbase.len(),
        unrouted = plan.unrouted.len(),
        "public tape started"
    );

    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((venue, Ok(()))) => info!(?venue, "tape venue finished"),
            Ok((venue, Err(error))) => warn!(?venue, %error, "tape venue stopped"),
            Err(error) => warn!(%error, "tape task panicked"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_universe_symbol_is_routed_exactly_once() {
        let plan = universe_plan();
        assert!(plan.unrouted.is_empty(), "unrouted: {:?}", plan.unrouted);
        assert_eq!(plan.routable(), UNIVERSE.len());

        let mut seen = BTreeSet::new();
        for symbol in plan
            .kraken
            .iter()
            .chain(&plan.hyperliquid)
            .chain(&plan.coinbase)
        {
            assert!(seen.insert(symbol.clone()), "{symbol} routed twice");
        }
    }

    #[test]
    fn routing_prefers_kraken_then_hyperliquid_then_coinbase() {
        // BTC/USD is on all three venues: Kraken must win.
        let plan = super::plan(&["BTC/USD".to_owned()]);
        assert_eq!(plan.kraken, ["BTC/USD"]);
        assert!(plan.hyperliquid.is_empty());
        assert!(plan.coinbase.is_empty());
    }

    #[test]
    fn a_coinbase_only_symbol_routes_to_coinbase() {
        let plan = super::plan(&["AMP/USD".to_owned()]);
        assert_eq!(plan.coinbase, ["AMP/USD"]);
        assert!(plan.kraken.is_empty());
        assert!(plan.hyperliquid.is_empty());
    }

    #[test]
    fn an_unknown_symbol_is_reported_not_dropped() {
        let plan = super::plan(&["XAU/USD".to_owned()]);
        assert_eq!(plan.unrouted, ["XAU/USD"]);
        assert!(plan.is_empty());
    }

    #[test]
    fn the_plan_matches_venue_table_membership() {
        let plan = universe_plan();
        for symbol in &plan.kraken {
            let entry = UNIVERSE
                .iter()
                .find(|entry| entry.symbol == symbol.as_str())
                .unwrap();
            assert!(entry.kraken.is_some(), "{symbol} has no Kraken pair");
        }
        for symbol in &plan.hyperliquid {
            let entry = UNIVERSE
                .iter()
                .find(|entry| entry.symbol == symbol.as_str())
                .unwrap();
            assert!(
                entry.hyperliquid.is_some(),
                "{symbol} has no Hyperliquid coin"
            );
        }
        for symbol in &plan.coinbase {
            let entry = UNIVERSE
                .iter()
                .find(|entry| entry.symbol == symbol.as_str())
                .unwrap();
            assert!(entry.coinbase.is_some(), "{symbol} has no Coinbase product");
        }
    }
}
