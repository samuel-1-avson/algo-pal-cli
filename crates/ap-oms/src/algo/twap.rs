//! Clock-driven TWAP schedules, never instant execution.
//!
//! A [`TwapPlan`] fixes its whole schedule at construction. Slice `i` is due at
//! `start + i * (end - start) / slices` (integer division on whole
//! milliseconds), the first slice at `start` and the last strictly before
//! `end`. Every slice except the last carries `total / slices` rounded **down**
//! to the quantity scale; the last slice carries the exact remainder, so the
//! slices sum to the total to the last unit.
//!
//! Nothing in this module reads a clock or remembers what has been emitted:
//! [`TwapPlan::due`] takes the caller's `now` and the caller's emitted cursor,
//! and [`TwapPlan::next_due`] answers when the service should wake. Calling
//! `due` twice with the same cursor returns the same slices; passing the
//! advanced cursor never re-emits one (D-043 (1)).

use ap_core::money::{MAX_QTY_SCALE, Qty};
use jiff::{SignedDuration, Timestamp};
use rust_decimal::{Decimal, RoundingStrategy};

use super::AlgoError;

/// One scheduled TWAP slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slice {
    /// Zero-based position in the schedule.
    pub index: u32,
    /// Quantity this slice submits; strictly positive.
    pub qty: Qty,
    /// The instant the slice becomes due.
    pub due_at: Timestamp,
}

/// A fixed TWAP schedule over a quantity and an interval.
///
/// The plan is immutable: `new` validates it once and every later answer is a
/// pure function of its fields and the arguments. It owns no cursor and no
/// clock; the caller tracks how many slices it has emitted (D-043 (1)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwapPlan {
    total: Qty,
    start: Timestamp,
    end: Timestamp,
    slices: u32,
}

impl TwapPlan {
    /// Builds and validates a TWAP schedule.
    ///
    /// Slice `i` is due at `start + i * (end - start) / slices` in whole
    /// milliseconds. The schedule must leave at least one millisecond per
    /// slice, so the interval can never round to zero.
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidPlan`] when `total` is not strictly positive,
    /// `slices` is zero, `end` is not after `start`, the span is shorter than
    /// `slices` milliseconds, or the total cannot be split into positive
    /// slices at the quantity scale. [`AlgoError::Overflow`] when the span or
    /// a due instant leaves the representable range.
    pub fn new(
        total: Qty,
        start: Timestamp,
        end: Timestamp,
        slices: u32,
    ) -> Result<Self, AlgoError> {
        if !total.is_positive() {
            return Err(AlgoError::InvalidPlan {
                reason: "total quantity must be positive",
            });
        }
        if slices == 0 {
            return Err(AlgoError::InvalidPlan {
                reason: "a TWAP plan needs at least one slice",
            });
        }
        if end <= start {
            return Err(AlgoError::InvalidPlan {
                reason: "the schedule end must be after its start",
            });
        }
        let plan = Self {
            total,
            start,
            end,
            slices,
        };
        let span = plan.span_millis()?;
        if span < i64::from(slices) {
            return Err(AlgoError::InvalidPlan {
                reason: "the slice interval would round to zero milliseconds",
            });
        }
        // Rejects a total too small to give every slice a positive quantity.
        plan.slice_qty()?;
        Ok(plan)
    }

    /// The total quantity the schedule executes.
    #[must_use]
    pub const fn total(&self) -> Qty {
        self.total
    }

    /// The instant the first slice is due.
    #[must_use]
    pub const fn start(&self) -> Timestamp {
        self.start
    }

    /// The instant the schedule ends; the last slice is strictly before it.
    #[must_use]
    pub const fn end(&self) -> Timestamp {
        self.end
    }

    /// How many slices the schedule contains.
    #[must_use]
    pub const fn slices(&self) -> u32 {
        self.slices
    }

    /// The quantity of every slice except the last.
    ///
    /// It is `total / slices` rounded down to the quantity scale. The last
    /// slice takes the remainder, so it may be larger than this value.
    ///
    /// # Errors
    ///
    /// [`AlgoError::Overflow`] when the division leaves the exact decimal
    /// range, and [`AlgoError::InvalidPlan`] when the total is too small to
    /// split into positive slices at the quantity scale.
    pub fn slice_qty(&self) -> Result<Qty, AlgoError> {
        let amount = self.total.amount();
        let scale = self.quantity_scale(amount)?;
        let quotient =
            amount
                .checked_div(Decimal::from(self.slices))
                .ok_or(AlgoError::Overflow {
                    what: "TWAP slice quantity",
                })?;
        let floored = quotient.round_dp_with_strategy(scale, RoundingStrategy::ToZero);
        Qty::new(floored).map_err(|_| AlgoError::Overflow {
            what: "TWAP slice quantity",
        })
    }

    /// The slice at `index`, with its quantity and due instant.
    ///
    /// The last slice carries `total - (slices - 1) * slice_qty`, so the
    /// quantities sum exactly to [`total`](Self::total).
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidPlan`] when `index` is not in
    /// `0..slices`, and [`AlgoError::Overflow`] when the remainder or a due
    /// instant leaves the exact range.
    pub fn slice_at(&self, index: u32) -> Result<Slice, AlgoError> {
        if index >= self.slices {
            return Err(AlgoError::InvalidPlan {
                reason: "slice index is outside the schedule",
            });
        }
        let due_at = self.due_at(index)?;
        let qty = if index == self.slices - 1 {
            let slice_qty = self.slice_qty()?;
            let completed =
                slice_qty
                    .checked_mul(Decimal::from(index))
                    .map_err(|_| AlgoError::Overflow {
                        what: "TWAP slice remainder",
                    })?;
            self.total
                .checked_sub(completed)
                .map_err(|_| AlgoError::Overflow {
                    what: "TWAP slice remainder",
                })?
        } else {
            self.slice_qty()?
        };
        Ok(Slice { index, qty, due_at })
    }

    /// The slices with `due_at <= now` and index at or after `emitted`.
    ///
    /// The result is in index order. `emitted` is the caller's cursor (the
    /// number of slices it has already submitted), so a repeated call with the
    /// same cursor is idempotent and a call with the advanced cursor only ever
    /// returns slices that were not returned before.
    ///
    /// # Errors
    ///
    /// [`AlgoError::InvalidPlan`] when `emitted` is greater than the slice
    /// count, and [`AlgoError::Overflow`] when a due instant leaves the exact
    /// range.
    pub fn due(&self, now: Timestamp, emitted: u32) -> Result<Vec<Slice>, AlgoError> {
        if emitted > self.slices {
            return Err(AlgoError::InvalidPlan {
                reason: "the emitted cursor is beyond the slice count",
            });
        }
        let mut due = Vec::new();
        for index in emitted..self.slices {
            let slice = self.slice_at(index)?;
            if slice.due_at > now {
                break;
            }
            due.push(slice);
        }
        Ok(due)
    }

    /// When the next un-emitted slice is due, or `None` once every slice has
    /// been emitted.
    ///
    /// This is the answer to "when should the service wake again"; it does
    /// not compare the instant to a clock.
    #[must_use]
    pub fn next_due(&self, emitted: u32) -> Option<Timestamp> {
        if emitted >= self.slices {
            return None;
        }
        self.due_at(emitted).ok()
    }

    /// The due instant of one slice.
    fn due_at(&self, index: u32) -> Result<Timestamp, AlgoError> {
        let span = i128::from(self.span_millis()?);
        let numerator = span
            .checked_mul(i128::from(index))
            .ok_or(AlgoError::Overflow {
                what: "TWAP slice offset",
            })?;
        let offset = numerator
            .checked_div(i128::from(self.slices))
            .ok_or(AlgoError::Overflow {
                what: "TWAP slice offset",
            })?;
        let offset_ms = i64::try_from(offset).map_err(|_| AlgoError::Overflow {
            what: "TWAP slice offset",
        })?;
        self.start
            .checked_add(SignedDuration::from_millis(offset_ms))
            .map_err(|_| AlgoError::Overflow {
                what: "TWAP due instant",
            })
    }

    /// The schedule span in whole milliseconds.
    fn span_millis(&self) -> Result<i64, AlgoError> {
        self.end
            .as_millisecond()
            .checked_sub(self.start.as_millisecond())
            .ok_or(AlgoError::Overflow {
                what: "TWAP schedule span",
            })
    }

    /// The scale the slice quantity is floored to.
    ///
    /// The total's own scale keeps a whole-unit plan in whole units. When that
    /// scale would round a positive total's share to zero (fewer units than
    /// slices), the floor moves to [`MAX_QTY_SCALE`] so every slice stays
    /// positive; a total too small even for that is an invalid plan.
    fn quantity_scale(&self, amount: Decimal) -> Result<u32, AlgoError> {
        let base = amount.scale();
        if self.slices == 1 {
            return Ok(base);
        }
        let quotient =
            amount
                .checked_div(Decimal::from(self.slices))
                .ok_or(AlgoError::Overflow {
                    what: "TWAP slice scale",
                })?;
        if !quotient
            .round_dp_with_strategy(base, RoundingStrategy::ToZero)
            .is_zero()
        {
            return Ok(base);
        }
        let finest = quotient.round_dp_with_strategy(MAX_QTY_SCALE, RoundingStrategy::ToZero);
        if finest.is_zero() {
            return Err(AlgoError::InvalidPlan {
                reason: "the total is too small to split into positive slices",
            });
        }
        Ok(MAX_QTY_SCALE)
    }
}
