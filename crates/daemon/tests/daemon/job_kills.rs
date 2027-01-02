//! The daemon is killed at every step of a run. The message of the job reaches
//! the agent at most once, and there is at most one commit and one pull request.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::Duration,
};

use essorun_agent::process;
use essorun_core::{
    api::{Item, JobResult, JobSettings, Problem, Reply, Request, RunInfo, RunState, SessionState},
    id::Id,
    schedule::Repeat,
};
use essorun_store::daemon::DaemonStore;
use serde_json::json;

use crate::{
    jobs::{DAY, Jobs, job, pull_request},
    machine::{Machine, alive, boot, eventually, eventually_within, git},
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
fn killed_with_a_job_setup_or_check_still_running() {
    use nix::{sys::stat::Mode, unistd::mkfifo};

    for in_setup in [true, false] {
        let machine = Machine::new();
        let fifo = machine.home().join("hold-command");
        mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let pid_file = machine.home().join("command-pid");
        let opened = machine.home().join("run-again");
        // The first command makes a file and stops opening the FIFO. The
        // replacement can finish once the test has authorised it.
        let gate = format!(
            "if [ ! -e '{}' ]; then echo $$ > '{}'; read one < '{}'; fi",
            opened.display(),
            pid_file.display(),
            fifo.display()
        );
        let mut settings = machine.project_settings();
        if in_setup {
            settings.setup = Some(format!("echo from-setup > setup-output; {gate}"));
        } else {
            settings.check = Some(format!(
                "input=$(cat result); \
                 test \"$input\" = from-agent || {{ echo \"Check saw $input\"; exit 1; }}; \
                 echo from-check > result; echo report > check-output; {gate}"
            ));
        }
        let mut jobs = Jobs::with_project(machine, settings, json!({"look": 20}));
        let steps = if in_setup { ONLY_WORK } else { WITH_CHECK };
        let mut job = one_run(0, steps);
        job.message = "write result from-agent".into();
        jobs.add(&job);
        jobs.run_now(&job);
        let pid = eventually("the command reached its gate", || {
            std::fs::read_to_string(&pid_file).ok()?.trim().parse().ok()
        });
        jobs.machine.wait_until_saved(pid);
        assert_eq!(jobs.machine.messages().len(), usize::from(!in_setup));
        jobs.machine.kill();
        std::fs::write(opened, "").unwrap();
        jobs.machine.start();

        assert!(!alive(pid), "the previous command is still running");
        let run = jobs.over(&job);
        let messages = jobs.machine.messages();
        assert_eq!(run.state, good_end(&job), "{run:?}");
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(jobs.files(&run), ["result"]);
        let branch = run.branch.as_deref().unwrap();
        assert_eq!(
            jobs.git(&["show", &format!("{branch}:result")]),
            "from-agent"
        );
        assert_eq!(
            jobs.git(&["rev-list", "--count", &format!("main..{branch}")]),
            "1"
        );
        assert_eq!(messages[0], "write result from-agent");
        assert_eq!(
            messages.iter().filter(|text| *text == &job.message).count(),
            1
        );
    }
}

/// A job whose check waits in the middle until the test opens its gate.
struct CutOff {
    jobs: Jobs,
    job: JobSettings,
    gate: PathBuf,
}

impl CutOff {
    /// Comes back when the check waits.
    fn new(begin: &str, finish: &str) -> Self {
        let machine = Machine::new();
        let gate = machine.home().join("gate-is-open");
        // The sandbox lets a check write only in the workspace and in this folder.
        let wait = format!(
            "echo $$ > \"$TMPDIR/check-waits\"; while [ ! -e '{}' ]; do sleep 0.02; done",
            gate.display()
        );
        let mut settings = machine.project_settings();
        settings.check = Some(format!("{begin}; {wait}; {finish}"));
        let jobs = Jobs::with_project(machine, settings, json!({"look": 20}));
        let mut job = pull_request("write result from-agent");
        job.check = true;
        jobs.add(&job);
        let id = jobs.run_now(&job);
        let waits = jobs.machine.folder().join("temp").join(id.as_str());
        let waits = waits.join("check-waits");
        let pid: i32 = eventually("the check waits", || {
            std::fs::read_to_string(&waits).ok()?.trim().parse().ok()
        });
        // On a Mac, only this list leads the next daemon to the old check.
        if cfg!(target_os = "macos") {
            let store = DaemonStore::open_to_read(&jobs.machine.folder().join("private/daemon.db"));
            let store = store.unwrap();
            eventually("the check is saved", || {
                let saved = store.programs(&boot()).unwrap();
                saved.iter().any(|one| one.pid == pid).then_some(())
            });
        }
        Self { jobs, job, gate }
    }

    fn session(&self) -> Id {
        self.jobs.last_run(&self.job).unwrap().session.unwrap()
    }

    fn workspace(&self) -> PathBuf {
        self.jobs.machine.info(&self.session()).workspace
    }

    fn set_aside(&self) -> PathBuf {
        let all = self.jobs.machine.folder().join("set-aside");
        all.join(self.session().as_str())
    }

    /// The old check can live on for a moment after a kill, and must not clean up by
    /// itself. So open the gate only after the new daemon has started.
    fn open(&self) {
        std::fs::write(&self.gate, "").unwrap();
    }

    /// How often the history names the folder.
    fn notes(&self) -> usize {
        let folder = self.set_aside().display().to_string();
        let story = self.jobs.machine.story(&self.session());
        story.iter().filter(|line| line.contains(&folder)).count()
    }

    fn is_good(&self) {
        let (jobs, run) = (&self.jobs, self.jobs.over(&self.job));
        assert_eq!(jobs.machine.messages(), ["write result from-agent"]);
        assert_eq!(run.state, RunState::Finished, "{run:?}");
        let branch = run.branch.as_deref().unwrap();
        assert_eq!(jobs.files(&run), ["result"]);
        let result = format!("{branch}:result");
        assert_eq!(jobs.git(&["show", &result]), "from-agent");
        let range = format!("main..{branch}");
        assert_eq!(jobs.git(&["rev-list", "--count", &range]), "1");
        assert_eq!(jobs.pushed(), [branch]);
        assert_eq!(jobs.read("pulls.log").lines().collect::<Vec<_>>(), [branch]);
    }
}

/// Git does not record empty folders, so a saved tree alone cannot tell that this one
/// was not there before.
const MAKES_A_FOLDER: &str = "mkdir test-db || { echo 'write result broken'; exit 1; }";
/// The agent would do what the output says, and change good work.
const CHANGES_THE_WORK: &str = "grep -qx from-agent result || { echo 'write result broken'; \
     exit 1; }; echo from-check > result";

fn cut_off_in_the_check(killed: bool, begin: &str, finish: &str, left: &str) {
    let mut cut = CutOff::new(begin, finish);
    if killed {
        cut.jobs.machine.kill();
    } else {
        cut.jobs.machine.stop();
    }
    cut.jobs.machine.start();
    cut.open();
    cut.is_good();
    assert!(cut.set_aside().join("1").join(left).exists());
    assert_eq!(cut.notes(), 1);
}

#[test]
fn a_check_cut_off_by_a_kill_leaves_no_folder_for_the_next_try() {
    cut_off_in_the_check(true, MAKES_A_FOLDER, "rmdir test-db", "test-db");
}

#[test]
fn a_check_cut_off_by_a_stop_leaves_no_folder_for_the_next_try() {
    cut_off_in_the_check(false, MAKES_A_FOLDER, "rmdir test-db", "test-db");
}

#[test]
fn a_check_cut_off_by_a_kill_leaves_no_changed_file_for_the_next_try() {
    cut_off_in_the_check(true, CHANGES_THE_WORK, "true", "result");
}

#[test]
fn a_check_cut_off_by_a_stop_leaves_no_changed_file_for_the_next_try() {
    cut_off_in_the_check(false, CHANGES_THE_WORK, "true", "result");
}

#[test]
fn a_check_that_changed_nothing_before_it_was_cut_off_moves_nothing() {
    let mut cut = CutOff::new("test -e result", "true");
    cut.jobs.machine.kill();
    cut.jobs.machine.start();
    cut.open();
    cut.is_good();
    assert!(!cut.set_aside().exists());
    assert_eq!(cut.notes(), 0);
}

/// Nobody can tell it from what the check left. So it is kept, and the history says where.
#[test]
fn a_change_by_hand_after_a_cut_off_check_is_kept() {
    for killed in [true, false] {
        let mut cut = CutOff::new(MAKES_A_FOLDER, "rmdir test-db");
        let folder = cut.workspace();
        if killed {
            cut.jobs.machine.kill();
        } else {
            cut.jobs.machine.stop();
        }
        std::fs::write(folder.join("result"), "by hand\n").unwrap();
        std::fs::write(folder.join("note"), "mine\n").unwrap();
        cut.jobs.machine.start();
        cut.open();
        cut.is_good();
        let kept = cut.set_aside().join("1");
        let read = |name: &str| std::fs::read_to_string(kept.join(name)).unwrap();
        assert_eq!(
            (read("result"), read("note")),
            ("by hand\n".into(), "mine\n".into())
        );
        assert_eq!(cut.notes(), 1);

        let session = cut.session();
        let delete = Request::Delete {
            session: session.clone(),
            anyway: false,
        };
        let Reply::Problem(Problem::UnmergedWork { what }) = cut.jobs.machine.ask(delete) else {
            panic!("the user has to hear what is lost");
        };
        assert!(what.contains("moved out of the workspace"), "{what}");
        let all = cut.set_aside();
        cut.jobs.delete(&session);
        assert!(!all.exists());
    }
}

/// The daemon dies once more, at every step of the move.
#[test]
fn killed_again_while_the_work_is_put_back() {
    let begin = format!(
        "{MAKES_A_FOLDER}; {CHANGES_THE_WORK}; echo one > one; mkdir two; echo two > two/file"
    );
    let points = [
        "restore-told",
        "restore-begins",
        "moved-away",
        "moved-away:2",
        "moved-away:4",
        "put-back",
        "restore-ends",
        "work-closed",
    ];
    for point in points {
        eprintln!("killed again at {point}");
        let mut cut = CutOff::new(&begin, "rm -r test-db two one; echo from-agent > result");
        cut.jobs.machine.kill();
        cut.jobs.machine.start_and_die_at(point);
        cut.jobs.machine.wait_until_dead();
        cut.jobs.machine.start();
        cut.open();
        cut.is_good();
        // Each of them is there exactly once, whichever try moved it.
        let mut found = BTreeMap::new();
        for folder in std::fs::read_dir(cut.set_aside()).unwrap() {
            let folder = folder.unwrap().path();
            for entry in std::fs::read_dir(&folder).unwrap() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                assert!(found.insert(name, folder.clone()).is_none(), "{point}");
            }
        }
        let names: Vec<_> = found.keys().collect();
        assert_eq!(names, ["one", "result", "test-db", "two"], "{point}");
        let read =
            |name: &str, file: &str| std::fs::read_to_string(found[name].join(file)).unwrap();
        assert_eq!(read("result", "result"), "from-check\n");
        assert_eq!(read("two", "two/file"), "two\n");
        assert!((1..=2).contains(&cut.notes()), "{point}: {}", cut.notes());
    }
}

/// The first look fails before it could see or save anything. "Try again" must not run
/// the check with what the first one left.
#[test]
fn a_cut_off_check_is_remembered_when_the_project_is_away() {
    for starts_again in [false, true] {
        let mut cut = CutOff::new(MAKES_A_FOLDER, "rmdir test-db");
        let project = cut.jobs.machine.project();
        let away = project.with_extension("away");
        cut.jobs.machine.kill();
        std::fs::rename(&project, &away).unwrap();
        cut.jobs.machine.start();
        let run = cut.jobs.over(&cut.job);
        assert_eq!(run.state, RunState::Failed);
        assert!(!cut.set_aside().exists());
        if starts_again {
            cut.jobs.machine.restart();
        }
        std::fs::rename(&away, &project).unwrap();
        cut.open();
        let reply = cut.jobs.retry(&run);
        assert!(matches!(reply, Reply::Done | Reply::Run(_)), "{reply:?}");
        eventually("the run goes on", || {
            (cut.jobs.last_run(&cut.job)?.state == RunState::Finished).then_some(())
        });
        cut.is_good();
        assert!(cut.set_aside().join("1/test-db").exists());
    }
}

#[test]
fn a_named_pipe_of_a_cut_off_check_moves_too() {
    let begin = "mkfifo pipe || { echo 'write result broken'; exit 1; }";
    cut_off_in_the_check(true, begin, "rm pipe", "pipe");
}

#[test]
fn a_run_stops_when_the_leftovers_cannot_be_moved() {
    let mut cut = CutOff::new(CHANGES_THE_WORK, "true");
    let (place, folder) = (cut.set_aside(), cut.workspace());
    cut.jobs.machine.kill();
    std::fs::write(&place, "in the way").unwrap();
    cut.jobs.machine.start();
    cut.open();
    let run = cut.jobs.over(&cut.job);
    assert_eq!(run.state, RunState::Failed);
    let why = run.reason.clone().unwrap();
    assert!(
        why.contains("Nothing in the workspace was changed"),
        "{why}"
    );
    let result = || std::fs::read_to_string(folder.join("result")).unwrap();
    assert_eq!(result(), "from-check\n");
    assert_eq!(cut.jobs.machine.messages().len(), 1);

    // It still has to come back after another start, and the next try does it.
    cut.jobs.machine.restart();
    assert_eq!(result(), "from-check\n");
    std::fs::remove_file(&place).unwrap();
    assert!(matches!(cut.jobs.retry(&run), Reply::Done | Reply::Run(_)));
    eventually("the run goes on", || {
        (cut.jobs.last_run(&cut.job)?.state == RunState::Finished).then_some(())
    });
    cut.is_good();
    assert!(place.join("1/result").exists());
}

#[test]
fn killed_between_work_pictures_and_saved_check_steps() {
    let check = "echo check > new; echo check > check-report; test -e repaired || { echo 'write repaired yes'; exit 1; }";
    let mut jobs = Jobs::new(Some(check), json!({}));
    for (day, point) in ["work-closed", "check-ended", "check-work-opened"]
        .into_iter()
        .enumerate()
    {
        let job = one_run(day, WITH_CHECK);
        jobs.add(&job);
        jobs.machine.stop();
        jobs.set_clock(i64::try_from(day).unwrap() * DAY + 15);
        jobs.machine.start_and_die_at(point);
        jobs.machine.wait_until_dead();
        jobs.git(&["gc", "--prune=now"]);
        jobs.machine.start();
        let run = jobs.wait_for(&job, RunState::Finished);
        let branch = run.branch.as_deref().unwrap();
        assert_eq!(
            jobs.git(&["show", &format!("{branch}:new")]),
            "x",
            "{point}"
        );
        assert_eq!(jobs.files(&run), ["new", "repaired"], "{point}");
        assert_eq!(
            jobs.git(&["rev-list", "--count", &format!("main..{branch}")]),
            "1"
        );
        jobs.pause(&job, true);
    }
}

#[test]
fn a_check_that_keeps_dying_reopens_work_when_the_run_waits() {
    let check = "echo check >> check-report; test -e new";
    let mut jobs = Jobs::new(Some(check), json!({}));
    let job = one_run(0, WITH_CHECK);
    jobs.add(&job);
    jobs.machine.stop();
    jobs.set_clock(15);
    for _ in 0..4 {
        jobs.machine.start_and_die_at("check-ended");
        jobs.machine.wait_until_dead();
    }
    for point in ["before-reopening-recovered-work", "recovered-work-opened"] {
        jobs.machine.start_and_die_at(point);
        jobs.machine.wait_until_dead();
    }
    jobs.machine.start();
    let run = jobs.wait_for(&job, RunState::Interrupted);
    let session = run.session.unwrap();
    let folder = jobs.machine.info(&session).workspace;
    let report = || std::fs::read_to_string(folder.join("check-report")).unwrap();
    // Each start moved away what the last check left, also before the run waits.
    assert!(!folder.join("check-report").exists());
    let moved = jobs
        .machine
        .folder()
        .join("set-aside")
        .join(session.as_str());
    for number in 1..=4 {
        let path = moved.join(format!("{number}/check-report"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "check\n");
    }
    std::fs::write(folder.join("by-hand"), "user\n").unwrap();
    jobs.go_on(&session);
    let run = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(jobs.files(&run), ["by-hand", "new"]);
    assert_eq!(report().lines().count(), 1);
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

/// The user stops a run and talks with the agent, or goes on with the run. The daemon
/// dies in the middle of that. Only "continue" may let the run go on.
#[test]
fn killed_while_the_user_talks_about_a_stopped_run() {
    for (talks, point) in [
        (true, "before-sending"),
        (true, "sending-saved"),
        (true, "sent"),
        (true, "turn-ended"),
        (true, "done-saved"),
        (false, "before-sending"),
        (false, "sending-saved"),
        (false, "sent"),
        (false, "turn-ended"),
        (false, "committed"),
    ] {
        eprintln!("killed at {point}, a talk: {talks}");
        let mut jobs = Jobs::new(None, json!({}));
        let job = pull_request("write new x\nwait 60000");
        jobs.add(&job);
        let session = jobs.run_now(&job);
        jobs.machine.wait_for_word(&session, "new");
        jobs.cancel(&session);
        jobs.wait_for(&job, RunState::Interrupted);
        jobs.machine.stop();

        jobs.machine.start_and_die_at(point);
        jobs.machine.wait_until_answers();
        let request = if talks {
            Request::Say {
                queue: false,
                files: Vec::new(),
                id: Id::random(),
                session: session.clone(),
                text: "say a talk".into(),
            }
        } else {
            Request::Continue {
                session: session.clone(),
            }
        };
        let line = serde_json::to_string(&request).unwrap() + "\n";
        jobs.machine.device().send(line.as_bytes());
        jobs.machine.wait_until_dead();
        jobs.machine.start();
        if talks {
            eventually("the talk is over", || {
                let state = jobs.machine.info(&session).state;
                matches!(state, SessionState::Ready | SessionState::Interrupted).then_some(())
            });
            let run = jobs.last_run(&job).unwrap();
            assert_eq!((run.state, run.commit), (RunState::Interrupted, None));
            assert_eq!(jobs.pushed(), [] as [String; 0]);
            jobs.go_on(&session);
        }
        jobs.wait_for(&job, RunState::FinishedNotChecked);
        look(&jobs, std::slice::from_ref(&job));
        let messages = jobs.machine.messages();
        let talks = messages.iter().filter(|line| **line == "say a talk");
        assert!(talks.count() <= 1, "{messages:#?}");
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
    // Many runs wait for a few places here, and each has a check and a push.
    let patience = Duration::from_secs(180);
    for job in &all {
        let end = eventually_within(patience, "every run is over", || is_over(&jobs, job));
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
            eventually_within(patience, "it is over again", || is_over(&jobs, job));
        }
    }
    look(&jobs, &all);
}

#[test]
fn a_stopped_check_leaves_nothing_running() {
    let jobs = Jobs::on(
        Machine::with_real_workspaces(true),
        Some("sleep 300 & sleep 300"),
        json!({}),
    );
    let mut job = pull_request("write new x");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Checking);
    let session = run.session.unwrap();
    // Nothing else runs so long: a shell and two times "sleep".
    let daemon = jobs.machine.pid();
    let check = eventually("the check runs", || {
        let first = process::family(daemon)?;
        std::thread::sleep(Duration::from_millis(500));
        let mut stay = process::family(daemon)?;
        stay.retain(|one| one.pid != daemon && first.contains(one));
        (stay.len() >= 3).then_some(stay)
    });
    jobs.cancel(&session);
    jobs.wait_for(&job, RunState::Interrupted);
    eventually("the check has ended", || {
        let now = process::list()?;
        let gone = check.iter().all(|one| !now.contains(one));
        (gone && jobs.machine.programs().is_empty()).then_some(())
    });
}

/// `look` says how often the numbers of the programs are saved. Here this comes too
/// late, so the new daemon has to find `gh` in another way.
#[test]
#[cfg(target_os = "linux")]
fn a_killed_daemon_leaves_no_gh_behind() {
    use crate::pull_requests;

    let mut jobs = Jobs::new(None, json!({"look": 60000}));
    pull_requests::silent_gh(&jobs);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let gh = pull_requests::gh_pid(&jobs);
    jobs.machine.kill();
    jobs.machine.start();
    let still_there = alive(gh);
    if still_there {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(gh),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    assert!(!still_there);
}

/// The daemon dies twice in a row, at every pair of these points.
#[test]
#[ignore = "takes several minutes"]
fn killed_twice_in_a_row() {
    let points = [
        "time-came",
        "run-saved",
        "preparing",
        "workspace-made",
        "conversation-saved",
        "before-sending",
        "sending-saved",
        "sent",
        "first-piece",
        "turn-ended",
        "done-saved",
        "committing",
        "committed",
        "commit-saved",
        "pushing",
        "pushed",
        "push-saved",
        "pull-request-made",
    ];
    let mut jobs = Jobs::new(None, json!({}));
    let mut all = Vec::new();
    let mut day = 0;
    // With `FROM` and `UNTIL`, several can share the work.
    let number_in = |name| std::env::var(name).ok()?.parse().ok();
    let from: usize = number_in("FROM").unwrap_or(0);
    let until: usize = number_in("UNTIL").unwrap_or(usize::MAX);
    for (number, first) in points.iter().enumerate() {
        for (place, second) in points.iter().enumerate() {
            if !(from..until).contains(&(number * points.len() + place)) {
                continue;
            }
            let mut job = pull_request(&format!("write new x\nsay run {}", all.len()));
            job.name = format!("job {}", all.len());
            // The clocks change after some of these days. Here they never do.
            job.schedule.zone = "Africa/Abidjan".into();
            job.schedule.repeat = Repeat::Daily {
                time: "06:15".parse().unwrap(),
            };
            jobs.add(&job);
            jobs.machine.stop();
            jobs.set_clock(day * DAY + 15);
            jobs.machine.start_and_die_at(first);
            jobs.machine.wait_until_dead();
            // The second point may never come, for example because it was before the
            // first one. Then the run comes to its end.
            jobs.machine.settings["die_at"] = json!(second);
            jobs.machine.spawn();
            jobs.machine.settings["die_at"] = json!(null);
            // The daemon may be dead at any moment, so this asks the database.
            let file = jobs.machine.folder().join("private/daemon.db");
            let died = eventually("it dies or the run is over", || {
                if !alive(jobs.machine.pid()) {
                    return Some(true);
                }
                let store = DaemonStore::open_to_read(&file).ok()?;
                let runs = store.job(&job.id).ok()??.last_runs;
                let is_over = runs.first().is_some_and(|run| run.state.is_over());
                is_over.then_some(false)
            });
            if died {
                jobs.machine.wait_until_dead();
                jobs.machine.start();
            }
            let run = eventually("it is over", || {
                jobs.last_run(&job).filter(|run| run.state.is_over())
            });
            eprintln!("{number} {first} {second} {died}: {:?}", run.state);
            jobs.pause(&job, true);
            all.push(job);
            nothing_twice(&jobs, &all, &BTreeSet::new());
            day += 1;
            jobs.set_clock(day * DAY);
        }
    }
}

fn runs_of(jobs: &Jobs, job: &JobSettings) -> Vec<RunInfo> {
    let request = Request::Runs {
        job: job.id.clone(),
        before: None,
        most: 1000,
    };
    match jobs.machine.ask(request) {
        Reply::Runs(runs) => runs,
        other => panic!("{other:?}"),
    }
}

/// No task, message, commit or pull request came twice.
fn nothing_twice(jobs: &Jobs, all: &[JobSettings], said: &BTreeSet<String>) {
    // Before the pull requests are read, because a run can end in between.
    let all_runs: Vec<_> = all.iter().map(|job| (job, runs_of(jobs, job))).collect();
    let mut messages = BTreeMap::new();
    for line in jobs.machine.messages() {
        *messages.entry(line).or_insert(0) += 1;
    }
    for text in said {
        assert!(messages.get(text).copied().unwrap_or(0) <= 1, "{text}");
    }
    let mut commits = BTreeMap::new();
    let log = jobs.git(&["log", "--branches", "--format=%b"]);
    for line in log.lines().filter(|line| line.starts_with("Essorun-Run")) {
        *commits.entry(line.to_owned()).or_insert(0) += 1;
    }
    assert!(commits.values().all(|count| *count == 1), "{commits:?}");
    let mut pulls = BTreeMap::new();
    for branch in jobs.read("pulls.log").lines() {
        *pulls.entry(branch.to_owned()).or_insert(0) += 1;
    }
    assert!(pulls.values().all(|count| *count == 1), "{pulls:?}");
    assert_eq!(jobs.read("refused.log"), "");
    // What the user talks about with the agent is not published.
    let published = jobs.read("pull-texts");
    for text in said {
        let answer = text.strip_prefix("say ").unwrap();
        assert!(!published.contains(answer), "{answer}: {published}");
    }
    let remote = jobs.machine.home().join("remote.git");
    for (job, runs) in all_runs {
        // A new run can have started since the messages were read.
        let now = runs_of(jobs, job);
        let begun = now.iter().filter(|run| run.state != RunState::Skipped);
        let task = job.message.replace('\n', " | ");
        let sent = messages.get(&task).copied().unwrap_or(0);
        assert!(sent <= begun.count(), "{task}: {sent} times, {now:#?}");
        let mut planned: Vec<_> = runs.iter().filter_map(|run| run.planned).collect();
        let number = planned.len();
        planned.sort_unstable();
        planned.dedup();
        assert_eq!(planned.len(), number, "{runs:#?}");
        for run in &runs {
            if let (Some(branch), Some(commit), Some(_)) =
                (&run.branch, &run.commit, &run.pull_request)
            {
                assert_eq!(git(&remote, &["rev-parse", branch]), *commit);
                assert_eq!(pulls.get(branch), Some(&1), "{run:?}");
            }
        }
    }
}

/// Small numbers without a pattern, always the same for one seed.
struct Chance(u64);

impl Chance {
    fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }
}

/// The user does everything at any moment, and the daemon dies in between. `ROUNDS`
/// makes it longer, and `SEED` repeats one.
#[test]
fn whatever_the_user_does_nothing_comes_twice() {
    let number = |name: &str| std::env::var(name).ok()?.parse::<u64>().ok();
    let rounds = number("ROUNDS").unwrap_or(60);
    let seed = number("SEED").unwrap_or_else(|| {
        let id = Id::random();
        id.as_str()
            .bytes()
            .fold(1, |all, byte| all * 31 % 1_000_003 + u64::from(byte))
    });
    eprintln!("the seed is {seed}");
    let mut chance = Chance(seed);
    let check = "test -e corrected || { echo 'write corrected yes'; exit 1; }";
    let mut jobs = Jobs::new(Some(check), json!({ "cancel": 1000 }));
    let texts = [
        "write new x\nsay one",
        "write new x\nwait 200\nsay two",
        "write new x\nask Delete everything\nsay three",
    ];
    let mut all = Vec::new();
    for (number, text) in texts.iter().enumerate() {
        let mut job = pull_request(text);
        job.name = format!("job {number}");
        job.check = number != 1;
        jobs.add(&job);
        all.push(job);
    }
    let (mut said, mut day) = (BTreeSet::new(), 0);
    for round in 0..rounds {
        let job = &all[chance.below(all.len() as u64) as usize];
        let sessions: Vec<Id> = runs_of(&jobs, job)
            .into_iter()
            .filter_map(|run| run.session)
            .take(3)
            .collect();
        let session = (!sessions.is_empty())
            .then(|| sessions[chance.below(sessions.len() as u64) as usize].clone());
        let job = job.id.clone();
        let action = chance.below(17);
        let request = match (action, session) {
            (0..=3, _) => Some(Request::RunJob {
                id: Id::random(),
                job,
            }),
            (4, _) => {
                // The next planned time.
                day += 1;
                jobs.set_clock(day * DAY + 15);
                None
            }
            (5, _) => Some(Request::PauseJob {
                job,
                paused: chance.below(3) == 0,
            }),
            (6, Some(session)) => Some(Request::Cancel { session }),
            (7 | 8, Some(session)) => Some(Request::Continue { session }),
            (9, Some(session)) => {
                let text = format!("say private-{round}-");
                said.insert(text.clone());
                Some(Request::Say {
                    queue: false,
                    files: Vec::new(),
                    id: Id::random(),
                    session,
                    text,
                })
            }
            (10, Some(run)) => Some(Request::RetryRun { run }),
            (11, Some(session)) => Some(Request::Delete {
                session,
                anyway: chance.below(2) == 0,
            }),
            (12, Some(session)) => Some(Request::Archive { session }),
            (13, Some(session)) => {
                let info = jobs.machine.ask(Request::Read {
                    session: session.clone(),
                    after: 0,
                    most: 1000,
                });
                let Reply::History { entries, .. } = info else {
                    continue;
                };
                let question = entries
                    .iter()
                    .rfind(|entry| matches!(entry.item, Item::Question { .. }));
                question.map(|question| Request::Answer {
                    session,
                    question: question.number,
                    choice: "yes".into(),
                })
            }
            (14, _) => {
                jobs.machine.kill();
                jobs.machine.start();
                None
            }
            (15, _) => {
                jobs.machine.stop();
                jobs.machine.start();
                None
            }
            _ => None,
        };
        if let Some(request) = request {
            eprintln!("{round}: {request:?}");
            if chance.below(3) == 0 {
                // The daemon dies while it does this.
                let line = serde_json::to_string(&request).unwrap() + "\n";
                let mut device = jobs.machine.device();
                device.send(line.as_bytes());
                std::thread::sleep(Duration::from_millis(chance.below(60)));
                jobs.machine.kill();
                jobs.machine.start();
            } else {
                jobs.machine.ask(request);
            }
        }
        std::thread::sleep(Duration::from_millis(chance.below(150)));
        nothing_twice(&jobs, &all, &said);
    }
    // In the end, every run is over or waits for the user.
    let is_quiet = |run: &RunInfo| run.state.is_over() || run.state == RunState::NeedsYou;
    for job in &all {
        eventually("nothing is stuck", || {
            let runs = runs_of(&jobs, job);
            let busy: Vec<_> = runs.iter().filter(|run| !is_quiet(run)).collect();
            busy.is_empty().then_some(())
        });
        let runs = runs_of(&jobs, job);
        let mut ends = BTreeMap::new();
        for run in &runs {
            *ends.entry(format!("{:?}", run.state)).or_insert(0) += 1;
            let Some(session) = &run.session else {
                continue;
            };
            // A talk can still go on, but it ends too.
            eventually("the session rests", || {
                let state = jobs.machine.info(session).state;
                let active = matches!(
                    state,
                    SessionState::Preparing | SessionState::Waiting | SessionState::Working
                );
                (!active).then_some(())
            });
        }
        eprintln!("{}: {ends:?}", job.name);
    }
    nothing_twice(&jobs, &all, &said);
    let busy = Reply::Problem(Problem::JobBusy);
    for job in &all {
        // No job is blocked, except by a question.
        let waits = runs_of(&jobs, job)
            .iter()
            .any(|run| run.state == RunState::NeedsYou);
        let request = Request::RunJob {
            id: Id::random(),
            job: job.id.clone(),
        };
        assert_eq!(jobs.machine.ask(request) == busy, waits);
    }
}
