//! When a job starts. The rules are in the decisions 0015, 0025 and 0026.
//!
//! Everything here only calculates. It never looks at the clock, reads a file
//! or starts anything, so every case can be tested.

use std::time::Duration;

use essorun_core::api::Moment;
use serde::{Deserialize, Serialize};

/// A job that is at most this late still starts.
pub const LATEST: Duration = Duration::from_secs(10 * 60);

/// When a job runs, in the time zone that the user chose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub repeat: Repeat,
    /// A name such as `Europe/Berlin`. An offset such as `+01:00` is refused,
    /// because it does not know about summer time.
    pub zone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", rename_all_fields = "kebab-case")]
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

/// Why a schedule cannot be used. The texts are shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Wrong {
    #[error("write the time as 07:15")]
    Clock,
    #[error("write the date as 2026-12-24")]
    Date,
    #[error("the time zone \"{0}\" is not known. Write it as Europe/Berlin")]
    Zone(String),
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
    pub fn check(&self, _now: Moment) -> Result<(), Wrong> {
        todo!("round 2")
    }

    /// The first planned time that is later than `after`. `None` when there is
    /// none, for example after the only time of a job that runs once.
    pub fn next_after(&self, _after: Moment) -> Option<Moment> {
        todo!("round 2")
    }

    /// Decides about the planned time `planned`. It never answers `Start` twice
    /// for the same planned time when the caller saves `next` before starting.
    pub fn step(&self, _planned: Moment, _now: Moment, _busy: bool) -> Step {
        todo!("round 2")
    }
}
