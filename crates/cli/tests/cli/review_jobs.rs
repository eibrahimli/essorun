//! Faults of the commands for jobs that a review found. A test with "FAULT" in its
//! comment fails until the fault is repaired.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use essorun_core::id::Id;
use serde_json::{Value, json};

use crate::machine::{Machine, eventually};

fn ask(machine: &Machine, request: &Value) -> Value {
    let socket = machine.folder().join("private/daemon.sock");
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.write_all(format!("{request}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// A run waits for the user since yesterday, so the one of today is skipped.
///
/// FAULT: the list of jobs shows only the skipped one, without a reason. Nothing
/// says that somebody has to answer.
#[test]
fn the_list_of_jobs_says_that_a_run_needs_the_user() {
    let machine = Machine::running();
    let soon = SystemTime::now() + Duration::from_secs(4);
    let soon = soon.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let job = json!({ "add-job": {
        "id": Id::random(), "name": "nightly", "project": "my-app", "agent": "codex",
        "message": "ask Delete everything", "result": "commit", "check": false,
        "schedule": { "repeat": { "hours": { "every": 1, "start": soon } }, "zone": "Europe/Berlin" },
    }});
    let added = ask(&machine, &job);
    assert!(added.get("job").is_some(), "{added}");
    machine.essorun(&["job", "run", "nightly"]).good();
    let runs = |word: &str| {
        eventually(word, || {
            let runs = machine.essorun(&["runs", "nightly"]).good();
            runs.contains(word).then_some(runs)
        })
    };
    runs("needs you");
    let all = runs("skipped");
    assert!(all.contains("needs you"), "{all}");
    let jobs = machine.essorun(&["jobs"]).good();
    assert!(jobs.contains("needs you"), "{jobs}");
}

/// The job is removed while its run works, and then the last step fails. The history
/// says "You can try this step again".
///
/// FAULT: `essorun job retry` needs the job, so there is no way to do it.
#[test]
fn the_last_step_can_be_tried_again_after_the_job_is_removed() {
    let machine = Machine::running();
    let project = machine.home().join("my-app");
    let git = |args: &[&str]| {
        let git = Command::new("git")
            .args(args)
            .current_dir(&project)
            .status();
        assert!(git.unwrap().success());
    };
    let new = [
        "schedule",
        "--project",
        "my-app",
        "--agent",
        "codex",
        "--name",
        "nightly",
        "--daily",
        "--time",
        "07:15",
        "--zone",
        "Europe/Berlin",
        "write new x\nwait 1000",
    ];
    machine.essorun(&new).good();
    let started = machine.essorun(&["job", "run", "nightly"]).good();
    let run = started.trim_end().rsplit(' ').next().unwrap();
    eventually("the agent has its task", || {
        (machine.messages().len() == 1).then_some(())
    });
    // Git cannot make a commit now.
    git(&["config", "commit.gpgSign", "true"]);
    git(&["config", "gpg.program", "/bin/false"]);
    let removed = machine.essorun(&["job", "remove", "nightly"]).good();
    assert!(removed.contains("goes on to its end"), "{removed}");
    let open = machine.settled(run);
    assert!(open.contains("You can try this step again"), "{open}");
    git(&["config", "commit.gpgSign", "false"]);
    let retry = machine.essorun(&["job", "retry", "nightly", "--run", run]);
    assert!(retry.worked, "{}", retry.error);
}
