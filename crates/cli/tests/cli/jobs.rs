//! Jobs on the command line, from adding one to removing it.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use essorun_core::id::Id;
use serde_json::{Value, json};

use crate::machine::{Machine, Said, eventually};

const NIGHTLY: [&str; 9] = [
    "schedule",
    "--project",
    "my-app",
    "--agent",
    "codex",
    "--name",
    "nightly",
    "--days",
    "mon-fri",
];

/// The user lives in Berlin.
fn at_home(machine: &Machine, args: &[&str]) -> Said {
    let mut command = machine.command(args);
    let output = command.env("TZ", "Europe/Berlin").output().unwrap();
    Said {
        worked: output.status.success(),
        out: String::from_utf8(output.stdout).unwrap(),
        error: String::from_utf8(output.stderr).unwrap(),
    }
}

/// Waits until the last run of the job says this.
fn runs_until(machine: &Machine, job: &str, word: &str) -> String {
    eventually(word, || {
        let runs = machine.essorun(&["runs", job]).good();
        runs.lines().next()?.contains(word).then_some(runs)
    })
}

#[test]
fn a_job_from_the_first_day_to_the_last() {
    let machine = Machine::running();
    let nothing = machine.essorun(&["jobs"]).good();
    assert!(nothing.contains("essorun schedule --project"), "{nothing}");

    let task = "write new hello\nsay It is done";
    let new = [&NIGHTLY[..], &["--time", "07:15", task]].concat();
    let added = at_home(&machine, &new).good();
    assert!(
        added.starts_with("The job \"nightly\" is added. It runs next on ")
            && added.contains(" 07:15 (Europe/Berlin)."),
        "{added}"
    );
    let again = at_home(&machine, &new).bad();
    assert!(again.contains("--name"), "{again}");

    let jobs = machine.essorun(&["jobs"]).good();
    let lines: Vec<&str> = jobs.lines().collect();
    assert_eq!(lines[0], "nightly");
    assert!(lines[1].starts_with("  Next: ") && lines[1].ends_with(" 07:15"));
    assert_eq!(
        lines[2..],
        [
            "  Last: it did not run yet",
            "  When: Mon, Tue, Wed, Thu, Fri at 07:15 (Europe/Berlin)",
            "  Does: codex in my-app, no check, commit",
            "  Mode: Ask for approval",
            "  Task: write new hello…",
        ]
    );
    let runs = machine.essorun(&["runs", "nightly"]).good();
    assert_eq!(runs, "The job \"nightly\" did not run yet.\n");

    let started = machine.essorun(&["job", "run", "nightly"]).good();
    let run = started.trim_end().rsplit(' ').next().unwrap();
    assert!(started.contains("has started"), "{started}");
    let runs = runs_until(&machine, "nightly", "finished");
    let lines: Vec<&str> = runs.lines().collect();
    assert!(
        lines[0].starts_with(run) && lines[0].ends_with("  finished, not checked, by hand"),
        "{runs}"
    );
    assert!(lines[1].starts_with("        branch essorun/nightly/2"));
    assert_eq!(lines.len(), 2, "{runs}");
    // Its session is like every other one.
    let open = machine.settled(run);
    assert!(open.contains("It is done"), "{open}");
    assert!(
        open.contains("The work is committed on the branch"),
        "{open}"
    );
    assert!(machine.essorun(&["list"]).good().contains("nightly: write"));

    let retry = machine.essorun(&["job", "retry", "nightly"]).bad();
    assert!(retry.contains("last step of a failed run"), "{retry}");

    let paused = machine.essorun(&["job", "pause", "nightly"]).good();
    assert!(paused.contains("essorun job resume nightly"), "{paused}");
    let jobs = machine.essorun(&["jobs"]).good();
    assert!(jobs.contains("  Next: paused\n"), "{jobs}");
    let resumed = machine.essorun(&["job", "resume", "nightly"]).good();
    assert!(resumed.contains("goes on. It runs next on "), "{resumed}");

    let removed = machine.essorun(&["job", "remove", "nightly"]).good();
    assert!(removed.contains("never runs again"), "{removed}");
    assert!(removed.contains("sessions and branches of its runs stay"));
    let gone = machine.essorun(&["runs", "nightly"]).bad();
    assert!(gone.contains("no job with the name \"nightly\""), "{gone}");
    assert!(machine.essorun(&["list"]).good().contains(run));
}

#[test]
fn removing_a_job_stops_its_run() {
    let machine = Machine::running();
    let new = [&NIGHTLY[..], &["--time", "07:15", "wait 60000"]].concat();
    at_home(&machine, &new).good();
    machine.essorun(&["job", "run", "nightly"]).good();
    runs_until(&machine, "nightly", "working");
    // It says so already while the agent starts.
    eventually("the agent has its task", || {
        (machine.messages().len() == 1).then_some(())
    });
    let busy = machine.essorun(&["job", "run", "nightly"]).bad();
    assert!(busy.contains("still busy"), "{busy}");
    let removed = machine.essorun(&["job", "remove", "nightly"]).good();
    assert!(removed.contains("was stopped"), "{removed}");
    assert!(!removed.contains("[y/N]"), "{removed}");
    let run = removed
        .split("The run ")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let open = machine.settled(run);
    assert!(open.contains("You stopped the agent"), "{open}");
}

#[test]
fn every_kind_of_schedule_can_be_chosen() {
    let machine = Machine::running();
    let add = |when: &[&str], task: &str| {
        let new = ["schedule", "--project", "my-app", "--agent", "codex"];
        at_home(&machine, &[&new[..], when, &[task]].concat())
    };
    add(&["--daily", "--time", "02:30"], "Say one thing").good();
    add(&["--every", "6h", "--zone", "Asia/Tokyo"], "Say two").good();
    add(
        &[
            "--once",
            "2099-12-24",
            "--time",
            "07:15",
            "--set",
            "model=small",
        ],
        "Say three",
    )
    .good();
    let jobs = machine.essorun(&["jobs"]).good();
    for part in [
        "say-one-thing\n",
        "  When: every day at 02:30 (Europe/Berlin)\n",
        "say-two\n",
        "  When: every 6 hours (Asia/Tokyo)\n",
        "say-three\n",
        "  Next: Thu 2099-12-24 07:15\n",
        "  When: once on 2099-12-24 at 07:15 (Europe/Berlin)\n",
    ] {
        assert!(jobs.contains(part), "{part} is not in {jobs}");
    }

    for (when, expected) in [
        (&["--time", "07:15"][..], "--daily"),
        (&["--daily"], "--time"),
        (&["--daily", "--every", "6h"], "cannot be used"),
        (&["--daily", "--time", "7"], "07:15"),
        (&["--days", "monday", "--time", "07:15"], "mon-fri"),
        (&["--every", "6 days"], "--every 6h"),
        (&["--every", "30h"], "between 1 and 24"),
        (&["--once", "2020-01-01", "--time", "07:15"], "already over"),
        (&["--daily", "--time", "07:15", "--zone", "Moon"], "Moon"),
        (&["--daily", "--time", "07:15", "--check"], "check command"),
        (
            &["--daily", "--time", "07:15", "--pull-request"],
            "no remote",
        ),
    ] {
        let error = add(when, "say no").bad();
        assert!(error.contains(expected), "{when:?}: {error}");
    }
}

/// Asks the daemon for something that has no command.
fn ask(machine: &Machine, request: &Value) -> Value {
    let socket = machine.folder().join("private/daemon.sock");
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.write_all(format!("{request}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// A run waits for the user since yesterday, so the one of today is skipped. The
/// list of jobs shows the one that needs somebody.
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

/// Adds a job, starts it, and waits until its agent has the task. Then Git cannot
/// make a commit any more. Returns the short name of the run.
fn run_without_a_commit(machine: &Machine, job: &str, before: usize) -> String {
    let new = [
        "schedule",
        "--project",
        "my-app",
        "--agent",
        "codex",
        "--name",
        job,
        "--daily",
        "--time",
        "07:15",
        "write new x\nwait 1000",
    ];
    at_home(machine, &new).good();
    let started = machine.essorun(&["job", "run", job]).good();
    let run = started.trim_end().rsplit(' ').next().unwrap().to_owned();
    eventually("the agent has its task", || {
        (machine.messages().len() > before).then_some(())
    });
    commits_work(machine, false);
    run
}

fn commits_work(machine: &Machine, work: bool) {
    // Git cannot commit without a name. An explicit empty value
    // also overrides any identity in the configuration outside this sample.
    let git = Command::new("git")
        .args(["config", "user.name", if work { "Test" } else { "" }])
        .current_dir(machine.home().join("my-app"))
        .status();
    assert!(git.unwrap().success());
}

/// The history of a run says how its last step can be tried again. This must also
/// work when its job is gone.
#[test]
fn the_last_step_can_be_tried_again_after_the_job_is_removed() {
    let machine = Machine::running();
    let run = run_without_a_commit(&machine, "nightly", 0);
    let open = machine.settled(&run);
    let removed = machine.essorun(&["job", "remove", "nightly"]).good();
    assert!(removed.contains("sessions and branches"), "{removed}");
    let retry = format!("essorun job retry {run}");
    assert!(open.contains(&retry), "{open}");

    commits_work(&machine, true);
    let nothing = machine.essorun(&["job", "retry", "zzz"]).bad();
    assert!(nothing.contains("no job and no run"), "{nothing}");
    let command: Vec<&str> = retry.split(' ').skip(1).collect();
    let retry = machine.essorun(&command).good();
    assert!(retry.contains("tries it again"), "{retry}");
    assert!(
        retry.contains("Any check uses the project's check command saved for this retry."),
        "{retry}"
    );
    let open = machine.settled(&run);
    assert!(
        open.contains("The work is committed on the branch"),
        "{open}"
    );
}

#[test]
fn retry_can_check_a_failed_runs_saved_commit() {
    let machine = Machine::running();
    let set_check = |check| {
        machine
            .essorun(&["project", "change", "my-app", "--check", check])
            .good();
    };
    set_check("false");
    let new = [&NIGHTLY[..], &["--time", "07:15", "--check", "write new x"]].concat();
    at_home(&machine, &new).good();
    machine.essorun(&["job", "run", "nightly"]).good();
    runs_until(&machine, "nightly", "failed");
    set_check("true");
    let retried = machine.essorun(&["job", "retry", "nightly"]).good();
    assert!(
        retried.contains("retries the check of its saved commit"),
        "{retried}"
    );
    runs_until(&machine, "nightly", "finished");
    assert_eq!(machine.messages().len(), 3);
}

#[test]
fn retry_with_a_run_option_requires_the_named_job() {
    let machine = Machine::running();
    let run = run_without_a_commit(&machine, "nightly", 0);
    machine.settled(&run);
    commits_work(&machine, true);

    let reply = machine.essorun(&["job", "retry", "typo", "--run", &run]);
    assert!(!reply.worked, "{}", reply.out);
    assert!(reply.error.contains("typo"), "{}", reply.error);
}

/// When the letters fit several runs, nobody knows which one is meant.
#[test]
fn letters_that_fit_several_runs_do_nothing() {
    let machine = Machine::running();
    // Of 17 runs, two begin with the same letter. We need only runs that failed.
    let mut runs: Vec<String> = Vec::new();
    let same = loop {
        let job = format!("job-{}", runs.len());
        commits_work(&machine, true);
        let run = run_without_a_commit(&machine, &job, runs.len());
        machine.settled(&run);
        let same = runs.iter().any(|other| other[..1] == run[..1]);
        runs.push(run.clone());
        if same {
            break run[..1].to_owned();
        }
    };
    commits_work(&machine, true);
    let states = || {
        let all = (0..runs.len()).map(|job| machine.essorun(&["runs", &format!("job-{job}")]));
        all.map(Said::good).collect::<String>()
    };
    let before = states();
    let several = machine.essorun(&["job", "retry", &same]).bad();
    assert!(several.contains("Write more letters"), "{several}");
    assert_eq!(states(), before);
    assert!(!before.contains("finished"), "{before}");
}

#[test]
fn removing_a_job_asks_only_people_and_defaults_to_keeping_the_work() {
    use std::{fs::File, io::Read, os::unix::net::UnixListener, process::Stdio};

    for (json_mode, answers, delete, prompts, anyway, unverified, finishing, pending) in [
        (false, "\n\n", false, 0, false, false, false, false),
        (false, "y\ny\n\n", true, 1, false, false, false, false),
        (false, "y\ny\ny\n", true, 1, false, false, false, false),
        (false, "y\ny\ny\ny\n", true, 2, false, false, false, false),
        (false, "", false, 0, true, false, false, false),
        (false, "", true, 0, true, false, false, false),
        (true, "", false, 0, false, false, false, false),
        (false, "\n", false, 0, false, true, false, false),
        (false, "y\n", true, 0, false, true, false, false),
        (false, "", false, 0, false, false, true, false),
        (false, "", false, 0, false, false, false, true),
    ] {
        let confirm = answers.ends_with("y\n");
        let machine = Machine::new();
        let private = machine.folder().join("private");
        std::fs::create_dir_all(&private).unwrap();
        let listener = UnixListener::bind(private.join("daemon.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let id = Id::random();
        let session = id.clone();
        let server = std::thread::spawn(move || {
            let talk = |request: Value, reply: Value| {
                let mut stream = eventually("the CLI connects", || listener.accept().ok()).0;
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), request);
                stream.write_all(format!("{reply}\n").as_bytes()).unwrap();
            };
            let job = Id::random();
            talk(
                json!("jobs"),
                json!({"jobs": [{
                    "job": {
                        "id": job, "name": "nightly", "project": "my-app", "agent": "codex",
                        "message": "Do work", "result": "pull-request", "check": false,
                        "schedule": {"repeat": {"hours": {"every": 1, "start": 0}}, "zone": "Europe/Berlin"}
                    },
                    "paused": false, "next": null, "last_runs": []
                }]}),
            );
            if !json_mode && !anyway {
                talk(
                    json!({"runs": {"job": job, "before": null, "most": 200}}),
                    json!({"runs": [if finishing || pending { json!({
                        "id": id, "job": job, "created": 0, "ended": 1, "state": "finished"
                    }) } else { json!({
                        "id": id, "job": job, "created": 0, "ended": 1, "state": "finished",
                        "session": id, "branch": "essorun/nightly/one", "pushed": !unverified
                    }) }]}),
                );
                talk(
                    json!({"runs": {"job": job, "before": id, "most": 200}}),
                    json!({"runs": []}),
                );
            }
            let request = |agreed: &[&str]| {
                json!({"remove-job": {
                    "job": job, "delete-here": delete, "delete-pushed": delete && !unverified, "anyway": anyway,
                    "agreed": agreed,
                }})
            };
            let mut removed = json!({"job-removed": {
                "stopped": null,
                "deleted-here": usize::from(delete || finishing),
                "kept-here": usize::from(!delete && !finishing && !pending),
                "kept-agent-copy": if delete { vec![&id] } else { vec![] },
                "deleted-pushed": [], "kept-pushed": [],
                "unverified-pushed": if unverified { vec![json!({
                    "run": id, "branch": "essorun/nightly/one",
                    "pull-request": "https://github.com/ada/my-app/pull/1",
                })] } else { vec![] },
            }});
            if pending {
                removed["job-removed"]["pending-here"] = json!([{
                    "session": id, "folder": "/workspaces/old session", "reason": "Permission denied"
                }]);
            }
            let warnings = [
                "The branch has work that is not merged yet.",
                "Deleting another branch on GitHub will close its pull request.",
            ];
            for count in 0..prompts {
                talk(
                    request(&warnings[..count]),
                    json!({
                        "problem": {"job-removal-warning": {"warnings": &warnings[..=count]}}
                    }),
                );
            }
            if prompts == 0 || confirm {
                talk(request(&warnings[..prompts]), removed);
            }
        });

        let pty = nix::pty::openpty(None, None).unwrap();
        let (mut master, mut slave) = (File::from(pty.master), File::from(pty.slave));
        let mut args = vec!["job", "remove", "nightly"];
        if json_mode {
            args.push("--json");
        }
        if anyway {
            args.push("--anyway");
            if delete {
                args.extend(["--delete-here", "--delete-on-github"]);
            }
        }
        let child = machine
            .command(&args)
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        master.write_all(answers.as_bytes()).unwrap();
        // A Mac forgets what nobody has read when the terminal closes. So it stays
        // open here, and a last word says that everything was read.
        let screen = std::thread::spawn(move || {
            let mut shown = Vec::new();
            let mut part = [0; 1024];
            while !shown.ends_with(b"THE END") {
                let size = master.read(&mut part).unwrap();
                assert_ne!(size, 0, "{}", String::from_utf8_lossy(&shown));
                shown.extend_from_slice(&part[..size]);
            }
            String::from_utf8(shown).unwrap()
        });
        let result = child.wait_with_output().unwrap();
        slave.write_all(b"THE END").unwrap();
        let shown = screen.join().unwrap();
        server.join().unwrap();
        assert_eq!(result.status.success(), prompts == 0 || confirm);
        if json_mode {
            assert!(
                shown.contains("job-removed") && !shown.contains("[y/N]"),
                "{shown}"
            );
        } else if anyway || finishing || pending {
            assert!(!shown.contains("[y/N]"), "{shown}");
        } else {
            assert!(shown.contains("branches on this machine? [y/N]"), "{shown}");
            assert_eq!(
                shown.contains("pushed to GitHub for this job? [y/N]"),
                !unverified,
                "{shown}"
            );
            assert_eq!(
                shown.matches("Remove it anyway? [y/N]").count(),
                prompts,
                "{shown}"
            );
            if prompts == 2 {
                assert!(shown.contains("will close its pull request"), "{shown}");
            }
            if delete && !confirm {
                assert!(String::from_utf8_lossy(&result.stderr).contains("The job stays."));
            }
        }
        if delete && (confirm || anyway) {
            assert!(shown.contains("The agent's copy of session"), "{shown}");
        }
        if finishing {
            assert!(shown.contains("One session was deleted here"), "{shown}");
            assert!(
                !shown.contains("The sessions and branches of its runs stay."),
                "{shown}"
            );
        }
        if pending {
            let words = format!(
                "Session {} could not be deleted completely. Its workspace path is \
                 /workspaces/old session. Essorun tries again when it starts the next time.",
                session.short()
            );
            assert!(shown.contains(&words), "{shown}");
            assert!(
                !shown.contains("The sessions and branches of its runs stay."),
                "{shown}"
            );
            assert!(!shown.contains("session was kept"), "{shown}");
        }
        if unverified {
            assert!(
                shown.contains("essorun/nightly/one") && shown.contains("may still be on GitHub"),
                "{shown}"
            );
            assert!(shown.contains("could not verify"), "{shown}");
            assert!(
                shown.contains("https://github.com/ada/my-app/pull/1"),
                "{shown}"
            );
        }
    }
}
