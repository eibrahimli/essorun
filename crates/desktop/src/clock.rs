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

type ReadZone = Arc<dyn Fn() -> TimeZone + Send + Sync>;

/// A wall clock that can start at the time of a drawing or stand still.
#[derive(Clone)]
pub struct Clock {
    source: Source,
    zone: TimeZone,
    /// Finds the zone again. A clock of a drawing keeps the one it has.
    read_zone: Option<ReadZone>,
}

impl Clock {
    /// The Mac's wall time in its current time zone.
    pub fn system() -> Self {
        Self {
            source: Source::Running { ahead: 0 },
            zone: system_zone(),
            read_zone: Some(Arc::new(system_zone)),
        }
    }

    pub fn running(start: Moment, zone: TimeZone) -> Self {
        Self {
            source: Source::Running {
                ahead: start.0.saturating_sub(wall()),
            },
            zone,
            read_zone: None,
        }
    }

    pub fn manual(now: Moment, zone: TimeZone) -> Self {
        Self {
            source: Source::Manual(Arc::new(AtomicI64::new(now.0))),
            zone,
            read_zone: None,
        }
    }

    /// A clock that stands still on a Mac that travels.
    pub fn travelling(
        now: Moment,
        read_zone: impl Fn() -> TimeZone + Send + Sync + 'static,
    ) -> Self {
        Self {
            zone: read_zone(),
            read_zone: Some(Arc::new(read_zone)),
            ..Self::manual(now, TimeZone::UTC)
        }
    }

    /// Takes the zone that the Mac has now. `true` when it is another one.
    pub fn follow_zone(&mut self) -> bool {
        let Some(zone) = self.read_zone.as_ref().map(|read| read()) else {
            return false;
        };
        let changed = zone != self.zone;
        self.zone = zone;
        changed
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

    /// The day and the time, such as "Tomorrow 04:00" or "Monday 07:15". A day that
    /// is a week or more away has its date.
    pub fn day_and_time(&self, at: Moment) -> String {
        let (day, time) = self.day_time(at);
        format!("{} {time}", day.unwrap_or_else(|name| name))
    }

    /// The same inside a sentence: "tomorrow at 04:00" or "on Monday at 07:15".
    pub fn day_at_time(&self, at: Moment) -> String {
        match self.day_time(at) {
            (Ok(near), time) => format!("{} at {time}", near.to_lowercase()),
            (Err(name), time) => format!("on {name} at {time}"),
        }
    }

    /// A day beside today is `Ok`. It needs no "on".
    fn day_time(&self, at: Moment) -> (Result<String, String>, String) {
        let (then, today) = (self.local(at), self.local(self.now()).date());
        let day = match then.date().duration_since(today).as_hours() / 24 {
            -1 => Ok("Yesterday".into()),
            0 => Ok("Today".into()),
            1 => Ok("Tomorrow".into()),
            -6..=6 => Err(then.strftime("%A").to_string()),
            _ if then.year() == today.year() => Err(then.strftime("%-d %b").to_string()),
            _ => Err(then.strftime("%-d %b %Y").to_string()),
        };
        (day, then.strftime("%H:%M").to_string())
    }

    /// The name of the time zone, such as `Europe/Berlin`. `None` when the Mac does
    /// not know it.
    pub fn zone_name(&self) -> Option<&str> {
        self.zone.iana_name().filter(|name| *name != "Etc/Unknown")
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

/// The zone in the settings of the Mac. Jiff would remember the last one for some
/// minutes.
fn system_zone() -> TimeZone {
    jiff::tz::reset_system_time_zone_cache();
    TimeZone::system()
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
