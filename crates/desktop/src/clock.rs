//! Local times and durations for the app.

use essorun_core::api::Moment;
use jiff::{Timestamp, tz::TimeZone};
use std::{
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

pub const SECOND: i64 = 1_000;
pub const MINUTE: i64 = 60 * SECOND;
pub const DAY: i64 = 24 * 60 * MINUTE;

#[derive(Clone)]
enum Source {
    Running { ahead: i64 },
    Manual(Arc<AtomicI64>),
}

/// A wall clock that can start at the time of a drawing or stand still.
#[derive(Clone)]
pub struct Clock {
    source: Source,
    zone: TimeZone,
}

impl Clock {
    /// The Mac's wall time in its current time zone.
    pub fn system() -> Self {
        Self {
            source: Source::Running { ahead: 0 },
            zone: TimeZone::system(),
        }
    }

    pub fn running(start: Moment, zone: TimeZone) -> Self {
        Self {
            source: Source::Running {
                ahead: start.0.saturating_sub(wall()),
            },
            zone,
        }
    }

    pub fn manual(now: Moment, zone: TimeZone) -> Self {
        Self {
            source: Source::Manual(Arc::new(AtomicI64::new(now.0))),
            zone,
        }
    }

    pub fn now(&self) -> Moment {
        match &self.source {
            Source::Running { ahead } => Moment(wall().saturating_add(*ahead)),
            Source::Manual(now) => Moment(now.load(Ordering::Relaxed)),
        }
    }

    pub fn advance(&self, by: Duration) {
        if let Source::Manual(now) = &self.source {
            let _ = now.try_update(Ordering::Relaxed, Ordering::Relaxed, |now| {
                Some(now.saturating_add(ms(by)))
            });
        }
    }

    pub fn is_manual(&self) -> bool {
        matches!(self.source, Source::Manual(_))
    }

    /// The time, with its day when that is not today.
    pub fn time(&self, at: Moment) -> String {
        let then = self.local(at);
        let today = then.date() == self.local(self.now()).date();
        then.strftime(if today { "%H:%M" } else { "%-d %b %H:%M" })
            .to_string()
    }

    pub fn date(&self, at: Moment) -> String {
        let then = self.local(at);
        let today = self.local(self.now()).date();
        if then.date() == today {
            return "Today".into();
        }
        if then.date().tomorrow().ok() == Some(today) {
            return "Yesterday".into();
        }
        then.strftime("%-d %b").to_string()
    }

    pub fn midnight(&self) -> Option<Moment> {
        let tomorrow = self.local(self.now()).date().tomorrow().ok()?;
        let midnight = self.zone.to_timestamp(tomorrow.at(0, 0, 0, 0)).ok()?;
        Some(Moment(midnight.as_millisecond()))
    }

    fn local(&self, at: Moment) -> jiff::civil::DateTime {
        self.zone
            .to_datetime(Timestamp::from_millisecond(at.0).unwrap_or(Timestamp::UNIX_EPOCH))
    }
}

/// The time of the Mac, which also moves on while it sleeps.
fn wall() -> i64 {
    Timestamp::now().as_millisecond()
}

pub fn ms(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

pub fn minutes(from: Moment, to: Moment) -> i64 {
    to.0.saturating_sub(from.0).max(0) / MINUTE
}

/// A length of time in its largest whole unit.
pub fn age(from: Moment, to: Moment) -> String {
    match minutes(from, to) {
        minutes @ ..60 => format!("{minutes} min"),
        minutes @ ..1440 => format!("{} h", minutes / 60),
        minutes @ ..2880 => format!("{} day", minutes / 1440),
        minutes => format!("{} days", minutes / 1440),
    }
}
