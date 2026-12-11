//! The execution side: cancels, market-data pushes, the venue pump and the
//! mapping of venue events to ledger entries.

use ap_core::OrderId;
use ap_core::enums::Actor;
use ap_core::ledger::LedgerEvent;
use ap_core::types::Fill;
use ap_store::projection::OrderPhase;

use jiff::Timestamp;
use rust_decimal::Decimal;

use crate::venue::{ExecutionVenue, FillDraft, L2Book, TradePrint, VenueEvent};

use super::OmsService;
use super::commit::{book_of, check_actor_book, truncate};
use super::error::OmsError;

impl OmsService {
    /// Requests cancellation of a live order.
    ///
    /// The request is recorded as `ORDER_CANCEL_REQUESTED`; the venue's cancel
    /// becomes effective after its latency and [`pump`](Self::pump) appends the
    /// `ORDER_CANCELED` when it does.
    ///
    /// # Errors
    ///
    /// [`OmsError::UnknownOrder`], [`OmsError::ActorNotAllowed`],
    /// [`OmsError::OrderNotOpen`] for a terminal order, [`OmsError::Venue`]
    /// when the venue has no live order with that id, and the append errors of
    /// the private writer.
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
        self.venue.cancel(order_id, now)?;
        let reason = format!("cancel requested by {actor}");
        self.append(
            actor,
            state.book,
            LedgerEvent::OrderCancelRequested { order_id, reason },
            now,
        )?;
        Ok(())
    }

    /// Feeds one trade print to the venue.
    ///
    /// The tape is the price path that triggers stops and fills resting limit
    /// orders (audit H1, D-042 (1)); a book update or a poll never fills them.
    /// The venue buffers whatever the print produces, and
    /// [`pump`](Self::pump) appends it.
    ///
    /// # Errors
    ///
    /// [`OmsError::Venue`] when the print is not positive or the matching
    /// arithmetic leaves the exact range.
    pub fn on_trade(&mut self, print: &TradePrint) -> Result<(), OmsError> {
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
    /// # Errors
    ///
    /// [`OmsError::Venue`] when `advance` fails, [`OmsError::UnknownOrder`] for
    /// an event naming an order the epoch does not hold, and the append errors
    /// of the private writer.
    pub fn pump(&mut self, now: Timestamp) -> Result<Vec<VenueEvent>, OmsError> {
        let now = truncate(now);
        self.venue.advance(now)?;
        let events = self.venue.drain();
        for event in &events {
            self.apply_venue_event(event)?;
        }
        self.buffered.extend(events.iter().cloned());
        self.release_finished_flattens();
        Ok(events)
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
    /// `FEE_CHARGED`.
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
        let fill_seq = self.append(
            Actor::System,
            book,
            LedgerEvent::OrderFilled {
                book,
                fill: Box::new(fill),
            },
            at,
        )?;
        if draft.fee.amount.is_zero() {
            // A zero fee changes no balance and no fee total; the fill's own
            // `fee_usd` already records it. Appending `FEE_CHARGED 0` would only
            // add noise to every replay.
            return Ok(());
        }
        let entry = self.prepare(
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
        )?;
        self.commit(&entry)?;
        Ok(())
    }
}
