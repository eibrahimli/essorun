//! Every rule of the decisions 0015, 0025 and 0026, with real dates and zones.

use essorun_core::api::Moment;
use essorun_core::schedule::{Clock, Day, Repeat, Schedule, Skipped, Step, Wrong, shown};

const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;

fn at(text: &str) -> Moment {
    let time: jiff::Timestamp = text.parse().unwrap();
    Moment(time.as_millisecond())
}

fn clock(text: &str) -> Clock {
    text.parse().unwrap()
}

fn daily(time: &str, zone: &str) -> Schedule {
    Schedule {
        repeat: Repeat::Daily { time: clock(time) },
        zone: zone.into(),
    }
}

fn days(days: &[Day], time: &str, zone: &str) -> Schedule {
    Schedule {
        repeat: Repeat::Days {
            days: days.into(),
            time: clock(time),
        },
        zone: zone.into(),
    }
}

fn once(date: &str, time: &str, zone: &str) -> Schedule {
    Schedule {
        repeat: Repeat::Once {
            date: date.into(),
            time: clock(time),
        },
        zone: zone.into(),
    }
}

fn hours(every: u8, start: &str) -> Schedule {
    Schedule {
        repeat: Repeat::Hours {
            every,
            start: at(start),
        },
        zone: "Europe/Berlin".into(),
    }
}

/// Checks the planned times one after the other, and that no moment between
/// two of them gives a different answer.
#[track_caller]
fn follows(schedule: &Schedule, after: &str, expected: &[&str]) {
    let mut after = at(after);
    for text in expected {
        let next = at(text);
        assert_eq!(schedule.next_after(after), Some(next), "expected {text}");
        for part in 1..=8 {
            let between = Moment(after.0 + (next.0 - after.0) * part / 8 - 1);
            assert_eq!(schedule.next_after(between), Some(next), "near {text}");
        }
        after = next;
    }
}

// Text

#[test]
fn a_time_is_read_and_written_in_one_way_only() {
    for good in ["00:00", "07:15", "23:59"] {
        assert_eq!(clock(good).to_string(), good);
        let json = serde_json::to_string(&clock(good)).unwrap();
        assert_eq!(json, format!("\"{good}\""));
        assert_eq!(serde_json::from_str::<Clock>(&json).unwrap(), clock(good));
    }
    for bad in [
        "",
        "7:15",
        "07:5",
        "07:15:00",
        "24:00",
        "07:60",
        " 07:15",
        "07:15 ",
        "07.15",
        "0715",
        "+7:15",
        "07:+5",
        "-1:00",
        "7:15 pm",
        "٠٧:١٥",
        "ab:cd",
    ] {
        assert_eq!(bad.parse::<Clock>(), Err(Wrong::Clock), "{bad}");
        let json = serde_json::to_string(bad).unwrap();
        assert!(serde_json::from_str::<Clock>(&json).is_err(), "{bad}");
    }
}

#[test]
fn a_day_is_read_as_three_letters() {
    assert_eq!("mon".parse(), Ok(Day::Mon));
    assert_eq!("sun".parse(), Ok(Day::Sun));
    for bad in ["", "Mon", "monday", "mo", " mon", "mon-fri"] {
        assert!(bad.parse::<Day>().is_err(), "{bad}");
    }
}

#[test]
fn a_list_of_days_has_no_doubles_and_the_order_of_the_week() {
    use Day::*;
    for (text, expected) in [
        ("mon", vec![Mon]),
        ("mon-fri", vec![Mon, Tue, Wed, Thu, Fri]),
        ("mon,wed,sat", vec![Mon, Wed, Sat]),
        ("sat,wed,mon,wed", vec![Mon, Wed, Sat]),
        ("sat-mon", vec![Mon, Sat, Sun]),
        ("sun-mon", vec![Mon, Sun]),
        ("fri-fri", vec![Fri]),
        ("mon-wed,tue-thu,sun", vec![Mon, Tue, Wed, Thu, Sun]),
        ("mon-sun", vec![Mon, Tue, Wed, Thu, Fri, Sat, Sun]),
        ("thu-wed", vec![Mon, Tue, Wed, Thu, Fri, Sat, Sun]),
    ] {
        assert_eq!(Day::list(text), Ok(expected), "{text}");
    }
    for bad in [
        "",
        ",",
        "mon,",
        ",mon",
        "mon,,tue",
        "mon-",
        "-mon",
        "mon-tue-wed",
        "mon, tue",
        "mo-fr",
        "mon tue",
        "1-5",
    ] {
        assert!(Day::list(bad).is_err(), "{bad}");
    }
}

// Check

#[test]
fn only_real_names_of_time_zones_are_accepted() {
    let now = at("2026-12-24T12:00:00Z");
    for good in [
        "UTC",
        "Etc/UTC",
        "Europe/Berlin",
        "Asia/Baku",
        "America/Argentina/Buenos_Aires",
        "America/Port-au-Prince",
        "Australia/Lord_Howe",
    ] {
        assert_eq!(daily("07:15", good).check(now), Ok(()), "{good}");
    }
    for bad in [
        "",
        " ",
        "+01:00",
        "-05",
        "UTC+1",
        "UTC+01:00",
        "GMT+0",
        "Etc/GMT+5",
        "Etc/GMT-14",
        "Etc/Unknown",
        "Factory",
        "Europe/Atlantis",
        "Europe",
        "europe/berlin",
        " Europe/Berlin",
        "Europe/Berlin ",
        "Europe/Berlin\0",
        "/usr/share/zoneinfo/Europe/Berlin",
        "/etc/localtime",
        "localtime",
        "../zoneinfo/Europe/Berlin",
        "Europe/../Europe/Berlin",
        "./Europe/Berlin",
        "posix/Europe/Berlin",
        "CET-1CEST,M3.5.0,M10.5.0/3",
    ] {
        let wrong = Err(Wrong::Zone(bad.into()));
        assert_eq!(daily("07:15", bad).check(now), wrong, "{bad}");
        assert_eq!(daily("07:15", bad).next_after(now), None, "{bad}");
        let mut every_hour = hours(1, "2026-12-24T12:00:00Z");
        every_hour.zone = bad.into();
        assert_eq!(every_hour.check(now), wrong, "{bad}");
    }
}

#[test]
fn a_schedule_that_cannot_work_is_refused() {
    let now = at("2026-12-24T12:00:00Z");
    let berlin = "Europe/Berlin";
    assert_eq!(days(&[], "07:15", berlin).check(now), Err(Wrong::NoDays));
    assert_eq!(days(&[Day::Fri], "07:15", berlin).check(now), Ok(()));
    for every in [0, 25, 255] {
        let schedule = hours(every, "2026-12-24T12:00:00Z");
        assert_eq!(schedule.check(now), Err(Wrong::Hours), "{every}");
        assert_eq!(schedule.next_after(now), None, "{every}");
    }
    for every in [1, 24] {
        assert_eq!(hours(every, "2020-01-01T00:00:00Z").check(now), Ok(()));
    }
    for bad in [
        "",
        "2027-02-29",
        "2027-13-01",
        "2027-00-10",
        "2027-01-00",
        "2027-1-1",
        "27-01-01",
        "20270101",
        "2027/01/01",
        "01-01-2027",
        "2027-01-01 ",
        "2027-01-01T00:00",
        "+027-01-01",
        "-027-01-01",
        "tomorrow",
    ] {
        let schedule = once(bad, "07:15", berlin);
        assert_eq!(schedule.check(now), Err(Wrong::Date), "{bad}");
        assert_eq!(schedule.next_after(now), None, "{bad}");
    }
}

#[test]
fn a_single_time_must_still_come() {
    let schedule = once("2026-12-24", "07:15", "Europe/Berlin");
    let planned = at("2026-12-24T06:15:00Z");
    assert_eq!(schedule.check(Moment(planned.0 - 1)), Ok(()));
    assert_eq!(schedule.check(planned), Err(Wrong::Over));
    assert_eq!(schedule.check(Moment(planned.0 + 1)), Err(Wrong::Over));
}

#[test]
fn the_texts_are_for_people() {
    let now = at("2026-12-24T12:00:00Z");
    let wrong = daily("07:15", "+01:00").check(now).unwrap_err();
    assert_eq!(
        wrong.to_string(),
        "the time zone \"+01:00\" is not known. Write it as Europe/Berlin"
    );
    let wrong = Day::list("mo-fr").unwrap_err();
    assert_eq!(
        wrong.to_string(),
        "write the days as mon-fri or mon,wed,sat"
    );
}

// Planned times

#[test]
fn a_job_that_runs_once_has_one_time() {
    let schedule = once("2026-12-24", "07:15", "Europe/Berlin");
    follows(&schedule, "2020-01-01T00:00:00Z", &["2026-12-24T06:15:00Z"]);
    assert_eq!(schedule.next_after(at("2026-12-24T06:15:00Z")), None);
    assert_eq!(schedule.next_after(at("2030-01-01T00:00:00Z")), None);
}

#[test]
fn chosen_days_are_days_in_the_zone_of_the_user() {
    // 07:15 on a Monday in Auckland is still Sunday in UTC.
    follows(
        &days(&[Day::Mon, Day::Thu], "07:15", "Pacific/Auckland"),
        "2026-12-24T12:00:00Z",
        &[
            "2026-12-27T18:15:00Z",
            "2026-12-30T18:15:00Z",
            "2027-01-03T18:15:00Z",
        ],
    );
    let doubles = days(&[Day::Thu, Day::Mon, Day::Thu], "07:15", "UTC");
    follows(
        &doubles,
        "2026-12-24T07:15:00Z",
        &["2026-12-28T07:15:00Z", "2026-12-31T07:15:00Z"],
    );
}

#[test]
fn a_time_that_does_not_exist_becomes_the_first_moment_after_the_gap() {
    // 02:00 becomes 03:00 on 29 March.
    for time in ["02:00", "02:30", "02:59", "03:00"] {
        let schedule = daily(time, "Europe/Berlin");
        let next = schedule.next_after(at("2026-03-28T12:00:00Z"));
        assert_eq!(next, Some(at("2026-03-29T01:00:00Z")), "{time}");
    }
    follows(
        &daily("02:30", "Europe/Berlin"),
        "2026-03-28T00:00:00Z",
        &[
            "2026-03-28T01:30:00Z",
            "2026-03-29T01:00:00Z",
            "2026-03-30T00:30:00Z",
        ],
    );
    follows(
        &once("2027-03-28", "02:30", "Europe/Berlin"),
        "2026-12-24T00:00:00Z",
        &["2027-03-28T01:00:00Z"],
    );
}

#[test]
fn a_time_that_comes_twice_counts_the_first_time_only() {
    // 03:00 becomes 02:00 on 25 October, at 01:00 UTC.
    let schedule = daily("02:30", "Europe/Berlin");
    follows(
        &schedule,
        "2026-10-24T00:00:00Z",
        &[
            "2026-10-24T00:30:00Z",
            "2026-10-25T00:30:00Z",
            "2026-10-26T01:30:00Z",
        ],
    );
    let monday = Some(at("2026-10-26T01:30:00Z"));
    // Between the two, exactly at the second, and just after it.
    for after in [
        "2026-10-25T01:00:00Z",
        "2026-10-25T01:30:00Z",
        "2026-10-25T01:31:00Z",
    ] {
        assert_eq!(schedule.next_after(at(after)), monday, "{after}");
    }
    let single = once("2026-10-25", "02:30", "Europe/Berlin");
    follows(&single, "2026-10-01T00:00:00Z", &["2026-10-25T00:30:00Z"]);
    assert_eq!(single.next_after(at("2026-10-25T00:30:00Z")), None);
}

#[test]
fn clocks_that_change_at_midnight() {
    // São Paulo: 00:00 becomes 01:00 on 4 November 2018.
    for time in ["00:00", "00:30"] {
        let schedule = daily(time, "America/Sao_Paulo");
        let next = schedule.next_after(at("2018-11-03T12:00:00Z"));
        assert_eq!(next, Some(at("2018-11-04T03:00:00Z")), "{time}");
    }
    follows(
        &daily("00:30", "America/Sao_Paulo"),
        "2018-11-03T00:00:00Z",
        &[
            "2018-11-03T03:30:00Z",
            "2018-11-04T03:00:00Z",
            "2018-11-05T02:30:00Z",
        ],
    );
    // And 00:00 becomes 23:00 of the day before, on 18 February 2018.
    follows(
        &daily("23:30", "America/Sao_Paulo"),
        "2018-02-17T12:00:00Z",
        &["2018-02-18T01:30:00Z", "2018-02-19T02:30:00Z"],
    );
    follows(
        &daily("00:00", "America/Sao_Paulo"),
        "2018-02-17T12:00:00Z",
        &["2018-02-18T03:00:00Z", "2018-02-19T03:00:00Z"],
    );
    // Cairo: a Friday without its first hour, and a Thursday with 25 hours.
    follows(
        &days(&[Day::Fri], "00:00", "Africa/Cairo"),
        "2024-04-20T00:00:00Z",
        &["2024-04-25T22:00:00Z", "2024-05-02T21:00:00Z"],
    );
    follows(
        &daily("23:30", "Africa/Cairo"),
        "2024-10-31T12:00:00Z",
        &["2024-10-31T20:30:00Z", "2024-11-01T21:30:00Z"],
    );
}

#[test]
fn clocks_that_change_by_half_an_hour() {
    // Lord Howe: 02:00 becomes 02:30 on 4 October 2026.
    follows(
        &daily("02:15", "Australia/Lord_Howe"),
        "2026-10-03T00:00:00Z",
        &["2026-10-03T15:30:00Z", "2026-10-04T15:15:00Z"],
    );
    // And 02:00 becomes 01:30 on 5 April 2026.
    follows(
        &daily("01:45", "Australia/Lord_Howe"),
        "2026-04-04T00:00:00Z",
        &["2026-04-04T14:45:00Z", "2026-04-05T15:15:00Z"],
    );
}

#[test]
fn a_day_that_does_not_exist_has_no_run() {
    // Samoa went from 29 to 31 December 2011. The 30th was a Friday.
    for (time, before, after) in [
        ("00:00", "2011-12-29T10:00:00Z", "2011-12-30T10:00:00Z"),
        ("07:15", "2011-12-29T17:15:00Z", "2011-12-30T17:15:00Z"),
        ("23:59", "2011-12-30T09:59:00Z", "2011-12-31T09:59:00Z"),
    ] {
        follows(
            &daily(time, "Pacific/Apia"),
            "2011-12-29T09:59:59Z",
            &[before, after],
        );
    }
    follows(
        &days(&[Day::Fri], "07:15", "Pacific/Apia"),
        "2011-12-23T00:00:00Z",
        &["2011-12-23T17:15:00Z", "2012-01-05T17:15:00Z"],
    );
    // A job that runs once is not lost. It runs when the next day begins.
    follows(
        &once("2011-12-30", "07:15", "Pacific/Apia"),
        "2011-12-01T00:00:00Z",
        &["2011-12-30T10:00:00Z"],
    );
}

#[test]
fn hours_are_real_hours_whatever_the_clock_says() {
    // Across the change of 29 March: 00:30, 03:30, 05:30 on the clock.
    follows(
        &hours(2, "2026-03-28T23:30:00Z"),
        "2026-03-01T00:00:00Z",
        &[
            "2026-03-28T23:30:00Z",
            "2026-03-29T01:30:00Z",
            "2026-03-29T03:30:00Z",
        ],
    );
    let daily = hours(24, "2026-10-24T05:00:00Z");
    follows(
        &daily,
        "2026-10-24T05:00:00Z",
        &["2026-10-25T05:00:00Z", "2026-10-26T05:00:00Z"],
    );
}

#[test]
fn hours_stay_correct_long_after_the_start() {
    let start = at("1970-01-01T00:20:00Z");
    let schedule = hours(7, "1970-01-01T00:20:00Z");
    let begin = std::time::Instant::now();
    for round in 0..10_000 {
        let after = Moment(at("2400-01-01T00:00:00Z").0 + round * 1_234_567);
        let next = schedule.next_after(after).unwrap();
        assert!(next > after && next.0 - after.0 <= 7 * HOUR);
        assert_eq!((next.0 - start.0) % (7 * HOUR), 0);
    }
    assert!(begin.elapsed().as_secs() < 2, "this must not be a loop");
}

#[test]
fn moments_outside_of_any_calendar_do_no_harm() {
    let all = [
        daily("07:15", "Europe/Berlin"),
        days(&[Day::Sun], "00:00", "Pacific/Apia"),
        once("2026-12-24", "07:15", "Europe/Berlin"),
        hours(1, "2026-12-24T00:00:00Z"),
        hours(24, "1970-01-01T00:00:00Z"),
    ];
    for schedule in all {
        for after in [i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX] {
            let next = schedule.next_after(Moment(after));
            assert!(next.is_none_or(|next| next.0 > after), "{schedule:?}");
            schedule.step(Moment(0), Moment(after), false);
            schedule.step(Moment(after), Moment(0), true);
        }
    }
    let mut far = hours(3, "1970-01-01T00:00:00Z");
    for start in [i64::MIN, i64::MAX] {
        far.repeat = Repeat::Hours {
            every: 3,
            start: Moment(start),
        };
        far.next_after(Moment(0));
        far.next_after(Moment(i64::MAX));
    }
}

// Steps

#[test]
fn a_job_starts_up_to_ten_minutes_late() {
    let schedule = daily("07:15", "Europe/Berlin");
    let planned = at("2026-12-24T06:15:00Z");
    let tomorrow = Some(at("2026-12-25T06:15:00Z"));
    let step = |late: i64, busy| schedule.step(planned, Moment(planned.0 + late), busy);
    let skip = |why| Step::Skip {
        why,
        next: tomorrow,
    };

    for busy in [false, true] {
        assert_eq!(step(-HOUR, busy), Step::Wait);
        assert_eq!(step(-1, busy), Step::Wait);
    }
    for late in [0, 1, 5 * MINUTE, 10 * MINUTE] {
        assert_eq!(step(late, false), Step::Start { next: tomorrow });
        assert_eq!(step(late, true), skip(Skipped::StillBusy));
    }
    for late in [10 * MINUTE + 1, HOUR] {
        assert_eq!(step(late, false), skip(Skipped::Missed));
        assert_eq!(step(late, true), skip(Skipped::Missed));
    }
}

#[test]
fn an_hourly_job_that_starts_late_keeps_its_next_hour() {
    let schedule = hours(1, "2026-12-24T07:00:00Z");
    let planned = at("2026-12-24T09:00:00Z");
    let next = Some(at("2026-12-24T10:00:00Z"));
    for late in [0, 5 * MINUTE, 10 * MINUTE] {
        let now = Moment(planned.0 + late);
        assert_eq!(schedule.step(planned, now, false), Step::Start { next });
    }
}

#[test]
fn days_without_the_machine_are_one_skip() {
    let schedule = hours(1, "2026-12-20T07:00:00Z");
    let step = schedule.step(
        at("2026-12-20T08:00:00Z"),
        at("2026-12-24T12:30:00Z"),
        false,
    );
    let next = Some(at("2026-12-24T13:00:00Z"));
    let why = Skipped::Missed;
    assert_eq!(step, Step::Skip { why, next });
}

/// Off from Sunday morning until Monday, five minutes after the time of the job.
/// Decision 0026 counts from each planned time, so Monday is not lost.
#[test]
fn a_long_pause_does_not_take_a_time_that_is_only_a_little_late() {
    let schedule = daily("07:15", "Europe/Berlin");
    let (sunday, monday) = (at("2026-12-20T06:15:00Z"), at("2026-12-21T06:15:00Z"));
    let tuesday = Some(at("2026-12-22T06:15:00Z"));
    for late in [0, 5 * MINUTE, 10 * MINUTE] {
        let now = Moment(monday.0 + late);
        let next = Some(monday);
        let why = Skipped::Missed;
        assert_eq!(schedule.step(sunday, now, false), Step::Skip { why, next });
        let start = schedule.step(monday, now, false);
        assert_eq!(start, Step::Start { next: tuesday });
    }
    let now = Moment(monday.0 + 10 * MINUTE + 1);
    let skip = schedule.step(sunday, now, false);
    let why = Skipped::Missed;
    assert_eq!(skip, Step::Skip { why, next: tuesday });
}

#[test]
fn a_job_that_runs_once_has_nothing_after_it() {
    let schedule = once("2026-12-24", "07:15", "Europe/Berlin");
    let planned = at("2026-12-24T06:15:00Z");
    let start = schedule.step(planned, planned, false);
    assert_eq!(start, Step::Start { next: None });
    let why = Skipped::Missed;
    let late = schedule.step(planned, Moment(planned.0 + HOUR), false);
    assert_eq!(late, Step::Skip { why, next: None });
}

#[test]
fn a_clock_that_goes_back_starts_nothing_again() {
    let schedule = daily("07:15", "Europe/Berlin");
    let planned = at("2026-12-24T06:15:00Z");
    let Step::Start { next: Some(next) } = schedule.step(planned, planned, false) else {
        panic!("the job must start");
    };
    // The caller saved `next`, and now the clock shows an hour before `planned`.
    for back in [0, 1, HOUR, 400 * 24 * HOUR] {
        let now = Moment(planned.0 - back);
        assert_eq!(schedule.step(next, now, false), Step::Wait);
    }
}

#[test]
fn a_moment_is_shown_as_the_clock_on_the_wall() {
    let show = |zone, moment| {
        let shown = shown(zone, at(moment))?;
        Some((shown.day, format!("{} {}", shown.date, shown.time)))
    };
    let expected = |day, text: &str| Some((day, text.to_owned()));
    assert_eq!(
        show("Europe/Berlin", "2026-12-24T06:15:59Z"),
        expected(Day::Thu, "2026-12-24 07:15")
    );
    assert_eq!(
        show("Asia/Tokyo", "2026-12-24T23:00:00Z"),
        expected(Day::Fri, "2026-12-25 08:00")
    );
    assert_eq!(
        show("America/New_York", "2026-07-01T03:59:00Z"),
        expected(Day::Tue, "2026-06-30 23:59")
    );
    assert_eq!(show("Moon", "2026-12-24T06:15:00Z"), None);
    assert_eq!(shown("UTC", Moment(i64::MAX)), None);
}
