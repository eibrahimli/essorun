//! What the pages say about jobs and their runs, and the mark of each run.

use crate::{
    clock::{Clock, age, minutes},
    daemon::Job,
    state::Machine,
};
use essorun_blocks::status::State;
use essorun_core::{
    api::{Moment, Problem, RunInfo, RunState},
    permission::Permission,
    schedule::{Day, Repeat, Schedule, Wrong},
};
use jiff::civil::Date;

const LONGEST_NAME: usize = 40;
const WEEK: [(Day, &str); 7] = [
    (Day::Mon, "Monday"),
    (Day::Tue, "Tuesday"),
    (Day::Wed, "Wednesday"),
    (Day::Thu, "Thursday"),
    (Day::Fri, "Friday"),
    (Day::Sat, "Saturday"),
    (Day::Sun, "Sunday"),
];

/// When a job runs, without the time: "Every day" or "Monday to Friday".
pub fn repeats(repeat: &Repeat) -> String {
    match repeat {
        Repeat::Once { .. } => "Once".into(),
        Repeat::Daily { .. } => "Every day".into(),
        Repeat::Hours { every: 1, .. } => "Every hour".into(),
        Repeat::Hours { every, .. } => format!("Every {every} hours"),
        Repeat::Days { days, .. } => week_days(days),
    }
}

fn week_days(chosen: &[Day]) -> String {
    let days: Vec<_> = (0..WEEK.len())
        .filter(|at| chosen.contains(&WEEK[*at].0))
        .collect();
    let names: Vec<_> = days.iter().map(|at| WEEK[*at].1).collect();
    match (&days[..], &names[..]) {
        (_, []) => "No day".into(),
        (_, [day]) => format!("Every {day}"),
        (_, all) if all.len() == WEEK.len() => "Every day".into(),
        ([first, .., last], [from, _, .., to])
            if last - first + 1 == days.len() && days.len() > 2 =>
        {
            format!("{from} to {to}")
        }
        (_, [start @ .., end]) => format!("{} and {end}", start.join(", ")),
    }
}

/// The same with the time: "Every day at 04:00". The time counts in the zone of
/// the job, which [`zone`] names.
pub fn schedule(schedule: &Schedule) -> String {
    let when = repeats(&schedule.repeat);
    match &schedule.repeat {
        Repeat::Once { date, time } => {
            let day = date.parse::<Date>();
            let day = day.map_or_else(
                |_| date.clone(),
                |day| day.strftime("%-d %b %Y").to_string(),
            );
            format!("{when}, on {day} at {time}")
        }
        Repeat::Daily { time } | Repeat::Days { time, .. } => format!("{when} at {time}"),
        Repeat::Hours { .. } => when,
    }
}

/// Whose clock counts: "in your home time", or "in the time of Europe/Berlin".
pub fn zone(name: &str, clock: &Clock) -> String {
    if clock.zone_name() == Some(name) {
        "in your home time".into()
    } else {
        format!("in the time of {name}")
    }
}

/// The next time of a job for its row, in the time of this Mac.
pub fn next(machine: &Machine, job: &Job, clock: &Clock) -> String {
    match machine.next_run(job, clock.now()) {
        Some(at) => clock.day_and_time(at),
        None if job.info.paused => "Paused".into(),
        None if job.info.next.is_some() => "Not known".into(),
        None => "No more runs".into(),
    }
}

/// The same as a sentence.
pub fn next_sentence(machine: &Machine, job: &Job, clock: &Clock) -> String {
    match (machine.next_run(job, clock.now()), job.info.next) {
        (Some(at), _) => format!("Next run {}", clock.day_at_time(at)),
        (None, _) if job.info.paused => "Paused. It starts no new runs".into(),
        (None, Some(at)) => format!(
            "A run was planned for {}. The app does not know if it ran",
            clock.day_at_time(at).trim_start_matches("on ")
        ),
        (None, None) => "It does not run again by itself".into(),
    }
}

/// When a job with this schedule runs first, or what is wrong with it.
pub fn first_run(schedule: &Schedule, now: Moment) -> Result<Moment, Wrong> {
    schedule.check(now)?;
    schedule.next_after(now).ok_or(Wrong::Over)
}

/// The time of a run in the list of runs.
pub fn run_time(run: &RunInfo, clock: &Clock) -> String {
    clock.day_and_time(run.planned.unwrap_or(run.created))
}

/// How a run is or how it ended. `files` is there only when somebody counted them.
pub fn run(run: &RunInfo, files: Option<u32>) -> String {
    let state = run_state(run.state);
    let after = match run.state {
        RunState::Finished | RunState::FinishedNotChecked => match files {
            Some(1) => Some("1 file changed".into()),
            Some(files) if files > 0 => Some(format!("{files} files changed")),
            _ => None,
        },
        RunState::Failed | RunState::Skipped | RunState::Interrupted => {
            run.reason.as_deref().and_then(reason)
        }
        _ => None,
    };
    match after {
        Some(after) => format!("{state}, {after}"),
        None => state.into(),
    }
}

/// The same for a run that failed because of its check, when the command is known.
pub fn failed_check(command: &str) -> String {
    format!("Failed, {command} did not pass")
}

/// The state alone, which also names the small marks.
pub fn run_state(state: RunState) -> &'static str {
    match state {
        RunState::Planned => "Waiting for a free place",
        RunState::Preparing => "Preparing",
        RunState::Working => "Working",
        RunState::NeedsYou => "Needs you",
        RunState::Checking => "Checking",
        RunState::Committing => "Committing",
        RunState::Pushing => "Pushing",
        RunState::Finished => "Passed",
        RunState::FinishedNotChecked => "Finished, not checked",
        RunState::NothingChanged => "Nothing changed",
        RunState::Failed => "Failed",
        RunState::Skipped => "Skipped",
        RunState::Interrupted => "Interrupted",
    }
}

pub fn run_mark(state: RunState) -> State {
    match state {
        RunState::Planned | RunState::Preparing => State::Quiet,
        RunState::Working | RunState::Checking | RunState::Committing | RunState::Pushing => {
            State::Working
        }
        RunState::NeedsYou | RunState::Interrupted => State::NeedsYou,
        RunState::Finished => State::Passed,
        // Without work there is no check, so nothing has passed.
        RunState::FinishedNotChecked | RunState::NothingChanged => State::Finished,
        RunState::Failed => State::Failed,
        RunState::Skipped => State::Skipped,
    }
}

/// The first sentence of a reason, as the end of another sentence.
fn reason(text: &str) -> Option<String> {
    let line = text.trim().lines().next()?;
    let first = line.split_once(". ").map_or(line, |(first, _)| first);
    let first = first.trim_end_matches('.');
    // Names keep their big letter.
    let word = first.split(' ').next()?;
    let small = ["The", "This", "These", "It", "You", "A", "An", "There"].contains(&word);
    match first {
        "" => None,
        first if small => Some(word.to_lowercase() + &first[word.len()..]),
        first => Some(first.into()),
    }
}

/// The notice of the daemon after the last failed check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckOutput<'a> {
    pub command: &'a str,
    /// How it ended, such as "It ended with the code 1. Its output:".
    pub end: &'a str,
    pub output: &'a str,
}

/// Reads that notice. `None` for every other one.
pub fn check_output(notice: &str) -> Option<CheckOutput<'_>> {
    let (command, rest) = notice.strip_prefix("The check is: ")?.split_once('\n')?;
    let (end, output) = rest.split_once('\n').unwrap_or((rest, ""));
    Some(CheckOutput {
        command,
        end,
        output,
    })
}

/// How long a run took, or how long it has been going on. `None` for a run that
/// never started.
pub fn run_length(run: &RunInfo, now: Moment) -> Option<String> {
    if run.state == RunState::Skipped {
        return None;
    }
    let end = run.ended.unwrap_or(now);
    Some(match minutes(run.created, end) {
        0 => "under 1 min".into(),
        _ => age(run.created, end),
    })
}

/// What an agent does in a permission mode, as `docs/ui.md` says it.
pub fn explain(mode: Permission) -> &'static str {
    match mode {
        Permission::Ask => "It asks before risky steps",
        Permission::AcceptEdits => {
            "It changes files in its workspace without asking, and asks before other risky steps"
        }
        Permission::ApproveForMe => "A check of the agent answers its questions in your place",
        Permission::FullAccess => "It never asks, and nothing keeps it inside its workspace",
    }
}

/// A name for a job from its task: the first words of the first sentence.
pub fn name_from(task: &str) -> String {
    let line = task.lines().map(str::trim).find(|line| !line.is_empty());
    let line = line.unwrap_or_default();
    let sentence = line.split_once(". ").map_or(line, |(first, _)| first);
    let mut name = String::new();
    for word in sentence.split_whitespace() {
        let word: String = word.chars().filter(|one| !one.is_control()).collect();
        let length = name.chars().count() + word.chars().count();
        if length + 1 > LONGEST_NAME && !name.is_empty() {
            break;
        }
        if !name.is_empty() {
            name.push(' ');
        }
        name.extend(word.chars().take(LONGEST_NAME));
    }
    name.trim_end_matches(['.', ',', ';', ':']).trim().into()
}

/// A refusal in the words of the app, when those of the daemon do not fit here.
pub fn problem(problem: &Problem) -> Option<String> {
    match problem {
        Problem::JobBusy => {
            Some("A run of this job is not over yet. It works, or it waits for you.".into())
        }
        Problem::Exists { what, name } if what == "job" => Some(format!(
            "There is already a job with the name “{name}”. Choose another name."
        )),
        Problem::NothingToRetry => Some(
            "This run has no step that can be repeated. Run everything from the beginning instead."
                .into(),
        ),
        // The daemon ends with words for the command-line tool.
        Problem::JobRemovalIncomplete { remaining, .. } => {
            let why = remaining.iter().map(String::as_str);
            let why = why.filter(|line| !line.starts_with("The job stays paused."));
            let all: Vec<_> = why
                .chain(["The job stays, and it is paused. You can delete it again."])
                .collect();
            Some(all.join("\n"))
        }
        Problem::Other { text } if text.starts_with("this project has no check command") => Some(
            "This project has no check command. Turn the check off, or add a command to the \
             project."
                .into(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{DAY, MINUTE};
    use essorun_core::id::Id;
    use jiff::tz::TimeZone;

    fn at(text: &str) -> Moment {
        Moment(text.parse::<jiff::Timestamp>().unwrap().as_millisecond())
    }

    fn days(text: &str) -> Repeat {
        Repeat::Days {
            days: Day::list(text).unwrap(),
            time: "07:15".parse().unwrap(),
        }
    }

    #[test]
    fn a_schedule_is_said_in_words() {
        let time = "04:00".parse().unwrap();
        let hours = |every| Repeat::Hours {
            every,
            start: Moment(0),
        };
        let once = |date: &str| Repeat::Once {
            date: date.into(),
            time,
        };
        for (repeat, short, long) in [
            (Repeat::Daily { time }, "Every day", "Every day at 04:00"),
            (
                days("mon-fri"),
                "Monday to Friday",
                "Monday to Friday at 07:15",
            ),
            (days("sun"), "Every Sunday", "Every Sunday at 07:15"),
            (
                days("sat,sun"),
                "Saturday and Sunday",
                "Saturday and Sunday at 07:15",
            ),
            (
                days("wed,mon,fri"),
                "Monday, Wednesday and Friday",
                "Monday, Wednesday and Friday at 07:15",
            ),
            (days("mon-sun"), "Every day", "Every day at 07:15"),
            (hours(6), "Every 6 hours", "Every 6 hours"),
            (hours(1), "Every hour", "Every hour"),
            (once("2026-12-27"), "Once", "Once, on 27 Dec 2026 at 04:00"),
            (once("soon"), "Once", "Once, on soon at 04:00"),
        ] {
            assert_eq!(repeats(&repeat), short);
            let zone = "Europe/Berlin".into();
            assert_eq!(schedule(&Schedule { repeat, zone }), long);
        }
        assert_eq!(week_days(&[]), "No day");
        assert_eq!(
            week_days(&[Day::Tue, Day::Mon, Day::Tue]),
            "Monday and Tuesday"
        );
    }

    #[test]
    fn days_near_today_have_names_and_others_a_date() {
        // A Saturday, and already the next day in Baku.
        let clock = Clock::manual(
            at("2026-12-25T21:00:00Z"),
            TimeZone::get("Asia/Baku").unwrap(),
        );
        for (moment, row, sentence) in [
            ("2026-12-26T13:00:00Z", "Today 17:00", "today at 17:00"),
            (
                "2026-12-26T20:00:00Z",
                "Tomorrow 00:00",
                "tomorrow at 00:00",
            ),
            (
                "2026-12-25T19:59:00Z",
                "Yesterday 23:59",
                "yesterday at 23:59",
            ),
            ("2026-12-28T03:15:00Z", "Monday 07:15", "on Monday at 07:15"),
            (
                "2026-12-23T00:00:00Z",
                "Wednesday 04:00",
                "on Wednesday at 04:00",
            ),
            (
                "2027-01-02T00:00:00Z",
                "2 Jan 2027 04:00",
                "on 2 Jan 2027 at 04:00",
            ),
            ("2026-12-19T00:00:00Z", "19 Dec 04:00", "on 19 Dec at 04:00"),
        ] {
            assert_eq!(clock.day_and_time(at(moment)), row);
            assert_eq!(clock.day_at_time(at(moment)), sentence);
        }
        assert_eq!(zone("Asia/Baku", &clock), "in your home time");
        assert_eq!(
            zone("Europe/Berlin", &clock),
            "in the time of Europe/Berlin"
        );
    }

    #[test]
    fn the_first_run_keeps_the_zone_of_the_job_and_its_summer_time() {
        let job = |zone: &str| Schedule {
            repeat: Repeat::Daily {
                time: "02:30".parse().unwrap(),
            },
            zone: zone.into(),
        };
        let clock = Clock::manual(
            at("2027-03-27T12:00:00Z"),
            TimeZone::get("Asia/Baku").unwrap(),
        );
        // Berlin jumps from 02:00 to 03:00 in this night.
        let first = first_run(&job("Europe/Berlin"), clock.now()).unwrap();
        assert_eq!(first, at("2027-03-28T01:00:00Z"));
        assert_eq!(clock.day_and_time(first), "Tomorrow 05:00");
        let next = job("Europe/Berlin").next_after(first).unwrap();
        assert_eq!(next, at("2027-03-29T00:30:00Z"));
        assert_eq!(
            first_run(&job("berlin"), clock.now()),
            Err(Wrong::Zone("berlin".into()))
        );
        let once = Schedule {
            repeat: Repeat::Once {
                date: "2027-03-27".into(),
                time: "10:00".parse().unwrap(),
            },
            zone: "UTC".into(),
        };
        assert_eq!(first_run(&once, clock.now()), Err(Wrong::Over));
    }

    #[test]
    fn a_run_says_only_what_is_known() {
        let info = |state, reason: Option<&str>| RunInfo {
            id: Id::random(),
            job: Id::random(),
            planned: None,
            created: Moment(0),
            ended: Some(Moment(12 * MINUTE)),
            state,
            reason: reason.map(Into::into),
            session: None,
            branch: None,
            commit: None,
            pushed: false,
            pull_request: None,
        };
        use RunState::*;
        for (state, why, files, text) in [
            (Finished, None, Some(6), "Passed, 6 files changed"),
            (Finished, None, Some(1), "Passed, 1 file changed"),
            (Finished, None, None, "Passed"),
            (FinishedNotChecked, None, None, "Finished, not checked"),
            (NothingChanged, None, Some(0), "Nothing changed"),
            (
                Failed,
                Some("npm test did not pass"),
                Some(2),
                "Failed, npm test did not pass",
            ),
            (
                Failed,
                Some("The check failed 3 times. Try it again."),
                None,
                "Failed, the check failed 3 times",
            ),
            (Failed, None, None, "Failed"),
            (
                Skipped,
                Some("The VPS was off."),
                None,
                "Skipped, the VPS was off",
            ),
            (
                Skipped,
                Some("Essorun or this machine was off at this time."),
                None,
                "Skipped, Essorun or this machine was off at this time",
            ),
            (
                Interrupted,
                Some("You stopped it."),
                None,
                "Interrupted, you stopped it",
            ),
        ] {
            assert_eq!(run(&info(state, why), files), text);
        }
        let now = Moment(DAY);
        assert_eq!(
            run_length(&info(Failed, None), now).as_deref(),
            Some("12 min")
        );
        assert_eq!(run_length(&info(Skipped, None), now), None);
        let mut short = info(Finished, None);
        short.ended = Some(Moment(59_000));
        assert_eq!(run_length(&short, now).as_deref(), Some("under 1 min"));
        short.ended = None;
        assert_eq!(run_length(&short, now).as_deref(), Some("1 day"));
    }

    #[test]
    fn a_job_gets_its_name_from_the_first_sentence() {
        for (task, name) in [
            (
                "\nRun the tests. If one fails, find out why and fix it.",
                "Run the tests",
            ),
            (
                "Update all packages to the newest small version.",
                "Update all packages to the newest small",
            ),
            ("  \n ", ""),
        ] {
            assert_eq!(name_from(task), name);
        }
        assert_eq!(name_from(&"x".repeat(100)).len(), LONGEST_NAME);
    }
}
