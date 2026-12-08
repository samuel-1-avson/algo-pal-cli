//! Bracket orders: exit legs armed from the entry's fills, not from a
//! "filled" event.
//!
//! A [`BracketPlan`] pairs one entry order with a stop-loss and a take-profit
//! exit. The venue reports fills, never a single `Filled` event, so the plan
//! reacts to the entry's **cumulative** filled quantity:
//!
//! - the first positive cumulative fill returns [`AlgoAction::Arm`] with both
//!   exit specs and that quantity;
//! - every later, larger cumulative fill returns one [`AlgoAction::Amend`] per
//!   exit leg with the new total quantity, so a partially filled entry never
//!   sits unhedged for longer than one fill;
//! - a cumulative fill that does not increase returns [`AlgoError::NotFilled`]
//!   and leaves the plan unchanged;
//! - an entry that terminates with no fill returns [`AlgoAction::Abandon`];
//!   with fills it returns nothing, because the legs already exist.
//!
//! Once one exit leg fills, the sibling is canceled by the [`OcoGroup`] that
//! contains the two legs, not by this plan (D-043 (3)).
//!
//! # State
//!
//! The plan keeps the last armed quantity behind `&mut self` rather than
//! taking an `armed: bool` from the caller: that is what lets
//! [`BracketPlan::on_entry_fill`] detect a non-increasing cumulative fill
//! itself. The state is driven only by the events passed in; there is no clock
//! and no other writer.
//!
//! [`OcoGroup`]: super::OcoGroup

use ap_core::OrderId;
use ap_core::enums::OrderType;
use ap_core::money::{Price, Qty};

use super::{AlgoAction, AlgoError};

/// The shape of one bracket exit leg.
///
/// The leg is a resting stop or stop-limit order in the direction that closes
/// the entry. `order_id` is the identifier the service will submit it under,
/// so a later [`AlgoAction::Amend`] names the same order.
///
/// The venue's field rules are validated by [`ExitSpec::new`] (and again by
/// [`BracketPlan::new`]): a `StopLoss` carries one positive `stop_price` and no
/// `limit_price`; a `StopLimit` carries both prices, both strictly positive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitSpec {
    /// The order identifier the exit leg is submitted under.
    pub order_id: OrderId,
    /// `StopLoss` or `StopLimit`; every other type is refused.
    pub order_type: OrderType,
    /// The trigger price of a stop or stop-limit leg.
    pub stop_price: Option<Price>,
    /// The limit price of a stop-limit leg; absent for a stop-loss leg.
    pub limit_price: Option<Price>,
}

impl ExitSpec {
    /// Builds and validates one exit leg.
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidExit`] when the order type is not `StopLoss` or
    /// `StopLimit`, a required price is missing or not positive, or a
    /// `StopLoss` carries a limit price.
    pub fn new(
        order_id: OrderId,
        order_type: OrderType,
        stop_price: Option<Price>,
        limit_price: Option<Price>,
    ) -> Result<Self, AlgoError> {
        let spec = Self {
            order_id,
            order_type,
            stop_price,
            limit_price,
        };
        spec.validate("exit")?;
        Ok(spec)
    }

    /// Validates this spec against the venue's exit-leg field rules.
    ///
    /// `leg` names the leg in the error (`stop` or `take_profit`).
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidExit`] when the order type is not `StopLoss` or
    /// `StopLimit`, a required price is missing or not positive, or a
    /// `StopLoss` carries a limit price.
    pub fn validate(&self, leg: &'static str) -> Result<(), AlgoError> {
        match self.order_type {
            OrderType::StopLoss => {
                if self.limit_price.is_some() {
                    return Err(AlgoError::InvalidExit {
                        leg,
                        reason: "a stop-loss exit has no limit price",
                    });
                }
                if !self.stop_price.is_some_and(|price| price.is_positive()) {
                    return Err(AlgoError::InvalidExit {
                        leg,
                        reason: "a stop-loss exit needs one positive stop price",
                    });
                }
            }
            OrderType::StopLimit => {
                if !self.stop_price.is_some_and(|price| price.is_positive()) {
                    return Err(AlgoError::InvalidExit {
                        leg,
                        reason: "a stop-limit exit needs a positive stop price",
                    });
                }
                if !self.limit_price.is_some_and(|price| price.is_positive()) {
                    return Err(AlgoError::InvalidExit {
                        leg,
                        reason: "a stop-limit exit needs a positive limit price",
                    });
                }
            }
            _ => {
                return Err(AlgoError::InvalidExit {
                    leg,
                    reason: "an exit leg must be a stop-loss or stop-limit order",
                });
            }
        }
        Ok(())
    }
}

/// A bracket: one entry order with a stop-loss and a take-profit exit.
///
/// The plan is validated at construction and then driven by the entry's fills
/// and terminal event. It keeps the last armed quantity so it can refuse a
/// cumulative fill that goes backwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BracketPlan {
    entry: OrderId,
    stop: ExitSpec,
    take_profit: ExitSpec,
    armed_qty: Option<Qty>,
}

impl BracketPlan {
    /// Builds a bracket plan and validates both exit legs.
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidExit`] when either exit spec breaks the venue's
    /// stop or stop-limit rules, when the two exit legs reuse one order id, or
    /// when an exit leg reuses the entry's order id.
    pub fn new(entry: OrderId, stop: ExitSpec, take_profit: ExitSpec) -> Result<Self, AlgoError> {
        stop.validate("stop")?;
        take_profit.validate("take_profit")?;
        if stop.order_id == take_profit.order_id {
            return Err(AlgoError::InvalidExit {
                leg: "stop",
                reason: "the stop and take-profit legs need distinct order ids",
            });
        }
        if stop.order_id == entry {
            return Err(AlgoError::InvalidExit {
                leg: "stop",
                reason: "an exit leg cannot reuse the entry's order id",
            });
        }
        if take_profit.order_id == entry {
            return Err(AlgoError::InvalidExit {
                leg: "take_profit",
                reason: "an exit leg cannot reuse the entry's order id",
            });
        }
        Ok(Self {
            entry,
            stop,
            take_profit,
            armed_qty: None,
        })
    }

    /// The entry order this bracket protects.
    #[must_use]
    pub const fn entry(&self) -> OrderId {
        self.entry
    }

    /// The stop-loss exit leg.
    #[must_use]
    pub const fn stop(&self) -> &ExitSpec {
        &self.stop
    }

    /// The take-profit exit leg.
    #[must_use]
    pub const fn take_profit(&self) -> &ExitSpec {
        &self.take_profit
    }

    /// The entry quantity the exits are currently armed at, if any.
    #[must_use]
    pub const fn armed_qty(&self) -> Option<Qty> {
        self.armed_qty
    }

    /// Applies one cumulative entry fill.
    ///
    /// The first positive call arms both exit legs at that quantity. A later
    /// call with a larger cumulative quantity amends both legs to the new
    /// total. A call that is not positive or does not increase the cumulative
    /// quantity is [`AlgoError::NotFilled`] and changes nothing.
    ///
    /// # Errors
    ///
    /// [`AlgoError::NotFilled`] when `cumulative_filled` is not strictly
    /// greater than the quantity already armed (or is not positive on the
    /// first call).
    pub fn on_entry_fill(&mut self, cumulative_filled: Qty) -> Result<Vec<AlgoAction>, AlgoError> {
        if !cumulative_filled.is_positive() {
            return Err(AlgoError::NotFilled);
        }
        match self.armed_qty {
            None => {
                self.armed_qty = Some(cumulative_filled);
                Ok(vec![AlgoAction::Arm {
                    stop: self.stop,
                    take_profit: self.take_profit,
                    qty: cumulative_filled,
                }])
            }
            Some(previous) if cumulative_filled <= previous => Err(AlgoError::NotFilled),
            Some(_) => {
                self.armed_qty = Some(cumulative_filled);
                Ok(vec![
                    AlgoAction::Amend {
                        order_id: self.stop.order_id,
                        qty: cumulative_filled,
                    },
                    AlgoAction::Amend {
                        order_id: self.take_profit.order_id,
                        qty: cumulative_filled,
                    },
                ])
            }
        }
    }

    /// Applies the entry's terminal event.
    ///
    /// An entry that terminated with no fill returns [`AlgoAction::Abandon`]
    /// and submits nothing. An entry that filled returns no actions: the
    /// fills already armed (and amended) both exit legs.
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidPlan`] when `filled` is negative, which no venue
    /// can report.
    pub fn on_entry_terminal(&self, filled: Qty) -> Result<Vec<AlgoAction>, AlgoError> {
        if filled.is_negative() {
            return Err(AlgoError::InvalidPlan {
                reason: "the entry's filled quantity cannot be negative",
            });
        }
        if filled.is_zero() {
            Ok(vec![AlgoAction::Abandon])
        } else {
            Ok(Vec::new())
        }
    }
}
