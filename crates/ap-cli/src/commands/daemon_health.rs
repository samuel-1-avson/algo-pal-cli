//! What a running daemon knows about itself, and what it writes to its log.
//!
//! The pump runs four times a second, so a fault that only lived in the latest
//! tick's result was gone before an operator could ask for it (AP-011). A fault
//! is therefore kept until a newer one replaces it, next to a count and the
//! instant it happened, and [`Health::failing`] says whether it is still
//! current.
//!
//! The same rule keeps the log readable: a fault is written when it starts,
//! when its text changes and when it clears, not four times a second.

use jiff::Timestamp;

/// The last thing that went wrong, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Fault {
    /// What failed, in the words the caller used.
    pub(super) message: String,
    /// When it was reported.
    pub(super) at: Timestamp,
}

/// Counters and faults the health reply reports.
#[derive(Debug, Default)]
pub(super) struct Health {
    /// Ticks since the daemon started.
    pub(super) pumps: u64,
    /// Venue events since the daemon started.
    pub(super) events: u64,
    /// Faults since the daemon started.
    pub(super) faults: u64,
    /// The most recent fault; it stays after the daemon recovers.
    pub(super) last_fault: Option<Fault>,
    /// Whether the latest tick failed.
    pub(super) failing: bool,
    /// Last thing the market feed said about itself, for `daemon status`.
    pub(super) feed: Option<String>,
    /// Why the feed was last down, until it is live again.
    pub(super) feed_problem: Option<String>,
    /// Which running bots lack bars from before they started or from a gap since,
    /// and why, for as long as they do.
    pub(super) history: Option<String>,
    /// Why the bot list on disk is not the one the daemon runs, for as long as it
    /// is not.
    pub(super) unsaved: Option<String>,
    /// Why price alerts do not work as they should, for as long as they do not.
    pub(super) price_alerts: Option<String>,
    /// When the pump last completed a tick, the daemon's own liveness stamp.
    pub(super) last_tick_at: Option<Timestamp>,
}

impl Health {
    /// Records one fault and logs it when it is news.
    pub(super) fn fault(&mut self, message: impl Into<String>, at: Timestamp) {
        let message = message.into();
        self.faults = self.faults.saturating_add(1);
        let repeated = self.failing
            && self
                .last_fault
                .as_ref()
                .is_some_and(|last| last.message == message);
        if !repeated {
            tracing::error!(fault = %message, "daemon fault");
        }
        self.last_fault = Some(Fault { message, at });
    }

    /// Records the outcome of one tick: its venue events and its fault, if any.
    pub(super) fn tick(&mut self, events: usize, fault: Option<String>, at: Timestamp) {
        self.pumps = self.pumps.saturating_add(1);
        self.last_tick_at = Some(at);
        self.events = self
            .events
            .saturating_add(u64::try_from(events).unwrap_or(u64::MAX));
        if let Some(message) = fault {
            self.fault(message, at);
            self.failing = true;
        } else {
            if self.failing {
                tracing::info!(faults = self.faults, "daemon recovered");
            }
            self.failing = false;
        }
    }

    /// Records what the market feed said about itself.
    pub(super) fn feed(&mut self, text: String) {
        if text.starts_with("live") {
            self.feed_problem = None;
        } else if text.starts_with("down") {
            self.feed_problem = Some(text.clone());
        }
        if self.feed.as_ref() != Some(&text) {
            if text.starts_with("down") {
                tracing::warn!(feed = %text, "market feed");
            } else {
                tracing::info!(feed = %text, "market feed");
            }
        }
        self.feed = Some(text);
    }

    /// Records whether the bars the bots lack could be loaded, and logs a change.
    ///
    /// This is not a fault of a tick: the next good tick would call it recovered
    /// while the bots still go without.
    pub(super) fn history(&mut self, problem: Option<String>) {
        if self.history != problem {
            if let Some(reason) = &problem {
                tracing::error!(%reason, "bot history");
            } else {
                tracing::info!("bot history recovered");
            }
        }
        self.history = problem;
    }

    /// Records whether the bot list could be saved, and logs a change.
    ///
    /// Like the history this is not a fault of a tick: the bots trade, or stand
    /// still, as they should.
    pub(super) fn unsaved(&mut self, problem: Option<String>) {
        if self.unsaved != problem {
            if let Some(reason) = &problem {
                tracing::error!(%reason, "bot list");
            } else {
                tracing::info!("bot list saved again");
            }
        }
        self.unsaved = problem;
    }

    /// Records whether price alerts work, and logs a change. The bots do not depend
    /// on them.
    pub(super) fn price_alerts(&mut self, problem: Option<&str>) {
        if self.price_alerts.as_deref() != problem {
            if let Some(reason) = problem {
                tracing::warn!(%reason, "price alerts");
            } else {
                tracing::info!("price alerts work again");
            }
            self.price_alerts = problem.map(str::to_owned);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{Health, Timestamp};

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    #[test]
    fn a_good_tick_clears_the_state_but_not_the_evidence() {
        let mut health = Health::default();
        health.tick(0, Some("the store is locked".to_owned()), at(1));
        assert!(health.failing);
        health.tick(2, None, at(2));

        assert!(!health.failing);
        assert_eq!((health.pumps, health.events, health.faults), (2, 2, 1));
        let fault = health.last_fault.unwrap();
        assert_eq!(fault.message, "the store is locked");
        assert_eq!(fault.at, at(1));
    }

    #[test]
    fn a_fault_outside_a_tick_does_not_claim_the_pump_is_failing() {
        let mut health = Health::default();
        health.fault("a bar could not be marked", at(1));
        assert!(!health.failing);
        assert_eq!(health.faults, 1);
    }
}
