//! Lock-free process metrics for ledger operations (`T-03a`).
//!
//! The append histogram is intentionally bounded and allocation-free: every
//! append records elapsed microseconds into fixed buckets using atomics, so it
//! stays `O(1)` as the log grows (`AP-022`). Governance jobs serialize the
//! snapshot, and daemons can log it under the `store.append_ms` metric name.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Upper bounds of the finite latency buckets, in microseconds.
pub const APPEND_BUCKETS_US: [u64; 9] = [
    500, 1_000, 2_000, 5_000, 10_000, 20_000, 50_000, 100_000, 500_000,
];

struct AppendCounters {
    buckets: [AtomicU64; 9],
    overflow: AtomicU64,
    count: AtomicU64,
    sum_us: AtomicU64,
    max_us: AtomicU64,
}

static APPEND_COUNTERS: AppendCounters = AppendCounters {
    buckets: [
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
        AtomicU64::new(0),
    ],
    overflow: AtomicU64::new(0),
    count: AtomicU64::new(0),
    sum_us: AtomicU64::new(0),
    max_us: AtomicU64::new(0),
};

/// One cumulative bucket of the append-latency histogram.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppendBucket {
    /// Inclusive upper bound in milliseconds.
    pub le_ms: f64,
    /// Append count in this bucket.
    pub count: u64,
}

/// Cumulative snapshot of the `store.append_ms` histogram.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppendMetrics {
    /// Total appends observed since process start.
    pub count: u64,
    /// Sum of append latencies in milliseconds.
    pub sum_ms: f64,
    /// Maximum append latency in milliseconds.
    pub max_ms: f64,
    /// Upper bound of the bucket containing the 95th percentile.
    pub p95_upper_ms: f64,
    /// Finite histogram buckets plus an overflow bucket (`leMs: null` is not
    /// used; the overflow bucket reports `leMs` as `maxMs` with `overflow:
    /// true`).
    pub buckets: Vec<AppendBucket>,
    /// Count beyond the last finite bucket.
    pub overflow: u64,
}

/// Record one completed append. Public so the OMS can time appends that
/// include transaction overhead around [`crate::EventStore::append`].
pub fn record_append(elapsed: Duration) {
    let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
    APPEND_COUNTERS.count.fetch_add(1, Ordering::Relaxed);
    APPEND_COUNTERS.sum_us.fetch_add(micros, Ordering::Relaxed);
    APPEND_COUNTERS.max_us.fetch_max(micros, Ordering::Relaxed);
    if let Some((index, _)) = APPEND_BUCKETS_US
        .iter()
        .enumerate()
        .find(|(_, bound)| micros <= **bound)
    {
        APPEND_COUNTERS.buckets[index].fetch_add(1, Ordering::Relaxed);
    } else {
        APPEND_COUNTERS.overflow.fetch_add(1, Ordering::Relaxed);
    }
}

fn micros_to_ms(micros: u64) -> f64 {
    f64::from(u32::try_from(micros).unwrap_or(u32::MAX)) / 1_000.0
}

/// Read the cumulative append histogram without resetting it.
#[must_use]
pub fn append_metrics() -> AppendMetrics {
    let count = APPEND_COUNTERS.count.load(Ordering::Relaxed);
    let sum_us = APPEND_COUNTERS.sum_us.load(Ordering::Relaxed);
    let max_us = APPEND_COUNTERS.max_us.load(Ordering::Relaxed);
    let mut buckets = Vec::with_capacity(APPEND_BUCKETS_US.len());
    let mut cumulative = 0u64;
    let target = count.saturating_mul(95).div_ceil(100);
    let mut p95_upper_us = max_us;
    let mut found = false;
    for (index, bound_us) in APPEND_BUCKETS_US.iter().enumerate() {
        let bucket_count = APPEND_COUNTERS.buckets[index].load(Ordering::Relaxed);
        cumulative = cumulative.saturating_add(bucket_count);
        buckets.push(AppendBucket {
            le_ms: micros_to_ms(*bound_us),
            count: bucket_count,
        });
        if !found && target > 0 && cumulative >= target {
            p95_upper_us = max_us.min(*bound_us);
            found = true;
        }
    }
    if !found {
        p95_upper_us = max_us;
    }
    let overflow = APPEND_COUNTERS.overflow.load(Ordering::Relaxed);
    AppendMetrics {
        count,
        sum_ms: micros_to_ms(sum_us),
        max_ms: micros_to_ms(max_us),
        p95_upper_ms: micros_to_ms(p95_upper_us),
        buckets,
        overflow,
    }
}

/// Reset all counters. Only tests should call this; production daemons keep
/// cumulative numbers for the process lifetime.
pub fn reset_append_metrics() {
    for bucket in &APPEND_COUNTERS.buckets {
        bucket.store(0, Ordering::Relaxed);
    }
    APPEND_COUNTERS.overflow.store(0, Ordering::Relaxed);
    APPEND_COUNTERS.count.store(0, Ordering::Relaxed);
    APPEND_COUNTERS.sum_us.store(0, Ordering::Relaxed);
    APPEND_COUNTERS.max_us.store(0, Ordering::Relaxed);
}
