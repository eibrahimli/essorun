//! A disk that is really full.

use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

use essorun_core::api::{Reply, Request, RunState, SessionState};
use serde_json::json;

use crate::{
    jobs::{DAY, Jobs, job, reason},
    machine::{Machine, eventually},
};

/// Runs the tests below once more, in a small `/tmp` of their own.
#[test]
fn a_full_disk() {
    let output = std::process::Command::new("bwrap")
        .args([
            "--dev-bind",
            "/",
            "/",
            "--size",
            "40000000",
            "--tmpfs",
            "/tmp",
        ])
        .arg(std::env::current_exe().unwrap())
        .args([
            "full_disk::",
            "--ignored",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .output();
    let Ok(output) = output else {
        eprintln!("NOT TESTED HERE: there is no bubblewrap");
        return;
    };
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    if !text.contains("running ") {
        eprintln!("NOT TESTED HERE: bubblewrap does not work: {text}");
        return;
    }
    assert!(output.status.success(), "{text}");
    assert!(text.contains("6 passed"), "{text}");
}

/// False when this is the normal disk. Then nothing is filled.
fn is_small() -> bool {
    let output = std::process::Command::new("df")
        .args(["-k", "/tmp"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let size = text
        .lines()
        .nth(1)
        .and_then(|line| line.split_whitespace().nth(1)?.parse().ok());
    size.is_some_and(|size: u64| size < 100_000)
}

fn fill(machine: &Machine) -> std::path::PathBuf {
    let path = machine.home().join("fill");
    let mut file = File::create(&path).unwrap();
    for size in [64 * 1024, 4096, 512, 1] {
        while file.write_all(&vec![1; size]).is_ok() {}
    }
    path
}

/// `None` when there is no answer in time.
fn ask_for(machine: &Machine, request: &Request, longest: Duration) -> Option<Reply> {
    let mut stream = UnixStream::connect(machine.folder().join("private/daemon.sock")).ok()?;
    stream.set_read_timeout(Some(longest)).unwrap();
    let line = serde_json::to_string(request).unwrap() + "\n";
    stream.write_all(line.as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

#[test]
#[ignore = "the first test starts this with a small disk"]
fn a_full_disk_loses_nothing_and_the_user_can_still_stop() {
    if !is_small() {
        return;
    }
    let mut machine = Machine::with_real_workspaces(false);
    machine.start();
    machine.add_project();
    let works = machine.start_session("say begin\nwait 1500\nsay the end of the work");
    let other = machine.start_session("say hello");
    let long = machine.start_session("say begin\nwait 4000\nsay more\nwait 60000");
    machine.wait_for(&other, SessionState::Ready);
    machine.wait_for_word(&works, "text: begin");
    machine.wait_for_word(&long, "text: begin");
    let filled = fill(&machine);
    let began = Instant::now();
    let said = machine.try_to_say(&other, "say too much");
    eprintln!("a new message, after {:?}: {said:?}", began.elapsed());
    std::thread::sleep(Duration::from_secs(5));
    eprintln!("the state after the work: {:?}", machine.info(&works).state);
    let status = ask_for(&machine, &Request::Status, Duration::from_secs(10));
    eprintln!("status: {status:?}");
    let cancel = Request::Cancel {
        session: long.clone(),
    };
    let began = Instant::now();
    let stopped = ask_for(&machine, &cancel, Duration::from_secs(15));
    eprintln!(
        "cancel with a full disk, after {:?}: {stopped:?}",
        began.elapsed()
    );

    // It dies now, and the disk is still full.
    machine.kill();
    machine.spawn();
    std::thread::sleep(Duration::from_secs(2));
    eprintln!("the log:\n{}", machine.log());
    std::fs::remove_file(filled).unwrap();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| machine.kill()));
    machine.start();
    for id in [&works, &long, &other] {
        let state = eventually("it rests", || {
            let state = machine.info(id).state;
            (!matches!(state, SessionState::Working | SessionState::Preparing)).then_some(state)
        });
        eprintln!("{state:?}: {:#?}", machine.story(id));
    }
    eprintln!("{:?}", machine.messages());
    assert_eq!(machine.messages().len(), 3);
    assert_eq!(stopped, Some(Reply::Done), "the user cannot stop the agent");
}

/// Without a kill, everything is there when the disk has space again.
#[test]
#[ignore = "the first test starts this with a small disk"]
fn work_is_saved_when_the_disk_has_space_again() {
    if !is_small() {
        return;
    }
    let mut machine = Machine::with_real_workspaces(false);
    machine.start();
    machine.add_project();
    let works = machine.start_session("say begin\nwait 1500\nsay the end of the work");
    machine.wait_for_word(&works, "text: begin");
    let filled = fill(&machine);
    std::thread::sleep(Duration::from_secs(4));
    let state = machine.info(&works).state;
    std::fs::remove_file(filled).unwrap();
    machine.wait_for(&works, SessionState::Ready);
    let story = machine.story(&works).join("\n");
    eprintln!("{state:?} with a full disk\n{story}");
    assert!(story.contains("the end of the work"));
    assert_eq!(machine.messages().len(), 1);
}

/// The end of the work cannot be saved at first. Then nothing is committed, and
/// after that everything once.
#[test]
#[ignore = "the first test starts this with a small disk"]
fn a_run_goes_on_when_the_disk_has_space_again() {
    if !is_small() {
        return;
    }
    // This small disk is always "almost full", so a run would never start.
    let jobs = Jobs::on(
        Machine::with_real_workspaces(false),
        None,
        json!({ "disk": 0 }),
    );
    let job = job("say begin\nwrite new x\nwait 1500\nsay the end");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Working);
    let session = run.session.unwrap();
    jobs.machine.wait_for_word(&session, "text: begin");
    let filled = fill(&jobs.machine);
    std::thread::sleep(Duration::from_secs(4));
    let run = jobs.last_run(&job).unwrap();
    assert_eq!((run.state, run.commit), (RunState::Working, None));
    std::fs::remove_file(filled).unwrap();
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(jobs.files(&run), ["new"]);
    assert_eq!(jobs.machine.messages().len(), 1);
}

/// The agent is ended in any case. The session itself cannot be deleted now, and
/// the user is told why.
#[test]
#[ignore = "the first test starts this with a small disk"]
fn a_delete_ends_the_agent_even_when_nothing_can_be_saved() {
    if !is_small() {
        return;
    }
    let mut machine = Machine::with_real_workspaces(false);
    machine.start();
    machine.add_project();
    let id = machine.start_session("say begin\nwait 1000\nsay more\nwait 60000");
    machine.wait_for_word(&id, "text: begin");
    let filled = fill(&machine);
    std::thread::sleep(Duration::from_secs(2));
    let delete = Request::Delete {
        session: id.clone(),
        anyway: true,
    };
    let reply = ask_for(&machine, &delete, Duration::from_secs(15));
    let Some(Reply::Problem(problem)) = reply else {
        panic!("{reply:?}")
    };
    assert!(problem.to_string().contains("disk is full"), "{problem}");
    assert!(machine.programs().is_empty(), "the agent still works");
    std::fs::remove_file(filled).unwrap();
    machine.wait_for(&id, SessionState::Interrupted);
    assert!(machine.story(&id).join("\n").contains("text: beginmore"));
    assert_eq!(machine.ask(delete), Reply::Done);
}

/// The user wants to make space and deletes a session while its check runs. The disk
/// is so full that this cannot be saved.
#[test]
#[ignore = "the first test starts this with a small disk"]
fn a_delete_that_fails_does_not_block_the_job() {
    if !is_small() {
        return;
    }
    let limits = json!({ "disk": 0 });
    let machine = Machine::with_real_workspaces(false);
    let jobs = Jobs::on(machine, Some("touch began; sleep 60"), limits);
    let mut job = job("write new x");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Checking);
    let session = run.session.unwrap();
    // Before the check begins, Essorun still has to save what the agent changed.
    let began = jobs.machine.info(&session).workspace.join("began");
    eventually("the check runs", || began.exists().then_some(()));
    let filled = fill(&jobs.machine);
    let refused = jobs.machine.ask(Request::Delete {
        session: session.clone(),
        anyway: true,
    });
    assert!(matches!(refused, Reply::Problem(_)), "the disk is not full");
    std::fs::remove_file(filled).unwrap();
    // The check has ended with it, and the user can let it run again.
    let run = jobs.wait_for(&job, RunState::Interrupted);
    assert!(reason(&run).contains("could not be saved"), "{run:?}");
    let story = jobs.machine.story(&session).join("\n");
    assert!(story.contains("essorun continue"), "{story}");
    jobs.set_clock(DAY + 15);
    eventually("the next run works", || {
        let next = jobs.last_run(&job)?;
        (next.id != session && next.state != RunState::Skipped).then_some(())
    });
    jobs.go_on(&session);
    eventually("the check runs again", || {
        let mut runs = jobs.info(&job).last_runs.into_iter();
        let first = runs.find(|run| run.id == session)?;
        (first.state == RunState::Checking).then_some(())
    });
}

#[test]
#[ignore = "the first test starts this with a small disk"]
fn removal_answers_when_a_concurrent_delete_cannot_be_saved() {
    if !is_small() {
        return;
    }
    let mut machine = Machine::with_real_workspaces(false);
    let saw_cancel = machine.home().join("saw-cancel");
    // Let the agent keep working after the removal has sent its cancel. This
    // leaves time for a delete to reach the same turn.
    machine.set_agent_behind(&format!(
        r#"while IFS= read -r line; do
               case "$line" in *'"session/cancel"'*) touch "{}" ;;
                   *) printf '%s\n' "$line" ;;
               esac
           done | "$@""#,
        saw_cancel.display()
    ));
    let jobs = Jobs::on(machine, None, json!({ "disk": 0, "cancel": 30000 }));
    let job = job("say begin\nwait 60000");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    jobs.machine.wait_for_word(&session, "text: begin");
    std::thread::scope(|scope| {
        let removal = scope.spawn(|| {
            ask_for(
                &jobs.machine,
                &Request::RemoveJob {
                    job: job.id.clone(),
                    delete_here: false,
                    delete_pushed: false,
                    anyway: false,
                    agreed: vec![],
                },
                Duration::from_secs(8),
            )
        });
        eventually("the agent saw the removal's cancel", || {
            saw_cancel.exists().then_some(())
        });
        let filled = fill(&jobs.machine);
        let refused = jobs.machine.ask(Request::Delete {
            session: session.clone(),
            anyway: true,
        });
        let answer = removal.join().unwrap();
        std::fs::remove_file(filled).unwrap();
        assert!(
            matches!(refused, Reply::Problem(problem) if problem.to_string().contains("disk is full"))
        );
        assert!(
            matches!(
                answer,
                Some(Reply::Problem(
                    essorun_core::api::Problem::JobRemovalIncomplete { .. }
                ))
            ),
            "{answer:?}"
        );
    });
    jobs.wait_for(&job, RunState::Interrupted);
    assert!(jobs.pause(&job, true).paused);
}
