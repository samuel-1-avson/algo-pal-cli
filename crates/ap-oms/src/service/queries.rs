//! Read-side access to the service's state.

use std::sync::Arc;

use ap_core::enums::OrderSide;
use ap_core::ledger::BookId;
use ap_core::money::{Price, Qty};
use ap_core::types::{Instrument, Order};
use ap_core::{AccountId, IntentId, OrderId};
use ap_store::projection::{AccountState, IntentState};
use ap_store::{EventStore, Projection, RestorePath, StoreError};

use crate::borrow::BorrowModel;
use crate::funding::FundingModel;
use crate::intent::IntentLifecycle;
use crate::venue::VenueEvent;

use super::OmsService;
use super::commit::book_of;
use super::error::OmsError;
use super::quote::BlackoutSource;
use super::rehydrate::Rehydrated;

impl OmsService {
    /// The live projection (read only).
    #[must_use]
    pub const fn projection(&self) -> &Projection {
        &self.projection
    }

    /// The account this service writes.
    #[must_use]
    pub const fn account(&self) -> &AccountId {
        &self.config.account
    }

    /// The event store (read only; every write is longer than `&self`).
    #[must_use]
    pub const fn store(&self) -> &EventStore {
        &self.store
    }

    /// Drops a live order from the paper venue without telling the ledger.
    ///
    /// Test support for recovery paths where the venue loses an order after
    /// startup reconciliation. Returns whether the venue held the order.
    #[doc(hidden)]
    #[must_use]
    pub fn forget_venue_order_for_test(&mut self, order_id: OrderId) -> bool {
        self.venue.forget_live_order(order_id)
    }

    /// An order of the current epoch as it was submitted, with the terms the
    /// projection does not keep (its type, its limit price and so on).
    #[must_use]
    pub fn order(&self, order: OrderId) -> Option<&Order> {
        self.orders.get(&order)
    }

    /// The instrument `symbol` names, with the lot and tick sizes orders are
    /// held to.
    #[must_use]
    pub fn instrument(&self, symbol: &str) -> Option<&Instrument> {
        self.instruments.get(symbol)
    }

    /// How [`open`](Self::open) built the projection.
    #[must_use]
    pub const fn restore_path(&self) -> RestorePath {
        self.restore_path
    }

    /// What [`open`](Self::open) re-registered with the venue (REM-T04a).
    ///
    /// The paper venue is in memory, so a restarted service cannot rely on it
    /// to still hold the orders the log calls live. Opening submits each of
    /// them to the venue again and records the outcome here. A skipped order
    /// stays exactly as the log recorded it: rehydration writes no ledger
    /// events, and a venue refusal never fails the open.
    #[must_use]
    pub const fn rehydrated(&self) -> &Rehydrated {
        &self.rehydrated
    }

    /// Takes the venue events mapped to ledger entries since the last call.
    ///
    /// [`pump`](Self::pump) also returns the events it mapped; a caller that
    /// uses `pump` needs this only for an observer that runs on a different
    /// path.
    #[must_use]
    pub fn drain_events(&mut self) -> Vec<VenueEvent> {
        std::mem::take(&mut self.buffered)
    }

    /// Why the last snapshot that was due is missing, or `None`.
    ///
    /// A snapshot only makes the next open faster; the events it would cover
    /// are stored either way, so a failed one fails no operation.
    #[must_use]
    pub const fn snapshot_error(&self) -> Option<&StoreError> {
        self.snapshot_error.as_ref()
    }

    /// Replaces the economic-calendar source. The default is [`NoCalendar`](super::quote::NoCalendar),
    /// which refuses while the policy's blackout window is on.
    pub fn set_blackout_source(&mut self, source: Arc<dyn BlackoutSource>) {
        self.blackout = source;
    }

    /// Replaces the perpetual funding schedule. The default charges a zero
    /// rate over eight hours.
    pub fn set_funding_model(&mut self, model: FundingModel) {
        self.funding_model = model;
    }

    /// The perpetual funding schedule in force.
    #[must_use]
    pub const fn funding_model(&self) -> &FundingModel {
        &self.funding_model
    }

    /// Replaces the short-borrow schedule. The default charges a zero rate over
    /// eight hours.
    pub fn set_borrow_model(&mut self, model: BorrowModel) {
        self.borrow_model = model;
    }

    /// The short-borrow schedule in force.
    #[must_use]
    pub const fn borrow_model(&self) -> &BorrowModel {
        &self.borrow_model
    }

    /// The nearest tick to `price` that is no worse for the order's owner, or
    /// `None` for an unknown instrument; see
    /// [`Instrument::passive_tick`](ap_core::types::Instrument::passive_tick).
    #[must_use]
    pub fn passive_tick(&self, symbol: &str, side: OrderSide, price: Price) -> Option<Price> {
        self.instruments.get(symbol)?.passive_tick(side, price)
    }

    /// The projection's state for the configured account.
    pub(super) fn account_state(&self) -> Result<&AccountState, OmsError> {
        self.projection
            .account(&self.config.account)
            .ok_or(OmsError::AccountNotOpen {
                account: self.config.account,
            })
    }

    /// The projection's intent state.
    pub(super) fn intent_state(&self, intent: IntentId) -> Result<IntentState, OmsError> {
        self.account_state()?
            .ledger
            .intents
            .get(&intent)
            .cloned()
            .ok_or(OmsError::UnknownIntent { intent })
    }

    /// The book an intent trades for, from its payload.
    pub(super) fn intent_book(&self, intent: IntentId) -> Result<BookId, OmsError> {
        self.intents
            .get(&intent)
            .map(|payload| book_of(payload.bot_id))
            .ok_or(OmsError::UnknownIntent { intent })
    }

    /// The lifecycle of an intent, as the projection holds it.
    pub(super) fn intent_lifecycle(&self, intent: IntentId) -> Result<IntentLifecycle, OmsError> {
        let state = self.intent_state(intent)?;
        Ok(IntentLifecycle {
            phase: state.phase,
            order_id: state.order_id,
            created_at: state.created_at,
            expires_at: state.expires_at,
        })
    }

    /// The projection's order state.
    pub(super) fn order_state(
        &self,
        order: OrderId,
    ) -> Result<ap_store::projection::OrderState, OmsError> {
        self.account_state()?
            .ledger
            .orders
            .get(&order)
            .cloned()
            .ok_or(OmsError::UnknownOrder { order })
    }

    /// The book `order` trades for.
    pub(super) fn order_book(&self, order: OrderId) -> Result<BookId, OmsError> {
        Ok(self.order_state(order)?.book)
    }

    /// Every book of the account, in id order.
    pub(super) fn books(&self) -> Result<Vec<BookId>, OmsError> {
        Ok(self.account_state()?.ledger.books.keys().copied().collect())
    }

    /// Open orders on `book`, in id order.
    pub(super) fn open_orders_on(&self, book: BookId) -> Result<Vec<OrderId>, OmsError> {
        Ok(self
            .account_state()?
            .ledger
            .orders
            .iter()
            .filter(|(_, order)| order.book == book && order.phase.is_open())
            .map(|(order_id, _)| *order_id)
            .collect())
    }

    /// Open positions on `book`, in symbol order.
    pub(super) fn open_positions_on(&self, book: BookId) -> Result<Vec<(String, Qty)>, OmsError> {
        let account = self.account_state()?;
        Ok(account
            .ledger
            .books
            .get(&book)
            .map(|state| {
                state
                    .positions
                    .iter()
                    .map(|(symbol, position)| (symbol.clone(), position.qty))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The latest mark for `symbol`, or an error: a flatten never invents a
    /// price.
    pub(super) fn mark_price(&self, symbol: &str) -> Result<Price, OmsError> {
        self.account_state()?
            .marks
            .get(symbol)
            .map(|mark| mark.price)
            .ok_or_else(|| OmsError::MissingMark {
                symbol: symbol.to_owned(),
            })
    }
}
