//! What the Jobs page says about a job, its runs and the last click.

use essorun_core::api::{JobInfo, JobSettings, RunInfo, RunState};
use essorun_desktop::{
    daemon::{Failure, Key},
    state::{AppState, Delivery, MODEL, Machine, Operation, REASONING},
};

/// The name of an agent on its machine, or its id while the machine is unknown.
pub fn agent<'a>(machine: &'a Machine, id: &'a str) -> &'a str {
    let status = machine.status.as_ref();
    let found = status.and_then(|status| status.agents.iter().find(|agent| agent.id == id));
    found.map_or(id, |agent| &agent.name)
}

/// "Codex with GPT-6.3-Astra, reasoning High". Only what the job itself has chosen.
pub fn agent_fact(state: &AppState, machine: &Machine, job: &JobSettings) -> String {
    let offered = state.agent_settings(&machine.id, &job.agent);
    let offered = offered.and_then(|result| result.as_ref().ok());
    let value = |kind: &str| {
        let setting = offered
            .into_iter()
            .flatten()
            .find(|setting| setting.category.as_deref() == Some(kind));
        let id = job.settings.get(setting.map_or(kind, |one| &one.id))?;
        let choice = setting.and_then(|one| one.choices.iter().find(|choice| choice.id == *id));
        Some(choice.map_or(id, |choice| &choice.name))
    };
    let mut text = agent(machine, &job.agent).to_owned();
    if let Some(model) = value(MODEL) {
        text += &format!(" with {model}");
    }
    if let Some(reasoning) = value(REASONING) {
        text += &format!(", reasoning {reasoning}");
    }
    text
}

/// The run that is not over, as the beginning of a sentence about the job.
pub fn active(job: &JobInfo) -> Option<&'static str> {
    Some(match job.active_run.as_ref()?.state {
        RunState::NeedsYou => "A run waits for your answer.",
        RunState::Planned => "A run waits for a free place.",
        _ => "A run works now.",
    })
}

/// How often the check failed, and what the reason says after that.
fn tries(reason: &str) -> Option<(u32, &str)> {
    let (times, rest) = reason
        .strip_prefix("The check failed ")?
        .split_once(" times.")?;
    Some((times.parse().ok()?, rest.trim()))
}

/// The reason in the details of a run. `None` when its row says all of it.
pub fn reason(run: &RunInfo, short_row: bool) -> Option<String> {
    use RunState::{Failed, Interrupted, Skipped};
    const FITS: usize = 50;
    let text = run.reason.as_deref()?.trim();
    if text.is_empty() || !matches!(run.state, Failed | Interrupted | Skipped) {
        return None;
    }
    if let Some((times, rest)) = tries(text) {
        return Some(format!("Tried {times} times. {rest}").trim_end().into());
    }
    let one_sentence = !text.contains('\n') && !text.contains(". ");
    let said = one_sentence && text.chars().count() <= FITS && !short_row;
    (!said).then(|| text.into())
}

/// Whether the output of the last failed check is why this run failed. An older
/// one stays in the conversation when a later step fails.
pub fn is_about_check(run: &RunInfo) -> bool {
    let reason = run.reason.as_deref().unwrap_or_default();
    run.state == RunState::Failed && reason.contains("check failed")
}

/// The same, when nothing else went wrong.
pub fn is_only_check(run: &RunInfo) -> bool {
    let reason = run.reason.as_deref().unwrap_or_default();
    is_about_check(run) && !reason.trim_end_matches('.').contains(". ")
}

/// Whether the daemon could repeat the step that failed. It knows no such step
/// when the run ended for one of these reasons and its work is committed.
pub fn can_retry(run: &RunInfo) -> bool {
    const NO_STEP: [&str; 3] = [
        "The agent worked for ",
        "The check could not run:",
        "You stopped it before the agent got its task.",
    ];
    let reason = run.reason.as_deref().unwrap_or_default();
    run.state == RunState::Failed
        && run.session.is_some()
        && (reason.contains("The work could not be committed.")
            || !NO_STEP.iter().any(|start| reason.starts_with(start)))
}

/// What happened to the last click, when it did not work or nobody knows.
pub fn problem(state: &AppState, operation: &Operation) -> Option<String> {
    let Some(Delivery::NotSent(failure)) = state.operation(operation) else {
        return None;
    };
    let key = operation.key();
    let mut lost = matches!(failure, Failure::NoAnswer | Failure::UnexpectedReply);
    let look = "Look at the run before you try again.";
    let (refused, unsure, next) = match operation {
        Operation::RunJob(_) => {
            // A second try can be refused although the first one arrived.
            lost |= is_held(state, key);
            (
                "The run did not start.",
                "It is not confirmed that the run started.",
                "Another try asks for the same run, so nothing starts twice.",
            )
        }
        Operation::RetryRun(_) => (
            "The step was not repeated.",
            "It is not confirmed that the step is repeated.",
            look,
        ),
        Operation::Continue(_) => (
            "The run does not go on.",
            "It is not confirmed that the run goes on.",
            look,
        ),
        Operation::Stop(_) => (
            "The run was not stopped.",
            "It is not confirmed that the run stopped.",
            look,
        ),
        Operation::RemoveJob(_) => (
            "The job was not deleted.",
            "It is not confirmed that the job was deleted.",
            "",
        ),
        Operation::PauseJob(_) => (
            "The job was not changed.",
            "It is not confirmed that the job was changed.",
            "",
        ),
        _ => return None,
    };
    let why = state.failure_words(&key.machine, failure);
    let text = if lost {
        format!("{unsure} {why} {next}")
    } else {
        format!("{refused} {why}")
    };
    Some(text.trim_end().into())
}

fn is_held(state: &AppState, job: &Key) -> bool {
    let attempts = &state.memory().run_attempts;
    attempts.iter().any(|one| one.job == *job)
}

/// The first lines of a long task. `None` when all of it is short enough.
pub fn short_task(task: &str) -> Option<String> {
    const LINES: usize = 6;
    const LETTERS: usize = 480;
    let end = |(at, _): (usize, &str)| at;
    let lines = task.match_indices('\n').nth(LINES - 1).map(end);
    let letters = task.char_indices().nth(LETTERS).map(|(at, _)| at);
    let cut = lines.into_iter().chain(letters).min()?;
    Some(format!("{}…", task[..cut].trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_core::{api::Moment, id::Id};

    fn run(state: RunState, reason: &str) -> RunInfo {
        RunInfo {
            id: Id::random(),
            job: Id::random(),
            planned: None,
            created: Moment(0),
            ended: Some(Moment(1)),
            state,
            reason: Some(reason.into()),
            session: Some(Id::random()),
            branch: None,
            commit: None,
            pushed: false,
            pull_request: None,
        }
    }

    #[test]
    fn a_step_is_offered_again_only_when_the_daemon_can_know_one() {
        for (reason, can) in [
            ("The check failed 3 times.", true),
            ("The repeated check failed.", true),
            ("The work could not be committed. The disk is full.", true),
            ("The branch could not be pushed. No access.", true),
            ("You stopped it.", true),
            (
                "The agent worked for 3 hours, which is the longest time for a run.",
                false,
            ),
            (
                "The agent worked for 3 hours, which is the longest time for a run. The work \
                 could not be committed. The disk is full.",
                true,
            ),
            ("The check could not run: no sandbox.", false),
            ("You stopped it before the agent got its task.", false),
        ] {
            assert_eq!(can_retry(&run(RunState::Failed, reason)), can, "{reason}");
        }
        let mut gone = run(RunState::Failed, "The check failed 3 times.");
        gone.session = None;
        assert!(!can_retry(&gone));
        assert!(!can_retry(&run(RunState::Interrupted, "You stopped it.")));
    }

    #[test]
    fn the_details_say_what_the_row_leaves_out() {
        let failed = |text| reason(&run(RunState::Failed, text), false);
        assert_eq!(
            failed("The check failed 3 times.").as_deref(),
            Some("Tried 3 times.")
        );
        assert_eq!(
            failed("The check failed 3 times. The work could not be committed. Why.").as_deref(),
            Some("Tried 3 times. The work could not be committed. Why.")
        );
        assert_eq!(failed("You stopped it."), None);
        assert_eq!(
            failed("The branch could not be pushed. No access.").as_deref(),
            Some("The branch could not be pushed. No access.")
        );
        let short = reason(&run(RunState::Skipped, "The VPS was off."), true);
        assert_eq!(short.as_deref(), Some("The VPS was off."));
        assert_eq!(
            reason(&run(RunState::NothingChanged, "Nothing."), true),
            None
        );
    }

    #[test]
    fn an_old_check_does_not_explain_a_later_failure() {
        let about = |text| is_about_check(&run(RunState::Failed, text));
        assert!(about("The check failed 3 times."));
        assert!(about("The repeated check failed."));
        assert!(!about("The branch could not be pushed. No access."));
    }

    #[test]
    fn a_long_task_is_cut_between_letters() {
        assert_eq!(short_task("Run the tests."), None);
        assert_eq!(short_task("1\n2\n3\n4\n5\n6"), None);
        assert_eq!(
            short_task("1\n2\n3\n4\n5\n6\n7").as_deref(),
            Some("1\n2\n3\n4\n5\n6…")
        );
        let cut = short_task(&"ə".repeat(600)).unwrap();
        assert_eq!(cut.chars().count(), 481);
    }
}
