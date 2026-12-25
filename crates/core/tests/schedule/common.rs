//! Random schedules, and a second way to calculate planned times. It is slow
//! and simple on purpose, and asks jiff only one thing: how far the clock of a
//! zone is ahead of UTC at a moment.

use essorun_core::api::Moment;
use essorun_core::schedule::{Day, Repeat, Schedule};
use jiff::{
    Timestamp,
    tz::{TimeZone, TimeZoneDatabase},
};

pub const MINUTE: i64 = 60 * 1000;
pub const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;

pub const WEEK: [Day; 7] = [
    Day::Mon,
    Day::Tue,
    Day::Wed,
    Day::Thu,
    Day::Fri,
    Day::Sat,
    Day::Sun,
];

/// Small random numbers (SplitMix64). The same seed gives the same numbers.
pub struct Random {
    seed: u64,
    state: u64,
}

impl Random {
    pub fn new(seed: u64) -> Self {
        Self { seed, state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number from `from` to `to`, with both ends.
    pub fn between(&mut self, from: i64, to: i64) -> i64 {
        let count = u64::try_from(to - from + 1).unwrap();
        from + i64::try_from(self.next() % count).unwrap()
    }

    /// True in so many of 1000 cases.
    pub fn chance(&mut self, of_1000: i64) -> bool {
        self.between(1, 1000) <= of_1000
    }

    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        let last = i64::try_from(from.len()).unwrap() - 1;
        &from[usize::try_from(self.between(0, last)).unwrap()]
    }
}

/// Says how to repeat a test that failed.
impl Drop for Random {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("this case failed with the seed {}", self.seed);
        }
    }
}

pub fn moment(text: &str) -> i64 {
    text.parse::<Timestamp>().unwrap().as_millisecond()
}

/// Every zone that a user can choose.
pub fn zones() -> Vec<String> {
    let all = TimeZoneDatabase::bundled();
    let names: Vec<_> = all
        .available()
        .map(|name| name.to_string())
        .filter(|name| {
            let schedule = Schedule {
                repeat: Repeat::Daily {
                    time: "07:15".parse().unwrap(),
                },
                zone: name.clone(),
            };
            schedule.check(Moment(0)).is_ok()
        })
        .collect();
    assert!(names.len() > 300, "only {} zones", names.len());
    names
}

pub fn zone(name: &str) -> TimeZone {
    TimeZoneDatabase::bundled().get(name).unwrap()
}

/// How far the clock of the zone is ahead of UTC.
pub fn ahead(zone: &TimeZone, at: i64) -> i64 {
    let at = Timestamp::from_millisecond(at).unwrap();
    i64::from(zone.to_offset(at).seconds()) * 1000
}

/// Some minutes in which the clock runs evenly.
#[derive(Debug, Clone, Copy)]
pub struct Piece {
    first: i64,
    last: i64,
    ahead: i64,
}

/// Looks at every single minute.
pub fn every_minute(zone: &TimeZone, from: i64, to: i64) -> Vec<Piece> {
    assert_eq!(from % MINUTE, 0);
    let mut pieces = Vec::new();
    let mut at = from;
    while at <= to {
        let ahead = ahead(zone, at);
        pieces.push(Piece {
            first: at,
            last: at,
            ahead,
        });
        at += MINUTE;
    }
    pieces
}

/// The same for several years. It looks at every minute only in those six hours
/// in which the clock changes.
pub fn every_change(zone: &TimeZone, from: i64, to: i64) -> Vec<Piece> {
    assert_eq!(from % MINUTE, 0);
    let mut pieces = Vec::new();
    let mut at = from;
    while at <= to {
        let last = at + 6 * HOUR - MINUTE;
        let ahead_here = ahead(zone, at);
        if ahead_here == ahead(zone, last) {
            pieces.push(Piece {
                first: at,
                last,
                ahead: ahead_here,
            });
        } else {
            pieces.extend(every_minute(zone, at, last));
        }
        at = last + MINUTE;
    }
    pieces
}

/// All planned times from the first to the last piece. The first two days are
/// too early to be right, because the clock may have shown a time before them.
///
/// A planned time is the first moment at which the clock shows the wanted time
/// or a later one. That is the whole rule for gaps and for repeated hours.
pub fn planned(repeat: &Repeat, pieces: &[Piece]) -> Vec<i64> {
    let (from, to) = (pieces[0].first, pieces[pieces.len() - 1].last);
    let (days, time) = match repeat {
        Repeat::Hours { every, start } => {
            let mut all = Vec::new();
            let mut at = start.0;
            while at <= to {
                if at >= from {
                    all.push(at);
                }
                at += i64::from(*every) * HOUR;
            }
            return all;
        }
        Repeat::Once { date, time } => {
            let day = moment(&format!("{date}T00:00:00Z"));
            let wanted = day + minutes(&time.to_string()) * MINUTE;
            let piece = pieces.iter().find(|p| p.last + p.ahead >= wanted);
            let at = piece.map(|p| p.first.max(wanted - p.ahead));
            return at.into_iter().collect();
        }
        Repeat::Daily { time } => (&WEEK[..], time),
        Repeat::Days { days, time } => (&days[..], time),
    };
    let time = minutes(&time.to_string()) * MINUTE;

    let mut all = Vec::new();
    // The latest time that the clock has shown so far.
    let mut shown = from + pieces[0].ahead - MINUTE;
    for piece in pieces {
        let (first, last) = (piece.first + piece.ahead, piece.last + piece.ahead);
        for day in shown.div_euclid(DAY)..=last.div_euclid(DAY) {
            let wanted = day * DAY + time;
            // A day that the clock jumped over completely was never there.
            let exists = day <= shown.div_euclid(DAY) || day >= first.div_euclid(DAY);
            // 1 January 1970 was a Thursday.
            let name = WEEK[usize::try_from((day + 3).rem_euclid(7)).unwrap()];
            if wanted > shown && wanted <= last && exists && days.contains(&name) {
                all.push(piece.first.max(wanted - piece.ahead));
            }
        }
        shown = shown.max(last);
    }
    all.dedup();
    all
}

fn minutes(clock: &str) -> i64 {
    let (hour, minute) = clock.split_once(':').unwrap();
    hour.parse::<i64>().unwrap() * 60 + minute.parse::<i64>().unwrap()
}

/// A random repeat. `near` is a minute of the day that is worth a look, for
/// example because the clock changes there, and `around` a moment.
pub fn repeat(random: &mut Random, near: i64, around: i64) -> Repeat {
    let minute = if random.chance(600) {
        (near + random.between(-90, 90)).rem_euclid(24 * 60)
    } else {
        random.between(0, 24 * 60 - 1)
    };
    let time = format!("{:02}:{:02}", minute / 60, minute % 60);
    let time = time.parse().unwrap();
    match random.between(0, 9) {
        0..=3 => Repeat::Daily { time },
        4..=6 => {
            let count = random.between(1, 8);
            let days = (0..count).map(|_| *random.pick(&WEEK)).collect();
            Repeat::Days { days, time }
        }
        7 => {
            let day = Timestamp::from_millisecond(around + random.between(-1, 1) * DAY);
            let date = day.unwrap().to_string()[..10].to_owned();
            Repeat::Once { date, time }
        }
        _ => Repeat::Hours {
            every: u8::try_from(random.between(1, 24)).unwrap(),
            start: Moment(around - random.between(0, 400 * DAY)),
        },
    }
}
