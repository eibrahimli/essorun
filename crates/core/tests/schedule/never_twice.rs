//! The most important rule: a job never runs twice. Time runs through several
//! years here, with restarts, long pauses, crashes and a clock that jumps.

use std::collections::HashSet;

use crate::common::*;
use essorun_core::api::Moment;
use essorun_core::schedule::{LATEST, Schedule, Skipped, Step};

const SEED: u64 = 15_25_26;
const CASES: u64 = 80;
const YEARS: i64 = 3;

/// What happened to one planned time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Started,
    /// The program died after it had saved everything and before the start. The
    /// saved run is still there, so the user sees it. It is not started again.
    Interrupted,
    StillBusy,
    Missed,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    planned: i64,
    /// What the clock of the machine showed.
    now: i64,
    end: End,
}

/// What is on the disk. Nothing else is left after a restart.
struct Disk {
    next: Option<Moment>,
    history: Vec<Entry>,
}

#[derive(Debug, Default)]
struct Count {
    started: usize,
    interrupted: usize,
    busy: usize,
    missed: usize,
    /// The clock of the machine went back.
    back: usize,
}

/// How many milliseconds pass until the daemon looks again.
fn pause(random: &mut Random, until_next: i64) -> i64 {
    match random.between(1, 1000) {
        // Off for a long time.
        1..=4 => random.between(HOUR, 40 * DAY),
        5..=20 => random.between(10 * MINUTE, 5 * HOUR),
        // A short restart.
        21..=100 => random.between(MINUTE, 9 * MINUTE),
        // Asleep until shortly before or after the next time.
        101..=600 => (until_next + random.between(-2 * MINUTE, 11 * MINUTE)).clamp(1, 9 * DAY),
        // Exactly in time, or exactly as late as allowed.
        601..=650 => until_next.clamp(1, 9 * DAY),
        651..=700 => (until_next + 10 * MINUTE).clamp(1, 9 * DAY),
        _ => random.between(1, 40 * MINUTE),
    }
}

fn live(random: &mut Random, schedule: &Schedule, begin: i64, count: &mut Count) -> Disk {
    let mut disk = Disk {
        next: schedule.next_after(Moment(begin)),
        history: Vec::new(),
    };
    let (mut real, mut wrong_by) = (begin, 0);
    while let Some(planned) = disk.next
        && real < begin + YEARS * 365 * DAY
    {
        real += pause(random, planned.0 - real - wrong_by);
        if random.chance(20) {
            let before = wrong_by;
            wrong_by = match random.between(0, 9) {
                0..=4 => 0,
                5..=8 => random.between(-3 * DAY, 3 * DAY),
                _ => random.between(-90 * DAY, 90 * DAY),
            };
            count.back += usize::from(wrong_by < before);
        }
        let now = Moment(real + wrong_by);
        let busy = random.chance(100);

        let (next, end) = match schedule.step(planned, now, busy) {
            Step::Wait => {
                assert!(now < planned, "{schedule:?} waits too long");
                continue;
            }
            Step::Start { next } if random.chance(20) => (next, End::Interrupted),
            Step::Start { next } => (next, End::Started),
            Step::Skip { why, next } => match why {
                Skipped::StillBusy => (next, End::StillBusy),
                Skipped::Missed => (next, End::Missed),
            },
        };
        assert!(busy || end != End::StillBusy);
        // The program dies before it could save anything. So nothing was
        // started either, and it asks again later.
        if random.chance(20) {
            continue;
        }
        // First everything is saved in one go, then the job starts.
        disk.next = next;
        disk.history.push(Entry {
            planned: planned.0,
            now: now.0,
            end,
        });
    }
    disk
}

fn examine(schedule: &Schedule, begin: i64, disk: &Disk, count: &mut Count) {
    let latest = i64::try_from(LATEST.as_millis()).unwrap();
    let mut started = HashSet::new();
    let mut before = begin;
    for entry in &disk.history {
        let Entry { planned, now, end } = *entry;
        assert!(planned > before, "{schedule:?} goes back: {entry:?}");
        // A long pause has one skip, so nothing in it is decided again, except
        // a time at its end that is not too late yet.
        before = if end == End::Missed {
            now - latest - 1
        } else {
            planned
        };
        let late = now - planned;
        match end {
            End::Started | End::Interrupted => {
                assert!(started.insert(planned), "{schedule:?} twice: {entry:?}");
                assert!((0..=latest).contains(&late), "{schedule:?}: {entry:?}");
            }
            End::StillBusy => assert!((0..=latest).contains(&late), "{schedule:?}: {entry:?}"),
            End::Missed => assert!(late > latest, "{schedule:?}: {entry:?}"),
        }
        match end {
            End::Started => count.started += 1,
            End::Interrupted => count.interrupted += 1,
            End::StillBusy => count.busy += 1,
            End::Missed => count.missed += 1,
        }
    }

    // Every planned time was decided, or it is part of a pause with one skip.
    let last_seen = disk.history.iter().map(|entry| entry.now).max();
    let from = begin - begin.rem_euclid(MINUTE) - 5 * DAY;
    let to = last_seen.unwrap_or(begin) + 20 * DAY;
    let all = planned(
        &schedule.repeat,
        &every_change(&zone(&schedule.zone), from, to),
    );
    let all: Vec<_> = all.into_iter().filter(|at| *at > begin).collect();
    for entry in &disk.history {
        let known = all.binary_search(&entry.planned).is_ok();
        assert!(known, "{schedule:?} invented a time: {entry:?}");
    }
    let next = disk.next.map_or(i64::MAX, |next| next.0);
    assert!(next == i64::MAX || all.binary_search(&next).is_ok());
    for at in all.into_iter().filter(|at| *at < next) {
        let number = disk.history.partition_point(|entry| entry.planned <= at);
        let entry = number.checked_sub(1).map(|number| disk.history[number]);
        let fine = entry.is_some_and(|entry| {
            entry.planned == at || (entry.end == End::Missed && at < entry.now - latest)
        });
        assert!(fine, "{schedule:?} lost {at}, the one before is {entry:?}");
    }
}

#[test]
fn no_job_runs_twice_and_none_is_lost() {
    let zones = zones();
    let mut count = Count::default();
    for number in 0..CASES {
        let mut random = Random::new(SEED + number);
        let begin = random.between(
            moment("1975-01-01T00:00:00Z"),
            moment("2034-01-01T00:00:00Z"),
        );
        let schedule = Schedule {
            repeat: repeat(&mut random, 2 * 60, begin + 5 * DAY),
            zone: random.pick(&zones).clone(),
        };
        schedule.check(Moment(begin)).unwrap();
        let disk = live(&mut random, &schedule, begin, &mut count);
        examine(&schedule, begin, &disk, &mut count);
    }
    println!("{count:?}");
    // The test is worth something only when all of this really happened.
    assert!(count.started > 30_000, "{} started", count.started);
    assert!(count.interrupted > 500, "{} died", count.interrupted);
    assert!(count.busy > 1000, "{} were busy", count.busy);
    assert!(count.missed > 1000, "{} were missed", count.missed);
    assert!(count.back > 500, "{} jumps back", count.back);
}
