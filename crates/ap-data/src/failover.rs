//! A supervised provider chain (ADR-014, D-070).
//!
//! [`FailoverSource`] is itself a [`MarketDataSource`] over an ordered list of
//! venues. It streams from the first member that works and promotes to the next
//! when that member dies, or when it goes silent for longer than
//! [`FailoverPolicy::stale_after`]. The chain is the unit of policy: the config
//! layer (`ap-config` `[data]`) decides it, this module enforces it.
//!
//! The switch is reported **out of band** through a `watch` channel so the
//! `MarketDataSource` trait does not change and no adapter has to know that it
//! is one member of a chain. A consumer that owns a bar builder must truncate
//! its open bucket when [`FailoverState::generation`] changes: a bar that spans
//! two venues is not a bar.
//!
//! `backfill` is deliberately **pinned** to the first member that can serve
//! candles. History is a parity-sensitive artifact; failing over between venues
//! inside one series would produce a dataset no venue ever published.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};

use ap_core::enums::ProviderId;

use crate::source::{DataError, MarketDataSource, validate_depth, validate_symbols};
use crate::types::{BackfillRequest, Bar, BookSnapshot, Capabilities, MarketEvent};

/// How a chain behaves when a member stops delivering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailoverPolicy {
    /// How long a member may stay silent before it counts as stale.
    pub stale_after: Duration,
    /// Bar interval of the subscription, when there is one. A stale-but-alive
    /// member is given until the next bar boundary (never longer than
    /// `stale_after`) so its in-flight bar can close whole. `None` promotes as
    /// soon as the member is stale.
    pub boundary: Option<Duration>,
    /// Capacity of the buffer between a member and the consumer. One event per
    /// symbol per tick at most, so the default is small on purpose.
    pub channel_capacity: usize,
}

impl FailoverPolicy {
    /// Defaults for a streaming subscription: 15 s of silence, no boundary wait.
    #[must_use]
    pub fn streaming() -> Self {
        Self {
            stale_after: Duration::from_secs(15),
            boundary: None,
            channel_capacity: 256,
        }
    }

    /// A policy that waits on the bar grid `boundary` before promoting a silent
    /// but still-connected member.
    #[must_use]
    pub fn candles(boundary: Duration) -> Self {
        Self {
            stale_after: boundary.saturating_mul(3),
            boundary: Some(boundary),
            channel_capacity: 256,
        }
    }
}

impl Default for FailoverPolicy {
    fn default() -> Self {
        Self::streaming()
    }
}

/// Why the chain moved to another member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchReason {
    /// The member returned a transport error or closed its stream.
    Died(ProviderId),
    /// The member produced no event within `stale_after`.
    Silent(ProviderId),
    /// Every member failed; nothing is streaming.
    Exhausted(ProviderId),
}

/// What the chain is doing right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailoverState {
    /// Index of the member currently streaming.
    pub active: usize,
    /// Monotonic generation, bumped on every promotion. A consumer holding an
    /// open bar must close it when this changes.
    pub generation: u64,
    /// Why the last promotion happened; `None` before the first switch.
    pub reason: Option<SwitchReason>,
}

impl FailoverState {
    /// The state before anything has switched.
    #[must_use]
    pub fn initial() -> Self {
        Self {
            active: 0,
            generation: 0,
            reason: None,
        }
    }
}

/// One venue in a chain.
#[derive(Clone)]
pub struct ChainMember {
    /// Venue the member speaks for; used in errors and state messages.
    pub venue: ProviderId,
    /// The adapter.
    pub source: Arc<dyn MarketDataSource>,
}

impl std::fmt::Debug for ChainMember {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChainMember")
            .field("venue", &self.venue)
            .field("source", &self.source)
            .finish()
    }
}

/// A [`MarketDataSource`] that streams from the first working member of a chain.
#[derive(Debug)]
pub struct FailoverSource {
    members: Vec<ChainMember>,
    policy: FailoverPolicy,
    state_tx: watch::Sender<FailoverState>,
}

impl FailoverSource {
    /// Builds a chain.
    ///
    /// # Errors
    ///
    /// Returns [`DataError::InvalidRequest`] for an empty chain, and
    /// [`DataError::UnsupportedCapability`] naming `streaming` when a member
    /// cannot stream: a chain exists to stream, so a member that cannot stream
    /// has no place in it.
    pub fn new(members: Vec<ChainMember>, policy: FailoverPolicy) -> Result<Self, DataError> {
        if members.is_empty() {
            return Err(DataError::InvalidRequest {
                field: "chain",
                reason: "at least one provider is required".to_owned(),
            });
        }
        if policy.channel_capacity == 0 {
            return Err(DataError::InvalidRequest {
                field: "channel_capacity",
                reason: "must be at least 1".to_owned(),
            });
        }
        for member in &members {
            if !member.source.capabilities().streaming {
                return Err(DataError::UnsupportedCapability {
                    capability: crate::types::Capability::Streaming,
                });
            }
        }
        let (state_tx, _) = watch::channel(FailoverState::initial());
        Ok(Self {
            members,
            policy,
            state_tx,
        })
    }

    /// Venues in chain order.
    #[must_use]
    pub fn venues(&self) -> Vec<ProviderId> {
        self.members.iter().map(|member| member.venue).collect()
    }

    /// Subscribe to the chain's state. The receiver always sees the latest
    /// value, including a switch that happened before it subscribed.
    #[must_use]
    pub fn state(&self) -> watch::Receiver<FailoverState> {
        self.state_tx.subscribe()
    }

    /// The member index used for history, pinned at construction.
    fn history_member(&self) -> usize {
        self.members
            .iter()
            .position(|member| member.source.capabilities().candles)
            .unwrap_or(0)
    }

    /// Runs one member until it ends, goes silent past the policy, or the
    /// session ends.
    ///
    /// `Ok(outcome)` means the member is gone and the chain may promote;
    /// `Err(error)` is fatal for the whole subscription (shutdown or a sink
    /// that no longer wants events).
    async fn watch_member(
        &self,
        member: &ChainMember,
        symbols: &[String],
        sink: &mpsc::Sender<MarketEvent>,
        shutdown: &mut watch::Receiver<bool>,
    ) -> Result<Outcome, DataError> {
        let (inner_tx, mut inner_rx) = mpsc::channel::<MarketEvent>(self.policy.channel_capacity);
        let mut handle = spawn_member(member, symbols, inner_tx, shutdown.clone());
        let mut last_seen = Instant::now();

        let outcome = loop {
            let stale_at = last_seen + self.policy.stale_after;
            tokio::select! {
                event = inner_rx.recv() => {
                    match event {
                        Some(event) => {
                            last_seen = Instant::now();
                            if sink.send(event).await.is_err() {
                                handle.abort();
                                return Err(DataError::Shutdown);
                            }
                        }
                        None => break Outcome::Finished,
                    }
                }
                () = sleep_until(stale_at) => {
                    if let Some(boundary) = self.policy.boundary {
                        // Give the member at most one more `stale_after` to
                        // close its in-flight bar on the grid.
                        let wait = until_next_boundary(boundary, self.policy.stale_after);
                        tokio::select! {
                            () = tokio::time::sleep(wait) => {}
                            changed = shutdown.changed() => {
                                let _ = changed;
                                handle.abort();
                                return Ok(Outcome::Stopped);
                            }
                            event = inner_rx.recv() => {
                                if let Some(event) = event {
                                    last_seen = Instant::now();
                                    if sink.send(event).await.is_err() {
                                        handle.abort();
                                        return Err(DataError::Shutdown);
                                    }
                                    continue;
                                }
                                break Outcome::Finished;
                            }
                        }
                    }
                    break Outcome::Silent;
                }
                result = &mut handle => {
                    break match result {
                        // A task that panicked or was cancelled never closed
                        // its bar cleanly, which is exactly a dead stream.
                        Ok(Ok(())) | Err(_) => Outcome::Finished,
                        Ok(Err(error)) => Outcome::Failed(error),
                    };
                }
                _ = shutdown.changed() => {
                    handle.abort();
                    return Ok(Outcome::Stopped);
                }
            }
        };

        handle.abort();
        Ok(outcome)
    }
}

#[async_trait]
impl MarketDataSource for FailoverSource {
    fn capabilities(&self) -> Capabilities {
        // The intersection: a capability is advertised only if every member has
        // it, so a consumer is never handed an empty synthetic result from the
        // member that cannot serve it.
        self.members.iter().fold(
            Capabilities {
                book: true,
                trades: true,
                streaming: true,
                candles: true,
                funding: true,
                open_interest: true,
                unofficial: true,
            },
            |acc, member| {
                let one = member.source.capabilities();
                Capabilities {
                    book: acc.book && one.book,
                    trades: acc.trades && one.trades,
                    streaming: acc.streaming && one.streaming,
                    candles: acc.candles && one.candles,
                    funding: acc.funding && one.funding,
                    open_interest: acc.open_interest && one.open_interest,
                    unofficial: acc.unofficial && one.unofficial,
                }
            },
        )
    }

    async fn subscribe(
        &self,
        symbols: &[String],
        sink: mpsc::Sender<MarketEvent>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), DataError> {
        validate_symbols(symbols)?;

        let mut state = FailoverState::initial();
        let mut last_failure: Option<DataError> = None;

        while state.active < self.members.len() {
            if *shutdown.borrow() {
                return Ok(());
            }
            let member = &self.members[state.active];
            self.state_tx.send_replace(state);

            let outcome = self
                .watch_member(member, symbols, &sink, &mut shutdown)
                .await?;

            match outcome {
                Outcome::Stopped => return Ok(()),
                Outcome::Finished => {
                    if *shutdown.borrow() {
                        return Ok(());
                    }
                    last_failure = Some(DataError::Venue {
                        venue: member.venue,
                        message: "the venue closed the stream".to_owned(),
                    });
                    state.reason = Some(SwitchReason::Died(member.venue));
                }
                Outcome::Failed(error) => {
                    if matches!(error, DataError::Shutdown) {
                        return Ok(());
                    }
                    last_failure = Some(error);
                    state.reason = Some(SwitchReason::Died(member.venue));
                }
                Outcome::Silent => {
                    state.reason = Some(SwitchReason::Silent(member.venue));
                    last_failure = Some(DataError::Venue {
                        venue: member.venue,
                        message: format!(
                            "no event for {:?}; promoted to the next provider",
                            self.policy.stale_after
                        ),
                    });
                }
            }

            state.active += 1;
            state.generation += 1;
            self.state_tx.send_replace(state);
        }

        // Nothing left to promote to.
        let last = self
            .members
            .last()
            .map_or(ProviderId::Hyperliquid, |member| member.venue);
        state.reason = Some(SwitchReason::Exhausted(last));
        self.state_tx.send_replace(state);
        Err(last_failure.unwrap_or(DataError::Venue {
            venue: last,
            message: "every provider in the chain failed".to_owned(),
        }))
    }

    async fn backfill(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
        let index = self.history_member();
        let member = &self.members[index];
        member.source.backfill(request).await
    }

    async fn snapshot_book(&self, symbol: &str, depth: usize) -> Result<BookSnapshot, DataError> {
        validate_depth(depth)?;
        let index = self
            .members
            .iter()
            .position(|member| member.source.capabilities().book)
            .unwrap_or(self.history_member());
        self.members[index]
            .source
            .snapshot_book(symbol, depth)
            .await
    }
}

/// Why a member's turn ended.
enum Outcome {
    /// The member returned an error.
    Failed(DataError),
    /// The member returned `Ok` without a shutdown, or its task panicked.
    Finished,
    /// The member produced nothing for `stale_after`.
    Silent,
    /// The session was asked to stop; this is not a failure and the chain must
    /// not record a promotion for it.
    Stopped,
}

/// Spawns `member.subscribe` as a task the chain can abort on promotion.
fn spawn_member(
    member: &ChainMember,
    symbols: &[String],
    sink: mpsc::Sender<MarketEvent>,
    shutdown: watch::Receiver<bool>,
) -> JoinHandle<Result<(), DataError>> {
    let source = Arc::clone(&member.source);
    let symbols = symbols.to_vec();
    tokio::spawn(async move { source.subscribe(&symbols, sink, shutdown).await })
}

/// How long to wait for the next bar boundary, capped at `cap`.
fn until_next_boundary(boundary: Duration, cap: Duration) -> Duration {
    let now_ms = Timestamp::now().as_millisecond();
    let step = i64::try_from(boundary.as_millis())
        .unwrap_or(i64::MAX)
        .max(1);
    let next = now_ms.div_euclid(step) * step + step;
    let wait_ms = next.saturating_sub(now_ms);
    let wait = Duration::from_millis(u64::try_from(wait_ms).unwrap_or(u64::MAX));
    wait.min(cap)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::sync::atomic::{AtomicUsize, Ordering};

    use jiff::Timestamp;
    use tokio::sync::mpsc;
    use tokio::time::Duration;

    use super::*;
    use crate::types::{BookLevel, Tick};
    use ap_core::enums::Timeframe;
    use ap_core::{Price, Qty};

    const OPEN_MS: i64 = 1_767_225_600_000;

    fn instant(millis: i64) -> Timestamp {
        Timestamp::from_millisecond(millis).expect("test instant is representable")
    }

    fn price(text: &str) -> Price {
        Price::try_from(text).expect("test price is valid")
    }

    fn qty(text: &str) -> Qty {
        Qty::try_from(text).expect("test quantity is valid")
    }

    fn tick(venue: ProviderId, sequence: u64) -> MarketEvent {
        MarketEvent::Tick(Tick {
            symbol: "BTC/USD".to_owned(),
            venue,
            last: Some(price("60000")),
            bid: Some(price("59999")),
            ask: Some(price("60001")),
            bid_qty: Some(qty("1")),
            ask_qty: Some(qty("1")),
            open_24h: None,
            venue_time: Some(instant(OPEN_MS)),
            received_at: instant(OPEN_MS + 4),
            sequence: Some(sequence),
        })
    }

    fn caps(book: bool) -> Capabilities {
        Capabilities {
            book,
            trades: true,
            streaming: true,
            candles: true,
            funding: false,
            open_interest: false,
            unofficial: false,
        }
    }

    /// A fake member: sends `ticks` events, then either dies or stays silent.
    #[derive(Debug)]
    struct FakeSource {
        venue: ProviderId,
        capabilities: Capabilities,
        ticks: usize,
        die_after: bool,
        counters: Arc<AtomicUsize>,
    }

    impl FakeSource {
        fn new(venue: ProviderId, ticks: usize, die_after: bool) -> Self {
            Self {
                venue,
                capabilities: caps(true),
                ticks,
                die_after,
                counters: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
            self.capabilities = capabilities;
            self
        }

        fn counter(&self) -> Arc<AtomicUsize> {
            Arc::clone(&self.counters)
        }
    }

    #[async_trait]
    impl MarketDataSource for FakeSource {
        fn capabilities(&self) -> Capabilities {
            self.capabilities
        }

        async fn subscribe(
            &self,
            symbols: &[String],
            sink: mpsc::Sender<MarketEvent>,
            shutdown: watch::Receiver<bool>,
        ) -> Result<(), DataError> {
            validate_symbols(symbols)?;
            for index in 0..self.ticks {
                if *shutdown.borrow() {
                    return Ok(());
                }
                self.counters.fetch_add(1, Ordering::SeqCst);
                if sink.send(tick(self.venue, index as u64)).await.is_err() {
                    return Err(DataError::Shutdown);
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if self.die_after {
                return Err(DataError::Venue {
                    venue: self.venue,
                    message: "socket closed".to_owned(),
                });
            }
            // Stay subscribed but silent.
            loop {
                if *shutdown.borrow() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        async fn backfill(&self, request: &BackfillRequest) -> Result<Vec<Bar>, DataError> {
            request.validate()?;
            Ok(vec![Bar {
                symbol: request.symbol.clone(),
                venue: self.venue,
                timeframe: request.timeframe,
                open_time: request.start,
                open: price("60000"),
                high: price("60100"),
                low: price("59900"),
                close: price("60050"),
                volume: qty("2"),
                trades: Some(1),
                received_at: request.start,
            }])
        }

        async fn snapshot_book(
            &self,
            symbol: &str,
            depth: usize,
        ) -> Result<BookSnapshot, DataError> {
            validate_depth(depth)?;
            if !self.capabilities.book {
                return Err(DataError::UnsupportedCapability {
                    capability: crate::types::Capability::Book,
                });
            }
            Ok(BookSnapshot::new(
                symbol,
                self.venue,
                vec![BookLevel::new(price("59999"), qty("1"))],
                vec![BookLevel::new(price("60001"), qty("1"))],
                None,
                instant(OPEN_MS),
                Some(1),
            ))
        }
    }

    fn chain(members: Vec<FakeSource>, policy: FailoverPolicy) -> FailoverSource {
        let members = members
            .into_iter()
            .map(|source| ChainMember {
                venue: source.venue,
                source: Arc::new(source),
            })
            .collect();
        FailoverSource::new(members, policy).expect("chain is valid")
    }

    fn fast_policy() -> FailoverPolicy {
        FailoverPolicy {
            stale_after: Duration::from_millis(40),
            boundary: None,
            channel_capacity: 8,
        }
    }

    #[tokio::test]
    async fn the_first_member_serves_while_it_is_alive() {
        let chain = chain(
            vec![
                FakeSource::new(ProviderId::Hyperliquid, 3, false),
                FakeSource::new(ProviderId::Kraken, 3, false),
            ],
            fast_policy(),
        );
        let state = chain.state();
        let (sink, mut events) = mpsc::channel(16);
        let (shutdown_tx, shutdown) = watch::channel(false);
        let handle = tokio::spawn(async move {
            chain
                .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
                .await
        });

        let mut seen = 0;
        while seen < 3 {
            let event = events.recv().await.expect("a tick was sent");
            match event {
                MarketEvent::Tick(tick) => {
                    assert_eq!(tick.venue, ProviderId::Hyperliquid);
                    seen += 1;
                }
                other => panic!("expected a tick, got {other:?}"),
            }
        }
        shutdown_tx.send(true).unwrap();
        let result = handle.await.expect("subscribe task finished");
        assert!(result.is_ok());
        assert_eq!(state.borrow().generation, 0);
        assert_eq!(state.borrow().active, 0);
    }

    #[tokio::test]
    async fn a_dead_member_is_promoted_and_the_next_one_serves() {
        let first = FakeSource::new(ProviderId::Hyperliquid, 2, true);
        let second = FakeSource::new(ProviderId::Kraken, 2, false);
        let first_counter = first.counter();
        let chain = chain(vec![first, second], fast_policy());
        let mut state = chain.state();
        let (sink, mut events) = mpsc::channel(16);
        let (_shutdown_tx, shutdown) = watch::channel(false);

        let handle = tokio::spawn(async move {
            chain
                .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
                .await
        });

        let mut venues = Vec::new();
        while venues.len() < 4 {
            let event = events.recv().await.expect("a tick was sent");
            match event {
                MarketEvent::Tick(tick) => venues.push(tick.venue),
                other => panic!("expected a tick, got {other:?}"),
            }
        }
        handle.abort();
        let _ = handle.await;

        assert_eq!(
            venues,
            vec![
                ProviderId::Hyperliquid,
                ProviderId::Hyperliquid,
                ProviderId::Kraken,
                ProviderId::Kraken
            ]
        );
        assert_eq!(first_counter.load(Ordering::SeqCst), 2);
        state.borrow_and_update();
        assert_eq!(state.borrow().active, 1);
        assert_eq!(state.borrow().generation, 1);
        assert_eq!(
            state.borrow().reason,
            Some(SwitchReason::Died(ProviderId::Hyperliquid))
        );
    }

    #[tokio::test]
    async fn a_silent_member_is_promoted_after_stale_after() {
        let chain = chain(
            vec![
                FakeSource::new(ProviderId::Hyperliquid, 0, false),
                FakeSource::new(ProviderId::Kraken, 1, false),
            ],
            fast_policy(),
        );
        let mut state = chain.state();
        let (sink, mut events) = mpsc::channel(8);
        let (_shutdown_tx, shutdown) = watch::channel(false);

        let handle = tokio::spawn(async move {
            chain
                .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
                .await
        });

        let event = events.recv().await.expect("the second member sent a tick");
        match event {
            MarketEvent::Tick(tick) => assert_eq!(tick.venue, ProviderId::Kraken),
            other => panic!("expected a tick, got {other:?}"),
        }
        state.borrow_and_update();
        assert_eq!(state.borrow().active, 1);
        assert_eq!(
            state.borrow().reason,
            Some(SwitchReason::Silent(ProviderId::Hyperliquid))
        );
        handle.abort();
        let _ = handle.await;
    }

    #[test]
    fn capabilities_are_the_intersection_of_the_chain() {
        let chain = chain(
            vec![
                FakeSource::new(ProviderId::Hyperliquid, 0, false),
                FakeSource::new(ProviderId::YahooFinance, 0, false).with_capabilities(caps(false)),
            ],
            fast_policy(),
        );
        let capabilities = chain.capabilities();
        assert!(capabilities.trades);
        assert!(capabilities.streaming);
        assert!(
            !capabilities.book,
            "one member has no book, so neither does the chain"
        );
        assert!(!capabilities.funding, "no member has funding");
    }

    #[tokio::test]
    async fn an_exhausted_chain_reports_exhaustion_and_fails() {
        let chain = chain(
            vec![
                FakeSource::new(ProviderId::Hyperliquid, 1, true),
                FakeSource::new(ProviderId::Kraken, 1, true),
            ],
            fast_policy(),
        );
        let mut state = chain.state();
        let (sink, mut events) = mpsc::channel(8);
        let (_shutdown_tx, shutdown) = watch::channel(false);

        let handle = tokio::spawn(async move {
            chain
                .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
                .await
        });
        events
            .recv()
            .await
            .expect("one tick before the first death");

        let error = handle
            .await
            .expect("task finished")
            .expect_err("every member failed");
        assert!(matches!(error, DataError::Venue { .. }));
        state.borrow_and_update();
        assert_eq!(
            state.borrow().reason,
            Some(SwitchReason::Exhausted(ProviderId::Kraken))
        );
    }

    #[tokio::test]
    async fn a_tripped_shutdown_ends_the_subscription() {
        let chain = chain(
            vec![FakeSource::new(ProviderId::Hyperliquid, 0, false)],
            fast_policy(),
        );
        let (sink, _events) = mpsc::channel(4);
        let (_shutdown_tx, shutdown) = watch::channel(true);

        let result = chain
            .subscribe(&["BTC/USD".to_owned()], sink, shutdown)
            .await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn backfill_is_pinned_to_the_first_candle_member() {
        let chain = chain(
            vec![
                FakeSource::new(ProviderId::Hyperliquid, 0, false),
                FakeSource::new(ProviderId::Kraken, 0, false),
            ],
            fast_policy(),
        );
        let request = BackfillRequest::new(
            "BTC/USD",
            Timeframe::H1,
            instant(OPEN_MS),
            instant(OPEN_MS + 3_600_000),
        );
        let bars = chain.backfill(&request).await.expect("backfill succeeds");
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].venue, ProviderId::Hyperliquid);
    }

    #[test]
    fn an_empty_chain_is_refused() {
        let error = FailoverSource::new(Vec::new(), fast_policy()).unwrap_err();
        assert!(matches!(
            error,
            DataError::InvalidRequest { field: "chain", .. }
        ));
    }

    #[test]
    fn a_member_that_cannot_stream_is_refused() {
        let mut source = FakeSource::new(ProviderId::Kraken, 0, false);
        let mut capabilities = caps(true);
        capabilities.streaming = false;
        source.capabilities = capabilities;
        let members = vec![ChainMember {
            venue: ProviderId::Kraken,
            source: Arc::new(source),
        }];
        let error = FailoverSource::new(members, fast_policy()).unwrap_err();
        assert!(matches!(
            error,
            DataError::UnsupportedCapability {
                capability: crate::types::Capability::Streaming
            }
        ));
    }
}
