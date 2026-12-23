//! Opening the service and the per-epoch identifier counters.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use ap_core::enums::Actor;
use ap_core::instruments::InstrumentRegistry;
use ap_core::ledger::{Epoch, LedgerEntry, LedgerEvent};
use ap_core::money::{Currency, Money};
use ap_core::types::RiskPolicy;
use ap_core::{FillId, IntentId, OrderId};
use ap_store::{EventStore, InstrumentSpec, Restored};

use jiff::{SignedDuration, Timestamp};

use crate::borrow::BorrowModel;
use crate::funding::FundingModel;
use crate::intent::{ClientOrderIds, IntentFingerprint};
use crate::paper::PaperVenue;

use super::commit::truncate;
use super::error::OmsError;
use super::quote::{NoCalendar, QuoteSource};
use super::rehydrate::Rehydrated;
use super::{DEFAULT_STARTING_CASH_USD, OmsConfig, OmsService};

impl OmsService {
    /// Opens the store, restores the projection and writes `ACCOUNT_OPENED`
    /// when the log is empty.
    ///
    /// A fresh store restores as [`RestorePath::Replay`](ap_store::RestorePath::Replay) with zero events; a
    /// store with a valid snapshot restores through it. The account is opened
    /// with [`DEFAULT_STARTING_CASH_USD`], the account currency USD and the
    /// configured time zone, and never re-opened afterwards.
    ///
    /// Opening does not verify the hash chain. A restore through a snapshot
    /// trusts the snapshot body once it is bound to the chain head, and reads
    /// only the tail after it, so tamper detection is an explicit step: run
    /// `algopal audit verify` after an unclean stop, and before a restored
    /// account is trusted (B-58 (e)).
    ///
    /// # Rehydration
    ///
    /// The paper venue is in memory, so after a restart it has never seen the
    /// orders the restored projection still calls live. Opening therefore
    /// hands every such order back to the venue as of the configured
    /// [`opened_at`](OmsConfig::opened_at), or of the last entry in the log when
    /// that is later or none is set, and records the
    /// outcome in [`rehydrated`](Self::rehydrated). The step writes no ledger
    /// events — the log already records these orders — and a venue refusal
    /// never fails the open; it is reported in the summary instead (REM-T04a).
    /// After rehydration the venue is reconciled against the ledger and the
    /// open is refused with [`OmsError::Unreconciled`] on any drift (T-03).
    ///
    /// # Errors
    ///
    /// - [`OmsError::Ledger`] when a stored event, or the opening event, is
    ///   rejected by the projection, including an invalid instrument spec;
    /// - [`OmsError::Store`] when the store cannot be read or written;
    /// - [`OmsError::AccountNotOpen`] when the log is not empty but has no
    ///   account with the configured id;
    /// - [`OmsError::InvalidOrder`] when `snapshot_every` is zero or the
    ///   policy fails [`RiskPolicy::validate`];
    /// - [`OmsError::Transition`] when the stored client-order-id index
    ///   conflicts;
    /// - [`OmsError::Overflow`] when a counter or an instant is out of range;
    /// - [`OmsError::Unreconciled`] when the venue and the ledger disagree
    ///   after rehydration.
    pub fn open(
        store: EventStore,
        specs: Vec<InstrumentSpec>,
        instruments: InstrumentRegistry,
        policy: RiskPolicy,
        venue: PaperVenue,
        quotes: Arc<dyn QuoteSource>,
        config: OmsConfig,
    ) -> Result<Self, OmsError> {
        let restored = store.restore(specs)?;
        Self::open_restored(store, restored, instruments, policy, venue, quotes, config)
    }

    /// [`open`](Self::open) for a caller that has restored `store` already, for
    /// example to take its marks as prices. A long log is not replayed again.
    ///
    /// `restored` must come from this `store`, with the specs of every instrument.
    /// The log can have grown since: the service then refuses its first write, as
    /// it does whenever somebody else writes (AP-007).
    ///
    /// # Errors
    ///
    /// The errors of [`open`](Self::open), except those of the restore.
    pub fn open_restored(
        store: EventStore,
        restored: Restored,
        instruments: InstrumentRegistry,
        policy: RiskPolicy,
        venue: PaperVenue,
        quotes: Arc<dyn QuoteSource>,
        config: OmsConfig,
    ) -> Result<Self, OmsError> {
        if config.snapshot_every == Some(0) {
            return Err(OmsError::InvalidOrder {
                reason: "the snapshot cadence must be positive".to_owned(),
            });
        }
        // A policy with an unenforceable limit would disable that breaker
        // silently, so the service refuses to open with one (B-27, reviewer).
        policy.validate().map_err(|error| OmsError::InvalidOrder {
            reason: format!("the risk policy is not valid: {error}"),
        })?;
        let mut service = Self {
            store,
            projection: restored.projection,
            instruments,
            policy,
            venue,
            quotes,
            blackout: Arc::new(NoCalendar),
            config,
            caller_client: None,
            client_order_ids: ClientOrderIds::default(),
            intents: BTreeMap::new(),
            orders: BTreeMap::new(),
            flattening: BTreeMap::new(),
            last_funding: BTreeMap::new(),
            last_borrow: BTreeMap::new(),
            funding_model: FundingModel {
                interval: SignedDuration::from_hours(8),
                rate_bps: 0,
            },
            borrow_model: BorrowModel {
                interval: SignedDuration::from_hours(8),
                rate_bps: 0,
            },
            restore_path: restored.path,
            next_id: 1,
            flatten_again_at: None,
            outbox: VecDeque::new(),
            rolled_back: BTreeSet::new(),
            snapshot_error: None,
            buffered: Vec::new(),
            rehydrated: Rehydrated::default(),
        };
        if service.projection.last_seq() == 0 {
            let at = truncate(service.config.opened_at.unwrap_or_else(Timestamp::now));
            let starting_cash =
                Money::new(DEFAULT_STARTING_CASH_USD, Currency::Usd).map_err(|_| {
                    OmsError::Overflow {
                        what: "starting cash",
                    }
                })?;
            let entry = service.prepare_opening(starting_cash, at);
            service.commit(&entry)?;
        }
        let account = service.projection.account(&service.config.account).ok_or(
            OmsError::AccountNotOpen {
                account: service.config.account,
            },
        )?;
        let epoch = account.epoch;
        service.rebuild_indexes(epoch)?;
        service.next_id = u128::from(service.projection.last_seq())
            .checked_add(1)
            .ok_or(OmsError::Overflow {
                what: "identifier counter",
            })?;
        service.rehydrated = service.rehydrate()?;
        let restored = service.rehydrated.restored.len();
        let cancelled_skipped = service.rehydrated.skipped.len();
        match service.reconcile() {
            Ok(()) => {
                tracing::info!(
                    restored,
                    cancelled_skipped,
                    drift_count = 0_usize,
                    "oms.reconciled"
                );
            }
            Err(error) => {
                let drift_count = match &error {
                    OmsError::Unreconciled { drift } => drift.len(),
                    _ => 0,
                };
                tracing::error!(
                    restored,
                    cancelled_skipped,
                    drift_count,
                    %error,
                    "oms.reconciled"
                );
                return Err(error);
            }
        }
        Ok(service)
    }

    /// The opening entry, before the account exists in the projection.
    fn prepare_opening(&self, starting_cash: Money, at: Timestamp) -> LedgerEntry {
        LedgerEntry {
            at: truncate(at),
            actor: Actor::Operator,
            caller_client: self.caller_client.clone(),
            account: self.config.account,
            epoch: Epoch::FIRST,
            correlation: None,
            causation_seq: None,
            event: LedgerEvent::AccountOpened {
                currency: Currency::Usd,
                starting_cash,
                timezone: self.config.timezone.clone(),
            },
        }
    }

    /// Builds the per-epoch index from the log: intent payloads, order
    /// payloads, client order ids and the last accrual instants.
    fn rebuild_indexes(&mut self, epoch: Epoch) -> Result<(), OmsError> {
        let mut from = 1_u64;
        loop {
            let page = self.store.read_range(from, 1024)?;
            if page.is_empty() {
                break;
            }
            let last = page.last().map_or(from, |stored| stored.seq);
            let count = page.len();
            for stored in &page {
                if stored.entry.epoch != epoch {
                    continue;
                }
                match &stored.entry.event {
                    LedgerEvent::IntentCreated { book, intent } => {
                        self.intents.insert(intent.id, (**intent).clone());
                        let fingerprint = IntentFingerprint::of(*book, intent);
                        self.client_order_ids.register(
                            &intent.client_order_id,
                            fingerprint,
                            intent.id,
                        )?;
                    }
                    LedgerEvent::OrderSubmitted { order, .. } => {
                        self.orders.insert(order.id, (**order).clone());
                    }
                    LedgerEvent::FundingAccrued { book, symbol, .. } => {
                        // The entry's `at` is the settle instant, which may sit
                        // after the boundary it settled. `accrue_one` reduces
                        // it to its boundary index, so a restart cannot charge
                        // an already settled boundary again.
                        self.last_funding
                            .insert((*book, symbol.clone()), stored.entry.at);
                    }
                    LedgerEvent::BorrowCharged { book, symbol, .. } => {
                        self.last_borrow
                            .insert((*book, symbol.clone()), stored.entry.at);
                    }
                    _ => {}
                }
            }
            from = last.checked_add(1).ok_or(OmsError::Overflow {
                what: "rebuild cursor",
            })?;
            if count < 1024 {
                break;
            }
        }
        Ok(())
    }

    /// A fresh intent identifier.
    pub(super) fn new_intent_id(&mut self, now: Timestamp) -> Result<IntentId, OmsError> {
        let random = self.next_random()?;
        IntentId::from_timestamp(now, random).map_err(|_| OmsError::Overflow {
            what: "intent identifier",
        })
    }

    /// A fresh order identifier.
    pub(super) fn new_order_id(&mut self, now: Timestamp) -> Result<OrderId, OmsError> {
        let random = self.next_random()?;
        OrderId::from_timestamp(now, random).map_err(|_| OmsError::Overflow {
            what: "order identifier",
        })
    }

    /// A fresh fill identifier.
    pub(super) fn new_fill_id(&mut self, at: Timestamp) -> Result<FillId, OmsError> {
        let random = self.next_random()?;
        FillId::from_timestamp(at, random).map_err(|_| OmsError::Overflow {
            what: "fill identifier",
        })
    }

    /// A fresh client order id for a service-generated order.
    ///
    /// The counter alone can repeat after a restart because failed previews
    /// consume values without writing events, so the id carries an OS-seeded
    /// random suffix as well (AP-031). The suffix only feeds the id and the
    /// idempotency index; it never affects fills, prices or quantities.
    pub(super) fn fresh_client_id(&mut self, prefix: &str) -> Result<String, OmsError> {
        let (first, second) = random_suffix();
        Ok(format!(
            "{prefix}-{}-{first:016x}{second:016x}",
            self.next_random()?
        ))
    }

    /// The next random component of an identifier.
    fn next_random(&mut self) -> Result<u128, OmsError> {
        let random = self.next_id;
        self.next_id = random.checked_add(1).ok_or(OmsError::Overflow {
            what: "identifier counter",
        })?;
        Ok(random)
    }
}

/// A 128-bit value from OS-seeded hashers, mixed with the clock, process id
/// and a process-wide counter so two calls in one process cannot collide.
fn random_suffix() -> (u64, u64) {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let pid = u64::from(std::process::id());
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);

    // `RandomState` is seeded from OS entropy and bumped per instance, so two
    // instances over distinct inputs yield two independent values.
    let mut first = RandomState::new().build_hasher();
    first.write_u128(nanos);
    first.write_u64(pid);
    first.write_u64(counter);
    let mut second = RandomState::new().build_hasher();
    second.write_u64(counter);
    second.write_u64(pid);
    second.write_u128(nanos);
    (first.finish(), second.finish())
}
