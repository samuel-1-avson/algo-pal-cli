//! Intent creation and approval: `preview`, `approve` and `deny`.

use ap_core::IntentId;
use ap_core::enums::{Actor, IntentStatus, OperationalMode};
use ap_core::ledger::{KillSwitchLevel, LedgerEvent};
use ap_core::types::{OrderIntent, RiskPolicy};

use jiff::Timestamp;

use crate::error::TransitionError;
use crate::intent::{
    IntentFingerprint, IntentInput, IntentLifecycle, Registration, intent_transition,
};

use super::commit::{bot_of, check_actor_book, needs_approval, truncate};
use super::error::OmsError;
use super::risk_bridge::worst_price;
use super::{OmsService, PreviewRequest};

impl OmsService {
    /// Validates and risk-evaluates an order, and records the intent.
    ///
    /// The intent gets fresh [`IntentId`] and [`OrderId`](ap_core::OrderId) values and a
    /// confirmation TTL of exactly 120 s. A blocked evaluation still records
    /// the intent and appends `INTENT_REJECTED`; the returned intent carries
    /// the evaluation either way. An identical `client_order_id` returns the
    /// original intent and appends nothing; a different fingerprint for the
    /// same id is a conflict.
    ///
    /// # Errors
    ///
    /// - [`OmsError::ActorNotAllowed`] when a bot names another book;
    /// - [`OmsError::KillSwitch`] when the effective level refuses the order;
    /// - [`OmsError::UnknownInstrument`], [`OmsError::InvalidOrder`] or
    ///   [`OmsError::Transition`] for a malformed request;
    /// - [`OmsError::NoQuote`], [`OmsError::Quote`] or [`OmsError::Blackout`]
    ///   when market data is unusable;
    /// - [`OmsError::Ledger`] when the dry run rejects a recorded event;
    /// - [`OmsError::Store`] when the append fails.
    #[allow(clippy::too_many_lines, clippy::needless_pass_by_value)]
    pub fn preview(
        &mut self,
        actor: Actor,
        request: PreviewRequest,
        now: Timestamp,
    ) -> Result<OrderIntent, OmsError> {
        let now = truncate(now);
        check_actor_book(actor, request.book, "preview")?;
        if request.client_order_id.trim().is_empty() {
            return Err(OmsError::from(TransitionError::EmptyClientOrderId));
        }
        let instrument = self.validated_instrument(&request, now)?;
        // Idempotency comes before any market read: a repeated preview of an
        // identical request returns the original intent even when the account
        // has since become unvaluable or a kill switch was raised.
        let fingerprint = fingerprint_of(&request);
        if let Some((existing, existing_id)) =
            self.client_order_ids.lookup(&request.client_order_id)
        {
            if *existing == fingerprint {
                return self
                    .intents
                    .get(&existing_id)
                    .cloned()
                    .ok_or(OmsError::UnknownIntent {
                        intent: existing_id,
                    });
            }
            return Err(OmsError::from(TransitionError::ClientOrderIdConflict {
                client_order_id: request.client_order_id.clone(),
                existing: existing_id,
            }));
        }
        let policy = self.effective_policy()?;
        let only_closes = self.only_closes(&request)?;
        check_kill_switch(&policy, only_closes)?;
        self.ensure_day_rolled(now)?;
        let quote = self.fetch_quote(&request.symbol)?;
        // P0-3: a limit-style order is risked at its worst case, not at the
        // mark, so the caps see the most the order can cost and the recorded
        // intent agrees with the verdict it carries.
        let reference_price = worst_price(
            request.order_type,
            request.limit_price,
            request.stop_price,
            request.trailing.map(|trailing| trailing.distance_bps),
            request.side,
            &quote,
        )?;
        let lifecycle = IntentLifecycle::created(now)?;
        let intent_id = self.new_intent_id(now)?;
        // P0-2: "is this reducing?" is answered by the submitting book alone.
        let portfolio = self.portfolio_for_risk(
            request.book,
            &request.symbol,
            request.side,
            request.qty,
            request.reduce_only,
        )?;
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
        let status = match (evaluation.approved, needs_approval(actor)) {
            (false, _) => IntentStatus::Rejected,
            (true, true) => IntentStatus::PendingApproval,
            (true, false) => IntentStatus::PendingConfirmation,
        };
        let intent = OrderIntent {
            id: intent_id,
            client_order_id: request.client_order_id.clone(),
            symbol: request.symbol.clone(),
            side: request.side,
            order_type: request.order_type,
            time_in_force: request.time_force,
            qty: request.qty,
            limit_price: request.limit_price,
            stop_price: request.stop_price,
            take_profit_price: None,
            stop_loss_price: None,
            twap_slices: None,
            trailing_distance_bps: request.trailing.map(|trailing| trailing.distance_bps),
            gtd_expires_at: request.expires_at.map(truncate),
            reference_price,
            provider: quote.provider,
            // The ledger keeps milliseconds. A live quote arrives stamped with
            // the adapter's receive instant, which carries nanoseconds; writing
            // those digits back as milliseconds would change the value, and the
            // store rightly refuses an event that cannot survive its own
            // canonical form. Truncate where market data enters the record.
            price_timestamp: truncate(quote.timestamp),
            reduce_only: request.reduce_only,
            mode: OperationalMode::Paper,
            bot_id: bot_of(request.book),
            status,
            risk_evaluation: evaluation,
            created_at: now,
            expires_at: lifecycle.expires_at,
        };
        // P0-11: the creation and its single outcome event are committed in one
        // store transaction. A crash can then never leave an intent with no
        // terminal or approval event and burn its client order id, and a batch
        // the projection refuses writes nothing at all.
        let created = self.prepare(
            actor,
            request.book,
            LedgerEvent::IntentCreated {
                book: request.book,
                intent: Box::new(intent.clone()),
            },
            None,
            now,
        )?;
        let created_seq = self
            .projection
            .last_seq()
            .checked_add(1)
            .ok_or(OmsError::Overflow { what: "seq" })?;
        let mut batch = vec![created];
        if !intent.risk_evaluation.approved {
            let reason = intent.risk_evaluation.blocked_reasons.join("; ");
            batch.push(self.prepare(
                actor,
                request.book,
                LedgerEvent::IntentRejected { intent_id, reason },
                Some(created_seq),
                now,
            )?);
        } else if intent.status == IntentStatus::PendingApproval {
            // The proposer cannot ask for its own approval; the service records
            // the request, and an operator decides (D-056).
            batch.push(self.prepare(
                Actor::System,
                request.book,
                LedgerEvent::IntentApprovalRequested { intent_id },
                None,
                now,
            )?);
        }
        self.commit_batch(&batch)?;
        // The id is registered only once its intent is durable: a failed batch
        // leaves no intent on disk, so burning the id would refuse a retry that
        // has nothing to collide with.
        if let Registration::Existing(existing_id) =
            self.client_order_ids
                .register(&request.client_order_id, fingerprint, intent_id)?
        {
            // Single writer, so this cannot race: the earlier lookup found no
            // entry. Report it rather than leave two intents claiming one id.
            return Err(OmsError::InvalidOrder {
                reason: format!(
                    "client order id {:?} was registered by {existing_id} during this preview",
                    request.client_order_id
                ),
            });
        }
        self.intents.insert(intent_id, intent.clone());
        Ok(intent)
    }

    /// Approves an intent that an agent, MCP client or plugin proposed, so that it
    /// can be confirmed (D-056). Only the operator or the system approves, and
    /// the approval must fall inside the intent's TTL, as the confirmation does.
    ///
    /// # Errors
    ///
    /// [`OmsError::UnknownIntent`]; [`OmsError::ActorNotAllowed`] for any other
    /// actor; [`OmsError::Expired`] when the TTL has elapsed (the intent is
    /// expired and `INTENT_EXPIRED` is appended); [`OmsError::Transition`] when
    /// the intent is not awaiting approval; and the append errors.
    pub fn approve(
        &mut self,
        actor: Actor,
        intent_id: IntentId,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        let now = truncate(now);
        let book = self.intent_book(intent_id)?;
        check_actor_book(actor, book, "approve")?;
        if !matches!(actor, Actor::Operator | Actor::System) {
            return Err(OmsError::actor_not_allowed(
                actor,
                book,
                "approve",
                "only the operator or the system approves an intent",
            ));
        }
        let lifecycle = self.intent_lifecycle(intent_id)?;
        match intent_transition(&lifecycle, &IntentInput::Approve { now }) {
            Ok(_) => {}
            Err(TransitionError::TtlElapsed { expires_at, .. }) => {
                self.append(actor, book, LedgerEvent::IntentExpired { intent_id }, now)?;
                return Err(OmsError::Expired {
                    intent: intent_id,
                    expires_at,
                });
            }
            Err(source) => return Err(OmsError::from(source)),
        }
        self.append(actor, book, LedgerEvent::IntentApproved { intent_id }, now)?;
        Ok(())
    }

    /// Denies an intent that is awaiting approval: it is rejected with `reason`
    /// and can no longer be approved or confirmed (D-056).
    ///
    /// # Errors
    ///
    /// [`OmsError::UnknownIntent`]; [`OmsError::ActorNotAllowed`] for any other
    /// actor; [`OmsError::Transition`] when the intent is not awaiting approval;
    /// and the append errors.
    pub fn deny(
        &mut self,
        actor: Actor,
        intent_id: IntentId,
        reason: impl Into<String>,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        let now = truncate(now);
        let book = self.intent_book(intent_id)?;
        check_actor_book(actor, book, "deny")?;
        if !matches!(actor, Actor::Operator | Actor::System) {
            return Err(OmsError::actor_not_allowed(
                actor,
                book,
                "deny",
                "only the operator or the system denies an intent",
            ));
        }
        let lifecycle = self.intent_lifecycle(intent_id)?;
        intent_transition(&lifecycle, &IntentInput::Reject)?;
        self.append(
            actor,
            book,
            LedgerEvent::IntentRejected {
                intent_id,
                reason: reason.into(),
            },
            now,
        )?;
        Ok(())
    }
}

/// Refuses an order the effective kill-switch level forbids before any intent
/// is written.
///
/// What counts is whether the order can only close, not whether its sender said
/// so: a bot never sets the flag, and a halt must not trap its position
/// (AP-013, D-035).
fn check_kill_switch(policy: &RiskPolicy, only_closes: bool) -> Result<(), OmsError> {
    match policy.kill_switch_level {
        Some(KillSwitchLevel::Disconnect) => Err(OmsError::KillSwitch {
            level: KillSwitchLevel::Disconnect,
            detail: "every order is refused, including a strictly reducing close".to_owned(),
        }),
        Some(level @ (KillSwitchLevel::HaltNew | KillSwitchLevel::Flatten)) if !only_closes => {
            Err(OmsError::KillSwitch {
                level,
                detail: "new risk is blocked; only an order that closes part of a position passes"
                    .to_owned(),
            })
        }
        _ => Ok(()),
    }
}

/// The idempotency fingerprint of a preview request.
///
/// It is built from the request alone, so a repeated preview can be recognised
/// before any quote, valuation or risk evaluation runs.
fn fingerprint_of(request: &PreviewRequest) -> IntentFingerprint {
    IntentFingerprint {
        book: request.book,
        symbol: request.symbol.clone(),
        side: request.side,
        order_type: request.order_type,
        time_in_force: request.time_force,
        qty: request.qty,
        limit_price: request.limit_price,
        stop_price: request.stop_price,
        take_profit_price: None,
        stop_loss_price: None,
        twap_slices: None,
        trailing_distance_bps: request.trailing.map(|trailing| trailing.distance_bps),
        gtd_expires_at: request.expires_at.map(truncate),
        reduce_only: request.reduce_only,
        mode: OperationalMode::Paper,
        bot_id: bot_of(request.book),
    }
}
