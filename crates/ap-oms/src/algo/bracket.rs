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
use ap_core::enums::{OrderSide, OrderType};
use ap_core::money::{Price, Qty};

use super::{AlgoAction, AlgoError};

/// Which bracket leg an [`ExitSpec`] fills.
///
/// The leg is a type, not a label: a profit target may rest as a plain limit
/// order, while a protective stop must be a stop or stop-limit order. The
/// typed leg is what lets [`ExitSpec::validate`] accept a limit take-profit
/// without ever accepting a market exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ExitLeg {
    /// The protective stop, below a long's entry or above a short's.
    Stop,
    /// The profit target, above a long's entry or below a short's.
    TakeProfit,
}

impl ExitLeg {
    /// The leg's stable name, used in errors.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::TakeProfit => "take_profit",
        }
    }
}

impl std::fmt::Display for ExitLeg {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The shape of one bracket exit leg.
///
/// `order_id` is the identifier the service will submit the leg under, so a
/// later [`AlgoAction::Amend`] names the same order.
///
/// The venue's field rules are validated by [`ExitSpec::new`] (and again by
/// [`BracketPlan::new`]). A [`ExitLeg::Stop`] leg is a `StopLoss` (one positive
/// `stop_price`, no `limit_price`) or a `StopLimit` (both prices, strictly
/// positive). A [`ExitLeg::TakeProfit`] leg may additionally rest as a plain
/// `Limit` (one positive `limit_price`, no stop). No leg may be a `Market`
/// order: an exit must be price-bounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitSpec {
    /// The order identifier the exit leg is submitted under.
    pub order_id: OrderId,
    /// The leg's order type; see [`ExitSpec::validate`] for the accepted set.
    pub order_type: OrderType,
    /// The trigger price of a stop, stop-limit or stop-loss leg.
    pub stop_price: Option<Price>,
    /// The limit price of a limit or stop-limit leg.
    pub limit_price: Option<Price>,
}

impl ExitSpec {
    /// Builds and validates one exit leg.
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidExit`] when the order type does not fit `leg`, a
    /// required price is missing or not positive, or a `StopLoss` carries a
    /// limit price.
    pub fn new(
        order_id: OrderId,
        leg: ExitLeg,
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
        spec.validate(leg)?;
        Ok(spec)
    }

    /// Validates this spec against the venue's exit-leg field rules.
    ///
    /// A `Stop` leg accepts a `StopLoss` or a `StopLimit`; a `TakeProfit` leg
    /// accepts a `Limit`, a `StopLimit` or a `StopLoss`. A `Market` order is
    /// refused for both legs.
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidExit`] when the order type does not fit `leg`, a
    /// required price is missing or not positive, or a `StopLoss` carries a
    /// limit price.
    pub fn validate(&self, leg: ExitLeg) -> Result<(), AlgoError> {
        let name = leg.as_str();
        match (leg, self.order_type) {
            (ExitLeg::Stop | ExitLeg::TakeProfit, OrderType::StopLoss) => {
                if self.limit_price.is_some() {
                    return Err(AlgoError::InvalidExit {
                        leg: name,
                        reason: "a stop-loss exit has no limit price",
                    });
                }
                if !self.stop_price.is_some_and(|price| price.is_positive()) {
                    return Err(AlgoError::InvalidExit {
                        leg: name,
                        reason: "a stop-loss exit needs one positive stop price",
                    });
                }
            }
            (ExitLeg::Stop | ExitLeg::TakeProfit, OrderType::StopLimit) => {
                if !self.stop_price.is_some_and(|price| price.is_positive()) {
                    return Err(AlgoError::InvalidExit {
                        leg: name,
                        reason: "a stop-limit exit needs a positive stop price",
                    });
                }
                if !self.limit_price.is_some_and(|price| price.is_positive()) {
                    return Err(AlgoError::InvalidExit {
                        leg: name,
                        reason: "a stop-limit exit needs a positive limit price",
                    });
                }
            }
            (ExitLeg::TakeProfit, OrderType::Limit) => {
                if self.stop_price.is_some() {
                    return Err(AlgoError::InvalidExit {
                        leg: name,
                        reason: "a limit take-profit exit has no stop price",
                    });
                }
                if !self.limit_price.is_some_and(|price| price.is_positive()) {
                    return Err(AlgoError::InvalidExit {
                        leg: name,
                        reason: "a limit take-profit exit needs one positive limit price",
                    });
                }
            }
            (ExitLeg::Stop, _) => {
                return Err(AlgoError::InvalidExit {
                    leg: name,
                    reason: "a stop exit must be a stop-loss or stop-limit order",
                });
            }
            (ExitLeg::TakeProfit, _) => {
                return Err(AlgoError::InvalidExit {
                    leg: name,
                    reason: "a take-profit exit must be a limit, stop-limit or stop-loss order",
                });
            }
        }
        Ok(())
    }

    /// The price at which this leg's order triggers: the stop price for a stop
    /// or stop-limit leg, the limit price for a plain limit leg.
    fn trigger_price(&self) -> Option<Price> {
        self.stop_price.or(self.limit_price)
    }
}

/// A bracket: one entry order with a stop-loss and a take-profit exit.
///
/// The plan is validated at construction, including the direction of both
/// exits against the entry price, and then driven by the entry's fills and
/// terminal event. It keeps the last armed quantity so it can refuse a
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
    /// `entry_price` and `side` are the entry's reference: a long's stop must
    /// sit strictly below it and its take-profit strictly above; a short is the
    /// mirror. The check uses each leg's trigger price, so a stop-limit
    /// take-profit is judged by its stop and a limit take-profit by its limit.
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidExit`] when either exit spec breaks the venue's
    /// order-type or price rules, when an exit sits on the wrong side of the
    /// entry price, when the two exit legs reuse one order id, or when an exit
    /// leg reuses the entry's order id. [`AlgoError::InvalidPlan`] when the
    /// entry price is not positive or the entry side is unknown.
    pub fn new(
        entry_price: Price,
        side: OrderSide,
        entry: OrderId,
        stop: ExitSpec,
        take_profit: ExitSpec,
    ) -> Result<Self, AlgoError> {
        if !entry_price.is_positive() {
            return Err(AlgoError::InvalidPlan {
                reason: "the bracket entry price must be positive",
            });
        }
        stop.validate(ExitLeg::Stop)?;
        take_profit.validate(ExitLeg::TakeProfit)?;
        if stop.order_id == take_profit.order_id {
            return Err(AlgoError::InvalidExit {
                leg: ExitLeg::Stop.as_str(),
                reason: "the stop and take-profit legs need distinct order ids",
            });
        }
        if stop.order_id == entry {
            return Err(AlgoError::InvalidExit {
                leg: ExitLeg::Stop.as_str(),
                reason: "an exit leg cannot reuse the entry's order id",
            });
        }
        if take_profit.order_id == entry {
            return Err(AlgoError::InvalidExit {
                leg: ExitLeg::TakeProfit.as_str(),
                reason: "an exit leg cannot reuse the entry's order id",
            });
        }
        Self::validate_direction(entry_price, side, &stop, &take_profit)?;
        Ok(Self {
            entry,
            stop,
            take_profit,
            armed_qty: None,
        })
    }

    /// Checks that the stop protects and the take-profit profits relative to
    /// the entry.
    fn validate_direction(
        entry_price: Price,
        side: OrderSide,
        stop: &ExitSpec,
        take_profit: &ExitSpec,
    ) -> Result<(), AlgoError> {
        let stop_at = stop.trigger_price().ok_or(AlgoError::InvalidExit {
            leg: ExitLeg::Stop.as_str(),
            reason: "a stop exit needs one positive trigger price",
        })?;
        let take_profit_at = take_profit.trigger_price().ok_or(AlgoError::InvalidExit {
            leg: ExitLeg::TakeProfit.as_str(),
            reason: "a take-profit exit needs one positive trigger price",
        })?;
        match side {
            OrderSide::Buy => {
                if stop_at >= entry_price {
                    return Err(AlgoError::InvalidExit {
                        leg: ExitLeg::Stop.as_str(),
                        reason: "a long's stop must sit below its entry price",
                    });
                }
                if take_profit_at <= entry_price {
                    return Err(AlgoError::InvalidExit {
                        leg: ExitLeg::TakeProfit.as_str(),
                        reason: "a long's take-profit must sit above its entry price",
                    });
                }
            }
            OrderSide::Sell => {
                if stop_at <= entry_price {
                    return Err(AlgoError::InvalidExit {
                        leg: ExitLeg::Stop.as_str(),
                        reason: "a short's stop must sit above its entry price",
                    });
                }
                if take_profit_at >= entry_price {
                    return Err(AlgoError::InvalidExit {
                        leg: ExitLeg::TakeProfit.as_str(),
                        reason: "a short's take-profit must sit below its entry price",
                    });
                }
            }
            _ => {
                return Err(AlgoError::InvalidPlan {
                    reason: "the bracket entry side is not known",
                });
            }
        }
        Ok(())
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
