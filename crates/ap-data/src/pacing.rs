//! Shared request pacing and HTTP 429 retry for the venue REST adapters.
//!
//! Hyperliquid, Kraken, and Coinbase all rate-limit public requests per IP and
//! answer `429 Too Many Requests` when a burst or a backfill walks past the
//! budget. A [`Pacer`] gives each adapter two protections:
//!
//! - **Token bucket:** a burst of `burst` requests may leave immediately, after
//!   which one request is released every `interval` (the venue's sustained
//!   public rate). Every attempt, including a retry, takes a token.
//! - **HTTP 429 retry with backoff:** a `429` response is retried at most
//!   `retries` times. The wait is the server's `Retry-After` (delta-seconds,
//!   clamped to `backoff_cap`) when the header is present and parseable, and
//!   otherwise exponential backoff `backoff_base * 2^retry`, clamped to
//!   `backoff_cap`. Each scheduled retry emits `data.http_429_retry`.
//!
//! After the retries are spent the final `429` response is returned unchanged,
//! so the adapter's own status handling produces the usual bounded venue error.
//! A `Retry-After` HTTP-date is not interpreted (only delta-seconds), and the
//! wait it would imply is replaced by the backoff schedule: failing toward a
//! conservative retry is preferable to parsing dates in the hot path.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{RequestBuilder, Response, StatusCode};
use tokio::sync::Mutex;
use tokio::time::Instant;

/// Process-wide count of `429 Too Many Requests` responses seen by every [`Pacer`].
///
/// Cumulative for the life of the process and never reset; `algopal doctor` and
/// `daemon health` report it so operators can see rate limiting before it turns
/// into a data gap.
static HTTP_429_RESPONSES: AtomicU64 = AtomicU64::new(0);

/// Number of HTTP 429 responses observed by any [`Pacer`] in this process.
#[must_use]
pub fn http_429_count() -> u64 {
    HTTP_429_RESPONSES.load(Ordering::Relaxed)
}

/// Retries of a `429` response after the first attempt, unless a policy says otherwise.
pub const DEFAULT_RETRIES: u32 = 3;

/// First exponential backoff step when a `429` carries no usable `Retry-After`.
pub const DEFAULT_BACKOFF_BASE: Duration = Duration::from_millis(250);

/// Upper bound on one `429` wait, whether from `Retry-After` or backoff.
pub const DEFAULT_BACKOFF_CAP: Duration = Duration::from_secs(30);

/// Pacing and `429` retry policy for one venue REST adapter.
///
/// All fields are public so a test (or a future config knob) can tighten them
/// without a new constructor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RatePolicy {
    /// Requests that may leave back-to-back before the bucket needs a refill.
    pub burst: u32,
    /// Time per refilled token: the sustained request interval.
    pub interval: Duration,
    /// Retries of a `429` response after the first attempt (`0` disables retry).
    pub retries: u32,
    /// First exponential backoff step when no `Retry-After` header is usable.
    pub backoff_base: Duration,
    /// Ceiling for both the backoff schedule and a server `Retry-After` wait.
    pub backoff_cap: Duration,
}

impl RatePolicy {
    /// A policy with the default retry schedule and the given burst and interval.
    #[must_use]
    pub const fn new(burst: u32, interval: Duration) -> Self {
        Self {
            burst,
            interval,
            retries: DEFAULT_RETRIES,
            backoff_base: DEFAULT_BACKOFF_BASE,
            backoff_cap: DEFAULT_BACKOFF_CAP,
        }
    }

    /// Replaces the retry count and backoff schedule.
    #[must_use]
    pub const fn with_retry(
        mut self,
        retries: u32,
        backoff_base: Duration,
        backoff_cap: Duration,
    ) -> Self {
        self.retries = retries;
        self.backoff_base = backoff_base;
        self.backoff_cap = backoff_cap;
        self
    }

    /// Exponential backoff before retry `retry` (0-based, capped at `backoff_cap`).
    #[must_use]
    pub fn backoff(&self, retry: u32) -> Duration {
        let factor = 1_u32.checked_shl(retry).unwrap_or(u32::MAX);
        self.backoff_base
            .saturating_mul(factor)
            .min(self.backoff_cap)
    }
}

/// Parses a `Retry-After` delta-seconds header into a wait duration.
///
/// Only non-negative integer seconds are accepted. An HTTP-date, a negative
/// number, a fraction, or any other text returns `None` so the caller falls
/// back to its exponential schedule instead of guessing.
#[must_use]
pub fn retry_after_delay(headers: &HeaderMap) -> Option<Duration> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?;
    let seconds: u64 = raw.trim().parse().ok()?;
    Some(Duration::from_secs(seconds))
}

/// Token-bucket pace and `429` retry state for one adapter instance.
///
/// The pacer is shared behind `&self` (the mutex only guards the bucket
/// arithmetic and is never held across an await point other than its own
/// acquisition), so concurrent requests on one adapter draw from the same
/// budget.
#[derive(Debug)]
pub struct Pacer {
    /// Venue name carried on the `data.http_429_retry` event.
    service: &'static str,
    /// The pacing and retry policy.
    policy: RatePolicy,
    /// The request budget.
    bucket: Mutex<Bucket>,
}

impl Pacer {
    /// Creates a full bucket for `policy`; the first `burst` requests are free.
    #[must_use]
    pub fn new(service: &'static str, policy: RatePolicy) -> Self {
        Self {
            service,
            policy,
            bucket: Mutex::new(Bucket::new(policy.burst, policy.interval)),
        }
    }

    /// The policy this pacer was built with.
    #[must_use]
    pub const fn policy(&self) -> RatePolicy {
        self.policy
    }

    /// The venue name carried on retry events.
    #[must_use]
    pub const fn service(&self) -> &'static str {
        self.service
    }

    /// Waits until the bucket releases one token.
    ///
    /// A zero burst or zero interval disables pacing and returns immediately.
    pub async fn acquire(&self) {
        if self.policy.burst == 0 || self.policy.interval.is_zero() {
            return;
        }
        loop {
            let wait = {
                let mut bucket = self.bucket.lock().await;
                match bucket.try_take(Instant::now()) {
                    Ok(()) => return,
                    Err(wait) => wait,
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    /// Sends one request, pacing every attempt and retrying HTTP 429 responses.
    ///
    /// `build` is invoked once per attempt because a [`RequestBuilder`] is
    /// consumed by `send()`. Every response other than a retryable `429` is
    /// returned to the caller unchanged; transport errors surface immediately.
    ///
    /// # Errors
    ///
    /// Returns the `reqwest` error of the attempt that failed to complete.
    pub async fn send<F>(&self, build: F) -> Result<Response, reqwest::Error>
    where
        F: Fn() -> RequestBuilder,
    {
        let mut retries_done: u32 = 0;
        loop {
            self.acquire().await;
            let response = build().send().await?;
            if response.status() == StatusCode::TOO_MANY_REQUESTS {
                HTTP_429_RESPONSES.fetch_add(1, Ordering::Relaxed);
            }
            if response.status() != StatusCode::TOO_MANY_REQUESTS
                || retries_done >= self.policy.retries
            {
                return Ok(response);
            }
            let retry_after = retry_after_delay(response.headers());
            let delay = match retry_after {
                Some(server) => server.min(self.policy.backoff_cap),
                None => self.policy.backoff(retries_done),
            };
            retries_done = retries_done.saturating_add(1);
            let delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
            tracing::warn!(
                event = "data.http_429_retry",
                service = self.service,
                attempt = retries_done,
                delay_ms,
                retry_after = retry_after.is_some(),
                "data.http_429_retry"
            );
            tokio::time::sleep(delay).await;
        }
    }
}

/// A refillable request budget: `capacity` tokens, one more every `interval`.
#[derive(Debug)]
struct Bucket {
    /// Maximum tokens, as a float so fractional refills accumulate.
    capacity: f64,
    /// Time per token.
    interval: Duration,
    /// Tokens currently available.
    tokens: f64,
    /// When `tokens` was last brought up to date.
    last: Instant,
}

impl Bucket {
    /// A full bucket starting now.
    fn new(capacity: u32, interval: Duration) -> Self {
        let capacity = f64::from(capacity.max(1));
        Self {
            capacity,
            interval,
            tokens: capacity,
            last: Instant::now(),
        }
    }

    /// Adds the tokens earned since `last`, never above `capacity`.
    fn refill(&mut self, now: Instant) {
        if self.interval.is_zero() {
            self.tokens = self.capacity;
            self.last = now;
            return;
        }
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        if elapsed > 0.0 {
            let rate = 1.0 / self.interval.as_secs_f64();
            self.tokens = (self.tokens + elapsed * rate).min(self.capacity);
            self.last = now;
        }
    }

    /// Takes one token, or reports how long until the next one is available.
    fn try_take(&mut self, now: Instant) -> Result<(), Duration> {
        self.refill(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            Ok(())
        } else {
            let deficit = (1.0 - self.tokens).max(0.0);
            let wait = Duration::from_secs_f64(deficit * self.interval.as_secs_f64());
            // Never hand a zero-duration sleep back to the caller's spin loop.
            Err(wait.max(Duration::from_millis(1)))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};

    use super::*;

    fn headers_with(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_str(value).expect("test header value is valid"),
        );
        headers
    }

    #[test]
    fn rate_limit_429_retry_after_parses_only_delta_seconds() {
        assert_eq!(
            retry_after_delay(&headers_with("2")),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            retry_after_delay(&headers_with(" 3 ")),
            Some(Duration::from_secs(3))
        );
        assert_eq!(retry_after_delay(&headers_with("0")), Some(Duration::ZERO));
        assert_eq!(retry_after_delay(&headers_with("-1")), None);
        assert_eq!(retry_after_delay(&headers_with("1.5")), None);
        assert_eq!(retry_after_delay(&headers_with("soon")), None);
        assert_eq!(
            retry_after_delay(&headers_with("Wed, 21 Oct 2015 07:28:00 GMT")),
            None
        );
        assert_eq!(retry_after_delay(&HeaderMap::new()), None);
    }

    #[test]
    fn rate_limit_429_backoff_doubles_from_the_base_and_caps() {
        let policy = RatePolicy::new(1, Duration::from_millis(10)).with_retry(
            4,
            Duration::from_millis(25),
            Duration::from_millis(70),
        );
        assert_eq!(policy.backoff(0), Duration::from_millis(25));
        assert_eq!(policy.backoff(1), Duration::from_millis(50));
        assert_eq!(policy.backoff(2), Duration::from_millis(70));
        assert_eq!(policy.backoff(3), Duration::from_millis(70));
        assert_eq!(policy.backoff(64), Duration::from_millis(70));
    }

    #[test]
    fn rate_limit_429_bucket_allows_the_burst_then_waits_for_refill() {
        let start = Instant::now();
        // A literal keeps `last` exactly at `start` (the constructor reads the
        // clock, which would shave a few nanoseconds off the first refill).
        let mut bucket = Bucket {
            capacity: 2.0,
            interval: Duration::from_millis(100),
            tokens: 2.0,
            last: start,
        };

        assert!(bucket.try_take(start).is_ok());
        assert!(bucket.try_take(start).is_ok());
        let wait = bucket.try_take(start).expect_err("the burst is spent");
        assert!(
            wait >= Duration::from_millis(90) && wait <= Duration::from_millis(100),
            "the wait should be the full interval, got {wait:?}"
        );

        // After 100 ms one token has refilled; taking it leaves the bucket empty.
        assert!(bucket.try_take(start + Duration::from_millis(100)).is_ok());
        let wait = bucket
            .try_take(start + Duration::from_millis(150))
            .expect_err("only half a token has refilled");
        assert!(
            wait >= Duration::from_millis(40) && wait <= Duration::from_millis(50),
            "the wait should be the remaining half interval, got {wait:?}"
        );

        // A long idle period never bankrolls more than the burst capacity.
        let later = start + Duration::from_secs(60);
        assert!(bucket.try_take(later).is_ok());
        assert!(bucket.try_take(later).is_ok());
        assert!(bucket.try_take(later).is_err());
    }

    #[tokio::test]
    async fn rate_limit_429_zero_interval_never_waits() {
        let pacer = Pacer::new("test", RatePolicy::new(1, Duration::ZERO));
        let started = Instant::now();
        for _ in 0..5 {
            pacer.acquire().await;
        }
        assert!(started.elapsed() < Duration::from_millis(50));
    }

    #[tokio::test]
    async fn rate_limit_429_zero_burst_never_waits() {
        let pacer = Pacer::new("test", RatePolicy::new(0, Duration::from_secs(3600)));
        let started = Instant::now();
        for _ in 0..5 {
            pacer.acquire().await;
        }
        assert!(started.elapsed() < Duration::from_millis(50));
    }
}
