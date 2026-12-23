//! The single write door and the actor/book rules that guard it.

use ap_core::enums::Actor;
use ap_core::ledger::{BookId, LedgerEntry, LedgerEvent};
use ap_core::{BotId, CorrelationId};

use jiff::Timestamp;

use super::OmsService;
use super::error::OmsError;

impl OmsService {
    /// Names the client kind recorded on every entry this service writes.
    ///
    /// The daemon sets `cli` or `app` from the authenticated IPC key before a
    /// request, and `engine` for its own loop; a direct CLI opens with `cli`.
    pub fn set_caller_client(&mut self, caller_client: Option<&str>) {
        self.caller_client = caller_client.map(str::to_owned);
    }

    /// The client kind currently recorded on new entries.
    #[must_use]
    pub fn caller_client(&self) -> Option<&str> {
        self.caller_client.as_deref()
    }

    /// Wraps `event` in an entry for the current epoch, truncates `at` and
    /// enforces the actor and book rules.
    pub(super) fn prepare(
        &self,
        actor: Actor,
        book: BookId,
        event: LedgerEvent,
        causation_seq: Option<u64>,
        at: Timestamp,
    ) -> Result<LedgerEntry, OmsError> {
        enforce_actor(actor, book, &event, "write")?;
        if let Some(event_book) = event.book()
            && event_book != book
        {
            return Err(OmsError::BookMismatch { book, event_book });
        }
        let account =
            self.projection
                .account(&self.config.account)
                .ok_or(OmsError::AccountNotOpen {
                    account: self.config.account,
                })?;
        Ok(LedgerEntry {
            at: truncate(at),
            actor,
            caller_client: self.caller_client.clone(),
            account: self.config.account,
            epoch: account.epoch,
            correlation: correlation_of(&event),
            causation_seq,
            event,
        })
    }

    /// [`commit_batch`](Self::commit_batch) for one entry, returning its `seq`.
    pub(super) fn commit(&mut self, entry: &LedgerEntry) -> Result<u64, OmsError> {
        self.commit_batch(std::slice::from_ref(entry))?;
        Ok(self.projection.last_seq())
    }

    /// Dry-runs and appends several entries in one store transaction.
    ///
    /// The entries are applied to the live projection only after the whole
    /// batch committed, so a multi-event operation (for example
    /// `INTENT_CONFIRMED` plus `ORDER_SUBMITTED`) is atomic in the log: a crash
    /// can never leave the confirmed intent without its order.
    ///
    /// The dry run is only as good as the state it ran on, so the store takes
    /// the batch only while the log still ends where this projection does. A
    /// second writer gets [`StoreError::HeadMoved`](ap_store::StoreError::HeadMoved)
    /// instead of an entry the next open would refuse (AP-007).
    pub(super) fn commit_batch(&mut self, entries: &[LedgerEntry]) -> Result<(), OmsError> {
        let head = self.projection.last_seq();
        let start = head
            .checked_add(1)
            .ok_or(OmsError::Overflow { what: "seq" })?;
        // Validate against live state with a key-level undo log instead of
        // cloning the whole projection (AP-022): append cost must not grow
        // with the account's accumulated history.
        self.projection.dry_run_batch(entries)?;
        let stored = self.store.append_after(head, entries)?;
        for (offset, event) in stored.iter().enumerate() {
            let seq = start
                .checked_add(
                    u64::try_from(offset).map_err(|_| OmsError::Overflow { what: "batch seq" })?,
                )
                .ok_or(OmsError::Overflow { what: "batch seq" })?;
            self.projection.apply_entry(seq, &event.entry)?;
        }
        // The events are durable from here on. Reporting a failed snapshot as a
        // failed write would make the caller write them again (AP-006).
        if let Some(every) = self.config.snapshot_every {
            match self.store.maybe_snapshot(&self.projection, every) {
                Ok(Some(_)) => self.snapshot_error = None,
                Ok(None) => {}
                Err(error) => self.snapshot_error = Some(error),
            }
        }
        Ok(())
    }

    /// Dry-runs a chain of entries against the live state with rollback, so a
    /// multi-event operation can be validated before its first write without
    /// cloning accumulated history (`AP-022`).
    pub(super) fn dry_run_chain(&mut self, entries: &[LedgerEntry]) -> Result<(), OmsError> {
        self.projection.dry_run_batch(entries)?;
        Ok(())
    }

    /// Applies the actor rules and appends one event through [`commit`].
    pub(super) fn append(
        &mut self,
        actor: Actor,
        book: BookId,
        event: LedgerEvent,
        at: Timestamp,
    ) -> Result<u64, OmsError> {
        let entry = self.prepare(actor, book, event, None, at)?;
        self.commit(&entry)
    }
}

/// Whether an event changes the account rather than one book. A bot may not
/// emit one (audit M3).
const fn is_account_level(event: &LedgerEvent) -> bool {
    matches!(
        event,
        LedgerEvent::AccountOpened { .. }
            | LedgerEvent::PaperAccountReset { .. }
            | LedgerEvent::DayRolled { .. }
            | LedgerEvent::RiskPolicySet { .. }
            | LedgerEvent::KillSwitchSet { .. }
            | LedgerEvent::BudgetSet { .. }
            | LedgerEvent::MarkUpdated { .. }
    )
}

/// Enforces the actor and book rules for one event.
fn enforce_actor(
    actor: Actor,
    book: BookId,
    event: &LedgerEvent,
    operation: &'static str,
) -> Result<(), OmsError> {
    if let Actor::Bot(bot) = actor {
        if is_account_level(event) {
            return Err(OmsError::actor_not_allowed(
                actor,
                book,
                operation,
                "account-level events are operator/system only",
            ));
        }
        if book != BookId::Bot(bot) {
            return Err(OmsError::actor_not_allowed(
                actor,
                book,
                operation,
                "a bot may act only on its own book",
            ));
        }
    }
    if needs_approval(actor)
        && !matches!(
            event,
            LedgerEvent::IntentCreated { .. } | LedgerEvent::IntentRejected { .. }
        )
    {
        return Err(OmsError::actor_not_allowed(
            actor,
            book,
            operation,
            PROPOSE_ONLY_REASON,
        ));
    }
    Ok(())
}

/// Refuses a bot acting on a book it does not own, and an agent, MCP client or
/// plugin acting on anything but a proposal (B-57, D-056).
pub(super) fn check_actor_book(
    actor: Actor,
    book: BookId,
    operation: &'static str,
) -> Result<(), OmsError> {
    if let Actor::Bot(bot) = actor
        && book != BookId::Bot(bot)
    {
        return Err(OmsError::actor_not_allowed(
            actor,
            book,
            operation,
            "a bot may act only on its own book",
        ));
    }
    if needs_approval(actor) && operation != "preview" {
        return Err(OmsError::actor_not_allowed(
            actor,
            book,
            operation,
            PROPOSE_ONLY_REASON,
        ));
    }
    Ok(())
}

/// Why an agent, MCP client or plugin may only propose (B-57, D-056).
const PROPOSE_ONLY_REASON: &str =
    "an agent, MCP client or plugin may only propose an intent; an operator approves it (D-056)";

/// True for the actors that may propose an intent but not write a book: agents,
/// MCP clients and plugins. Their intents wait for an operator's approval (D-056).
pub(super) const fn needs_approval(actor: Actor) -> bool {
    matches!(actor, Actor::Agent(_) | Actor::Mcp(_) | Actor::Plugin(_))
}

/// The correlation an event belongs to: its intent or order id (D-049 (1)).
fn correlation_of(event: &LedgerEvent) -> Option<CorrelationId> {
    let ulid = match event {
        LedgerEvent::IntentCreated { intent, .. } => intent.id.as_ulid(),
        LedgerEvent::IntentApprovalRequested { intent_id }
        | LedgerEvent::IntentApproved { intent_id }
        | LedgerEvent::IntentConfirmed { intent_id, .. }
        | LedgerEvent::IntentRejected { intent_id, .. }
        | LedgerEvent::IntentExpired { intent_id } => intent_id.as_ulid(),
        LedgerEvent::OrderSubmitted { order, .. } => order.id.as_ulid(),
        LedgerEvent::OrderAccepted { order_id, .. }
        | LedgerEvent::OrderProgressed { order_id, .. }
        | LedgerEvent::OrderRejected { order_id, .. }
        | LedgerEvent::OrderCancelRequested { order_id, .. }
        | LedgerEvent::OrderCanceled { order_id }
        | LedgerEvent::OrderExpired { order_id }
        | LedgerEvent::FeeCharged { order_id, .. } => order_id.as_ulid(),
        LedgerEvent::OrderFilled { fill, .. } => fill.order_id.as_ulid(),
        _ => return None,
    };
    Some(CorrelationId::from_ulid(ulid))
}

/// Truncates an instant to whole milliseconds (B-49 (h)).
pub(super) fn truncate(at: Timestamp) -> Timestamp {
    Timestamp::from_millisecond(at.as_millisecond()).unwrap_or(at)
}

/// The book a bot id belongs to.
pub(super) const fn book_of(bot_id: Option<BotId>) -> BookId {
    match bot_id {
        Some(bot) => BookId::Bot(bot),
        None => BookId::Manual,
    }
}

/// The bot id a book requires, or `None` for the manual book.
pub(super) const fn bot_of(book: BookId) -> Option<BotId> {
    match book {
        BookId::Bot(bot) => Some(bot),
        // Manual, and any future book kind, carries no bot id; the projection
        // owns the authoritative rule for it.
        _ => None,
    }
}
