//! Trading-day boundaries in each account's IANA time zone (audit H2).
//!
//! The reference set `dailyStartEquityUsd` once, when the paper account was
//! created, and never again: `DAILY_LOSS_BREAKER` therefore compared every
//! later day against the first day's equity (audit H2). This module replaces
//! that with an explicit day roll.
//!
//! # Contract
//!
//! A trading day is the local calendar date in the account's configured zone.
//! Boundaries are local midnights, so a spring-forward day is 23 hours long and
//! a fall-back day is 25, yet each calendar date yields exactly one trading day
//! and every instant belongs to exactly one of them. `jiff` resolves the zone
//! from the IANA database; nothing here hard-codes an offset (audit M12).
//!
//! The module is pure (D-031): it takes the instant, the zone name and the last
//! remembered day, and returns the decision. It does not read a clock, does not
//! persist anything and does not touch the portfolio. The caller is the engine,
//! which persists a roll as
//! `ap_core::ledger::LedgerEvent::DayRolled { trading_day, timezone,
//! start_of_day_equity }`, sets `PortfolioState::daily_start_equity_usd` to
//! [`DayRoll::new_start_equity`] and recomputes `daily_pnl_pct` from it.
//!
//! # Time zones
//!
//! [`trading_day`] resolves `time_zone` with [`TimeZone::get`]. An empty string
//! means UTC, which is also what [`ap_core::types::RiskPolicy::default`] uses.
//! Any other value must be an IANA name; an unknown name is
//! [`DayRollError::UnknownTimeZone`], never a panic and never a silent UTC
//! fallback, because a wrong zone moves the daily-loss reset by hours.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rust_decimal::Decimal;

/// Everything the engine needs to decide whether a trading day began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayRoll {
    /// The trading day `now` belongs to, in the account's time zone.
    pub trading_day: Date,
    /// Whether the trading day advanced (or is being established for the
    /// first time).
    pub rolled: bool,
    /// Start-of-day equity to use from now on: the current equity on a roll,
    /// otherwise the value passed in, unchanged.
    pub new_start_equity: Decimal,
}

/// Why a time zone could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DayRollError {
    /// The configured name is not in the IANA time-zone database.
    #[error("unknown time zone {id:?}; expected an IANA name or an empty string for UTC")]
    UnknownTimeZone {
        /// The configured value, as written.
        id: String,
    },
}

/// Returns the trading day `instant` falls in, in `time_zone`.
///
/// An empty `time_zone` means UTC. The instant is converted with
/// [`Timestamp::to_zoned`], so the result is the local calendar date and not a
/// fixed-offset approximation.
///
/// # Errors
///
/// [`DayRollError::UnknownTimeZone`] when `time_zone` is neither empty nor a
/// name in the IANA database.
pub fn trading_day(instant: Timestamp, time_zone: &str) -> Result<Date, DayRollError> {
    let zone = resolve(time_zone)?;
    Ok(instant.to_zoned(zone).date())
}

/// Decides whether a trading day began and what start-of-day equity to use.
///
/// `last_rolled` is the trading day of the last roll the caller persisted, or
/// `None` when the account has never rolled (a fresh account, or one created
/// before day rolls existed), in which case this call rolls. `rolled` is true
/// exactly when `last_rolled` differs from today's [`trading_day`].
///
/// On a roll `new_start_equity` is the current `equity`, which snapshots the
/// day baseline exactly once. Otherwise it is `start_of_day_equity` unchanged,
/// so a second call on the same day cannot move the baseline even if equity
/// has changed.
///
/// # Errors
///
/// [`DayRollError::UnknownTimeZone`] when `time_zone` is neither empty nor a
/// name in the IANA database.
pub fn roll(
    now: Timestamp,
    time_zone: &str,
    last_rolled: Option<Date>,
    start_of_day_equity: Decimal,
    equity: Decimal,
) -> Result<DayRoll, DayRollError> {
    let trading_day = trading_day(now, time_zone)?;
    let rolled = last_rolled != Some(trading_day);
    let new_start_equity = if rolled { equity } else { start_of_day_equity };
    Ok(DayRoll {
        trading_day,
        rolled,
        new_start_equity,
    })
}

/// Resolves an IANA zone name, treating an empty string as UTC.
fn resolve(time_zone: &str) -> Result<TimeZone, DayRollError> {
    let id = if time_zone.is_empty() {
        "UTC"
    } else {
        time_zone
    };
    TimeZone::get(id).map_err(|_| DayRollError::UnknownTimeZone {
        id: time_zone.to_owned(),
    })
}
