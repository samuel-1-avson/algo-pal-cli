//! The execution side: cancels, market-data pushes, the venue pump and the
//! mapping of venue events to ledger entries.

use ap_core::OrderId;
use ap_core::enums::{Actor, OrderType};
use ap_core::ledger::{LedgerEvent, OrderProgress};
use ap_core::types::Fill;
use ap_store::projection::OrderPhase;

use jiff::Timestamp;
use rust_decimal::Decimal;

use crate::venue::{
    ExecutionVenue, FillDraft, L2Book, OpenOrder, TradePrint, VenueError, VenueEvent,
};

use super::OmsService;
use super::commit::{book_of, check_actor_book, truncate};
use super::error::OmsError;
use super::rehydrate::SkippedOrder;

impl OmsService {
    /// Requests cancellation of a live order.
    ///
    /// The request is recorded as `ORDER_CANCEL_REQUESTED`; the venue's cancel
    /// becomes effective after its latency and [`pump`](Self::pump) appends the
    /// `ORDER_CANCELED` when it does.
    ///
    /// An order the ledger calls open and the venue does not hold has nothing
    /// left to cancel there. The ledger is settled on the spot instead, so one
    /// forgotten order can never block a cancel, a flatten or a reset (AP-001).
    ///
    /// # Errors
    ///
    /// [`OmsError::UnknownOrder`], [`OmsError::ActorNotAllowed`],
    /// [`OmsError::OrderNotOpen`] for a terminal order, [`OmsError::Venue`]
    /// when the venue refuses for another reason, and the append errors of the
    /// private writer.
    pub fn cancel(
        &mut self,
        actor: Actor,
        order_id: OrderId,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        let now = truncate(now);
        let state = self.order_state(order_id)?;
        check_actor_book(actor, state.book, "cancel")?;
        if !state.phase.is_open() {
            return Err(OmsError::OrderNotOpen {
                order: order_id,
                phase: state.phase,
            });
        }
        match self.venue.cancel(order_id, now) {
            Ok(()) => {}
            Err(VenueError::UnknownOrder { .. }) => {
                let reason = format!("cancel requested by {actor}; the venue no longer holds it");
                return self.settle_forgotten(actor, order_id, reason, now);
            }
            Err(source) => return Err(OmsError::Venue { source }),
        }
        let reason = format!("cancel requested by {actor}");
        self.append(
            actor,
            state.book,
            LedgerEvent::OrderCancelRequested { order_id, reason },
            now,
        )?;
        Ok(())
    }

    /// Records the end of an order the venue does not hold.
    ///
    /// The venue may have finished the order without having reported it yet:
    /// a print fills an order at once, and the next pump records the fill. What
    /// it has buffered is therefore recorded first, and only an order that is
    /// still open after that is canceled.
    fn settle_forgotten(
        &mut self,
        actor: Actor,
        order_id: OrderId,
        reason: String,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        self.record_venue_events()?;
        let state = self.order_state(order_id)?;
        if !state.phase.is_open() {
            return Err(OmsError::OrderNotOpen {
                order: order_id,
                phase: state.phase,
            });
        }
        let mut entries = Vec::with_capacity(2);
        let mut cause = None;
        if !state.cancel_requested {
            entries.push(self.prepare(
                actor,
                state.book,
                LedgerEvent::OrderCancelRequested { order_id, reason },
                None,
                now,
            )?);
            cause = Some(
                self.projection
                    .last_seq()
                    .checked_add(1)
                    .ok_or(OmsError::Overflow { what: "seq" })?,
            );
        }
        entries.push(self.prepare(
            Actor::System,
            state.book,
            LedgerEvent::OrderCanceled { order_id },
            cause,
            now,
        )?);
        self.commit_batch(&entries)
    }

    /// Cancels every order [`rehydrate`](Self::rehydrated) could not hand back
    /// to the venue, and returns them.
    ///
    /// Opening a ledger writes nothing, so this is a separate step for the
    /// process that owns the ledger for its whole life: an order that can
    /// neither fill nor be canceled must not stay open (AP-001).
    ///
    /// # Errors
    ///
    /// The append errors of the private writer. Orders settled before the
    /// failure stay settled.
    pub fn settle_skipped_orders(&mut self, now: Timestamp) -> Result<Vec<SkippedOrder>, OmsError> {
        let now = truncate(now);
        let skipped = self.rehydrated.skipped.clone();
        for order in &skipped {
            let reason = format!(
                "the venue could not take the order back after a restart: {}",
                order.reason
            );
            match self.settle_forgotten(Actor::System, order.order_id, reason, now) {
                Ok(()) | Err(OmsError::OrderNotOpen { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(skipped)
    }

    /// Feeds one trade print to the venue.
    ///
    /// The tape is the price path that triggers stops and fills resting limit
    /// orders (audit H1, D-042 (1)); a book update or a poll never fills them.
    /// The venue buffers whatever the print produces, and
    /// [`pump`](Self::pump) appends it.
    ///
    /// The venue gets the quote source's latest book first: a stop that this
    /// print triggers trades against it, and a book from the last confirmation
    /// can be hours old.
    ///
    /// # Errors
    ///
    /// [`OmsError::Quote`] when the quote source fails, and [`OmsError::Venue`]
    /// when the print is not positive or the book is malformed.
    pub fn on_trade(&mut self, print: &TradePrint) -> Result<(), OmsError> {
        self.feed_book(&print.symbol)?;
        self.sync_venue_positions()?;
        // A trade happens at its own instant, after everything that was due by
        // then. Without this a cancel that has taken effect would still lose to
        // a later trade that arrives before the next pump (AP-005).
        self.venue.advance(print.at)?;
        self.venue.on_trade(print)?;
        Ok(())
    }

    /// Replaces the venue's level-2 book for `book.symbol`.
    ///
    /// [`confirm`](Self::confirm) already feeds the quote source's book; this is
    /// for a live feed that pushes a newer snapshot between confirmations. The
    /// venue refuses a malformed or older book.
    ///
    /// # Errors
    ///
    /// [`OmsError::Venue`] for a malformed or stale book.
    pub fn on_book(&mut self, book: L2Book) -> Result<(), OmsError> {
        self.venue.on_book(book)?;
        Ok(())
    }

    /// Advances the venue to `now`, drains its events and appends their ledger
    /// entries in order.
    ///
    /// `Accepted → ORDER_ACCEPTED`; `Fill → ORDER_FILLED` plus a separate
    /// `FEE_CHARGED` (skipped when the fee is exactly zero, because a zero fee
    /// is a true fact with no effect on any balance); `Canceled →
    /// ORDER_CANCELED`; `Expired → ORDER_EXPIRED`. A venue refusal before any
    /// fill is `ORDER_REJECTED`, before or after acceptance (B-55 (a)); a refusal
    /// of a partly filled order is recorded as a cancel.
    /// Each entry's `at` is the venue event's own instant, never `now`.
    ///
    /// What the prints since the last call did to an order without filling it
    /// follows as `ORDER_PROGRESSED`, at `now`: at most one for each order.
    ///
    /// # Errors
    ///
    /// [`OmsError::Venue`] when `advance` fails; the append errors of the private
    /// writer, after which the events not yet recorded stay queued for the next
    /// call; and [`OmsError::VenueEventRefused`] for an event the ledger can
    /// never accept, after every other event was recorded.
    pub fn pump(&mut self, now: Timestamp) -> Result<Vec<VenueEvent>, OmsError> {
        let now = truncate(now);
        self.sync_venue_positions()?;
        self.venue.advance(now)?;
        let events = self.record_venue_events()?;
        self.release_finished_flattens();
        self.record_progress(now)?;
        Ok(events)
    }

    /// Records how far each resting order has come, where the ledger does not say
    /// so yet (F13).
    ///
    /// The venue is in memory. A process that ends without this record would lose
    /// a trailing price, a trigger or a place in the queue, and the next one would
    /// trade the order elsewhere or later. An order that a cancel was requested
    /// for does not come back, so nothing about it is recorded.
    fn record_progress(&mut self, now: Timestamp) -> Result<(), OmsError> {
        let account = self.account_state()?;
        let mut entries = Vec::new();
        for resting in self.venue.open_orders() {
            let Some(state) = account.ledger.orders.get(&resting.order_id) else {
                continue;
            };
            let progress = progress_of(&resting);
            let recorded = state.progress.map_or_else(
                || progress == OrderProgress::default(),
                |known| known == progress,
            );
            if recorded || state.cancel_requested || !state.phase.accepts_fills() {
                continue;
            }
            entries.push(self.prepare(
                Actor::System,
                state.book,
                LedgerEvent::OrderProgressed {
                    order_id: resting.order_id,
                    progress,
                },
                None,
                now,
            )?);
        }
        if entries.is_empty() {
            return Ok(());
        }
        self.commit_batch(&entries)
    }

    /// Tells the venue what every book holds, so that it can stop a reduce-only
    /// order at flat (AP-003).
    ///
    /// While events wait to be recorded the ledger is behind the venue, and the
    /// venue keeps the figures it has carried forward itself.
    fn sync_venue_positions(&mut self) -> Result<(), OmsError> {
        if !self.outbox.is_empty() {
            return Ok(());
        }
        let positions = self
            .account_state()?
            .ledger
            .books
            .iter()
            .flat_map(|(book, state)| {
                state
                    .positions
                    .iter()
                    .map(|(symbol, position)| ((*book, symbol.clone()), position.qty))
            })
            .collect();
        self.venue.sync_positions(positions);
        Ok(())
    }

    /// Moves what the venue reported into the ledger, in order.
    ///
    /// An event leaves the queue only once its entries are stored. When the
    /// store cannot write (it is locked, or the disk is full) the event and
    /// everything behind it wait for the next call, so a failed write never
    /// loses a fill (AP-006). An event the ledger itself refuses would be
    /// refused again every time, so it is dropped and reported instead of
    /// holding back the events behind it.
    pub(super) fn record_venue_events(&mut self) -> Result<Vec<VenueEvent>, OmsError> {
        self.outbox.extend(self.venue.drain());
        let mut recorded = Vec::new();
        let mut refused = None;
        while let Some(event) = self.outbox.pop_front() {
            let order = order_of(&event);
            if self.rolled_back.contains(&order) {
                continue;
            }
            match self.apply_venue_event(&event) {
                Ok(()) => {
                    self.buffered.push(event.clone());
                    recorded.push(event);
                }
                Err(source @ OmsError::Store { .. }) => {
                    self.outbox.push_front(event);
                    return Err(source);
                }
                Err(source) => {
                    refused.get_or_insert(OmsError::VenueEventRefused {
                        order,
                        source: Box::new(source),
                    });
                }
            }
        }
        refused.map_or(Ok(recorded), Err)
    }

    /// Maps one venue event to its ledger entries.
    fn apply_venue_event(&mut self, event: &VenueEvent) -> Result<(), OmsError> {
        match event {
            VenueEvent::Accepted {
                order_id,
                venue_order_id,
                at,
            } => {
                let book = self.order_book(*order_id)?;
                // A reopened service re-registers still-live orders with the
                // venue (REM-T04a), so the first pump after a restart carries
                // their accept acknowledgement again. The log already recorded
                // it, and a second ORDER_ACCEPTED would be an invalid
                // Submitted -> Accepted transition, so the acknowledgement is
                // absorbed. The venue's new identifier is not persisted: the
                // ledger keeps the one it accepted originally.
                if self.order_state(*order_id)?.phase == OrderPhase::Submitted {
                    self.append(
                        Actor::System,
                        book,
                        LedgerEvent::OrderAccepted {
                            order_id: *order_id,
                            venue_order_id: Some(venue_order_id.clone()),
                        },
                        *at,
                    )?;
                }
            }
            VenueEvent::Fill(draft) => self.apply_fill(draft)?,
            VenueEvent::Canceled { order_id, at } => {
                let book = self.order_book(*order_id)?;
                self.append(
                    Actor::System,
                    book,
                    LedgerEvent::OrderCanceled {
                        order_id: *order_id,
                    },
                    *at,
                )?;
            }
            VenueEvent::Expired { order_id, at, .. } => {
                let book = self.order_book(*order_id)?;
                self.append(
                    Actor::System,
                    book,
                    LedgerEvent::OrderExpired {
                        order_id: *order_id,
                    },
                    *at,
                )?;
            }
            VenueEvent::Rejected {
                order_id,
                reason,
                at,
            } => {
                let book = self.order_book(*order_id)?;
                let phase = self.order_state(*order_id)?.phase;
                // A refusal before any fill is a rejection, whether it came
                // before acceptance or after it: the paper venue decides FOK,
                // post-only and a triggered stop against the book after
                // acceptance (B-55 (a), D-054). A partly filled order has no
                // rejection to record, so its refusal stays a cancel.
                if matches!(phase, OrderPhase::Submitted | OrderPhase::Accepted) {
                    self.append(
                        Actor::System,
                        book,
                        LedgerEvent::OrderRejected {
                            order_id: *order_id,
                            reason: reason.clone(),
                        },
                        *at,
                    )?;
                } else {
                    self.append(
                        Actor::System,
                        book,
                        LedgerEvent::OrderCanceled {
                            order_id: *order_id,
                        },
                        *at,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Appends `ORDER_FILLED` and, for a positive fee, a separate
    /// `FEE_CHARGED`, in one transaction: a crash between them would overstate
    /// the cash for good (AP-018).
    fn apply_fill(&mut self, draft: &FillDraft) -> Result<(), OmsError> {
        let order = self
            .orders
            .get(&draft.order_id)
            .cloned()
            .ok_or(OmsError::UnknownOrder {
                order: draft.order_id,
            })?;
        // A taker fill is stamped at the tape print's instant, which the live
        // adapters derive from a nanosecond receive clock. The ledger stores
        // milliseconds, so truncate once here: an untruncated `at` would be
        // rejected as non-canonical after the round trip through the log.
        let at = truncate(draft.at);
        let fill_id = self.new_fill_id(at)?;
        let fill = Fill {
            id: fill_id,
            order_id: draft.order_id,
            intent_id: Some(order.intent_id),
            client_order_id: order.client_order_id.clone(),
            symbol: order.symbol.clone(),
            side: order.side,
            qty: draft.qty,
            fill_price: draft.price,
            fee_usd: draft.fee.amount.amount(),
            slippage_usd: Decimal::ZERO,
            realized_pnl_usd: None,
            provider: order.provider,
            bot_id: order.bot_id,
            filled_at: at,
        };
        let book = book_of(order.bot_id);
        let mut entries = vec![self.prepare(
            Actor::System,
            book,
            LedgerEvent::OrderFilled {
                book,
                fill: Box::new(fill),
            },
            None,
            at,
        )?];
        // A zero fee changes no balance and no fee total; the fill's own
        // `fee_usd` already records it. Appending `FEE_CHARGED 0` would only add
        // noise to every replay.
        if !draft.fee.amount.is_zero() {
            let fill_seq = self
                .projection
                .last_seq()
                .checked_add(1)
                .ok_or(OmsError::Overflow { what: "seq" })?;
            entries.push(self.prepare(
                Actor::System,
                book,
                LedgerEvent::FeeCharged {
                    book,
                    order_id: draft.order_id,
                    fill_id,
                    amount: draft.fee.amount,
                },
                Some(fill_seq),
                at,
            )?);
        }
        self.commit_batch(&entries)
    }
}

/// How far a resting order has come. An armed stop is in no queue.
fn progress_of(resting: &OpenOrder) -> OrderProgress {
    OrderProgress {
        stop_triggered: resting.stop_triggered,
        trailing_extreme: resting.trailing_extreme,
        queue_ahead: (resting.order_type == OrderType::Limit).then_some(resting.queue_ahead),
    }
}

/// The order a venue event is about.
const fn order_of(event: &VenueEvent) -> OrderId {
    match event {
        VenueEvent::Accepted { order_id, .. }
        | VenueEvent::Rejected { order_id, .. }
        | VenueEvent::Canceled { order_id, .. }
        | VenueEvent::Expired { order_id, .. } => *order_id,
        VenueEvent::Fill(draft) => draft.order_id,
    }
}
