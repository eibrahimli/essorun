//! Turns the words of `essorun_agent` into those of `essorun_core::api`, and
//! keeps single texts at a size that a device can handle.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use essorun_agent as agent;
use essorun_core::{
    api::{AnswerChoice, Choice, JobSettings, Moment, PlanStep, Setting, ToolState, ToolStep},
    id::Id,
    permission::Permission,
    schedule::shown,
};
use essorun_workspace::{harmless, quoted};

/// The most that one field of a step can hold. Longer ones are cut in the middle.
const LONGEST_FIELD: usize = 64 * 1024;

pub fn step(step: agent::ToolStep) -> ToolStep {
    let short = |text: Option<String>| text.map(shorten);
    ToolStep {
        id: step.id,
        name: step
            .name
            .filter(|name| !name.is_empty() && name.len() <= LONGEST_FIELD),
        title: short(step.title),
        kind: step.kind,
        state: step.state.map(|state| match state {
            agent::ToolState::Waiting => ToolState::Waiting,
            agent::ToolState::Running => ToolState::Running,
            agent::ToolState::Done => ToolState::Done,
            agent::ToolState::Failed => ToolState::Failed,
        }),
        files: step.files,
        input: short(step.input),
        output: short(step.output),
        more_output: step.more_output,
        exit: step.exit,
    }
}

pub fn permission_step(mut ask: agent::ToolStep) -> ToolStep {
    // Only the displayed, complete input may be approved in advance.
    if ask
        .input
        .as_ref()
        .is_none_or(|input| input.len() > LONGEST_FIELD)
    {
        ask.name = None;
    }
    step(ask)
}

pub fn plan(steps: Vec<(String, bool)>) -> Vec<PlanStep> {
    let step = |(text, done)| PlanStep {
        text: shorten(text),
        done,
    };
    steps.into_iter().map(step).collect()
}

pub fn choices(ask: &agent::PermissionAsk) -> Vec<AnswerChoice> {
    let choice = |choice: &agent::PermissionChoice| AnswerChoice {
        id: choice.id.clone(),
        name: choice.name.clone(),
        allows: choice.kind == agent::PermissionKind::AllowOnce,
    };
    ask.choices.iter().map(choice).collect()
}

pub fn settings(settings: Vec<agent::Setting>) -> Vec<Setting> {
    let choice = |choice: agent::Choice| Choice {
        id: choice.id,
        name: choice.name,
    };
    let setting = |setting: agent::Setting| Setting {
        id: setting.id,
        name: setting.name,
        category: setting.category,
        current: setting.current,
        choices: setting.choices.into_iter().map(choice).collect(),
    };
    settings.into_iter().map(setting).collect()
}

/// Keeps the beginning and the end of a very long text, and says so in between.
pub fn shorten(text: String) -> String {
    if text.len() <= LONGEST_FIELD {
        return text;
    }
    let first = &text[..text.floor_char_boundary(LONGEST_FIELD / 2)];
    let last = &text[text.ceil_char_boundary(text.len() - LONGEST_FIELD / 2)..];
    let left_out = text.len() - first.len() - last.len();
    format!("{first}\n[Essorun left out {left_out} bytes here]\n{last}")
}

/// "1 file", "2 files".
pub fn number_of(count: u32, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        _ => format!("{count} {one}s"),
    }
}

/// The errors begin with a small letter, so that they fit into longer ones. In
/// the history they stand alone.
pub fn sentence(text: &str) -> String {
    let mut letters = text.trim().chars();
    let first = letters.next().map(|first| first.to_uppercase().to_string());
    let text = first.unwrap_or_default() + letters.as_str();
    let is_ended = text.ends_with(['.', '!', '?']);
    if is_ended { text } else { text + "." }
}

/// Names a message in the middle of a sentence.
fn named(message: &str) -> String {
    format!("\"{}\"", title(message))
}

/// Says which messages were not sent and wait now. Nothing sends them by itself.
/// "Continue" and "cancel" are what the user can do, on the command line and in
/// the apps. Empty when none waits.
pub fn still_waiting(messages: &[String]) -> String {
    match messages {
        [] => String::new(),
        [one] => format!(
            " The message {} was not sent and still waits. It goes to the agent before your next \
             one. Continue to send it now, or cancel to drop it.",
            named(one)
        ),
        many => {
            let names: Vec<String> = many.iter().map(|one| named(one)).collect();
            format!(
                " {} messages were not sent and still wait: {}. They go to the agent before your \
                 next one. Continue to send them now, or cancel to drop them.",
                many.len(),
                names.join(", ")
            )
        }
    }
}

/// For the history, when the user changed what the agent may do.
pub fn new_mode(permission: Permission) -> String {
    format!(
        "The permission mode is now \"{}\". It counts from the next message on.",
        permission.name()
    )
}

/// Stands between the answers to two messages.
pub fn is_next(message: &str) -> String {
    format!("Now the message {} is sent.", named(message))
}

/// The user dropped these.
pub fn dropped(messages: &[String]) -> String {
    let names: Vec<String> = messages.iter().map(|one| named(one)).collect();
    format!("You dropped what still waited: {}.", names.join(", "))
}

/// Says what the user can do when nothing happens by itself any more. `run` is there
/// when the session belongs to a run that waits for the user. Empty when nothing is
/// left to do.
pub fn what_now(waiting: &[String], run: Option<&Id>) -> String {
    let waits = still_waiting(waiting);
    match run {
        None => waits,
        Some(run) if waits.is_empty() => format!(
            " The job waits for you. Run essorun continue {} to go on with it. A message alone \
             does not do that.",
            run.short()
        ),
        // It sends the messages first, and nothing else.
        Some(_) => format!("{waits} The job goes on when you continue once more after that."),
    }
}

/// Nobody knows how much of `message` was carried out. `why` is a sentence.
pub fn interrupted(why: &str, message: &str, waiting: &[String], run: Option<&Id>) -> String {
    let next = match what_now(waiting, run) {
        next if next.is_empty() => " Send a new message to go on.".into(),
        next => next,
    };
    format!(
        "{why} The agent may already have the message {} or a part of it, so it is not sent again \
         by itself. Look at what was done.{next}",
        named(message)
    )
}

/// The agent never got the task of the run.
pub fn task_waits(run: &Id) -> String {
    format!(
        " The agent did not get the task yet. Continue to send it now: essorun continue {}",
        run.short()
    )
}

/// The user can let the last step of a run be done again.
pub fn retry(run: &Id) -> String {
    format!("Try it again with: essorun job retry {}", run.short())
}

/// Essorun was stopped, or found out later that it was.
pub const STOPPED: &str = "Essorun or this machine stopped in the middle of the answer.";

pub const YOU_STOPPED_IT: &str = "You stopped it.";
pub const CHECKING: &str = "The agent is done. The check of the project runs now.";
pub const COMMITTING: &str = "The agent is done. The work is committed now.";
pub const AGAIN: &str = "You let the run try it again.";
pub const NO_REMOTE: &str = "this project has no remote, so there is no place for a pull \
    request. Git adds one with: git remote add origin <address>";
pub const NO_HOST: &str = "a pull request needs a remote on GitHub, such as \
    git@github.com:owner/name.git";

/// For the agent, when the user goes on with a run that was interrupted.
pub const GO_ON: &str = "You were stopped while you worked. Look at what is already done, and then \
    finish the task. Do not repeat what is done.";

/// Essorun ended during a check. `place` is where the rest goes, and `stay` names files
/// that cannot be put back.
pub fn put_back(place: Option<&PathBuf>, stay: Option<&str>) -> String {
    let mut text = String::from(
        "Essorun ended during the check. Before the check runs again, Essorun puts the work of \
         the agent back as it was.",
    );
    if let Some(place) = place {
        text.push_str(&format!(
            " Everything that is different now goes to the folder {}. It can come from the check \
             or from you. The folder is deleted together with this session.",
            place.display()
        ));
    }
    if let Some(stay) = stay {
        text.push_str(&format!(
            " Essorun cannot put these back, so they stay as they are now: {stay}."
        ));
    }
    text
}

/// The most of the output of a check that the agent gets.
const LONGEST_OUTPUT: usize = 8 * 1024;

fn last_part(output: &str) -> String {
    let output = output.trim();
    let from = output.len().saturating_sub(LONGEST_OUTPUT);
    match &output[output.ceil_char_boundary(from)..] {
        "" => "It wrote nothing.".into(),
        all if from == 0 => format!("Its output:\n{all}"),
        part => format!("The last part of its output:\n{part}"),
    }
}

/// For the agent.
pub fn check_failed(command: &str, how: &str, output: &str) -> String {
    format!(
        "The check of this project failed, so the task is not finished yet. The check is: \
         {command}\n{how} {}\n\nFind out why, and correct it.",
        last_part(output)
    )
}

/// For the user, after the last try.
pub fn check_output(command: &str, how: &str, output: &str) -> String {
    format!("The check is: {command}\n{how} {}", last_part(output))
}

/// "3 hours", "30 minutes", "20 seconds".
pub fn time(time: Duration) -> String {
    let seconds = u32::try_from(time.as_secs()).unwrap_or(u32::MAX);
    match seconds {
        3600.. if seconds % 3600 == 0 => number_of(seconds / 3600, "hour"),
        60.. if seconds % 60 == 0 => number_of(seconds / 60, "minute"),
        _ => number_of(seconds, "second"),
    }
}

/// Names the job and its task, for a session and a pull request.
pub fn run_title(job: &JobSettings) -> String {
    let (name, task) = (harmless(&job.name), title(&harmless_line(&job.message)));
    if task.starts_with(&name) {
        return task;
    }
    title(&format!("{name}: {task}"))
}

/// The first line that is not empty.
fn harmless_line(message: &str) -> String {
    let mut lines = message.lines().map(harmless);
    lines.find(|line| !line.is_empty()).unwrap_or_default()
}

/// The branch of a run, with the time that the clock shows in the zone of the
/// job: `essorun/nightly/2026-12-24-0715`.
pub fn run_branch(job: &JobSettings, at: Moment) -> String {
    let name = branch_part(&job.name);
    let time = shown(&job.schedule.zone, at).map(|shown| {
        let clock = shown.time.to_string().replace(':', "");
        format!("{}-{clock}", shown.date)
    });
    // Only when the zone is not known any more.
    let time = time.unwrap_or_else(|| at.0.to_string());
    format!("essorun/{name}/{time}")
}

/// Git does not allow every sign in a name.
fn branch_part(name: &str) -> String {
    const LONGEST: usize = 40;
    let mut part = String::new();
    for letter in name.chars() {
        if letter.is_ascii_alphanumeric() || letter == '_' {
            part.push(letter);
        } else if !part.ends_with('-') {
            part.push('-');
        }
    }
    part.truncate(LONGEST);
    match part.trim_matches('-') {
        "" => "job".into(),
        part => part.into(),
    }
}

/// The daemon looks for this line before it commits, so that no run commits
/// twice.
pub fn run_line(run: &Id) -> String {
    format!("Essorun-Run: {run}")
}

pub fn commit_message(job: &JobSettings, line: &str) -> String {
    let (name, task) = (harmless(&job.name), title(&harmless_line(&job.message)));
    if name == task {
        return format!("{name}\n\n{line}\n");
    }
    format!("{name}\n\n{task}\n\n{line}\n")
}

pub fn committed(branch: &str, commit: &str) -> String {
    let short = commit.get(..10).unwrap_or(commit);
    format!("The work is committed on the branch {branch} as {short}.")
}

/// The text of a pull request. What the agent wrote can do nothing there. Agents
/// like to name whole paths, and the folders of this machine are private.
pub fn pull_request(answer: &str, workspace: &Path, home: Option<&Path>) -> String {
    if answer.trim().is_empty() {
        return "The agent wrote no answer at the end.\n".into();
    }
    let mut answer = answer.to_owned();
    for (folder, instead) in [(Some(workspace), "."), (home, "~")] {
        // Never replace a single "/".
        let folder = folder.filter(|folder| folder.components().count() > 1);
        if let Some(folder) = folder.and_then(Path::to_str) {
            answer = without_folder(&answer, folder, instead);
        }
    }
    format!("The last answer of the agent:\n\n{}", quoted(&answer))
}

/// `/home/ada/x` becomes `~/x`, and `/home/adam` stays.
fn without_folder(text: &str, folder: &str, instead: &str) -> String {
    let mut parts = text.split(folder);
    let mut found = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let goes_on = |letter: char| letter.is_alphanumeric() || "-_".contains(letter);
        found.push_str(if part.starts_with(goes_on) {
            folder
        } else {
            instead
        });
        found.push_str(part);
    }
    found
}

/// The next time was saved when the clock was far ahead.
pub fn clock_went_back(job: &JobSettings, next: Moment) -> String {
    let when = shown(&job.schedule.zone, next);
    let when = when.map(|when| format!("{} {}", when.date, when.time));
    format!(
        "The clock of this machine went back. So that nothing runs twice, the job \"{}\" runs only \
         on {}. When that is too late, remove the job and add it again.",
        harmless(&job.name),
        when.unwrap_or_else(|| "a later time".into())
    )
}

const TITLE_LETTERS: usize = 80;

/// The first line of a message, as a name for the session.
pub fn title(message: &str) -> String {
    let mut lines = message.lines().map(str::trim);
    let line = lines.find(|line| !line.is_empty()).unwrap_or_default();
    let mut letters = line.chars().filter(|letter| !letter.is_control());
    let mut title: String = letters.by_ref().take(TITLE_LETTERS).collect();
    if letters.next().is_some() {
        title.push('…');
    }
    title
}

pub fn renamed_title(title: &str) -> Result<&str, &'static str> {
    if title
        .chars()
        .any(|letter| letter.is_control() || matches!(letter, '\u{2028}' | '\u{2029}'))
    {
        return Err("the name must be one line without control characters");
    }
    let title = title.trim();
    if title.is_empty() {
        return Err("the name is empty");
    }
    // A title from a message can also end with an ellipsis.
    if title.chars().count() > TITLE_LETTERS + 1 {
        return Err("the name is too long");
    }
    Ok(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_request_names_no_folder_of_this_machine() {
        let answer = "Made [a](/home/ada/work/7/a.txt) in /home/ada/work/7, see /home/ada/b. Not \
            /home/adam/c, /home/ada/work/77 or /.";
        let text = pull_request(
            answer,
            Path::new("/home/ada/work/7"),
            Some(Path::new("/home/ada")),
        );
        let text = text.replace('\n', " ");
        for part in [
            "[a](./a.txt) in ., see ~/b.",
            "Not /home/adam/c, ~/work/77 or /.",
        ] {
            assert!(text.contains(part), "{part} is not in {text}");
        }
        assert!(pull_request("a/b", Path::new("/"), None).contains("a/b"));
    }

    #[test]
    fn a_long_text_keeps_its_beginning_and_its_end() {
        assert_eq!(shorten("short".into()), "short");
        let long = format!("begin{}end", "ä€".repeat(100_000));
        let short = shorten(long);
        assert!(short.starts_with("begin") && short.ends_with("end"));
        assert!(short.contains("left out") && short.len() < LONGEST_FIELD + 100);
    }

    #[test]
    fn an_error_becomes_a_sentence() {
        assert_eq!(sentence("it is broken"), "It is broken.");
        assert_eq!(sentence("It works.\n"), "It works.");
        assert_eq!(sentence("ä"), "Ä.");
    }

    #[test]
    fn what_waits_is_always_named() {
        let texts = |all: &[&str]| all.iter().map(|&one| one.into()).collect::<Vec<String>>();
        assert_eq!(still_waiting(&[]), "");
        let one = still_waiting(&texts(&["pay the bill\nand more"]));
        assert!(
            one.contains("The message \"pay the bill\" was not sent"),
            "{one}"
        );
        let two = still_waiting(&texts(&["a", "b"]));
        assert!(
            two.contains("2 messages") && two.contains("\"a\", \"b\""),
            "{two}"
        );

        let text = interrupted("It stopped.", "one", &[], None);
        assert!(
            text.contains("\"one\"") && text.contains("Send a new message"),
            "{text}"
        );
        // "Send a new message" would lead the user to write the second one again.
        let text = interrupted("It stopped.", "one", &texts(&["two"]), None);
        assert!(
            text.contains("\"two\"") && !text.contains("Send a new"),
            "{text}"
        );

        // Only "continue" goes on with a run.
        let id = Id::random();
        let text = interrupted("It stopped.", "one", &[], Some(&id));
        let command = format!("essorun continue {}", id.short());
        assert!(
            text.contains(&command) && !text.contains("Send a new"),
            "{text}"
        );
        let text = what_now(&texts(&["two"]), Some(&id));
        assert!(
            text.contains("\"two\"") && text.contains("once more"),
            "{text}"
        );
    }

    fn job(name: &str, message: &str) -> JobSettings {
        serde_json::from_value(serde_json::json!({
            "id": Id::random(), "name": name, "project": "p", "agent": "codex",
            "message": message, "result": "commit", "check": false,
            "schedule": { "repeat": { "daily": { "time": "07:15" } }, "zone": "Asia/Tokyo" },
        }))
        .unwrap()
    }

    #[test]
    fn every_name_of_a_job_makes_a_good_branch() {
        // 24 December 2026, 07:15 in Tokyo.
        let at = Moment(1_798_064_100_000);
        for (name, expected) in [
            ("nightly", "nightly"),
            ("Update it, now!", "Update-it-now"),
            ("../..@{-1}.lock", "1-lock"),
            ("\u{e4}\u{f6}", "job"),
            (&"x".repeat(64), &"x".repeat(40)),
        ] {
            let branch = run_branch(&job(name, "a"), at);
            assert_eq!(branch, format!("essorun/{expected}/2026-12-24-0715"));
        }
    }

    #[test]
    fn a_run_is_named_after_its_job_and_its_task() {
        let task = "\n  Fix the \u{202e}bug \nand more";
        assert_eq!(run_title(&job("nightly", task)), "nightly: Fix the bug");
        assert_eq!(run_title(&job("Fix", task)), "Fix the bug");
        assert_eq!(
            commit_message(&job("nightly", task), "Essorun-Run: 1"),
            "nightly\n\nFix the bug\n\nEssorun-Run: 1\n"
        );
    }

    #[test]
    fn the_agent_gets_the_last_part_of_a_long_output() {
        let long = format!("begin{}the reason", "\u{e4}".repeat(LONGEST_OUTPUT));
        let text = check_failed("npm test", "It ended with the code 1.", &long);
        assert!(text.contains("npm test") && text.contains("the code 1. The last part of its"));
        assert!(text.contains("the reason") && !text.contains("begin"));
        assert!(text.len() < LONGEST_OUTPUT + 300);
        assert!(check_failed("a", "b", " ").contains("It wrote nothing."));
    }

    #[test]
    fn a_time_is_written_in_the_largest_unit() {
        let time = |seconds| time(Duration::from_secs(seconds));
        assert_eq!(time(3 * 3600), "3 hours");
        assert_eq!(time(30 * 60), "30 minutes");
        assert_eq!(time(61), "61 seconds");
        assert_eq!(time(0), "0 seconds");
    }

    #[test]
    fn a_title_is_one_short_line() {
        assert_eq!(title("\n  Fix the bug  \nand more"), "Fix the bug");
        assert_eq!(title("a\u{1b}[31mb"), "a[31mb");
        assert_eq!(title(&"ä".repeat(200)).chars().count(), 81);
        assert_eq!(title(""), "");
    }
}
