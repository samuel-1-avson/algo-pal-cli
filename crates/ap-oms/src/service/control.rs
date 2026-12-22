//! Operator controls: the kill switch and flattening.

use ap_core::OrderId;
use ap_core::enums::{Actor, OrderSide, OrderType, TimeInForce};
use ap_core::ledger::{BookId, Epoch, KillSwitchLevel, LedgerEvent};
use ap_core::money::{Money, Qty};
use ap_core::types::RiskPolicy;

use jiff::{SignedDuration, Timestamp};

use super::commit::{check_actor_book, truncate};
use super::error::{FailedStep, OmsError};
use super::{ConfirmOutcome, OmsService, PreviewRequest};

/// How long a `FLATTEN` in force waits before it looks again for something to
/// close, in milliseconds.
const FLATTEN_AGAIN_MS: i64 = 5_000;

/// The most characters of a kill-switch reason that are recorded.
pub const MAX_REASON_CHARS: usize = 500;

impl OmsService {
    /// Replaces the account risk policy in the ledger.
    ///
    /// The policy is validated first, so an unenforceable limit is refused
    /// before anything is appended. It is account-level state: only the
    /// operator or system may set it, and the change is recorded as
    /// `RISK_POLICY_SET` with the calling actor.
    ///
    /// Switching the blackout window on needs a calendar that answers now:
    /// without one the window would refuse every order that adds risk (F03).
    /// Other limits can change, and the window can be switched off, at any time.
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`] for any other actor,
    /// [`OmsError::InvalidPolicy`] for a limit the evaluator cannot enforce, and
    /// [`OmsError::BlackoutNotEnabled`] when the calendar does not answer.
    pub fn set_risk_policy(
        &mut self,
        actor: Actor,
        policy: RiskPolicy,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        let now = truncate(now);
        if !matches!(actor, Actor::Operator | Actor::System) {
            return Err(OmsError::actor_not_allowed(
                actor,
                BookId::Manual,
                "set the risk policy",
                "account-level events are operator/system only",
            ));
        }
        policy.validate().map_err(|error| OmsError::InvalidPolicy {
            field: error.field(),
            reason: error.reason(),
        })?;
        if policy.blackout_window_enabled && !self.effective_policy()?.blackout_window_enabled {
            self.blackout
                .events(now)
                .map_err(|source| OmsError::BlackoutNotEnabled { source })?;
        }
        self.append(
            actor,
            BookId::Manual,
            LedgerEvent::RiskPolicySet {
                policy: Box::new(policy),
            },
            now,
        )
        .map(drop)
    }

    /// Credits paper cash to `book`, returning the appended `seq`.
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`] for non-operator actors,
    /// [`OmsError::InvalidAmount`] for zero, negative, or foreign-currency
    /// cash, and [`OmsError::AccountNotOpen`] when the account is not open.
    pub fn deposit_cash(
        &mut self,
        actor: Actor,
        book: BookId,
        amount: Money,
        now: Timestamp,
    ) -> Result<u64, OmsError> {
        Self::check_cash_actor(actor, book, "deposit paper cash")?;
        let account = self.account_state()?;
        if amount.currency() != account.currency {
            return Err(OmsError::InvalidAmount {
                reason: format!(
                    "cash is in {}, the account reports in {}",
                    amount.currency(),
                    account.currency
                ),
            });
        }
        if amount.amount() <= 0.into() {
            return Err(OmsError::InvalidAmount {
                reason: "cash amount must be positive".to_owned(),
            });
        }
        self.append(
            actor,
            book,
            LedgerEvent::CashDeposited { book, amount },
            truncate(now),
        )
    }

    /// Debits paper cash from `book`, returning the appended `seq`.
    ///
    /// Refuses to take more cash than the book holds: a withdrawal is an
    /// operator cash movement, not a way to borrow against the account.
    ///
    /// # Errors
    ///
    /// As [`deposit_cash`](Self::deposit_cash), plus
    /// [`OmsError::InvalidAmount`] when the book has less cash than requested.
    pub fn withdraw_cash(
        &mut self,
        actor: Actor,
        book: BookId,
        amount: Money,
        now: Timestamp,
    ) -> Result<u64, OmsError> {
        Self::check_cash_actor(actor, book, "withdraw paper cash")?;
        let account = self.account_state()?;
        if amount.currency() != account.currency {
            return Err(OmsError::InvalidAmount {
                reason: format!(
                    "cash is in {}, the account reports in {}",
                    amount.currency(),
                    account.currency
                ),
            });
        }
        if amount.amount() <= 0.into() {
            return Err(OmsError::InvalidAmount {
                reason: "cash amount must be positive".to_owned(),
            });
        }
        let cash = account
            .ledger
            .books
            .get(&book)
            .map_or(0.into(), |state| state.cash);
        if amount.amount() > cash {
            return Err(OmsError::InvalidAmount {
                reason: format!(
                    "book {book} holds ${cash}; cannot withdraw ${}",
                    amount.amount()
                ),
            });
        }
        self.append(
            actor,
            book,
            LedgerEvent::CashWithdrawn { book, amount },
            truncate(now),
        )
    }

    /// Starts a fresh paper epoch with `starting_cash` in the manual book.
    ///
    /// Earlier events stay in the log (M5). Open orders in the previous epoch
    /// make the reset fail: cancel them first.
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`], [`OmsError::InvalidAmount`], or any
    /// lifecycle error the projection raises for open orders.
    pub fn reset_paper_account(
        &mut self,
        actor: Actor,
        starting_cash: Money,
        now: Timestamp,
    ) -> Result<Epoch, OmsError> {
        Self::check_cash_actor(actor, BookId::Manual, "reset the paper account")?;
        let account = self.account_state()?;
        if account
            .ledger
            .orders
            .values()
            .any(|order| order.phase.is_open())
        {
            return Err(OmsError::InvalidAmount {
                reason: "cancel open orders before resetting the paper account".to_owned(),
            });
        }
        if starting_cash.currency() != account.currency {
            return Err(OmsError::InvalidAmount {
                reason: format!(
                    "cash is in {}, the account reports in {}",
                    starting_cash.currency(),
                    account.currency
                ),
            });
        }
        if starting_cash.amount() <= 0.into() {
            return Err(OmsError::InvalidAmount {
                reason: "starting cash must be positive".to_owned(),
            });
        }
        let epoch = account
            .epoch
            .next()
            .map_err(|_| OmsError::Overflow { what: "epoch" })?;
        let mut entry = self.prepare(
            actor,
            BookId::Manual,
            LedgerEvent::PaperAccountReset {
                epoch,
                starting_cash,
            },
            None,
            truncate(now),
        )?;
        entry.epoch = epoch;
        self.commit(&entry)?;
        Ok(epoch)
    }

    fn check_cash_actor(actor: Actor, book: BookId, what: &'static str) -> Result<(), OmsError> {
        if matches!(actor, Actor::Operator | Actor::System) {
            return Ok(());
        }
        Err(OmsError::actor_not_allowed(
            actor,
            book,
            what,
            "paper cash controls are operator/system only",
        ))
    }

    /// Sets the effective kill switch and performs the level's obligations.
    ///
    /// `HALT_NEW` and `FLATTEN` refuse new risk while an order that can only
    /// close still passes. `HALT_NEW` also cancels every open order that could
    /// add risk and keeps the others, because a halt that lets a resting order
    /// buy has not halted anything (AP-005). `FLATTEN` cancels every open order
    /// and submits a reduce-only market order for every open position, returning
    /// those order ids. `DISCONNECT` cancels every open order and refuses
    /// everything but reads (D-049 (5)).
    ///
    /// The obligations last as long as the level does: [`tick`](Self::tick)
    /// repeats them for an order or a position that shows up later.
    ///
    /// The level is recorded first, and every obligation is then attempted:
    /// one order or one position that fails never shields the next (AP-001).
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`] for a non-operator/system actor, the
    /// append errors of the private writer when the level itself cannot be
    /// recorded, and [`OmsError::Incomplete`] naming every step that failed.
    pub fn set_kill_switch(
        &mut self,
        actor: Actor,
        level: Option<KillSwitchLevel>,
        now: Timestamp,
    ) -> Result<Vec<OrderId>, OmsError> {
        self.set_kill_switch_because(actor, level, "", now)
    }

    /// [`set_kill_switch`](Self::set_kill_switch) with the reason to record.
    ///
    /// The reason becomes one line of at most [`MAX_REASON_CHARS`] characters:
    /// it is printed in terminals, so control characters turn into spaces. A
    /// blank one is recorded as `set by <actor>`.
    ///
    /// # Errors
    ///
    /// Those of [`set_kill_switch`](Self::set_kill_switch).
    pub fn set_kill_switch_because(
        &mut self,
        actor: Actor,
        level: Option<KillSwitchLevel>,
        reason: &str,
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
        let mut reason = one_line(reason);
        if reason.is_empty() {
            reason = format!("set by {actor}");
        }
        self.append(
            actor,
            BookId::Manual,
            LedgerEvent::KillSwitchSet { level, reason },
            now,
        )?;
        self.enforce_kill_switch(actor, level, now)
    }

    /// Repeats what the kill switch in force demands.
    ///
    /// An order that was on its way to the venue when the switch was set can
    /// still fill before its cancel lands, and a close can fail for want of a
    /// quote. Neither may outlast the level that forbids it.
    pub(super) fn uphold_kill_switch(&mut self, now: Timestamp) -> Result<(), OmsError> {
        let level = self.effective_policy()?.kill_switch_level;
        if level == Some(KillSwitchLevel::Flatten)
            && self.flatten_again_at.is_some_and(|again| now < again)
        {
            return Ok(());
        }
        self.enforce_kill_switch(Actor::System, level, now)
            .map(drop)
    }

    /// Cancels and closes what `level` does not allow, and returns the closing
    /// orders.
    fn enforce_kill_switch(
        &mut self,
        actor: Actor,
        level: Option<KillSwitchLevel>,
        now: Timestamp,
    ) -> Result<Vec<OrderId>, OmsError> {
        let mut orders = Vec::new();
        let mut failures = Vec::new();
        match level {
            None => {}
            Some(KillSwitchLevel::Flatten) => {
                self.flatten_again_at = now
                    .checked_add(SignedDuration::from_millis(FLATTEN_AGAIN_MS))
                    .ok();
                for book in self.books()? {
                    match self.flatten(actor, book, now) {
                        Ok(submitted) => orders.extend(submitted),
                        Err(OmsError::Incomplete {
                            submitted,
                            failures: failed,
                        }) => {
                            orders.extend(submitted);
                            failures.extend(failed);
                        }
                        Err(error) => failures.push(failed_step(book, "flatten", &error)),
                    }
                }
            }
            // A level this build does not know cancels everything, like
            // DISCONNECT (fail closed).
            Some(level) => {
                let keep_closes = level == KillSwitchLevel::HaltNew;
                for (book, order_id) in self.orders_to_stop(keep_closes)? {
                    self.cancel_if_open(actor, book, order_id, now, &mut failures);
                }
            }
        }
        finish(orders, failures)
    }

    /// The open orders that have no cancel on its way yet, without those that
    /// can only close when `keep_closes` is set.
    fn orders_to_stop(&self, keep_closes: bool) -> Result<Vec<(BookId, OrderId)>, OmsError> {
        let only_closes = |order_id: &OrderId| {
            self.orders
                .get(order_id)
                .is_some_and(|order| order.reduce_only)
        };
        Ok(self
            .account_state()?
            .ledger
            .orders
            .iter()
            .filter(|(order_id, order)| {
                order.phase.is_open()
                    && !order.cancel_requested
                    && !(keep_closes && only_closes(order_id))
            })
            .map(|(order_id, order)| (order.book, *order_id))
            .collect())
    }

    /// Cancels one order on the way to a safer state, collecting a failure
    /// instead of returning it. An order that has just finished is no failure.
    fn cancel_if_open(
        &mut self,
        actor: Actor,
        book: BookId,
        order_id: OrderId,
        now: Timestamp,
        failures: &mut Vec<FailedStep>,
    ) {
        match self.cancel(actor, order_id, now) {
            Ok(()) | Err(OmsError::OrderNotOpen { .. }) => {}
            Err(error) => failures.push(failed_step(book, &order_id.to_string(), &error)),
        }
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
    /// Every order and every position is attempted, whatever happened to the
    /// one before it (AP-001).
    ///
    /// # Errors
    ///
    /// [`OmsError::ActorNotAllowed`], and [`OmsError::Incomplete`] when a
    /// cancel failed or a position could not be closed: it has no mark or no
    /// quote, or the risk re-check refused the close.
    pub fn flatten(
        &mut self,
        actor: Actor,
        book: BookId,
        now: Timestamp,
    ) -> Result<Vec<OrderId>, OmsError> {
        let now = truncate(now);
        check_actor_book(actor, book, "flatten")?;
        self.release_finished_flattens();
        // One unmarked position anywhere makes the whole account unvaluable and
        // so refuses every close. A position that stays unmarked is reported
        // below, by name, when its own close fails.
        let _ = self.refresh_marks(now);
        let mut failures = Vec::new();
        for order_id in self.open_orders_on(book)? {
            // A working close is kept, not canceled: the venue may still fill it
            // before a cancel lands (B-53).
            if !self.flattening.values().any(|working| *working == order_id) {
                self.cancel_if_open(actor, book, order_id, now, &mut failures);
            }
        }
        let mut orders = Vec::new();
        // Read after the cancels: settling a forgotten order records whatever
        // the venue had filled but not reported, which can change a position.
        for (symbol, qty) in self.open_positions_on(book)? {
            if let Some(working) = self.flattening.get(&(book, symbol.clone())) {
                // A second flatten before pump reuses the working close (B-53).
                orders.push(*working);
                continue;
            }
            match self.close_position(actor, book, &symbol, qty, now) {
                Ok(order_id) => {
                    self.flattening.insert((book, symbol), order_id);
                    orders.push(order_id);
                }
                Err(error) => failures.push(failed_step(book, &symbol, &error)),
            }
        }
        finish(orders, failures)
    }

    /// Submits the reduce-only market order that closes one position.
    fn close_position(
        &mut self,
        actor: Actor,
        book: BookId,
        symbol: &str,
        qty: Qty,
        now: Timestamp,
    ) -> Result<OrderId, OmsError> {
        self.mark_price(symbol)?;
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
            symbol: symbol.to_owned(),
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
                Ok(order_id)
            }
            ConfirmOutcome::Rejected { reasons } => Err(OmsError::FlattenRejected {
                book,
                reason: reasons.join("; "),
            }),
        }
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

/// `text` as one printable line: every run of white space or control characters
/// becomes one space, and anything past [`MAX_REASON_CHARS`] is dropped.
fn one_line(text: &str) -> String {
    let words: Vec<&str> = text
        .split(|character: char| character.is_whitespace() || character.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    words.join(" ").chars().take(MAX_REASON_CHARS).collect()
}

/// The record of one step that failed.
fn failed_step(book: BookId, target: &str, error: &OmsError) -> FailedStep {
    FailedStep {
        book,
        target: target.to_owned(),
        reason: error.to_string(),
    }
}

/// The closing orders, or [`OmsError::Incomplete`] when any step failed.
fn finish(orders: Vec<OrderId>, failures: Vec<FailedStep>) -> Result<Vec<OrderId>, OmsError> {
    if failures.is_empty() {
        Ok(orders)
    } else {
        Err(OmsError::Incomplete {
            submitted: orders,
            failures,
        })
    }
}
