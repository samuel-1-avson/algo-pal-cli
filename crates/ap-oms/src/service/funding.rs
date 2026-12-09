//! Funding and borrow accrual on interval boundaries (D-REM-10).

use ap_core::enums::{Actor, InstrumentType};
use ap_core::ledger::{BookId, LedgerEvent};
use ap_core::money::Money;

use jiff::Timestamp;
use rust_decimal::Decimal;

use crate::borrow::borrow;
use crate::funding::funding;

use super::OmsService;
use super::error::OmsError;

impl OmsService {
    /// Charges funding and borrow for every position whose interval elapsed.
    pub(super) fn accrue(&mut self, now: Timestamp) -> Result<(), OmsError> {
        let account = self.account_state()?.clone();
        let mut work = Vec::new();
        for (book, state) in &account.ledger.books {
            for (symbol, position) in &state.positions {
                let Some(mark) = account.marks.get(symbol) else {
                    continue;
                };
                let Some(instrument) = self.instruments.get(symbol) else {
                    continue;
                };
                work.push((
                    *book,
                    symbol.clone(),
                    position.clone(),
                    *mark,
                    instrument.instrument_type,
                ));
            }
        }
        for (book, symbol, position, mark, instrument_type) in work {
            if instrument_type == InstrumentType::Perpetual {
                let draft = funding(position.qty, mark.price, &self.funding_model)?;
                self.accrue_one(true, book, &symbol, position.opened_at, draft, now)?;
            }
            if position.qty.is_negative() {
                let draft = borrow(position.qty, mark.price, &self.borrow_model)?;
                self.accrue_one(false, book, &symbol, position.opened_at, draft, now)?;
            }
        }
        Ok(())
    }

    /// Appends one accrual covering every whole interval boundary at or before
    /// `now` that this position has not been charged for yet.
    ///
    /// The checkpoint is the last boundary settled for the `(book, symbol)`,
    /// never the position's last fill: a fill can never push the anchor past a
    /// boundary and let the position evade funding. A new position is anchored
    /// at `floor(position_opened / interval)`, so a boundary at or before the
    /// fill that opened it is never charged retroactively, and a position
    /// closed before the next boundary accrues nothing because it is absent
    /// from the projection.
    fn accrue_one(
        &mut self,
        is_funding: bool,
        book: BookId,
        symbol: &str,
        position_opened: Timestamp,
        per_interval: Money,
        now: Timestamp,
    ) -> Result<(), OmsError> {
        if per_interval.is_zero() {
            return Ok(());
        }
        let interval = if is_funding {
            self.funding_model.interval
        } else {
            self.borrow_model.interval
        };
        let interval_ms = interval.as_millis();
        if interval_ms <= 0 {
            return Err(OmsError::Overflow {
                what: "accrual interval",
            });
        }
        let key = (book, symbol.to_owned());
        let last = if is_funding {
            self.last_funding.get(&key).copied()
        } else {
            self.last_borrow.get(&key).copied()
        };
        let opened_index = boundary_index(position_opened.as_millisecond(), interval_ms);
        let settled_index = last.map_or(opened_index, |at| {
            boundary_index(at.as_millisecond(), interval_ms)
        });
        // A boundary at or before the fill that opened the position is never
        // charged to it, whatever an earlier position left behind.
        let checkpoint = settled_index.max(opened_index);
        let current_index = boundary_index(now.as_millisecond(), interval_ms);
        let Some(periods) = current_index.checked_sub(checkpoint) else {
            return Err(OmsError::Overflow {
                what: "accrual interval count",
            });
        };
        if periods <= 0 {
            return Ok(());
        }
        let periods_i64 = i64::try_from(periods).map_err(|_| OmsError::Overflow {
            what: "accrual interval count",
        })?;
        let total = per_interval
            .checked_mul(Decimal::from(periods_i64))
            .map_err(|_| OmsError::Overflow {
                what: "accrual amount",
            })?;
        if total.is_zero() {
            return Ok(());
        }
        let boundary_ms = current_index
            .checked_mul(interval_ms)
            .ok_or(OmsError::Overflow {
                what: "accrual boundary",
            })?;
        let boundary = Timestamp::from_millisecond(i64::try_from(boundary_ms).map_err(|_| {
            OmsError::Overflow {
                what: "accrual boundary",
            }
        })?)
        .map_err(|_| OmsError::Overflow {
            what: "accrual boundary",
        })?;
        if is_funding {
            self.append(
                Actor::System,
                book,
                LedgerEvent::FundingAccrued {
                    book,
                    symbol: symbol.to_owned(),
                    cash_delta: total,
                },
                now,
            )?;
            self.last_funding.insert(key, boundary);
        } else {
            self.append(
                Actor::System,
                book,
                LedgerEvent::BorrowCharged {
                    book,
                    symbol: symbol.to_owned(),
                    amount: total,
                },
                now,
            )?;
            self.last_borrow.insert(key, boundary);
        }
        Ok(())
    }
}

/// The index of the interval boundary at or before `at_ms` on a grid of
/// `interval_ms` intervals measured from the Unix epoch.
///
/// `div_euclid` floors towards negative infinity, which is what a boundary
/// checkpoint needs: an instant one millisecond before the epoch belongs to the
/// interval that ended at the epoch, not the one after it. The caller checks
/// that `interval_ms` is positive.
fn boundary_index(at_ms: i64, interval_ms: i128) -> i128 {
    i128::from(at_ms).div_euclid(interval_ms)
}
