//! The engine's clock: day rolls, snapshots, funding ticks and calendar
//! refreshes, scheduled on a time zone and driven by an injected clock.
//!
//! Nothing here reads the wall clock. [`Scheduler::poll`] takes `now` from the
//! caller, so a test can cross midnight, a DST transition or a year boundary
//! without waiting, and the daemon can replay the same sequence after a
//! restart.
//!
//! # What a job means
//!
//! A job is a *due boundary*, not an instruction to write. The scheduler
//! decides when; the owner (E06's engine pump) decides whether a late job still
//! makes sense and performs it through the OMS, which stays the only writer.
//!
//! # Late polls never replay
//!
//! Each cadence fires at most once per poll. When the caller is late — a
//! suspended laptop, a blocked runtime — the scheduler reports the most recent
//! boundary it passed, not the backlog, and the next boundary is computed from
//! `now`. A snapshot stamped ten minutes ago would be a lie, and replaying 600
//! missed minutes would turn a daemon hiccup into a burst of writes.
//!
//! # Day roll
//!
//! The trading day is the civil day in the configured zone, so midnight moves
//! with the offset: a spring-forward day is 23 hours long and a fall-back day
//! is 25, and both are handled because every midnight is resolved in the zone
//! rather than by adding 24 hours. An ambiguous local midnight (a zone that
//! falls back through 00:00) resolves to the earlier offset, the same
//! "compatible" rule `jiff` applies to civil times.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use thiserror::Error;

/// A scheduled boundary that has come due.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Job {
    /// The civil day rolled over: `day` is the new local date and `at` is its
    /// midnight.
    DayRoll {
        /// The local date that began.
        day: Date,
        /// The instant that date began.
        at: Timestamp,
    },
    /// A funding window closed at `at`; the owner settles funding at the next
    /// mark.
    Funding {
        /// The boundary instant.
        at: Timestamp,
    },
    /// A periodic account snapshot is due, covering everything at or before
    /// `at`.
    Snapshot {
        /// The boundary instant.
        at: Timestamp,
    },
    /// The macro calendar should be refreshed; the refresh itself is
    /// idempotent, so running it twice is harmless.
    CalendarRefresh {
        /// The boundary instant.
        at: Timestamp,
    },
}

impl Job {
    /// The boundary instant.
    #[must_use]
    pub const fn at(&self) -> Timestamp {
        match self {
            Self::DayRoll { at, .. }
            | Self::Funding { at }
            | Self::Snapshot { at }
            | Self::CalendarRefresh { at } => *at,
        }
    }

    /// Which schedule produced it.
    #[must_use]
    pub const fn kind(&self) -> JobKind {
        match self {
            Self::DayRoll { .. } => JobKind::DayRoll,
            Self::Funding { .. } => JobKind::Funding,
            Self::Snapshot { .. } => JobKind::Snapshot,
            Self::CalendarRefresh { .. } => JobKind::CalendarRefresh,
        }
    }
}

/// The schedule a [`Job`] belongs to. Ordered for a deterministic tie-break
/// when several jobs share an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JobKind {
    /// Local midnight.
    DayRoll,
    /// The funding grid.
    Funding,
    /// The snapshot cadence.
    Snapshot,
    /// The calendar refresh cadence.
    CalendarRefresh,
}

/// How often each schedule runs, and in which zone days roll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulerConfig {
    /// IANA time zone name, for example `UTC` or `Europe/London`.
    pub timezone: String,
    /// Snapshot interval in seconds; must be positive.
    pub snapshot_every_seconds: i64,
    /// Funding interval in seconds, anchored to the UTC epoch grid so the
    /// boundaries are 00:00, 08:00 and 16:00 for the usual eight hours.
    pub funding_every_seconds: i64,
    /// Calendar refresh interval in seconds; must be positive.
    pub calendar_every_seconds: i64,
}

/// Why a scheduler could not be built.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SchedulerError {
    /// The time zone name is not in the IANA database.
    #[error("unknown time zone {zone:?}")]
    UnknownZone {
        /// The name as configured.
        zone: String,
    },
    /// A cadence was zero or negative.
    #[error("{field} must be a positive number of seconds, got {seconds}")]
    BadCadence {
        /// The configuration field.
        field: &'static str,
        /// The rejected value.
        seconds: i64,
    },
    /// The civil calendar cannot represent the instant, for example past year
    /// 9999.
    #[error("the calendar cannot represent this schedule: {detail}")]
    OutOfRange {
        /// What failed.
        detail: String,
    },
}

/// One cadence's next boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cadence {
    every_ms: i64,
    next: Timestamp,
}

impl Cadence {
    /// Starts at `anchor`; the first poll at or after it reports that instant.
    fn at(every_seconds: i64, anchor: Timestamp) -> Self {
        Self {
            every_ms: every_seconds.saturating_mul(1_000),
            next: anchor,
        }
    }

    /// The latest boundary at or before `now`, advancing past it.
    ///
    /// Returns `None` when `now` is before the next boundary. A late poll
    /// returns the most recent boundary it passed, never the whole backlog.
    fn poll(&mut self, now: Timestamp) -> Option<Timestamp> {
        if now < self.next {
            return None;
        }
        let elapsed = now
            .as_millisecond()
            .saturating_sub(self.next.as_millisecond());
        let steps = elapsed / self.every_ms + 1;
        let next_after = self
            .next
            .as_millisecond()
            .saturating_add(steps.saturating_mul(self.every_ms));
        let at = next_after.saturating_sub(self.every_ms);
        self.next = Timestamp::from_millisecond(next_after).unwrap_or(Timestamp::MAX);
        Timestamp::from_millisecond(at).ok()
    }
}

/// The engine's schedule.
#[derive(Debug, Clone)]
pub struct Scheduler {
    zone: TimeZone,
    next_day_roll: Option<Timestamp>,
    funding: Cadence,
    snapshot: Cadence,
    calendar: Cadence,
}

impl Scheduler {
    /// Builds a scheduler whose first snapshot and calendar refresh are due at
    /// `now`, whose funding grid is the UTC epoch grid, and whose first day
    /// roll is the next local midnight after `now`.
    ///
    /// # Errors
    ///
    /// [`SchedulerError::UnknownZone`] for a bad zone name,
    /// [`SchedulerError::BadCadence`] for a non-positive interval, and
    /// [`SchedulerError::OutOfRange`] when the next midnight is not
    /// representable.
    pub fn new(config: &SchedulerConfig, now: Timestamp) -> Result<Self, SchedulerError> {
        for (field, seconds) in [
            ("snapshot_every_seconds", config.snapshot_every_seconds),
            ("funding_every_seconds", config.funding_every_seconds),
            ("calendar_every_seconds", config.calendar_every_seconds),
        ] {
            if seconds <= 0 {
                return Err(SchedulerError::BadCadence { field, seconds });
            }
        }
        let zone = TimeZone::get(&config.timezone).map_err(|_| SchedulerError::UnknownZone {
            zone: config.timezone.clone(),
        })?;
        let next_day_roll = next_midnight(&zone, now)?;
        let funding = Cadence::at(
            config.funding_every_seconds,
            grid_after(now, config.funding_every_seconds),
        );
        Ok(Self {
            zone,
            next_day_roll: Some(next_day_roll),
            funding,
            snapshot: Cadence::at(config.snapshot_every_seconds, now),
            calendar: Cadence::at(config.calendar_every_seconds, now),
        })
    }

    /// Collects every job due at or before `now`, in time order.
    ///
    /// Idempotent: a second call with the same `now` returns nothing, because
    /// every cadence has advanced past it.
    pub fn poll(&mut self, now: Timestamp) -> Vec<Job> {
        let mut jobs = Vec::new();
        if let Some(at) = self.next_day_roll
            && now >= at
        {
            let day = at.to_zoned(self.zone.clone()).date();
            jobs.push(Job::DayRoll { day, at });
            self.next_day_roll = next_midnight(&self.zone, at).ok();
        }
        if let Some(at) = self.funding.poll(now) {
            jobs.push(Job::Funding { at });
        }
        if let Some(at) = self.snapshot.poll(now) {
            jobs.push(Job::Snapshot { at });
        }
        if let Some(at) = self.calendar.poll(now) {
            jobs.push(Job::CalendarRefresh { at });
        }
        jobs.sort_by_key(|job| (job.at(), job.kind()));
        jobs
    }

    /// The earliest boundary still ahead, if any.
    #[must_use]
    pub fn next_due(&self) -> Option<(Timestamp, JobKind)> {
        let mut candidates: Vec<(Timestamp, JobKind)> = vec![
            (self.funding.next, JobKind::Funding),
            (self.snapshot.next, JobKind::Snapshot),
            (self.calendar.next, JobKind::CalendarRefresh),
        ];
        if let Some(at) = self.next_day_roll {
            candidates.push((at, JobKind::DayRoll));
        }
        candidates.sort_by_key(|&(at, kind)| (at, kind));
        candidates.into_iter().next()
    }

    /// The zone days roll in.
    #[must_use]
    pub fn timezone(&self) -> &TimeZone {
        &self.zone
    }
}

/// The next local midnight strictly after `after`.
fn next_midnight(zone: &TimeZone, after: Timestamp) -> Result<Timestamp, SchedulerError> {
    let local = after.to_zoned(zone.clone());
    let mut date = local.date();
    let mut midnight = midnight_of(zone, date)?;
    if midnight <= after {
        date = date
            .tomorrow()
            .map_err(|error| SchedulerError::OutOfRange {
                detail: error.to_string(),
            })?;
        midnight = midnight_of(zone, date)?;
    }
    Ok(midnight)
}

/// The instant midnight starts on `date` in `zone`.
fn midnight_of(zone: &TimeZone, date: Date) -> Result<Timestamp, SchedulerError> {
    date.to_zoned(zone.clone())
        .map(|zoned| zoned.timestamp())
        .map_err(|error| SchedulerError::OutOfRange {
            detail: error.to_string(),
        })
}

/// The first multiple of `every_seconds` at or after `at`.
///
/// Anchored to the Unix epoch, which is 00:00 UTC, so an eight-hour cadence
/// lands on 00:00, 08:00 and 16:00 UTC. A scheduler born between boundaries
/// waits for the next one instead of reporting a window that closed before it
/// existed.
fn grid_after(at: Timestamp, every_seconds: i64) -> Timestamp {
    let every_ms = every_seconds.saturating_mul(1_000);
    let ms = at.as_millisecond();
    let floored = ms.div_euclid(every_ms).saturating_mul(every_ms);
    let next = if floored == ms {
        floored
    } else {
        floored.saturating_add(every_ms)
    };
    Timestamp::from_millisecond(next).unwrap_or(at)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn ts(text: &str) -> Timestamp {
        text.parse().expect("instant")
    }

    fn config(zone: &str) -> SchedulerConfig {
        SchedulerConfig {
            timezone: zone.to_owned(),
            snapshot_every_seconds: 60,
            funding_every_seconds: 8 * 60 * 60,
            calendar_every_seconds: 24 * 60 * 60,
        }
    }

    fn only_day_rolls(jobs: &[Job]) -> Vec<&Job> {
        jobs.iter()
            .filter(|job| job.kind() == JobKind::DayRoll)
            .collect()
    }

    #[test]
    fn a_day_roll_fires_once_across_midnight() -> Result<(), Box<dyn std::error::Error>> {
        let mut scheduler = Scheduler::new(&config("UTC"), ts("2026-12-10T12:00:00Z"))?;
        assert!(
            only_day_rolls(&scheduler.poll(ts("2026-12-10T23:59:59.999Z"))).is_empty(),
            "nothing rolls before midnight"
        );
        let rolls = scheduler.poll(ts("2026-12-11T00:00:00Z"));
        let day_rolls = only_day_rolls(&rolls);
        assert_eq!(day_rolls.len(), 1);
        assert_eq!(day_rolls[0].at(), ts("2026-12-11T00:00:00Z"));
        let Job::DayRoll { day, .. } = day_rolls[0] else {
            unreachable!("filtered");
        };
        assert_eq!(day.to_string(), "2026-12-11");
        assert!(
            only_day_rolls(&scheduler.poll(ts("2026-12-11T00:00:00Z"))).is_empty(),
            "the same midnight never rolls twice"
        );
        let next = scheduler.poll(ts("2026-12-12T00:00:00Z"));
        let next_rolls = only_day_rolls(&next);
        assert_eq!(next_rolls.len(), 1, "the next midnight rolls on its own");
        assert_eq!(next_rolls[0].at(), ts("2026-12-12T00:00:00Z"));
        Ok(())
    }

    #[test]
    fn a_spring_forward_day_rolls_at_local_midnight() -> Result<(), Box<dyn std::error::Error>> {
        // London springs forward at 01:00 GMT on 2026-03-29: midnight on the
        // 29th is still GMT (00:00Z), and midnight on the 30th is BST (23:00Z
        // on the 29th), a 23-hour trading day.
        let mut scheduler = Scheduler::new(&config("Europe/London"), ts("2026-03-28T12:00:00Z"))?;
        let first = scheduler.poll(ts("2026-03-29T00:00:00Z"));
        let first_rolls = only_day_rolls(&first);
        assert_eq!(first_rolls.len(), 1);
        assert_eq!(first_rolls[0].at(), ts("2026-03-29T00:00:00Z"));
        let second = scheduler.poll(ts("2026-03-29T23:00:00Z"));
        let second_rolls = only_day_rolls(&second);
        assert_eq!(second_rolls.len(), 1);
        assert_eq!(second_rolls[0].at(), ts("2026-03-29T23:00:00Z"));
        let Job::DayRoll { day, .. } = second_rolls[0] else {
            unreachable!("filtered");
        };
        assert_eq!(day.to_string(), "2026-03-30");
        Ok(())
    }

    #[test]
    fn a_fall_back_day_rolls_at_local_midnight() -> Result<(), Box<dyn std::error::Error>> {
        // London falls back at 02:00 BST on 2026-10-25: midnight on the 25th is
        // BST (23:00Z on the 24th) and midnight on the 26th is GMT (00:00Z),
        // a 25-hour trading day.
        let mut scheduler = Scheduler::new(&config("Europe/London"), ts("2026-10-24T12:00:00Z"))?;
        let first = scheduler.poll(ts("2026-10-24T23:00:00Z"));
        let first_rolls = only_day_rolls(&first);
        assert_eq!(first_rolls.len(), 1);
        assert_eq!(first_rolls[0].at(), ts("2026-10-24T23:00:00Z"));
        let second = scheduler.poll(ts("2026-10-26T00:00:00Z"));
        let second_rolls = only_day_rolls(&second);
        assert_eq!(second_rolls.len(), 1);
        assert_eq!(second_rolls[0].at(), ts("2026-10-26T00:00:00Z"));
        let Job::DayRoll { day, .. } = second_rolls[0] else {
            unreachable!("filtered");
        };
        assert_eq!(day.to_string(), "2026-10-26");
        let rolled = scheduler.poll(ts("2026-10-27T00:00:00Z"));
        let rolls = only_day_rolls(&rolled);
        assert_eq!(rolls.len(), 1);
        assert_eq!(rolls[0].at(), ts("2026-10-27T00:00:00Z"));
        Ok(())
    }

    #[test]
    fn a_snapshot_is_exact_at_the_boundary() -> Result<(), Box<dyn std::error::Error>> {
        let start = ts("2026-12-10T12:00:00Z");
        let mut scheduler = Scheduler::new(&config("UTC"), start)?;
        let snapshots = |jobs: Vec<Job>| {
            jobs.into_iter()
                .filter(|job| job.kind() == JobKind::Snapshot)
                .map(|job| job.at())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            snapshots(scheduler.poll(ts("2026-12-10T11:59:59.999Z"))),
            Vec::<Timestamp>::new()
        );
        assert_eq!(snapshots(scheduler.poll(start)), vec![start]);
        assert_eq!(
            snapshots(scheduler.poll(ts("2026-12-10T12:00:59.999Z"))),
            Vec::<Timestamp>::new()
        );
        assert_eq!(
            snapshots(scheduler.poll(ts("2026-12-10T12:01:00Z"))),
            vec![ts("2026-12-10T12:01:00Z")]
        );
        Ok(())
    }

    #[test]
    fn a_late_poll_reports_one_boundary_not_the_backlog() -> Result<(), Box<dyn std::error::Error>>
    {
        let start = ts("2026-12-10T12:00:00Z");
        let mut scheduler = Scheduler::new(&config("UTC"), start)?;
        assert_eq!(
            scheduler.poll(start).len(),
            2,
            "day roll and funding wait; the snapshot and refresh fire"
        );
        let late = scheduler.poll(ts("2026-12-10T12:10:05Z"));
        let snapshots: Vec<_> = late
            .iter()
            .filter(|job| job.kind() == JobKind::Snapshot)
            .collect();
        assert_eq!(snapshots.len(), 1, "one snapshot, not eleven");
        assert_eq!(snapshots[0].at(), ts("2026-12-10T12:10:00Z"));
        assert_eq!(
            scheduler.next_due().map(|(at, _)| at),
            Some(ts("2026-12-10T12:11:00Z"))
        );
        Ok(())
    }

    #[test]
    fn a_calendar_refresh_is_idempotent() -> Result<(), Box<dyn std::error::Error>> {
        let start = ts("2026-12-10T12:00:00Z");
        let mut scheduler = Scheduler::new(&config("UTC"), start)?;
        let first = scheduler
            .poll(start)
            .into_iter()
            .filter(|job| job.kind() == JobKind::CalendarRefresh)
            .count();
        let second = scheduler
            .poll(start)
            .into_iter()
            .filter(|job| job.kind() == JobKind::CalendarRefresh)
            .count();
        assert_eq!((first, second), (1, 0), "the same instant is only due once");
        let next = scheduler
            .poll(ts("2026-12-11T12:00:00Z"))
            .into_iter()
            .filter(|job| job.kind() == JobKind::CalendarRefresh)
            .count();
        assert_eq!(next, 1);
        Ok(())
    }

    #[test]
    fn funding_lands_on_the_utc_grid() -> Result<(), Box<dyn std::error::Error>> {
        let mut scheduler = Scheduler::new(&config("UTC"), ts("2026-12-10T12:00:00Z"))?;
        let funding = |jobs: Vec<Job>| {
            jobs.into_iter()
                .filter(|job| job.kind() == JobKind::Funding)
                .map(|job| job.at())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            funding(scheduler.poll(ts("2026-12-10T15:59:59Z"))),
            Vec::<Timestamp>::new()
        );
        assert_eq!(
            funding(scheduler.poll(ts("2026-12-10T16:00:00Z"))),
            vec![ts("2026-12-10T16:00:00Z")]
        );
        assert_eq!(
            scheduler.next_due(),
            Some((ts("2026-12-10T16:01:00Z"), JobKind::Snapshot)),
            "the minute snapshot is the next boundary after a 16:00 funding tick"
        );
        Ok(())
    }

    #[test]
    fn the_earliest_job_is_reported_first() -> Result<(), Box<dyn std::error::Error>> {
        let mut scheduler = Scheduler::new(&config("UTC"), ts("2026-12-10T16:00:00Z"))?;
        let jobs = scheduler.poll(ts("2026-12-10T16:00:00Z"));
        let kinds: Vec<JobKind> = jobs.iter().map(Job::kind).collect();
        assert_eq!(
            kinds,
            vec![
                JobKind::Funding,
                JobKind::Snapshot,
                JobKind::CalendarRefresh
            ],
            "16:00 is a funding boundary, and the day roll waits for midnight"
        );
        assert!(jobs.windows(2).all(|pair| pair[0].at() <= pair[1].at()));
        Ok(())
    }

    #[test]
    fn a_bad_zone_or_cadence_is_refused() {
        let mut bad = config("Mars/Olympus");
        bad.timezone = "Mars/Olympus".to_owned();
        assert!(matches!(
            Scheduler::new(&bad, ts("2026-12-10T12:00:00Z")),
            Err(SchedulerError::UnknownZone { .. })
        ));
        let mut zero = config("UTC");
        zero.snapshot_every_seconds = 0;
        assert!(matches!(
            Scheduler::new(&zero, ts("2026-12-10T12:00:00Z")),
            Err(SchedulerError::BadCadence {
                field: "snapshot_every_seconds",
                ..
            })
        ));
    }
}
