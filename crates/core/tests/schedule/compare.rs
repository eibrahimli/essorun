//! Compares the planned times with a walk through every minute of some days.

use crate::common::*;
use essorun_core::api::Moment;
use essorun_core::schedule::Schedule;
use jiff::Timestamp;

const SEED: u64 = 20_261_224;
const CASES: u64 = 60;

/// Zones with unusual rules, and a moment shortly before the clock changes.
const SPECIAL: [(&str, &str); 18] = [
    ("Europe/Berlin", "2026-03-28T00:00:00Z"),
    ("Europe/Berlin", "2026-10-24T00:00:00Z"),
    // At midnight.
    ("America/Sao_Paulo", "2018-11-03T00:00:00Z"),
    ("America/Sao_Paulo", "2018-02-17T00:00:00Z"),
    ("Africa/Cairo", "2024-04-25T00:00:00Z"),
    ("Africa/Cairo", "2024-10-31T00:00:00Z"),
    ("America/Havana", "2026-03-07T00:00:00Z"),
    ("Asia/Beirut", "2026-10-24T00:00:00Z"),
    // One minute after midnight, back to the day before.
    ("America/St_Johns", "2010-11-06T00:00:00Z"),
    // By half an hour, a quarter of an hour, and two hours.
    ("Australia/Lord_Howe", "2026-10-03T00:00:00Z"),
    ("Australia/Lord_Howe", "2026-04-04T00:00:00Z"),
    ("Asia/Pyongyang", "2018-05-04T00:00:00Z"),
    ("Asia/Kathmandu", "1985-12-31T00:00:00Z"),
    ("Antarctica/Troll", "2026-03-28T00:00:00Z"),
    // A whole day is missing.
    ("Pacific/Apia", "2011-12-29T00:00:00Z"),
    ("Pacific/Fakaofo", "2011-12-29T00:00:00Z"),
    ("Pacific/Kiritimati", "1994-12-30T00:00:00Z"),
    ("Pacific/Kwajalein", "1993-08-20T00:00:00Z"),
];

/// Two days before the change, and eight days after it.
fn compare(random: &mut Random, name: &str, change: i64) {
    let zone = zone(name);
    let change = change - change.rem_euclid(MINUTE);
    let (from, to) = (change - 4 * DAY, change + 8 * DAY);
    let slow = every_minute(&zone, from, to);
    let quick = every_change(&zone, from, to);
    let start = from + 2 * DAY;
    let near = (change + ahead(&zone, change - MINUTE)).rem_euclid(DAY) / MINUTE;

    for _ in 0..6 {
        let schedule = Schedule {
            repeat: repeat(random, near, change),
            zone: name.into(),
        };
        let mut expected = planned(&schedule.repeat, &slow);
        let mut of_changes = planned(&schedule.repeat, &quick);
        expected.retain(|at| *at > start && *at <= to);
        of_changes.retain(|at| *at > start && *at <= to);
        assert_eq!(of_changes, expected, "the two slow ways: {schedule:?}");

        let mut found = Vec::new();
        let mut at = start;
        while let Some(next) = schedule.next_after(Moment(at)) {
            assert!(next.0 > at, "{schedule:?} goes back from {at}");
            if next.0 > to {
                break;
            }
            found.push(next.0);
            at = next.0;
        }
        assert_eq!(found, expected, "{schedule:?} around {change}");

        for _ in 0..40 {
            let after = random.between(start, to);
            if let Some(next) = expected.iter().find(|at| **at > after) {
                let found = schedule.next_after(Moment(after));
                assert_eq!(found, Some(Moment(*next)), "{schedule:?} after {after}");
            }
        }
    }
}

#[test]
fn unusual_zones_give_the_same_times_as_a_walk_through_every_minute() {
    for (number, (name, before)) in (0..).zip(SPECIAL) {
        let mut random = Random::new(SEED + number);
        let zone = zone(name);
        let before = before.parse::<Timestamp>().unwrap();
        let change = zone.following(before).next().unwrap().timestamp();
        let hours = change.duration_since(before).as_hours();
        assert!(hours < 72, "{name} does not change after {before}");
        compare(&mut random, name, change.as_millisecond());
    }
}

#[test]
fn random_zones_give_the_same_times_as_a_walk_through_every_minute() {
    let zones = zones();
    for number in 0..CASES {
        let mut random = Random::new(SEED + 1000 + number);
        let name = random.pick(&zones).clone();
        let day = random.between(
            moment("1975-01-01T00:00:00Z"),
            moment("2037-01-01T00:00:00Z"),
        );
        let after = Timestamp::from_millisecond(day).unwrap();
        // Mostly around a change, if there is one, and otherwise on any day.
        let zone = zone(&name);
        let change = zone.following(after).next().filter(|_| random.chance(800));
        let around = change.map_or(day, |change| change.timestamp().as_millisecond());
        compare(&mut random, &name, around);
    }
}
