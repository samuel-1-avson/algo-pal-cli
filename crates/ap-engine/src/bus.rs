//! Fan-out of [`EngineEvent`]s to readers (D-077).
//!
//! The bus is a notification path, not a ledger. It never blocks a publisher,
//! it never grows without bound, and a subscriber that falls behind is told so:
//! [`broadcast::error::TryRecvError::Lagged`] means "you missed `n` events, go
//! rebuild from the store". The store stays the single source of truth
//! (golden rule 6), so a stuck TUI can never become a second, divergent ledger.

use std::sync::Arc;

use tokio::sync::broadcast;

use crate::event::EngineEvent;

/// Number of events buffered per subscriber by default.
///
/// One thousand events covers a full bar across a dozen instruments with room
/// for a slow renderer; a reader that needs more than that is behind by
/// minutes and should reload from the store anyway.
pub const DEFAULT_CAPACITY: usize = 1_024;

/// Broadcast fan-out for engine events.
///
/// Cloning a bus shares one channel; every clone's subscribers see the same
/// events.
#[derive(Debug, Clone)]
pub struct EventBus {
    sender: broadcast::Sender<Arc<EngineEvent>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    /// Creates a bus with [`DEFAULT_CAPACITY`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CAPACITY)
    }

    /// Creates a bus that buffers `capacity` events per subscriber.
    ///
    /// A capacity of zero is raised to one, because a zero-capacity broadcast
    /// channel cannot be constructed; one event of lag is still reported as a
    /// lag rather than silently lost.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        let (sender, _receiver) = broadcast::channel(capacity.max(1));
        Self { sender }
    }

    /// Registers a reader.
    ///
    /// The reader sees every event published after this call, and never
    /// anything before it; history comes from the store.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<EngineEvent>> {
        self.sender.subscribe()
    }

    /// Publishes an event and returns how many readers accepted it.
    ///
    /// Returns `0` when nobody is subscribed. This is a success: the bus has
    /// no backlog, and a reader that arrives later reads the store instead.
    #[must_use]
    pub fn publish(&self, event: EngineEvent) -> usize {
        self.sender.send(Arc::new(event)).unwrap_or(0)
    }

    /// Number of live subscribers.
    #[must_use]
    pub fn subscribers(&self) -> usize {
        self.sender.receiver_count()
    }
}

#[cfg(test)]
mod tests {
    use ap_core::BotId;
    use ap_core::enums::Timeframe;
    use ap_strategy::{StrategyId, StrategySignal};
    use jiff::Timestamp;

    use super::*;
    use crate::event::BotDecision;

    fn decision(index: i64) -> Result<EngineEvent, Box<dyn std::error::Error>> {
        Ok(EngineEvent::BotDecision(BotDecision {
            bot: BotId::from_parts(1, 7)?,
            strategy: StrategyId::from_str("ema_crossover")?,
            symbol: "BTC/USD".to_owned(),
            timeframe: Timeframe::M5,
            bar_time: Timestamp::from_millisecond(1_767_225_600_000 + index)?,
            signal: StrategySignal::Hold,
            close: "50000".parse()?,
            atr: None,
        }))
    }

    use std::str::FromStr;

    #[test]
    fn publishing_without_readers_is_a_success() -> Result<(), Box<dyn std::error::Error>> {
        let bus = EventBus::new();
        assert_eq!(bus.subscribers(), 0);
        assert_eq!(bus.publish(decision(0)?), 0);
        Ok(())
    }

    #[test]
    fn every_subscriber_receives_the_event() -> Result<(), Box<dyn std::error::Error>> {
        let bus = EventBus::new();
        let mut first = bus.subscribe();
        let mut second = bus.subscribe();
        assert_eq!(bus.subscribers(), 2);

        let event = decision(1)?;
        assert_eq!(bus.publish(event.clone()), 2);

        let seen = first.try_recv()?;
        assert_eq!(*seen, event);
        let seen = second.try_recv()?;
        assert_eq!(*seen, event);
        Ok(())
    }

    #[test]
    fn a_reader_that_falls_behind_is_told_how_much_it_missed()
    -> Result<(), Box<dyn std::error::Error>> {
        let bus = EventBus::with_capacity(2);
        let mut reader = bus.subscribe();
        for index in 0..4 {
            assert_eq!(bus.publish(decision(index)?), 1);
        }
        // Two events fit; two were dropped, and the reader must resync.
        assert!(matches!(
            reader.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(2))
        ));
        // The newest two survive.
        assert!(matches!(*reader.try_recv()?, EngineEvent::BotDecision(_)));
        assert!(matches!(*reader.try_recv()?, EngineEvent::BotDecision(_)));
        assert!(matches!(
            reader.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        Ok(())
    }

    #[test]
    fn a_late_reader_starts_at_the_next_event() -> Result<(), Box<dyn std::error::Error>> {
        let bus = EventBus::new();
        assert_eq!(bus.publish(decision(0)?), 0);
        let mut late = bus.subscribe();
        assert!(matches!(
            late.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        let next = decision(1)?;
        assert_eq!(bus.publish(next.clone()), 1);
        assert_eq!(*late.try_recv()?, next);
        Ok(())
    }
}
