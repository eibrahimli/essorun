//! The daemon is killed at every step of a run. The message of the job reaches
//! the agent at most once, and there is at most one commit and one pull request.

use std::{collections::BTreeMap, time::Duration};

use essorun_core::{
    api::{JobResult, JobSettings, Reply, Request, RunState},
    id::Id,
};
use serde_json::json;

use crate::{
    jobs::{Jobs, job},
    machine::eventually,
};

/// The check wants a file that the agent makes only after the first check, so
/// every step is taken.
const CHECK: &str = "test -e corrected || { echo 'write corrected yes'; exit 1; }";

fn one_run(number: usize) -> JobSettings {
    let mut job = job(&format!("write new x\nsay run {number}"));
    job.name = format!("job {number}");
    job.check = true;
    job.result = JobResult::PullRequest;
    job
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
        if run.state == RunState::Finished {
            assert_eq!(counts, (1, 1, 1), "{run:?}");
            assert_eq!(jobs.files(run), ["corrected", "new"]);
        }
    }
}

fn is_over(jobs: &Jobs, job: &JobSettings) -> Option<RunState> {
    let run = jobs.last_run(job)?;
    run.state.is_over().then_some(run.state)
}

/// One kill, exactly there. The run comes to its end by itself.
fn killed_at(points: &[&str]) {
    for (number, point) in points.iter().enumerate() {
        eprintln!("killed at {point}");
        let mut jobs = Jobs::new(Some(CHECK), json!({}));
        let job = one_run(number);
        jobs.add(&job);
        jobs.machine.stop();
        jobs.set_clock(15);
        jobs.machine.start_and_die_at(point);
        jobs.machine.wait_until_dead();
        jobs.machine.start();
        let end = eventually("it is over", || is_over(&jobs, &job));
        // Nobody knows whether the agent got its task. When it did not, it does
        // not know the conversation, and the user has to decide.
        let unclear = matches!(*point, "sending-saved" | "sent") && end == RunState::Interrupted;
        assert!(unclear || end == RunState::Finished, "{point}: {end:?}");
        look(&jobs, &[job]);
        assert_eq!(
            jobs.read("refused.log"),
            "",
            "{point}: it did not look first"
        );
    }
}

#[test]
fn killed_before_the_agent_gets_its_task() {
    killed_at(&[
        "run-saved",
        "preparing",
        "workspace-made",
        "prepared",
        "agent-started",
        "conversation-opened",
        "conversation-saved",
        "before-sending",
    ]);
}

#[test]
fn killed_while_the_agent_works() {
    killed_at(&[
        "sending-saved",
        "sent",
        "first-piece",
        "turn-ended",
        "done-saved",
        // After the check failed.
        "sending-saved:2",
        "sent:2",
    ]);
}

#[test]
fn killed_while_it_is_checked_or_committed() {
    killed_at(&[
        "checking",
        "check-ended",
        "check-saved",
        "checking:2",
        "committing",
        "committed",
        "commit-saved",
    ]);
}

#[test]
fn killed_while_the_pull_request_is_made() {
    killed_at(&[
        "pushing",
        "pushed",
        "push-saved",
        "pull-request-made",
        "run-over",
    ]);
}

/// Several runs at the same time, and the daemon dies again and again at any
/// moment. `ROUNDS` makes it longer.
#[test]
fn killed_at_any_moment_while_several_jobs_run() {
    let rounds = std::env::var("ROUNDS")
        .ok()
        .and_then(|text| text.parse().ok());
    let rounds: usize = rounds.unwrap_or(12);
    let mut jobs = Jobs::new(Some(CHECK), json!({}));
    let mut all = Vec::new();
    for round in 0..rounds {
        for _ in 0..2 {
            let job = one_run(all.len());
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
    assert!(ends.contains_key("Finished"), "{ends:?}");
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
