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

/// What saving the form would do.
pub(super) struct Plan {
    pub schedule: Schedule,
    pub next: Next,
    /// The hours count from the moment of saving.
    pub restarts: bool,
}

/// Looks at the form as the daemon would. `job` is there for an edit.
pub(super) fn plan(when: &When, job: Option<&JobInfo>, clock: &Clock) -> Result<Plan, Wrong> {
    let now = clock.now();
    let when = When {
        time: full_time(&when.time),
        ..when.clone()
    };
    let schedule = when.schedule(now, clock.zone_name())?;
    // The daemon keeps the next time, unless the schedule is another one.
    if let Some(job) = job.filter(|job| job.job.schedule == schedule) {
        // Old news from a machine that is away can name a time that has passed.
        let passed = job.next.is_some_and(|next| next <= now);
        let next = if passed {
            schedule.next_after(now)
        } else {
            job.next
        };
        let next = match next {
            _ if job.paused => Next::Paused,
            Some(at) => Next::At(at),
            None => Next::Never,
        };
        return Ok(Plan {
            schedule,
            next,
            restarts: false,
        });
    }
    let first = job_words::first_run(&schedule, now)?;
    let restarts = matches!(schedule.repeat, Repeat::Hours { start, .. } if start == now);
    let next = match schedule.repeat {
        _ if job.is_some_and(|job| job.paused) => Next::Paused,
        Repeat::Hours { every, .. } if restarts => Next::AfterSaving(every),
        _ => Next::At(first),
    };
    Ok(Plan {
        schedule,
        next,
        restarts,
    })
}

/// Gives a short hour its zero: 7:15 becomes 07:15. Anything else stays as it is.
pub(super) fn full_time(text: &str) -> String {
    let full = format!("0{}", text.trim());
    if full.parse::<essorun_core::schedule::Clock>().is_ok() {
        full
    } else {
        text.into()
    }
}

/// The sentence beside the button that saves the form.
pub(super) fn sentence(plan: &Plan, new: bool, clock: &Clock) -> String {
    let schedule = &plan.schedule;
    let run = if new { "first" } else { "next" };
    match &plan.next {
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
        Next::Paused => "The job is paused, so it starts no runs by itself.".into(),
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
pub(super) fn whose(plan: &Plan, clock: &Clock) -> String {
    let schedule = &plan.schedule;
    if let Repeat::Hours { start, .. } = schedule.repeat {
        return if plan.restarts {
            "The hours count from the moment you save the job.".into()
        } else {
            format!("The count began {}.", clock.day_at_time(start))
        };
    }
    let zone = job_words::zone(&schedule.zone, clock);
    format!("I{}", &zone[1..])
}

/// A job keeps its zone until the user writes another time. That is then a time
/// of this Mac.
pub(super) fn keep_zone(old: &When, new: &mut When, began: Option<&When>) {
    let Some(began) = began else {
        if full_time(&old.time) != full_time(&new.time) {
            new.zone = None;
        }
        return;
    };
    let same = match (new.repeats, began.repeats) {
        (Repeats::Hours, _) => true,
        (_, Repeats::Hours) => false,
        _ => full_time(&new.time) == began.time,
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
        let plan = plan(when, job, clock).unwrap();
        sentence(&plan, job.is_none(), clock)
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
                permission: None,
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
        let problem = plan(&When::default(), None, &clock).err().unwrap();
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
        let same = plan(&when, Some(&job), &clock).unwrap();
        assert_eq!(
            (&same.schedule, &same.next),
            (&job.job.schedule, &Next::Paused)
        );
        assert_eq!(whose(&same, &clock), "The count began today at 11:59.");
        when.every = "7".into();
        let other = plan(&when, Some(&job), &clock).unwrap();
        assert_eq!(other.next, Next::Paused);
        assert_eq!(
            whose(&other, &clock),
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

        let date = "2027-04-01".to_owned();
        let once = job(Repeat::Once { date, time }, "America/New_York", &clock);
        let began = When::from(&once.job.schedule);
        let mut new = began.clone();
        new.date = "2027-04-02".into();
        keep_zone(&began, &mut new, Some(&began));
        assert_eq!(new.zone, own);
    }

    #[test]
    fn a_next_time_that_has_passed_is_not_the_next_one() {
        // The machine was away for two days, so its last news is old.
        let clock = clock("2027-03-27T12:00:00Z", TimeZone::UTC);
        let time = "04:00".parse().unwrap();
        let mut job = job(Repeat::Daily { time }, "UTC", &clock);
        job.next = Some(Moment(clock.now().0 - 2 * 86_400_000));
        let when = When::from(&job.job.schedule);
        assert_eq!(
            says(&when, Some(&job), &clock),
            "The next run is tomorrow at 04:00."
        );
    }
}
