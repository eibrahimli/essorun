//! When a job starts. The rules are in the decisions 0015, 0025 and 0026.
//!
//! Everything here only calculates. It never looks at the clock, reads a file
//! or starts anything, so every case can be tested.
//!
//! The rules of all time zones are built into the program. So it works on a
//! machine that has none, and every machine calculates the same times. When a
//! country changes its clocks, Essorun needs a new version of `jiff-tzdb`.

mod text;
mod wall;

use std::{ops::RangeInclusive, time::Duration};

use crate::api::Moment;
use serde::{Deserialize, Serialize};

use wall::Wall;

/// A job that is at most this late still starts.
pub const LATEST: Duration = Duration::from_secs(10 * 60);

/// So many hours can be between two runs of [`Repeat::Hours`].
const HOURS: RangeInclusive<u8> = 1..=24;

/// When a job runs, in the time zone that the user chose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub repeat: Repeat,
    /// A name such as `Europe/Berlin`. An offset such as `+01:00` is refused,
    /// because it does not know about summer time.
    pub zone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", rename_all_fields = "kebab-case")]
#[serde(deny_unknown_fields)]
pub enum Repeat {
    /// `date` is written as `2026-12-24`.
    Once {
        date: String,
        time: Clock,
    },
    Daily {
        time: Clock,
    },
    /// At least one day, in any order.
    Days {
        days: Vec<Day>,
        time: Clock,
    },
    /// Every 1 to 24 real hours, counted from `start`, whatever the clock says.
    Hours {
        every: u8,
        start: Moment,
    },
}

/// A time of the day, written as `07:15`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Clock {
    hour: u8,
    minute: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

const WEEK: [Day; 7] = [
    Day::Mon,
    Day::Tue,
    Day::Wed,
    Day::Thu,
    Day::Fri,
    Day::Sat,
    Day::Sun,
];

/// Why a schedule cannot be used. The texts are shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Wrong {
    #[error("write the time as 07:15")]
    Clock,
    #[error("write the date as 2026-12-24")]
    Date,
    #[error("the time zone \"{0}\" is not known. Write it as Europe/Berlin")]
    Zone(String),
    #[error("write the days as mon-fri or mon,wed,sat")]
    Days,
    #[error("choose at least one day")]
    NoDays,
    #[error("choose between 1 and 24 hours")]
    Hours,
    #[error("this time is already over")]
    Over,
}

/// What to do with a job at this moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", rename_all_fields = "kebab-case")]
pub enum Step {
    /// Its time has not come. Nothing changes.
    Wait,
    /// Start it now. `next` is the time after this one.
    Start { next: Option<Moment> },
    /// Do not start it, and tell the user why.
    Skip { why: Skipped, next: Option<Moment> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Skipped {
    /// The machine or the daemon was off, and the job would be too late.
    Missed,
    /// The last run of the same job is still busy.
    StillBusy,
}

impl Schedule {
    /// Is this a schedule that can work? `now` is needed to refuse a single
    /// time that is already over.
    ///
    /// The name of the zone must be written exactly as in the database, because
    /// other programs, such as the phone app, may not know `europe/berlin`.
    /// A schedule that is accepted always has a next time after `now`.
    pub fn check(&self, now: Moment) -> Result<(), Wrong> {
        if Wall::find(&self.zone).is_none() {
            return Err(Wrong::Zone(self.zone.clone()));
        }
        match &self.repeat {
            Repeat::Once { date, .. } if text::date(date).is_none() => Err(Wrong::Date),
            Repeat::Once { .. } if self.next_after(now).is_none() => Err(Wrong::Over),
            Repeat::Days { days, .. } if days.is_empty() => Err(Wrong::NoDays),
            Repeat::Hours { every, .. } if !HOURS.contains(every) => Err(Wrong::Hours),
            _ => Ok(()),
        }
    }

    /// The first planned time that is later than `after`. `None` when there is
    /// none, for example after the only time of a job that runs once, and for a
    /// schedule that [`Schedule::check`] refuses.
    ///
    /// - A time that the clocks jump over becomes the first moment after the
    ///   jump: 02:30 becomes 03:00.
    /// - A time that comes twice counts the first time only.
    /// - A day that does not exist at all has no run. Samoa had no 30 December
    ///   2011. Only a job that runs once on such a day still runs, when the next
    ///   day begins, because otherwise it would never run.
    pub fn next_after(&self, after: Moment) -> Option<Moment> {
        let wall = Wall::find(&self.zone)?;
        match &self.repeat {
            Repeat::Once { date, time } => {
                let planned = wall.planned(text::date(date)?, *time)?;
                (planned > after).then_some(planned)
            }
            Repeat::Daily { time } => wall.next(*time, after, |_| true),
            Repeat::Days { days, time } => wall.next(*time, after, |day| days.contains(&day)),
            Repeat::Hours { every, start } if HOURS.contains(every) => {
                next_hours(*every, *start, after)
            }
            Repeat::Hours { .. } => None,
        }
    }

    /// Decides about the planned time `planned`. It never answers `Start` twice
    /// for the same planned time when the caller saves `next` before starting.
    ///
    /// What the caller must do:
    ///
    /// 1. Save the first planned time when the job is made, from
    ///    [`Schedule::next_after`].
    /// 2. Ask with the *saved* time as `planned`, also after a restart. Never
    ///    calculate it again from the clock: when the clock went back, that
    ///    finds a time that already ran.
    /// 3. After `Start`, save `next` and the new run together, in one step on
    ///    the disk. Start the agent only when both are saved. After `Skip`, save
    ///    `next` and the message for the user together.
    /// 4. When the program dies between saving and starting, the saved run
    ///    shows it. This function is not asked about that time again.
    /// 5. When the user changes the schedule, continue after the later one of
    ///    now and the last planned time that was decided.
    ///
    /// `next` is always later than `planned`. After `Start` and `StillBusy` it
    /// is the very next planned time, so a late start loses nothing. After
    /// `Missed` it is the first one that is not too late yet, so a long pause
    /// gives one `Skip`, however many times were in it. That time can lie a few
    /// minutes before `now`. Then the next question about it answers `Start`.
    ///
    /// When the clock goes back, the answer is `Wait` until `next` comes. After
    /// a clock that was far ahead for a moment, this can take long. Nothing runs
    /// twice then, but the caller should tell the user.
    pub fn step(&self, planned: Moment, now: Moment, busy: bool) -> Step {
        if now < planned {
            return Step::Wait;
        }
        let late = u128::from(now.0.abs_diff(planned.0));
        if late > LATEST.as_millis() {
            // Everything up to here is too late. `planned` is one of them, so
            // `next` is always later than `planned`.
            let too_late = i64::try_from(LATEST.as_millis()).unwrap_or(i64::MAX);
            let too_late = now.0.saturating_sub(too_late).saturating_sub(1);
            return Step::Skip {
                why: Skipped::Missed,
                next: self.next_after(Moment(too_late)),
            };
        }
        let next = self.next_after(planned);
        if busy {
            let why = Skipped::StillBusy;
            return Step::Skip { why, next };
        }
        Step::Start { next }
    }
}

/// What the clock on the wall shows in a time zone, for lists and names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// Written as `2026-12-24`.
    pub date: String,
    pub day: Day,
    pub time: Clock,
}

/// `None` when the zone is not known, or the moment is thousands of years away.
pub fn shown(zone: &str, at: Moment) -> Option<Shown> {
    Wall::find(zone)?.shown(at)
}

/// Counts real hours, without a loop.
fn next_hours(every: u8, start: Moment, after: Moment) -> Option<Moment> {
    if after < start {
        return Some(start);
    }
    // Wide numbers, because the two moments can be anything.
    let (start, after) = (i128::from(start.0), i128::from(after.0));
    let every = i128::from(every) * 60 * 60 * 1000;
    let rounds = (after - start) / every + 1;
    i64::try_from(start + rounds * every).ok().map(Moment)
}
