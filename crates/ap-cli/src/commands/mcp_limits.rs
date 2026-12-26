//! Per-client rate and concurrency limits for MCP hosts in the daemon (Plan §9.4,
//! `M-03`).
//!
//! A lightweight T0 read costs one token of the light bucket (60 a minute, burst 15).
//! A heavy T0 job (backtest, walk-forward, CPCV, reality check) costs one token of
//! the heavy bucket (10 a minute, burst 2) and one of the two heavy slots of its
//! client. The other clients have buckets and slots of their own.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use ap_api::limit::{
    HEAVY_BURST, HEAVY_CONCURRENT, HEAVY_PER_MINUTE, LIGHT_BURST, LIGHT_PER_MINUTE, TokenBucket,
};
use ap_api::{
    METHOD_RESEARCH_BACKTEST, METHOD_RESEARCH_CPCV, METHOD_RESEARCH_REALITY_CHECK,
    METHOD_RESEARCH_WALK_FORWARD, McpName,
};

/// A refused heavy job because both heavy slots of the client are busy asks for
/// this long: the daemon cannot know when a running job will end.
const BUSY_RETRY_MS: u64 = 1_000;

/// How heavy a request is for the limits of one client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Every read that is not heavy compute.
    Light,
    /// Backtest, walk-forward, CPCV and reality check.
    Heavy,
}

impl Class {
    /// The class of a daemon method.
    #[must_use]
    pub fn of(method: &str) -> Self {
        match method {
            METHOD_RESEARCH_BACKTEST
            | METHOD_RESEARCH_WALK_FORWARD
            | METHOD_RESEARCH_CPCV
            | METHOD_RESEARCH_REALITY_CHECK => Self::Heavy,
            _ => Self::Light,
        }
    }
}

/// The buckets and running heavy jobs of one client.
#[derive(Debug)]
struct ClientLimits {
    light: TokenBucket,
    heavy: TokenBucket,
    heavy_running: u32,
}

impl ClientLimits {
    fn new(now: Instant) -> Self {
        Self {
            light: TokenBucket::new(LIGHT_PER_MINUTE, LIGHT_BURST, now),
            heavy: TokenBucket::new(HEAVY_PER_MINUTE, HEAVY_BURST, now),
            heavy_running: 0,
        }
    }
}

/// The limits of every MCP client that has called the daemon.
#[derive(Debug, Default)]
pub struct McpLimiter {
    clients: Mutex<HashMap<McpName, ClientLimits>>,
}

/// A running heavy job. Dropping it frees its slot.
#[derive(Debug)]
pub struct HeavyJob<'a> {
    limiter: &'a McpLimiter,
    client: McpName,
}

impl Drop for HeavyJob<'_> {
    fn drop(&mut self) {
        let mut clients = self
            .limiter
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(limits) = clients.get_mut(&self.client) {
            limits.heavy_running = limits.heavy_running.saturating_sub(1);
        }
    }
}

impl McpLimiter {
    /// No client has called yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes one request of `client` in `class`, or says how many milliseconds the
    /// daemon asks it to wait.
    ///
    /// A heavy job returns a [`HeavyJob`] that the caller keeps until the job ends.
    pub fn acquire(&self, client: McpName, class: Class) -> Result<Option<HeavyJob<'_>>, u64> {
        let now = Instant::now();
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let limits = clients
            .entry(client)
            .or_insert_with(|| ClientLimits::new(now));
        match class {
            Class::Light => limits.light.try_take(now).map(|()| None),
            Class::Heavy => {
                if limits.heavy_running >= HEAVY_CONCURRENT {
                    return Err(BUSY_RETRY_MS);
                }
                limits.heavy.try_take(now)?;
                limits.heavy_running += 1;
                Ok(Some(HeavyJob {
                    limiter: self,
                    client,
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use ap_api::limit::LIGHT_BURST;

    use super::{Class, McpLimiter};
    use crate::commands::mcp_limits::McpName;

    fn name(text: &str) -> McpName {
        text.parse().unwrap()
    }

    #[test]
    fn rate_limit_each_client_has_its_own_light_bucket() {
        let limiter = McpLimiter::new();
        let hermes = name("hermes");
        for _ in 0..LIGHT_BURST {
            assert!(limiter.acquire(hermes, Class::Light).unwrap().is_none());
        }
        let refused = limiter.acquire(hermes, Class::Light).unwrap_err();
        assert!((900..=1_000).contains(&refused), "{refused}");
        // Another client is not affected by what hermes used.
        assert!(
            limiter
                .acquire(name("claude-code"), Class::Light)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rate_limit_heavy_jobs_burst_and_free_their_slots() {
        let limiter = McpLimiter::new();
        let hermes = name("hermes");
        let first = limiter
            .acquire(hermes, Class::Heavy)
            .unwrap()
            .expect("a heavy job");
        let second = limiter
            .acquire(hermes, Class::Heavy)
            .unwrap()
            .expect("a second heavy job");
        // Both heavy slots of hermes are busy.
        assert_eq!(limiter.acquire(hermes, Class::Heavy).unwrap_err(), 1_000);
        // Another client has slots of its own.
        let other = limiter
            .acquire(name("claude-code"), Class::Heavy)
            .unwrap()
            .expect("a heavy job of another client");
        drop(other);

        drop(first);
        drop(second);
        let clients = limiter.clients.lock().unwrap();
        assert_eq!(clients[&hermes].heavy_running, 0);
        assert_eq!(clients[&name("claude-code")].heavy_running, 0);
    }

    #[test]
    fn rate_limit_heavy_and_light_do_not_share_a_bucket() {
        let limiter = McpLimiter::new();
        let hermes = name("hermes");
        let _first = limiter.acquire(hermes, Class::Heavy).unwrap();
        let _second = limiter.acquire(hermes, Class::Heavy).unwrap();
        for _ in 0..LIGHT_BURST {
            assert!(limiter.acquire(hermes, Class::Light).unwrap().is_none());
        }
    }

    #[test]
    fn only_heavy_compute_methods_are_heavy() {
        for method in [
            "research.backtest",
            "research.walk_forward",
            "research.cpcv",
            "research.reality_check",
        ] {
            assert_eq!(Class::of(method), Class::Heavy, "{method}");
        }
        for method in [
            "system.health",
            "market.quote",
            "market.candles",
            "risk.status",
            "account.positions",
            "audit.query",
            "kill.set",
        ] {
            assert_eq!(Class::of(method), Class::Light, "{method}");
        }
    }
}
