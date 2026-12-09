//! Operator controls: the kill switch and flattening.

use ap_core::OrderId;
use ap_core::enums::{Actor, OrderSide, OrderType, TimeInForce};
use ap_core::ledger::{BookId, KillSwitchLevel, LedgerEvent};

use jiff::Timestamp;

use super::commit::{check_actor_book, truncate};
use super::error::OmsError;
use super::{ConfirmOutcome, OmsService, PreviewRequest};

impl OmsService {
    /// Sets the effective kill switch and performs the level's obligations.
    ///
    /// `HALT_NEW` and `FLATTEN` refuse new risk while a reduce-only order still
    /// passes; `FLATTEN` also cancels every open order and submits a
    /// reduce-only market order for every open position, returning those order
    /// ids; `DISCONNECT` additionally cancels every open order and refuses
    /// everything but reads (D-049 (5)).
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`] for a non-operator/system actor, plus the
    /// errors of [`flatten`](Self::flatten), [`cancel`](Self::cancel) and
    /// the append errors of the private writer.
    pub fn set_kill_switch(
        &mut self,
        actor: Actor,
        level: Option<KillSwitchLevel>,
        now: Timestamp,
    ) -> Result<Vec<OrderId>, OmsError> {
        let now = truncate(now);
        if !matches!(actor, Actor::Operator | Actor::System) {
            return Err(OmsError::actor_not_allowed(
                actor,
                BookId::Manual,
                "set the kill switch",
                "account-level events are operator/system only",
            ));
        }
        let reason = format!("set by {actor}");
        self.append(
            actor,
            BookId::Manual,
            LedgerEvent::KillSwitchSet { level, reason },
            now,
        )?;
        let mut orders = Vec::new();
        match level {
            Some(KillSwitchLevel::Flatten) => {
                for book in self.books()? {
                    orders.extend(self.flatten(actor, book, now)?);
                }
            }
            Some(KillSwitchLevel::Disconnect) => {
                for book in self.books()? {
                    for order_id in self.open_orders_on(book)? {
                        self.cancel(actor, order_id, now)?;
                    }
                }
            }
            _ => {}
        }
        Ok(orders)
    }

    /// Cancels every open order on `book` and submits a reduce-only market
    /// order that closes every open position there.
    ///
    /// The quantity is the absolute position, the side is opposite, and a
    /// position whose mark is missing is an error, never a zero price. The
    /// returned ids are the flatten orders, in book and symbol order. A position
    /// that already has a working flatten order gets that order back, and no
    /// second close is submitted (B-53).
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`], [`OmsError::MissingMark`] for a position
    /// without a mark, [`OmsError::FlattenRejected`] when the risk re-check
    /// blocks a flat order, plus the errors of [`cancel`](Self::cancel) and
    /// [`confirm`](Self::confirm).
    pub fn flatten(
        &mut self,
        actor: Actor,
        book: BookId,
        now: Timestamp,
    ) -> Result<Vec<OrderId>, OmsError> {
        let now = truncate(now);
        check_actor_book(actor, book, "flatten")?;
        self.release_finished_flattens();
        for order_id in self.open_orders_on(book)? {
            // A working close is kept, not canceled: the venue may still fill it
            // before a cancel lands (B-53).
            if !self.flattening.values().any(|working| *working == order_id) {
                self.cancel(actor, order_id, now)?;
            }
        }
        let mut orders = Vec::new();
        for (symbol, qty) in self.open_positions_on(book)? {
            if let Some(working) = self.flattening.get(&(book, symbol.clone())) {
                // A second flatten before pump reuses the working close (B-53).
                orders.push(*working);
                continue;
            }
            self.mark_price(&symbol)?;
            let side = if qty.is_positive() {
                OrderSide::Sell
            } else {
                OrderSide::Buy
            };
            let quantity = qty.checked_abs().map_err(|_| OmsError::Overflow {
                what: "flatten quantity",
            })?;
            let request = PreviewRequest {
                book,
                symbol: symbol.clone(),
                side,
                order_type: OrderType::Market,
                qty: quantity,
                limit_price: None,
                stop_price: None,
                trailing: None,
                time_force: Some(TimeInForce::Ioc),
                expires_at: None,
                reduce_only: true,
                client_order_id: self.fresh_client_id("flatten")?,
            };
            let intent = self.preview(actor, request, now)?;
            match self.confirm(actor, intent.id, now)? {
                ConfirmOutcome::Order(order_id) | ConfirmOutcome::AlreadyConfirmed(order_id) => {
                    self.flattening.insert((book, symbol), order_id);
                    orders.push(order_id);
                }
                ConfirmOutcome::Rejected { reasons } => {
                    return Err(OmsError::FlattenRejected {
                        book,
                        reason: reasons.join("; "),
                    });
                }
            }
        }
        Ok(orders)
    }

    /// Drops every working flatten whose order has reached a terminal phase, so
    /// a later flatten of the same position submits a fresh close (B-53).
    pub(super) fn release_finished_flattens(&mut self) {
        let finished: Vec<(BookId, String)> = self
            .flattening
            .iter()
            .filter(|(_, order_id)| {
                !self
                    .order_state(**order_id)
                    .is_ok_and(|state| state.phase.is_open())
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in finished {
            self.flattening.remove(&key);
        }
    }
}
