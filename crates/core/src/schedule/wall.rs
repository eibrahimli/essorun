//! What a clock on the wall shows in a time zone.

use crate::api::Moment;
use jiff::{
    Timestamp,
    civil::Date,
    tz::{AmbiguousOffset, TimeZone, TimeZoneDatabase},
};

use super::{Clock, Day, Shown, WEEK};

/// A chosen day comes again after a week. When exactly that day is missing in
/// the calendar of the zone, it takes one week more.
const DAYS_TO_LOOK_AT: usize = 3 * WEEK.len();

pub(crate) struct Wall(TimeZone);

fn day_of(date: Date) -> Day {
    WEEK[usize::from(date.weekday().to_monday_zero_offset().unsigned_abs())]
}

impl Wall {
    /// Finds a zone by its exact name in the database that is built into the
    /// program.
    ///
    /// `Etc/GMT+5` is in the database too, but it is an offset, and it even
    /// means five hours *behind* UTC. `Factory` stands for "nobody has set it".
    pub fn find(name: &str) -> Option<Self> {
        let zone = TimeZoneDatabase::bundled().get(name).ok()?;
        let offset = name
            .split_once(['+', '-'])
            .is_some_and(|(_, rest)| rest.starts_with(|first: char| first.is_ascii_digit()));
        let real = zone.iana_name() == Some(name) && name != "Factory" && !offset;
        real.then_some(Self(zone))
    }

    /// The first moment later than `after` that is planned for `time` on one of
    /// the wanted days.
    pub fn next(&self, time: Clock, after: Moment, wanted: impl Fn(Day) -> bool) -> Option<Moment> {
        let (first, last) = (Timestamp::MIN, Timestamp::MAX);
        let near = after.0.clamp(first.as_millisecond(), last.as_millisecond());
        let near = Timestamp::from_millisecond(near).ok()?;
        // Nothing of an earlier day can still come. When the clock shows this
        // day, it already showed every time before it, or jumped over it.
        let mut day = self.0.to_datetime(near).date();
        for _ in 0..DAYS_TO_LOOK_AT {
            if wanted(day_of(day))
                && let Some(planned) = self.planned(day, time)
                && planned > after
                && self.has(day)
            {
                return Some(planned);
            }
            day = day.tomorrow().ok()?;
        }
        None
    }

    /// The first moment at which the clock shows this time on this day. When
    /// the clock jumps over it, the first moment after the jump.
    pub fn planned(&self, day: Date, time: Clock) -> Option<Moment> {
        let wanted = day.at(time.hour as i8, time.minute as i8, 0, 0);
        let wanted = self.0.to_ambiguous_timestamp(wanted);
        let offset = wanted.offset();
        // Of two moments this is the first one. In a gap it is a moment shortly
        // before the gap.
        let mut planned = wanted.earlier().ok()?;
        if let AmbiguousOffset::Gap { after, .. } = offset {
            let mut changes = self.0.following(planned);
            planned = changes.find(|change| change.offset() == after)?.timestamp();
        }
        Some(Moment(planned.as_millisecond()))
    }

    pub fn shown(&self, at: Moment) -> Option<Shown> {
        let at = Timestamp::from_millisecond(at.0).ok()?;
        let at = self.0.to_datetime(at);
        Some(Shown {
            date: at.date().to_string(),
            day: day_of(at.date()),
            time: Clock {
                hour: at.hour().unsigned_abs(),
                minute: at.minute().unsigned_abs(),
            },
        })
    }

    /// False for a day that the zone left out completely, such as 30 December
    /// 2011 in Samoa. Its first moment after the jump is on another day.
    fn has(&self, day: Date) -> bool {
        let midnight = Clock { hour: 0, minute: 0 };
        let begin = self.planned(day, midnight);
        begin
            .and_then(|begin| Timestamp::from_millisecond(begin.0).ok())
            .is_some_and(|begin| self.0.to_datetime(begin).date() == day)
    }
}
