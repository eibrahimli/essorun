//! The daemon is killed at every step of a run. The message of the job reaches
//! the agent at most once, and there is at most one commit and one pull request.

use std::{collections::BTreeMap, time::Duration};

use essorun_core::{
    api::{JobResult, JobSettings, Reply, Request, RunState},
    id::Id,
};
use serde_json::json;

use crate::{
    jobs::{DAY, Jobs, job},
    machine::eventually,
};

/// The check wants a file that the agent makes only after the first check, so the
/// agent works two times.
const CHECK: &str = "test -e corrected || { echo 'write corrected yes'; exit 1; }";

/// What a run does after the work. Every step costs time, so a test takes only
/// those that it is about.
#[derive(Debug, Clone, Copy)]
struct Steps {
    check: bool,
    result: JobResult,
}

const ONLY_WORK: Steps = Steps {
    check: false,
    result: JobResult::Commit,
};
const WITH_CHECK: Steps = Steps {
    check: true,
    result: JobResult::Commit,
};
const WITH_PULL_REQUEST: Steps = Steps {
    check: false,
    result: JobResult::PullRequest,
};
const EVERYTHING: Steps = Steps {
    check: true,
    result: JobResult::PullRequest,
};

fn one_run(number: usize, steps: Steps) -> JobSettings {
    let mut job = job(&format!("write new x\nsay run {number}"));
    job.name = format!("job {number}");
    (job.check, job.result) = (steps.check, steps.result);
    job
}

/// How a run ends when everything went well.
fn good_end(job: &JobSettings) -> RunState {
    if job.check {
        RunState::Finished
    } else {
        RunState::FinishedNotChecked
    }
}

/// No run did anything twice, and the finished ones did everything.
fn look(jobs: &Jobs, all: &[JobSettings]) {
    let messages = jobs.machine.messages();
    let commits = jobs.git(&["log", "--branches", "--format=%b"]);
    let mut pulls = BTreeMap::new();
    for branch in jobs.read("pulls.log").lines() {
        *pulls.entry(branch.to_owned()).or_insert(0) += 1;
    }
    for job in all {
        let info = jobs.info(job);
        assert_eq!(info.last_runs.len(), 1, "{info:?}");
        let run = &info.last_runs[0];
        let task = job.message.replace('\n', " | ");
        let sent = messages.iter().filter(|line| **line == task).count();
        let line = format!("Essorun-Run: {}", run.id);
        let commits = commits.lines().filter(|one| *one == line).count();
        let branch = run.branch.clone().unwrap_or_default();
        let pulls = pulls.get(&branch).copied().unwrap_or(0);
        let counts = (sent, commits, pulls);
        assert!(
            sent <= 1 && commits <= 1 && pulls <= 1,
            "{counts:?} {run:?}"
        );
        if run.state == good_end(job) {
            let pulls = usize::from(job.result == JobResult::PullRequest);
            assert_eq!(counts, (1, 1, pulls), "{run:?}");
            let files = ["corrected", "new"];
            assert_eq!(jobs.files(run), files[usize::from(!job.check)..]);
        }
    }
}

fn is_over(jobs: &Jobs, job: &JobSettings) -> Option<RunState> {
    let run = jobs.last_run(job)?;
    run.state.is_over().then_some(run.state)
}

/// How the daemon ends.
#[derive(Debug, Clone, Copy)]
enum End {
    Kill,
    /// A fault in our own code. It still ends the agents and saves what it can.
    Fault,
}

fn killed_at(steps: Steps, points: &[&str]) {
    ends_at(End::Kill, steps, points);
}

/// The daemon ends once, exactly there, and the run comes to its end by itself.
/// Each point has a job and a day of its own.
fn ends_at(how: End, steps: Steps, points: &[&str]) {
    let mut jobs = Jobs::new(Some(CHECK), json!({}));
    let mut all = Vec::new();
    for (day, point) in (0..).zip(points) {
        eprintln!("{how:?} at {point}");
        let job = one_run(all.len(), steps);
        jobs.add(&job);
        jobs.machine.stop();
        jobs.set_clock(day * DAY + 15);
        match how {
            End::Kill => {
                jobs.machine.start_and_die_at(point);
                jobs.machine.wait_until_dead();
            }
            End::Fault => {
                jobs.machine.settings["fault_at"] = json!(point);
                jobs.machine.spawn();
                jobs.machine.settings["fault_at"] = json!(null);
                let ended = jobs.machine.wait_until_ended();
                assert_eq!(ended.code(), Some(1), "{point}: {}", jobs.machine.log());
                let left = jobs.machine.programs();
                assert!(left.is_empty(), "{point}: left running: {left:?}");
            }
        }
        jobs.machine.start();
        let end = eventually("it is over", || is_over(&jobs, &job));
        // Nobody knows whether the agent got its task. When it did not, it does
        // not know the conversation, and the user has to decide.
        let unclear = matches!(*point, "sending-saved" | "sent") && end == RunState::Interrupted;
        assert!(unclear || end == good_end(&job), "{point}: {end:?}");
        jobs.pause(&job, true);
        all.push(job);
        look(&jobs, &all);
        assert_eq!(
            jobs.read("refused.log"),
            "",
            "{point}: it did not look first"
        );
        jobs.set_clock((day + 1) * DAY);
    }
}

#[test]
fn killed_before_the_agent_gets_its_task() {
    killed_at(
        ONLY_WORK,
        &[
            "time-came",
            "run-saved",
            "preparing",
            "workspace-made",
            "prepared",
            "agent-started",
            "conversation-opened",
            "conversation-saved",
            "before-sending",
        ],
    );
}

#[test]
fn killed_while_the_agent_works() {
    killed_at(
        ONLY_WORK,
        &[
            "sending-saved",
            "sent",
            "first-piece",
            "turn-ended",
            "done-saved",
        ],
    );
    // The same after the check failed.
    killed_at(WITH_CHECK, &["sending-saved:2", "sent:2"]);
}

#[test]
fn killed_while_it_is_checked_or_committed() {
    killed_at(
        WITH_CHECK,
        &["checking", "check-ended", "check-saved", "checking:2"],
    );
    killed_at(ONLY_WORK, &["committing", "committed", "commit-saved"]);
}

#[test]
fn killed_while_the_pull_request_is_made() {
    killed_at(
        WITH_PULL_REQUEST,
        &[
            "pushing",
            "pushed",
            "push-saved",
            "pull-request-made",
            "run-over",
        ],
    );
}

/// The question is gone with the agent, also when the user has just answered it. So
/// the agent is asked to finish, and it can ask again.
#[test]
fn killed_while_the_run_waits_for_the_user() {
    for point in ["question-saved", "answer-saved"] {
        eprintln!("killed at {point}");
        let mut jobs = Jobs::new(None, json!({}));
        let job = job("ask Delete everything\nwrite new x");
        jobs.add(&job);
        jobs.machine.stop();
        jobs.set_clock(15);
        jobs.machine.start_and_die_at(point);
        if point == "answer-saved" {
            jobs.machine.wait_until_answers();
            let session = jobs.wait_for(&job, RunState::NeedsYou).session.unwrap();
            let answer = Request::Answer {
                question: jobs.machine.wait_for_question(&session),
                session,
                choice: "yes".into(),
            };
            let line = serde_json::to_string(&answer).unwrap() + "\n";
            jobs.machine.device().send(line.as_bytes());
        }
        jobs.machine.wait_until_dead();
        jobs.machine.start();
        // The agent did not hear the answer, so it did nothing.
        jobs.wait_for(&job, RunState::NothingChanged);
        let messages = jobs.machine.messages();
        assert_eq!(messages.len(), 2, "{point}: {messages:#?}");
        assert!(messages[1].contains("Do not repeat what is done"));
        look(&jobs, &[job]);
    }
}

/// The system starts the daemon again after a fault.
#[test]
fn a_fault_in_the_middle_of_a_run_does_nothing_twice() {
    ends_at(
        End::Fault,
        WITH_PULL_REQUEST,
        &["run-saved", "first-piece", "committed", "pushed"],
    );
}

/// Several runs at the same time, and the daemon dies again and again at any
/// moment. `ROUNDS` makes it longer.
#[test]
fn killed_at_any_moment_while_several_jobs_run() {
    let rounds = std::env::var("ROUNDS")
        .ok()
        .and_then(|text| text.parse().ok());
    let rounds: usize = rounds.unwrap_or(8);
    let mut jobs = Jobs::new(Some(CHECK), json!({}));
    let mut all = Vec::new();
    for round in 0..rounds {
        for steps in [EVERYTHING, WITH_PULL_REQUEST] {
            let job = one_run(all.len(), steps);
            jobs.add(&job);
            jobs.run_now(&job);
            all.push(job);
        }
        // Most kills come early, because much happens then.
        let random = u64::from(Id::random().as_str().as_bytes()[0]) * 7919 % 100;
        std::thread::sleep(Duration::from_millis(random * random / 14));
        jobs.machine.kill();
        if round % 5 == 4 {
            // A few minutes later. What has not begun still starts.
            jobs.set_clock(i64::try_from(round).unwrap().min(14));
        }
        jobs.machine.start();
    }
    let mut ends = BTreeMap::new();
    for job in &all {
        let end = eventually("every run is over", || is_over(&jobs, job));
        *ends.entry(format!("{end:?}")).or_insert(0) += 1;
    }
    eprintln!("{} runs: {ends:?}", all.len());
    let is_good = |end: &String| end.starts_with("Finished");
    assert!(ends.keys().any(is_good), "{ends:?}");
    look(&jobs, &all);

    // What was interrupted goes on when the user wants it, and still does
    // nothing twice.
    for job in &all {
        let run = jobs.last_run(job).unwrap();
        if run.state == RunState::Interrupted {
            let session = run.session.unwrap();
            assert_eq!(jobs.machine.ask(Request::Continue { session }), Reply::Done);
            // An agent that never got its task cannot go on.
            eventually("it is over again", || is_over(&jobs, job));
        }
    }
    look(&jobs, &all);
}
