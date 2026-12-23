//! Periodic and account-level work: marks, the lazy day roll and the tick.

use std::collections::BTreeSet;

use ap_core::enums::Actor;
use ap_core::ledger::{BookId, LedgerEvent};
use ap_core::money::{Money, Price};
use ap_core::types::MarketQuote;
use ap_risk::day_roll::trading_day;

use jiff::Timestamp;

use super::OmsService;
use super::commit::truncate;
use super::error::OmsError;
use super::risk_bridge::positive_price;

/// How far a stored mark may fall behind the quote source, in milliseconds,
/// before an open position is marked again.
///
/// One mark a minute per held symbol is about 1,440 events a day, and it is
/// what the loss and drawdown breakers see (AP-002).
pub const MARK_REFRESH_MS: i64 = 60_000;

impl OmsService {
    /// The event that brings a symbol's mark up to `quote`, when one is due:
    /// the symbol has no mark, or its mark is [`MARK_REFRESH_MS`] behind.
    ///
    /// The mark is the observed quote at the instant it was observed, never a
    /// fill price: a fill includes the spread and would value the position at
    /// the trade that opened it.
    pub(super) fn due_mark(&self, quote: &MarketQuote) -> Result<Option<LedgerEvent>, OmsError> {
        let Some(price) = positive_price(quote) else {
            return Ok(None);
        };
        let observed_at = truncate(quote.timestamp);
        let due = self
            .account_state()?
            .marks
            .get(&quote.symbol)
            .is_none_or(|stored| {
                observed_at
                    .as_millisecond()
                    .saturating_sub(stored.observed_at.as_millisecond())
                    >= MARK_REFRESH_MS
            });
        Ok(due.then(|| LedgerEvent::MarkUpdated {
            symbol: quote.symbol.clone(),
            mark: price,
            observed_at,
        }))
    }

    /// Marks every open position whose mark is missing or behind the quote
    /// source (AP-002).
    ///
    /// A position without a mark has no value, and an account with one such
    /// position can be neither reported, traded nor flattened. A symbol the
    /// source has no quote for is left as it is.
    ///
    /// # Errors
    ///
    /// The first append error. The remaining symbols are still attempted.
    pub fn refresh_marks(&mut self, now: Timestamp) -> Result<(), OmsError> {
        let held: BTreeSet<String> = self
            .account_state()?
            .ledger
            .books
            .values()
            .flat_map(|book| book.positions.keys().cloned())
            .collect();
        let mut outcome = Ok(());
        for symbol in held {
            let Ok(Some(quote)) = self.quotes.quote(&symbol) else {
                continue;
            };
            if let Some(event) = self.due_mark(&quote)?
                && let Err(error) = self.append(Actor::System, BookId::Manual, event, now)
                && outcome.is_ok()
            {
                outcome = Err(error);
            }
        }
        outcome
    }

    /// Records one mark price for valuation.
    ///
    /// The venue cannot be a book of record (D-041 (2)), so the engine feeds
    /// observed marks here; the projection values positions at the latest mark.
    /// A mark is account-level and therefore operator/system only.
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`] for a bot, agent, MCP client or plugin;
    /// [`OmsError::UnknownInstrument`] when `symbol` is not in the projection;
    /// [`OmsError::InvalidOrder`] for a non-positive price;
    /// [`OmsError::Ledger`] when the ledger refuses the mark (for example one
    /// that goes back in time); and the append errors of
    /// the append errors of the private writer.
    pub fn update_mark(
        &mut self,
        actor: Actor,
        symbol: &str,
        price: Price,
        observed_at: Timestamp,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        if !matches!(actor, Actor::Operator | Actor::System) {
            return Err(OmsError::actor_not_allowed(
                actor,
                BookId::Manual,
                "record a mark",
                "marks are account-level and operator/system only",
            ));
        }
        if !self.projection.specs().contains_key(symbol) {
            return Err(OmsError::UnknownInstrument {
                symbol: symbol.to_owned(),
            });
        }
        if !price.is_positive() {
            return Err(OmsError::InvalidOrder {
                reason: format!("a mark price must be positive, got {price}"),
            });
        }
        self.append(
            actor,
            BookId::Manual,
            LedgerEvent::MarkUpdated {
                symbol: symbol.to_owned(),
                mark: price,
                observed_at: truncate(observed_at),
            },
            now,
        )?;
        Ok(())
    }

    /// Rolls the trading day when the epoch has none or the local date
    /// advanced, appending `DAY_ROLLED` with the equity at that instant.
    pub(super) fn ensure_day_rolled(&mut self, now: Timestamp) -> Result<(), OmsError> {
        let Some(account) = self.projection.account(&self.config.account) else {
            return Err(OmsError::AccountNotOpen {
                account: self.config.account,
            });
        };
        let timezone = account.timezone.clone();
        let currency = account.currency;
        let last = account.ledger.day.as_ref().map(|day| day.trading_day);
        let today = trading_day(now, &timezone).map_err(|source| OmsError::InvalidOrder {
            reason: format!("unknown trading-day time zone: {source}"),
        })?;
        if last.is_some_and(|last| today <= last) {
            return Ok(());
        }
        let equity = self
            .projection
            .valuation(&self.config.account)?
            .total
            .equity;
        let start = Money::new(equity, currency).map_err(|_| OmsError::Overflow {
            what: "start-of-day equity",
        })?;
        self.append(
            Actor::System,
            BookId::Manual,
            LedgerEvent::DayRolled {
                trading_day: today,
                timezone,
                start_of_day_equity: start,
            },
            now,
        )?;
        Ok(())
    }

    /// Runs the periodic work: fresh marks for the open positions, the lazy day
    /// roll, funding and borrow accrual on interval boundaries, the venue pump,
    /// then whatever the kill switch in force still demands.
    ///
    /// The steps are independent. A position that cannot be valued stops the
    /// day roll, and it must not also stop the venue: the pump is what records
    /// the fills that could close it (AP-002). The first error is returned
    /// after every step was tried.
    ///
    /// Accrual is settled **before** the tick's fills are applied: a fill
    /// rewrites the position's `updated_at`, and funding must never be anchored
    /// to it. The checkpoint is the last boundary settled for the
    /// `(book, symbol)` pair, initialised at `floor(opened_at / interval)` for
    /// a new position, so fills can neither evade a boundary nor skip one.
    ///
    /// A perpetual position accrues [`funding`](crate::funding::funding) once per elapsed
    /// [`FundingModel::interval`](crate::funding::FundingModel::interval); a negative position accrues [`borrow`](crate::borrow::borrow) once
    /// per elapsed [`BorrowModel::interval`](crate::borrow::BorrowModel::interval). A multi-interval gap is charged
    /// as one exact event for the whole number of intervals, and the checkpoint
    /// moves to the last settled boundary, so no interval is charged twice. A
    /// position without a mark is skipped (its amount cannot be computed) and
    /// retried on the next tick.
    ///
    /// # Errors
    ///
    /// The errors of the private day roll and
    /// [`pump`](Self::pump), and the private append, plus
    /// [`OmsError::Overflow`] for a non-positive interval or an amount outside
    /// the exact range, and [`OmsError::Venue`] from a funding or borrow model.
    pub fn tick(&mut self, now: Timestamp) -> Result<(), OmsError> {
        let now = truncate(now);
        let marked = self.refresh_marks(now);
        let rolled = self.ensure_day_rolled(now);
        let accrued = self.accrue(now);
        let pumped = self.pump(now).map(drop);
        let upheld = self.uphold_kill_switch(now);
        marked.and(rolled).and(accrued).and(pumped).and(upheld)
    }
}

/// Scheduled governance entry points (`T-03a`). These are additive wrappers
/// around the single writer so the daemon can run maintenance while holding
/// the service lock; none of them bypasses validation or deletes ledger rows.
impl OmsService {
    /// Run the same venue-vs-ledger reconciliation as startup, on demand.
    ///
    /// A print fills an order at once, and the next pump records the fill. What
    /// the venue has reported is therefore recorded first; otherwise the ledger
    /// would only be behind, not wrong.
    ///
    /// # Errors
    ///
    /// The errors of the private reconcile: [`OmsError::Unreconciled`] when
    /// the venue and ledger disagree, or store/projection read failures; and
    /// those of recording an event.
    pub fn reconcile_now(&mut self) -> Result<(), OmsError> {
        self.record_venue_events()?;
        self.reconcile()
    }

    /// Force one snapshot at the current projection head unless the newest
    /// snapshot already covers it. Returns `None` when there is nothing new to
    /// snapshot (empty log or already current).
    ///
    /// # Errors
    ///
    /// [`OmsError::Store`] when the snapshot cannot be written.
    pub fn snapshot_now(&mut self) -> Result<Option<ap_store::SnapshotMeta>, OmsError> {
        let seq = self.projection.last_seq();
        if seq == 0 {
            return Ok(None);
        }
        let head = self.store.head()?;
        if seq != head.seq {
            return Ok(None);
        }
        if self
            .store
            .snapshot_rows()?
            .last()
            .is_some_and(|meta| meta.seq == seq)
        {
            return Ok(None);
        }
        let meta = self.store.save_snapshot(&self.projection)?;
        self.snapshot_error = None;
        Ok(Some(meta))
    }

    /// Trim older snapshot rows down to `keep` newest rows.
    ///
    /// # Errors
    ///
    /// [`OmsError::Store`] when retention is invalid or SQLite fails.
    pub fn compact_snapshots(
        &mut self,
        keep: usize,
    ) -> Result<ap_store::RetentionReport, OmsError> {
        Ok(self.store.compact_retention(keep)?)
    }

    /// Fold the WAL back into the main database and truncate it.
    ///
    /// # Errors
    ///
    /// [`OmsError::Store`] when SQLite refuses the checkpoint.
    pub fn checkpoint_wal(&self) -> Result<ap_store::WalCheckpointReport, OmsError> {
        Ok(self.store.checkpoint_wal()?)
    }

    /// Approximate resident memory of the live projection, in bytes, for the
    /// `projection.memory_bytes` gauge.
    #[must_use]
    pub fn projection_memory_bytes(&self) -> usize {
        self.projection.memory_estimate_bytes()
    }

    /// Cumulative append latency histogram for this process.
    #[must_use]
    pub fn append_metrics(&self) -> ap_store::AppendMetrics {
        ap_store::append_metrics()
    }
}
