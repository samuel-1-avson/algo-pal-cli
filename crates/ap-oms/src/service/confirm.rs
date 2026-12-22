//! Confirming a pending intent: TTL, fresh market data, fresh risk, submit.

use ap_core::IntentId;
use ap_core::enums::{Actor, OperationalMode, OrderStatus, OrderType, TimeInForce};
use ap_core::ledger::{BookId, LedgerEvent};
use ap_core::money::Qty;
use ap_core::types::Order;
use ap_store::projection::IntentPhase;

use jiff::Timestamp;
use rust_decimal::Decimal;

use crate::error::TransitionError;
use crate::intent::{
    IntentInput, IntentInputKind, IntentLifecycle, IntentOutcome, intent_transition,
};
use crate::venue::{ExecutionVenue, SubmitRequest, TrailingStop};

use super::commit::{book_of, check_actor_book, truncate};
use super::error::OmsError;
use super::risk_bridge::worst_price;
use super::{ConfirmOutcome, OmsService, PreviewRequest};

impl OmsService {
    /// Confirms a pending intent: TTL, fresh market data, fresh risk, submit.
    ///
    /// `now` at or after the intent's `expires_at` appends `INTENT_EXPIRED` and
    /// returns [`OmsError::Expired`]. A repeat confirmation returns
    /// [`ConfirmOutcome::AlreadyConfirmed`] and appends nothing. A blocked
    /// re-check appends `INTENT_REJECTED` and returns
    /// [`ConfirmOutcome::Rejected`] with the reasons.
    ///
    /// # Errors
    ///
    /// [`OmsError::UnknownIntent`], [`OmsError::ActorNotAllowed`],
    /// [`OmsError::Transition`], [`OmsError::Expired`], [`OmsError::NoQuote`],
    /// [`OmsError::Quote`], [`OmsError::Blackout`], [`OmsError::MissingMark`],
    /// [`OmsError::Ledger`], [`OmsError::Store`] and [`OmsError::Venue`].
    #[allow(clippy::too_many_lines)]
    pub fn confirm(
        &mut self,
        actor: Actor,
        intent_id: IntentId,
        now: Timestamp,
    ) -> Result<ConfirmOutcome, OmsError> {
        let now = truncate(now);
        let intent = self
            .intents
            .get(&intent_id)
            .cloned()
            .ok_or(OmsError::UnknownIntent { intent: intent_id })?;
        let book = book_of(intent.bot_id);
        check_actor_book(actor, book, "confirm")?;
        let state = self.intent_state(intent_id)?;
        let lifecycle = IntentLifecycle {
            phase: state.phase,
            order_id: state.order_id,
            created_at: state.created_at,
            expires_at: state.expires_at,
        };
        if lifecycle.phase == IntentPhase::Confirmed {
            let order_id = lifecycle.order_id.ok_or(OmsError::InvalidOrder {
                reason: "a confirmed intent has no order id in the projection".to_owned(),
            })?;
            return match intent_transition(&lifecycle, &IntentInput::Confirm { order_id, now })? {
                IntentOutcome::AlreadyConfirmed(order_id) => {
                    Ok(ConfirmOutcome::AlreadyConfirmed(order_id))
                }
                IntentOutcome::Changed(_) => Ok(ConfirmOutcome::AlreadyConfirmed(order_id)),
            };
        }
        if lifecycle.phase.is_terminal() {
            // B-49 (i): never emit INTENT_EXPIRED for an intent that is already
            // rejected or expired, whatever its clock says.
            return Err(OmsError::from(TransitionError::InvalidIntentTransition {
                from: lifecycle.phase,
                input: IntentInputKind::Confirm,
            }));
        }
        let order_id = self.new_order_id(now)?;
        match intent_transition(&lifecycle, &IntentInput::Confirm { order_id, now }) {
            Ok(IntentOutcome::AlreadyConfirmed(order_id)) => {
                return Ok(ConfirmOutcome::AlreadyConfirmed(order_id));
            }
            Ok(IntentOutcome::Changed(_)) => {}
            Err(TransitionError::TtlElapsed { expires_at, .. }) => {
                self.append(actor, book, LedgerEvent::IntentExpired { intent_id }, now)?;
                return Err(OmsError::Expired {
                    intent: intent_id,
                    expires_at,
                });
            }
            Err(source) => return Err(OmsError::from(source)),
        }

        let policy = self.effective_policy()?;
        let quote = self.fetch_quote(&intent.symbol)?;
        // P0-3: confirm re-risks at the same worst-case price as preview, and
        // against the quote as it is now. If the market has moved past the caps
        // the evaluation below refuses, and no order is created.
        let reference_price = worst_price(
            intent.order_type,
            intent.limit_price,
            intent.stop_price,
            intent.trailing_distance_bps,
            intent.side,
            &quote,
        )?;
        self.feed_book(&intent.symbol)?;
        self.ensure_day_rolled(now)?;
        // P0-2: the submitting book's own position decides "reducing".
        let portfolio = self.portfolio_for_risk(
            book,
            &intent.symbol,
            intent.side,
            intent.qty,
            intent.reduce_only,
        )?;
        let instrument =
            self.instruments
                .get(&intent.symbol)
                .cloned()
                .ok_or(OmsError::UnknownInstrument {
                    symbol: intent.symbol.clone(),
                })?;
        let request = PreviewRequest {
            book,
            symbol: intent.symbol.clone(),
            side: intent.side,
            order_type: intent.order_type,
            qty: intent.qty,
            limit_price: intent.limit_price,
            stop_price: intent.stop_price,
            trailing: intent
                .trailing_distance_bps
                .map(|distance_bps| TrailingStop { distance_bps }),
            time_force: intent.time_in_force,
            expires_at: intent.gtd_expires_at,
            reduce_only: intent.reduce_only,
            client_order_id: intent.client_order_id.clone(),
        };
        let only_closes = self.only_closes(&request)?;
        let context = self.eval_context(&policy, now, only_closes)?;
        let evaluation = self.evaluate_risk(
            &request,
            &instrument,
            &quote,
            &portfolio,
            &policy,
            &context,
            actor,
        )?;
        if !evaluation.approved {
            let reasons = evaluation.blocked_reasons.clone();
            let reason = reasons.join("; ");
            self.append(
                actor,
                book,
                LedgerEvent::IntentRejected { intent_id, reason },
                now,
            )?;
            return Ok(ConfirmOutcome::Rejected { reasons });
        }

        // An order that can only close has skipped the exposure checks, flagged or
        // not. It is recorded and worked as reduce-only below, so that nothing
        // that fills before it can turn it into an opening order (AP-003).
        let time_in_force = intent.time_in_force.unwrap_or(TimeInForce::Gtc);
        let expires_at = if time_in_force == TimeInForce::Gtd {
            Some(
                intent
                    .gtd_expires_at
                    .ok_or(OmsError::MissingExpiry { intent: intent_id })?,
            )
        } else {
            None
        };
        let trailing = if intent.order_type == OrderType::StopLoss && intent.stop_price.is_none() {
            Some(TrailingStop {
                distance_bps: intent
                    .trailing_distance_bps
                    .ok_or(OmsError::MissingTrailing { intent: intent_id })?,
            })
        } else {
            None
        };
        let requested_price = intent.limit_price.unwrap_or(reference_price);
        let order = Order {
            id: order_id,
            intent_id,
            client_order_id: intent.client_order_id.clone(),
            symbol: intent.symbol.clone(),
            side: intent.side,
            order_type: intent.order_type,
            time_in_force: intent.time_in_force,
            qty: intent.qty,
            filled_qty: Qty::ZERO,
            requested_price,
            stop_price: intent.stop_price,
            take_profit_price: intent.take_profit_price,
            stop_loss_price: intent.stop_loss_price,
            twap_slices: intent.twap_slices,
            twap_slices_done: None,
            trailing_distance_bps: trailing.map(|stop| stop.distance_bps),
            gtd_expires_at: expires_at,
            fill_price: None,
            fee_usd: Decimal::ZERO,
            slippage_usd: Decimal::ZERO,
            status: OrderStatus::Submitted,
            mode: OperationalMode::Paper,
            provider: intent.provider,
            bot_id: intent.bot_id,
            reduce_only: only_closes,
            realized_pnl_usd: None,
            exit_reason: None,
            rejection_reason: None,
            created_at: now,
            updated_at: now,
        };
        let submit = SubmitRequest {
            client_order_id: intent.client_order_id.clone(),
            book,
            symbol: intent.symbol.clone(),
            side: intent.side,
            order_type: intent.order_type,
            qty: intent.qty,
            limit_price: intent.limit_price,
            stop_price: intent.stop_price,
            trailing,
            time_in_force,
            expires_at,
            reduce_only: only_closes,
        };
        // The position this order may open has to be valued from its first
        // fill, so the quote it was risked at is recorded as the mark when the
        // ledger has none, or only an old one (AP-002).
        let mut batch = Vec::with_capacity(3);
        if let Some(mark) = self.due_mark(&quote)? {
            batch.push(self.prepare(Actor::System, BookId::Manual, mark, None, now)?);
        }
        let confirmed_seq = self
            .projection
            .last_seq()
            .checked_add(if batch.is_empty() { 1 } else { 2 })
            .ok_or(OmsError::Overflow { what: "seq" })?;
        let confirmed_entry = self.prepare(
            actor,
            book,
            LedgerEvent::IntentConfirmed {
                intent_id,
                order_id,
            },
            None,
            now,
        )?;
        let submitted_entry = self.prepare(
            actor,
            book,
            LedgerEvent::OrderSubmitted {
                book,
                order: Box::new(order.clone()),
            },
            Some(confirmed_seq),
            now,
        )?;
        // Every event must be acceptable before the venue sees the order, so a
        // ledger refusal cannot leave a live order behind. They are also
        // appended in one transaction, so a crash cannot confirm an intent
        // without recording its order (the log is the truth on restart).
        batch.extend([confirmed_entry, submitted_entry]);
        self.dry_run_chain(&batch)?;
        self.venue.submit(submit, order_id, now)?;
        if let Err(source) = self.commit_batch(&batch) {
            // The ledger refused the batch; take the venue order back rather
            // than leave an untracked live order. If the venue refuses too, the
            // order stays live with no ledger record, so report both failures
            // (B-58 (f)) instead of dropping the cancel error.
            if let Err(cancel) = self.venue.cancel(order_id, now) {
                return Err(OmsError::RollbackFailed {
                    order_id,
                    source: Box::new(source),
                    cancel,
                });
            }
            self.rolled_back.insert(order_id);
            return Err(source);
        }
        self.orders.insert(order_id, order);
        Ok(ConfirmOutcome::Order(order_id))
    }
}
