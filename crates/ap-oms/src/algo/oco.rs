//! One-cancels-other groups: a group, never an order type.
//!
//! An [`OcoGroup`] records which orders belong together and what role each one
//! plays. [`OcoGroup::resolve`] turns one venue event into the cancels the
//! service should perform: when a leg reaches a terminal state, every other
//! leg is canceled with [`CancelReason::SiblingDone`] (D-043 (2)).
//!
//! The venue emits fills, not a `Filled` event, so a
//! [`VenueEvent::Fill`] is terminal only when the caller says the fill finished
//! the order. `resolve` therefore takes an explicit `finished` flag: the
//! service knows the order's remaining quantity (from the ledger or the order
//! state machine) and passes `true` only on the last fill. `Canceled` and
//! `Expired` are always terminal.
//!
//! The group is stateless: it does not remember which legs already finished.
//! The service filters the returned cancels against its live orders, and a
//! cancel for an already-terminal order is not a new decision. Groups are
//! ordered by [`OrderId`], so the cancels are deterministic.

use std::collections::BTreeMap;

use ap_core::OrderId;

use super::{AlgoAction, AlgoError, CancelReason};
use crate::venue::VenueEvent;

/// The role one order plays in its OCO group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum LegKind {
    /// The order that opens the position.
    Entry,
    /// A protective stop-loss exit.
    Stop,
    /// A profit-taking exit.
    TakeProfit,
}

/// A set of orders where one finishing cancels the others.
///
/// The map is ordered by [`OrderId`], so iteration and every resolved action
/// list are deterministic. A group needs at least two distinct legs; a
/// bracket's exit group normally contains its stop and take-profit legs only
/// (a filled entry arms the exits rather than cancelling them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcoGroup {
    legs: BTreeMap<OrderId, LegKind>,
}

impl OcoGroup {
    /// Builds an OCO group from its legs.
    ///
    /// # Errors
    ///
    /// [`AlgoError::TooFewLegs`] when fewer than two distinct legs are given,
    /// and [`AlgoError::DuplicateLeg`] when an order id appears twice.
    pub fn new(legs: impl IntoIterator<Item = (OrderId, LegKind)>) -> Result<Self, AlgoError> {
        let mut map = BTreeMap::new();
        for (order_id, kind) in legs {
            if map.insert(order_id, kind).is_some() {
                return Err(AlgoError::DuplicateLeg { order_id });
            }
        }
        if map.len() < 2 {
            return Err(AlgoError::TooFewLegs { legs: map.len() });
        }
        Ok(Self { legs: map })
    }

    /// The group's legs, ordered by [`OrderId`].
    #[must_use]
    pub fn legs(&self) -> &BTreeMap<OrderId, LegKind> {
        &self.legs
    }

    /// Resolves one venue event into the cancels the group requires.
    ///
    /// `finished` says whether a [`VenueEvent::Fill`] completed its order; it
    /// is ignored for every other event. A terminal event for a leg in this
    /// group produces one [`AlgoAction::Cancel`] for every **other** leg, in
    /// [`OrderId`] order. Any other event, and a terminal event for an order
    /// outside the group, produces no actions.
    ///
    /// # Errors
    ///
    /// No error is produced today: the `Result` is the planner-wide signature
    /// so the service handles every planner call uniformly (D-043 (4)).
    // A pure resolution has no failure mode; the contract fixes the Result signature.
    #[allow(clippy::unnecessary_wraps)]
    pub fn resolve(
        &self,
        event: &VenueEvent,
        finished: bool,
    ) -> Result<Vec<AlgoAction>, AlgoError> {
        let done = match event {
            VenueEvent::Canceled { order_id, .. } | VenueEvent::Expired { order_id, .. } => {
                Some(*order_id)
            }
            VenueEvent::Fill(fill) if finished => Some(fill.order_id),
            _ => None,
        };
        let Some(done) = done else {
            return Ok(Vec::new());
        };
        if !self.legs.contains_key(&done) {
            return Ok(Vec::new());
        }
        Ok(self
            .legs
            .keys()
            .filter(|order_id| **order_id != done)
            .map(|order_id| AlgoAction::Cancel {
                order_id: *order_id,
                reason: CancelReason::SiblingDone,
            })
            .collect())
    }
}
