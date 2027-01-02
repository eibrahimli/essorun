//! When a job runs: what the form says about it in words.

use essorun_core::{
    api::{JobInfo, Moment},
    schedule::{Repeat, Schedule, Wrong, shown},
};
use essorun_desktop::{
    clock::Clock,
    job_words,
    memory::{Repeats, When},
};

/// The time of the next run, once the form is saved.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    At(Moment),
    /// So many hours after the user saves the form.
    AfterSaving(u8),
    Paused,
    Never,
}

/// What the daemon gets, and what follows from it. `job` is there for an edit.
pub(super) fn plan(
    when: &When,
    job: Option<&JobInfo>,
    clock: &Clock,
) -> Result<(Schedule, Next), Wrong> {
    let now = clock.now();
    let schedule = when.schedule(now, clock.zone_name())?;
    // The daemon keeps the next time, unless the schedule is another one.
    if let Some(job) = job.filter(|job| job.job.schedule == schedule) {
        let next = match job.next {
            _ if job.paused => Next::Paused,
            Some(at) => Next::At(at),
            None => Next::Never,
        };
        return Ok((schedule, next));
    }
    let first = job_words::first_run(&schedule, now)?;
    let next = match schedule.repeat {
        _ if job.is_some_and(|job| job.paused) => Next::Paused,
        Repeat::Hours { every, start } if start == now => Next::AfterSaving(every),
        _ => Next::At(first),
    };
    Ok((schedule, next))
}

/// The sentence beside the button that saves the form.
pub(super) fn sentence(next: &Next, schedule: &Schedule, new: bool, clock: &Clock) -> String {
    let run = if new { "first" } else { "next" };
    match next {
        Next::At(at) => {
            let home = clock.zone_name() == Some(&schedule.zone);
            let hours = matches!(schedule.repeat, Repeat::Hours { .. });
            // Beside the time of another zone, it has to be clear whose time this is.
            let whose = if home || hours {
                ""
            } else {
                ", in your home time"
            };
            format!("The {run} run is {}{whose}.", clock.day_at_time(*at))
        }
        Next::AfterSaving(1) => format!("The {run} run is 1 hour after you save it."),
        Next::AfterSaving(hours) => format!("The {run} run is {hours} hours after you save it."),
        Next::Paused => "The job is paused, so it starts no new runs.".into(),
        Next::Never => "It does not run again by itself.".into(),
    }
}

pub(super) fn wrong(wrong: &Wrong) -> String {
    match wrong {
        Wrong::Clock => "Write the time as 07:15.".into(),
        Wrong::Date => "Write the date as 2026-12-24.".into(),
        Wrong::Days | Wrong::NoDays => "Choose at least one day.".into(),
        Wrong::Hours => "Write a number of hours from 1 to 24.".into(),
        Wrong::Over => "This time is already over.".into(),
        Wrong::Zone(zone) if zone.is_empty() => {
            "The time zone of this Mac is not known. Choose it in System Settings.".into()
        }
        Wrong::Zone(zone) => format!("Essorun does not know the time zone {zone}."),
    }
}

/// Whose clock counts, or from when the hours count.
pub(super) fn whose(schedule: &Schedule, job: Option<&JobInfo>, clock: &Clock) -> String {
    if let Repeat::Hours { .. } = schedule.repeat {
        let same = job.is_some_and(|job| job.job.schedule == *schedule);
        return if same {
            "The hours count as before.".into()
        } else {
            "The hours count from the moment you save the job.".into()
        };
    }
    let zone = job_words::zone(&schedule.zone, clock);
    format!("I{}", &zone[1..])
}

/// A job keeps its zone until the user writes another time. That is then a time
/// of this Mac.
pub(super) fn keep_zone(old: &When, new: &mut When, began: Option<&When>) {
    let Some(began) = began else {
        if old.time != new.time {
            new.zone = None;
        }
        return;
    };
    let once = began.repeats == Repeats::Once && new.repeats == Repeats::Once;
    let same = match (new.repeats, began.repeats) {
        (Repeats::Hours, _) => true,
        (_, Repeats::Hours) => false,
        _ => new.time == began.time && (!once || new.date == began.date),
    };
    new.zone = began.zone.clone().filter(|_| same);
}

/// The next day on which this time is not over, for a job that runs once.
pub(super) fn first_date(when: &When, clock: &Clock) -> Option<String> {
    let daily = When {
        repeats: Repeats::Daily,
        ..when.clone()
    };
    let now = clock.now();
    let home = clock.zone_name();
    let first = daily.schedule(now, home).ok();
    let at = first
        .as_ref()
        .and_then(|daily| daily.next_after(now))
        .unwrap_or(now);
    let zone = when.zone.as_deref().or(home)?;
    Some(shown(zone, at)?.date)
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_core::{
        api::{JobResult, JobSettings},
        id::Id,
    };
    use jiff::tz::TimeZone;

    fn clock(now: &str, zone: TimeZone) -> Clock {
        let now = now.parse::<jiff::Timestamp>().unwrap();
        Clock::manual(Moment(now.as_millisecond()), zone)
    }

    fn says(when: &When, job: Option<&JobInfo>, clock: &Clock) -> String {
        let (schedule, next) = plan(when, job, clock).unwrap();
        sentence(&next, &schedule, job.is_none(), clock)
    }

    fn job(repeat: Repeat, zone: &str, clock: &Clock) -> JobInfo {
        let schedule = Schedule {
            repeat,
            zone: zone.into(),
        };
        JobInfo {
            next: schedule.next_after(clock.now()),
            job: JobSettings {
                id: Id::random(),
                name: "Nightly".into(),
                project: "shop".into(),
                agent: "codex".into(),
                message: "Look.".into(),
                settings: Default::default(),
                schedule,
                result: JobResult::Commit,
                check: false,
            },
            paused: false,
            last_runs: Vec::new(),
            active_run: None,
        }
    }

    #[test]
    fn the_sentence_knows_the_night_without_half_past_two() {
        let berlin = TimeZone::get("Europe/Berlin").unwrap();
        let clock = clock("2027-03-27T12:00:00Z", berlin);
        let mut when = When {
            repeats: Repeats::Daily,
            time: "02:30".into(),
            ..When::default()
        };
        assert_eq!(
            says(&when, None, &clock),
            "The first run is tomorrow at 03:00."
        );
        when.repeats = Repeats::Once;
        assert_eq!(first_date(&when, &clock).as_deref(), Some("2027-03-28"));
        when.repeats = Repeats::Hours;
        when.every = "1".into();
        assert_eq!(
            says(&when, None, &clock),
            "The first run is 1 hour after you save it."
        );
    }

    #[test]
    fn a_mac_without_a_known_zone_cannot_plan_a_job() {
        let clock = clock("2027-03-27T12:00:00Z", TimeZone::fixed(jiff::tz::offset(4)));
        let problem = plan(&When::default(), None, &clock).unwrap_err();
        assert!(wrong(&problem).contains("System Settings"));
        assert_eq!(first_date(&When::default(), &clock), None);
    }

    #[test]
    fn a_paused_job_has_no_next_run_and_its_new_hours_count_from_now() {
        let clock = clock("2027-03-27T12:00:00Z", TimeZone::UTC);
        let start = Moment(clock.now().0 - 1_000);
        let mut job = job(Repeat::Hours { every: 6, start }, "UTC", &clock);
        job.paused = true;
        let mut when = When::from(&job.job.schedule);
        let (same, next) = plan(&when, Some(&job), &clock).unwrap();
        assert_eq!((&same, next), (&job.job.schedule, Next::Paused));
        assert_eq!(
            whose(&same, Some(&job), &clock),
            "The hours count as before."
        );
        when.every = "7".into();
        let (other, next) = plan(&when, Some(&job), &clock).unwrap();
        assert_eq!(next, Next::Paused);
        assert_eq!(
            whose(&other, Some(&job), &clock),
            "The hours count from the moment you save the job."
        );
    }

    #[test]
    fn only_another_time_moves_a_job_into_the_zone_of_the_mac() {
        let clock = clock("2027-03-27T12:00:00Z", TimeZone::UTC);
        let time = "04:00".parse().unwrap();
        let daily = job(Repeat::Daily { time }, "America/New_York", &clock);
        let began = When::from(&daily.job.schedule);
        let zone = |change: &dyn Fn(&mut When)| {
            let mut new = began.clone();
            change(&mut new);
            keep_zone(&began, &mut new, Some(&began));
            new.zone
        };
        let own = Some("America/New_York".to_owned());
        assert_eq!(zone(&|when| when.repeats = Repeats::Days), own);
        assert_eq!(zone(&|when| when.repeats = Repeats::Hours), own);
        assert_eq!(zone(&|when| when.time = "05:00".into()), None);
    }
}
