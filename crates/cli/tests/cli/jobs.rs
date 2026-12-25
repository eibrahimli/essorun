//! Jobs on the command line, from adding one to removing it.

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

/// When a job is removed, its run goes on, and the user hears how to stop it.
#[test]
fn removing_a_job_does_not_stop_its_run() {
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
    let cancel = removed.split("essorun cancel ").nth(1).unwrap().trim();
    machine.essorun(&["cancel", cancel]).good();
    let open = machine.settled(cancel);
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
