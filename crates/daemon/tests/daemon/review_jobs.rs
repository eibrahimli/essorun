//! Faults that a review of the jobs found, and a test that does everything at a bad
//! moment. A test with "FAULT" in its comment fails until the fault is repaired.

use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::PermissionsExt,
    time::Duration,
};

use essorun_core::{
    api::{
        JobResult, JobSettings, Problem, ProjectSettings, Reply, Request, RunInfo, RunState,
        SessionState,
    },
    id::Id,
    schedule::Repeat,
};
use serde_json::json;

use crate::{
    jobs::{DAY, Jobs, job},
    machine::{Machine, eventually, git},
};

fn pull_request(message: &str) -> JobSettings {
    let mut job = job(message);
    job.result = JobResult::PullRequest;
    job
}

fn retry(jobs: &Jobs, run: &RunInfo) -> Reply {
    let run = run.id.clone();
    jobs.machine.ask(Request::RetryRun { run })
}

fn cancel(jobs: &Jobs, session: &Id) {
    let session = session.clone();
    assert_eq!(jobs.machine.ask(Request::Cancel { session }), Reply::Done);
}

fn go_on(jobs: &Jobs, session: &Id) {
    let session = session.clone();
    assert_eq!(jobs.machine.ask(Request::Continue { session }), Reply::Done);
}

fn delete(jobs: &Jobs, session: &Id) {
    let session = session.clone();
    let delete = Request::Delete {
        session,
        anyway: true,
    };
    assert_eq!(jobs.machine.ask(delete), Reply::Done);
}

/// Everything in the database, also what is only in its extra files.
fn database_has(jobs: &Jobs, word: &str) -> bool {
    let folder = jobs.machine.folder().join("private");
    let files = std::fs::read_dir(folder).unwrap().flatten();
    let files = files.filter(|file| file.file_name().to_string_lossy().starts_with("daemon.db"));
    files.into_iter().any(|file| {
        let bytes = std::fs::read(file.path()).unwrap();
        bytes
            .windows(word.len())
            .any(|part| part == word.as_bytes())
    })
}

/// A push fails, the user talks with the agent about something else, and then the
/// last step is tried again.
///
/// FAULT: the pull request gets the last answer of the session, and not that of the
/// run. So a private talk is published.
#[test]
fn a_pull_request_holds_nothing_that_was_said_after_the_run() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x\nsay I wrote new");
    jobs.add(&job);
    let says = jobs.write("gh-says", "To get started, please run:  gh auth login\n");
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Failed);
    let session = run.session.clone().unwrap();
    jobs.machine.say(&session, "say the password is hunter2");
    jobs.machine.wait_for_word(&session, "hunter2");
    jobs.machine.wait_for(&session, SessionState::Ready);
    std::fs::remove_file(says).unwrap();
    assert!(matches!(retry(&jobs, &run), Reply::Run(_)));
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let text = jobs.read("pull-text");
    assert!(!text.contains("hunter2"), "{text}");
    assert!(text.contains("I wrote new"), "{text}");
}

/// The check passed, but the commit did not work. Then the agent changes something
/// else, and the last step is tried again.
///
/// FAULT: the new work is committed without a check, and the run says that the check
/// passed.
#[test]
fn a_run_that_says_checked_was_checked() {
    let jobs = Jobs::new(Some("! test -e broken"), json!({}));
    let mut job = job("write new x\nwait 300");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Working);
    let session = run.session.clone().unwrap();
    // Another program of Git holds the branch for too long.
    let branch = run.branch.clone().unwrap();
    let lock = jobs.machine.project().join(".git/refs/heads");
    let lock = lock.join(format!("{branch}.lock"));
    std::fs::write(&lock, "").unwrap();
    let run = jobs.wait_for(&job, RunState::Failed);
    assert_eq!(run.commit, None);
    jobs.machine.say(&session, "write broken x");
    jobs.machine.wait_for_word(&session, "broken");
    jobs.machine.wait_for(&session, SessionState::Ready);
    std::fs::remove_file(lock).unwrap();
    assert!(matches!(retry(&jobs, &run), Reply::Run(_)));
    let run = eventually("it is over", || {
        let run = jobs.last_run(&job)?;
        let is_new = run.commit.is_some() || run.state != RunState::Failed;
        (is_new && run.state.is_over()).then_some(run)
    });
    let files = jobs.files(&run);
    assert!(
        run.state != RunState::Finished || !files.contains(&"broken".to_owned()),
        "{run:?} {files:?}"
    );
}

/// The user has commits on the main branch of this machine that nobody else has.
///
/// FAULT: the branch of the run starts from them, so the push publishes them.
#[test]
fn a_pull_request_does_not_publish_commits_of_the_user() {
    let jobs = Jobs::on(Machine::with_real_workspaces(true), None, json!({}));
    let project = jobs.machine.project();
    std::fs::write(project.join("private-notes"), "not for others\n").unwrap();
    jobs.git(&["add", "private-notes"]);
    jobs.git(&["commit", "-q", "-m", "not ready for others"]);
    let private = jobs.git(&["rev-parse", "HEAD"]);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = eventually("it is over", || {
        jobs.last_run(&job).filter(|run| run.state.is_over())
    });
    let remote = jobs.machine.home().join("remote.git");
    let there = git(&remote, &["log", "--all", "--format=%H %s"]);
    assert!(!there.contains(&private), "{run:?}\n{there}");
}

/// Every user of a machine can see the arguments of all programs.
///
/// FAULT: the title of the pull request, with the first line of the task, is one.
#[test]
fn the_task_is_in_no_argument_of_a_program() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x for-my-secret-customer");
    jobs.add(&job);
    jobs.set_clock(15);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let asked = jobs.read("gh.log");
    assert!(!asked.contains("secret-customer"), "{asked}");
}

/// Changes the remote to an address with a password. It still leads to the second
/// repository on this machine.
fn with_a_password(jobs: &Jobs) -> &'static str {
    let address = "https://me:hunter2@github.com/ada/my-app.git";
    let there = jobs.machine.home().join("remote.git");
    let instead = format!("url.{}.insteadOf", there.display());
    jobs.git(&["config", "--add", &instead, address]);
    jobs.git(&["remote", "set-url", "origin", address]);
    "hunter2"
}

/// FAULT: the address of the remote stays with the run for ever, and it can hold a
/// password.
#[test]
fn a_deleted_session_leaves_no_password_in_the_database() {
    let jobs = Jobs::new(None, json!({}));
    let secret = with_a_password(&jobs);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert!(
        database_has(&jobs, secret),
        "the test looks in the wrong place"
    );
    delete(&jobs, &run.session.unwrap());
    assert!(!database_has(&jobs, secret));
}

/// "Removed for good" is also true for its message.
///
/// FAULT: it is still in the write-ahead file. `forget` empties that file after a
/// session is deleted, but nobody does it here.
#[test]
fn a_removed_job_leaves_no_text_in_the_database() {
    let jobs = Jobs::new(None, json!({}));
    let job = job("say for-my-secret-customer");
    jobs.add(&job);
    assert!(database_has(&jobs, "secret-customer"));
    let remove = Request::RemoveJob {
        job: job.id.clone(),
    };
    assert_eq!(jobs.machine.ask(remove), Reply::Done);
    assert!(!database_has(&jobs, "secret-customer"));
}

/// The user stops a run, because something is wrong, and asks the agent about it.
///
/// FAULT: after the answer, the run goes on by itself, and the work is published.
/// Nothing told the user that a message does this.
#[test]
fn a_question_about_a_stopped_run_publishes_nothing() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new wrong\nwait 60000");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Working);
    let session = run.session.unwrap();
    jobs.machine.wait_for_word(&session, "new");
    cancel(&jobs, &session);
    jobs.wait_for(&job, RunState::Interrupted);
    jobs.machine.wait_for(&session, SessionState::Ready);
    let told = jobs.machine.story(&session).join("\n");
    jobs.machine.say(&session, "say I do not know why");
    // The message itself holds these words too.
    jobs.machine
        .wait_for_word(&session, "text: I do not know why");
    eventually("everything rests", || {
        let over = jobs.last_run(&job)?.state.is_over();
        let rests = jobs.machine.info(&session).state == SessionState::Ready;
        (over && rests).then_some(())
    });
    let pulls = jobs.read("pulls.log");
    assert!(
        pulls.is_empty() || told.contains("goes on"),
        "{pulls}\nThis is all that the user was told before:\n{told}"
    );
}

/// The setup did not work in the night, for example because the network was gone. The
/// history says "Continue to send it now", and the user does that.
///
/// FAULT: the agent does its work, but the run is over. So nothing is checked or
/// committed, there is no pull request, and nobody says so.
#[test]
fn a_run_that_could_not_begin_is_carried_out_when_the_user_goes_on() {
    let jobs = Jobs::on(Machine::with_real_workspaces(false), None, json!({}));
    let network = jobs.machine.home().join("network");
    let project = ProjectSettings {
        name: "other".into(),
        setup: Some(format!("test -e '{}'", network.display())),
        ..jobs.machine.project_settings()
    };
    jobs.machine.ask(Request::AddProject(project));
    let mut job = pull_request("write new x");
    job.project = "other".into();
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Failed);
    let session = run.session.unwrap();
    let told = jobs.machine.story(&session).join("\n");
    assert!(told.contains("Continue to send it now"), "{told}");
    std::fs::write(network, "").unwrap();
    go_on(&jobs, &session);
    jobs.machine.wait_for_word(&session, "new");
    jobs.machine.wait_for(&session, SessionState::Ready);
    std::thread::sleep(Duration::from_secs(1));
    let run = jobs.last_run(&job).unwrap();
    let story = jobs.machine.story(&session);
    assert_eq!(run.state, RunState::FinishedNotChecked, "{story:#?}");
}

/// Many people fetch from the project of somebody else and push to a copy of their
/// own. `git push` knows that from `remote.pushDefault`.
///
/// FAULT: the branch goes to the project of the others.
#[test]
fn the_branch_goes_where_the_user_pushes() {
    let jobs = Jobs::new(None, json!({}));
    let home = jobs.machine.home().to_owned();
    git(&home, &["clone", "-q", "--bare", "my-app", "copy.git"]);
    let own = "https://github.com/me/my-app.git";
    let instead = format!("url.{}.insteadOf", home.join("copy.git").display());
    jobs.git(&["config", &instead, own]);
    jobs.git(&["remote", "rename", "origin", "upstream"]);
    jobs.git(&["remote", "add", "origin", own]);
    jobs.git(&["config", "remote.pushDefault", "origin"]);
    jobs.git(&["config", "branch.main.remote", "upstream"]);
    jobs.git(&["config", "branch.main.merge", "refs/heads/main"]);
    let job = pull_request("write new x");
    // To refuse such a job at once is a good answer too.
    if matches!(jobs.try_to_add(&job), Reply::Problem(_)) {
        return;
    }
    jobs.set_clock(15);
    let run = eventually("it is over", || {
        jobs.last_run(&job).filter(|run| run.state.is_over())
    });
    assert_eq!(jobs.pushed(), [] as [String; 0], "{run:?}");
}

/// The same project with a job of the same name is on two machines. Both start at
/// the same time, and the other one was faster.
///
/// FAULT: the name of the branch is the same, so this run can never be pushed. "Try
/// again" does not help.
#[test]
fn the_same_job_on_another_machine_does_not_stop_a_run() {
    let jobs = Jobs::new(None, json!({}));
    let home = jobs.machine.home().to_owned();
    git(&home, &["clone", "-q", "remote.git", "elsewhere"]);
    let elsewhere = home.join("elsewhere");
    let who = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
    let commit = ["commit", "-q", "--allow-empty", "-m", "of the Mac"];
    git(&elsewhere, &[&who[..], &commit].concat());
    let there = "HEAD:refs/heads/essorun/nightly/2026-12-24-0715";
    git(&elsewhere, &["push", "-q", "origin", there]);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let over = || {
        eventually("it is over", || {
            jobs.last_run(&job).filter(|run| run.state.is_over())
        })
    };
    let mut run = over();
    if run.state == RunState::Failed {
        assert!(matches!(retry(&jobs, &run), Reply::Run(_)));
        jobs.machine
            .wait_for(&run.session.clone().unwrap(), SessionState::Failed);
        run = over();
    }
    assert_eq!(run.state, RunState::FinishedNotChecked, "{:?}", run.reason);
}

/// No test noticed when the daemon did not look for this.
#[test]
fn a_branch_of_the_user_with_the_same_name_is_not_touched() {
    let jobs = Jobs::new(None, json!({}));
    let name = "essorun/nightly/2026-12-24-0715";
    jobs.git(&["branch", name]);
    let before = jobs.git(&["rev-parse", name]);
    let job = job("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.branch, Some(format!("{name}-2")));
    delete(&jobs, &run.session.unwrap());
    assert_eq!(jobs.git(&["rev-parse", name]), before);
}

/// A project gets a check later, when it has a session already.
///
/// FAULT: the advice cannot be followed. A project with sessions or jobs cannot be
/// removed.
#[test]
fn the_advice_about_a_missing_check_can_be_followed() {
    let jobs = Jobs::new(None, json!({}));
    let session = jobs.machine.start_session("say hello");
    jobs.machine.wait_for(&session, SessionState::Ready);
    let mut job = job("say hello");
    job.check = true;
    let Reply::Problem(problem) = jobs.try_to_add(&job) else {
        panic!("there is no check")
    };
    let problem = problem.to_string();
    if problem.contains("Remove the project and add it again") {
        let project = "my-app".into();
        let removed = jobs.machine.ask(Request::RemoveProject { project });
        assert_eq!(removed, Reply::Done, "the advice was: {problem}");
    }
}

/// The agent changed nothing, and the check leaves a file behind, as many tests do.
///
/// FAULT: the file is committed as the work of the agent, and there is a pull
/// request every night.
#[test]
fn what_the_check_leaves_behind_is_not_the_work_of_the_agent() {
    let jobs = Jobs::new(Some("echo x > report"), json!({}));
    let mut job = pull_request("say there is nothing to do");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = eventually("it is over", || {
        jobs.last_run(&job).filter(|run| run.state.is_over())
    });
    assert_eq!(run.state, RunState::NothingChanged, "{run:?}");
}

/// A made-up `gh` that never answers. It writes its number into `gh-pid`.
fn silent_gh(jobs: &Jobs) {
    let gh = jobs.machine.programs_first().join("gh");
    let text = "#!/bin/sh\ncd \"$(dirname \"$0\")/..\"\necho $$ > new-pid\nmv new-pid gh-pid\n\
        exec sleep 45\n";
    let new = jobs.write("new-gh", text);
    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::rename(new, gh).unwrap();
}

fn gh_pid(jobs: &Jobs) -> i32 {
    eventually("gh runs", || jobs.read("gh-pid").trim().parse().ok())
}

#[test]
fn a_stopped_step_leaves_nothing_running() {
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
    eventually("the check runs", || {
        (!jobs.machine.programs().is_empty()).then_some(())
    });
    cancel(&jobs, &session);
    jobs.wait_for(&job, RunState::Interrupted);
    eventually("the check has ended", || {
        jobs.machine.programs().is_empty().then_some(())
    });

    // The same while the pull request is made.
    silent_gh(&jobs);
    let mut second = pull_request("write new x");
    second.name = "second".into();
    jobs.add(&second);
    jobs.run_now(&second);
    let run = jobs.wait_for(&second, RunState::Pushing);
    let gh = gh_pid(&jobs);
    assert!(alive(gh));
    cancel(&jobs, &run.session.unwrap());
    jobs.wait_for(&second, RunState::Failed);
    eventually("gh has ended", || (!alive(gh)).then_some(()));
}

/// FAULT: the numbers of `git push` and `gh` are saved only after half a second, and
/// nothing else leads to them. So they can outlive a killed daemon.
#[test]
fn a_killed_daemon_leaves_no_gh_behind() {
    let mut jobs = Jobs::new(None, json!({}));
    silent_gh(&jobs);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let gh = gh_pid(&jobs);
    jobs.machine.kill();
    jobs.machine.start();
    std::thread::sleep(Duration::from_secs(1));
    let still_there = alive(gh);
    if still_there {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(gh),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    assert!(!still_there);
}

/// A folder `/tmp` that is small, as in `full_disk`.
#[test]
#[cfg(target_os = "linux")]
fn on_a_small_disk() {
    let small = [
        "--dev-bind",
        "/",
        "/",
        "--size",
        "40000000",
        "--tmpfs",
        "/tmp",
    ];
    let output = std::process::Command::new("bwrap")
        .args(small)
        .arg(std::env::current_exe().unwrap())
        .args(["review_jobs::small_disk", "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

/// The user wants to make space and deletes a session while its check runs. The disk
/// is so full that this cannot be saved.
///
/// FAULT: the check has ended, but the run is "checking" for ever. `cancel` answers
/// "done" and does nothing, and every later run of the job is skipped.
#[test]
#[ignore = "the test before this one starts it with a small disk"]
fn small_disk_a_delete_that_fails_does_not_block_the_job() {
    let limits = json!({ "disk": 0 });
    let machine = Machine::with_real_workspaces(false);
    let jobs = Jobs::on(machine, Some("sleep 60"), limits);
    let mut job = job("write new x");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Checking);
    let session = run.session.unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let fill = jobs.machine.home().join("fill");
    let mut file = std::fs::File::create(&fill).unwrap();
    for size in [64 * 1024, 4096, 512, 1] {
        while std::io::Write::write_all(&mut file, &vec![1; size]).is_ok() {}
    }
    let refused = jobs.machine.ask(Request::Delete {
        session: session.clone(),
        anyway: true,
    });
    eprintln!("delete: {refused:?}");
    assert!(matches!(refused, Reply::Problem(_)), "the disk is not full");
    // An open file still needs its space.
    drop(file);
    std::fs::remove_file(fill).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let state = |jobs: &Jobs| jobs.last_run(&job).unwrap().state;
    eprintln!("the run is {:?}", state(&jobs));
    cancel(&jobs, &session);
    std::thread::sleep(Duration::from_secs(1));
    let after = state(&jobs);
    jobs.set_clock(DAY + 15);
    let next = eventually("the next one is decided", || {
        jobs.last_run(&job).filter(|next| next.id != session)
    });
    assert!(after.is_over(), "{after:?}, and the next run: {next:?}");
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
    // `FROM` leaves out the pairs before this one.
    let from = std::env::var("FROM").ok();
    let from: usize = from.and_then(|from| from.parse().ok()).unwrap_or(0);
    for (number, first) in points.iter().enumerate() {
        for (place, second) in points.iter().enumerate() {
            if number * points.len() + place < from {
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
            let mut waited = 0;
            let died = loop {
                std::thread::sleep(Duration::from_millis(50));
                waited += 1;
                if !alive(jobs.machine.pid()) {
                    break true;
                }
                if waited > 60 {
                    break false;
                }
            };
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

fn alive(pid: i32) -> bool {
    let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let state = state.rsplit(')').next().unwrap_or_default().trim_start();
    !(state.is_empty() || state.starts_with('Z'))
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
                let text = format!("say more {round}");
                said.insert(text.clone());
                Some(Request::Say {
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
                    .rfind(|entry| matches!(entry.item, essorun_core::api::Item::Question { .. }));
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
            // The session agrees with its run.
            if let Some(session) = &run.session {
                let state = jobs.machine.info(session).state;
                let active = matches!(
                    state,
                    SessionState::Preparing | SessionState::Waiting | SessionState::Working
                );
                assert!(!active || !is_quiet(run), "{state:?} {run:?}");
            }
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
