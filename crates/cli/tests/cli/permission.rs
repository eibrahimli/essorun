//! The permission mode of sessions and jobs on the command line.

use crate::{
    computer::Terminal,
    machine::{Machine, Said},
};

const NIGHTLY: [&str; 10] = [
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
];

fn with(first: &[&str], rest: &[&str]) -> Vec<String> {
    let all = [first, rest].concat();
    all.into_iter().map(Into::into).collect()
}

fn run(machine: &Machine, args: &[String]) -> Said {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    machine.essorun(&args)
}

#[test]
fn the_mode_of_a_session_is_chosen_changed_and_shown() {
    let machine = Machine::running();
    let start = ["start", "--project", "my-app", "--agent"];
    let new = with(
        &start,
        &["claude-code", "--permission", "approve-for-me", "say hi"],
    );
    let said = run(&machine, &new);
    assert!(!said.error.contains("Full access"), "{}", said.error);
    said.good();
    let session = machine.json(&["list"])["sessions"][0].clone();
    assert_eq!(session["permission"], "approve-for-me");
    let id = session["id"].as_str().unwrap();
    let open = machine.settled(id);
    assert!(open.contains("Mode:      Approve for me\n"), "{open}");
    let list = machine.essorun(&["list"]).good();
    assert!(list.contains("Approve for me"), "{list}");

    let changed = machine.essorun(&["permission", &id[..6], "full-access"]);
    assert!(
        changed
            .error
            .contains("With Full access, the agent never asks"),
        "{}",
        changed.error
    );
    assert!(changed.good().contains("\u{1f513} Full access"));
    let list = machine.essorun(&["list"]).good();
    assert!(list.contains("\u{1f513} Full access"), "{list}");
    let open = machine.settled(id);
    assert!(
        open.contains("The permission mode is now \"Full access\""),
        "{open}"
    );
    let reply = machine.json(&["permission", id, "ask"]);
    assert_eq!(reply["session"]["permission"], "ask");

    let wrong = run(
        &machine,
        &with(&start, &["codex", "--permission", "accept-edits", "say hi"]),
    );
    let error = wrong.bad();
    assert!(error.contains("Codex does not offer"), "{error}");
    let error = run(
        &machine,
        &with(&start, &["codex", "--set", "mode=full-access", "say hi"]),
    );
    let error = error.bad();
    assert!(error.contains("--permission"), "{error}");
    let error = machine.essorun(&["permission", id, "yolo"]).bad();
    assert!(error.contains("full-access"), "{error}");
}

#[test]
fn a_job_with_full_access_is_only_saved_on_purpose() {
    let machine = Machine::running();
    let full = with(&NIGHTLY, &["--permission", "full-access", "say hi"]);
    let error = run(&machine, &full).bad();
    assert!(
        error.contains("while nobody is watching") && error.contains("--anyway"),
        "{error}"
    );
    let error = run(&machine, &[vec!["--json".into()], full.clone()].concat()).bad();
    assert!(error.contains("--anyway"), "{error}");
    assert!(
        machine
            .essorun(&["jobs"])
            .good()
            .contains("There are no jobs")
    );

    let on_purpose = with(
        &NIGHTLY,
        &["--permission", "full-access", "--anyway", "say hi"],
    );
    let said = run(&machine, &on_purpose);
    assert!(said.error.contains("while nobody is watching"));
    said.good();
    let jobs = machine.essorun(&["jobs"]).good();
    assert!(jobs.contains("  Mode: \u{1f513} Full access\n"), "{jobs}");

    let change = ["job", "change", "nightly", "--permission"];
    let less = run(&machine, &with(&change, &["approve-for-me"])).good();
    assert!(less.contains("Approve for me"), "{less}");
    run(&machine, &with(&change, &["full-access"])).bad();
    let jobs = machine.essorun(&["jobs"]).good();
    assert!(jobs.contains("  Mode: Approve for me\n"), "{jobs}");
    run(&machine, &with(&change, &["full-access", "--anyway"])).good();
    let jobs = machine.json(&["jobs"]);
    assert_eq!(jobs["jobs"][0]["job"]["permission"], "full-access");
    assert_eq!(jobs["jobs"][0]["job"]["message"], "say hi");
}

/// Without a clear Yes, nothing is saved.
#[test]
fn a_person_is_asked_before_a_job_gets_full_access() {
    let machine = Machine::running();
    let full = with(&NIGHTLY, &["--permission", "full-access", "say hi"]);
    let full: Vec<&str> = full.iter().map(String::as_str).collect();
    for (answer, yes) in [("", false), ("n", false), ("y", true)] {
        let mut tool = Terminal::run(&machine, &full);
        let before = tool.through("Save the job with Full access? [y/N] ");
        assert!(before.contains("while nobody is watching"), "{before}");
        tool.send(answer);
        tool.finished(yes);
        let jobs = machine.essorun(&["jobs"]).good();
        assert_eq!(jobs.contains("nightly"), yes, "{answer}: {jobs}");
    }
}

/// Somebody who knows the word YOLO finds the mode.
#[test]
fn the_help_and_the_list_of_agents_say_the_modes() {
    let machine = Machine::running();
    for command in [
        &["start"][..],
        &["schedule"],
        &["permission"],
        &["job", "change"],
    ] {
        let help = machine.essorun(&[command, &["--help"]].concat()).good();
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(help.matches("YOLO").count(), 1, "{help}");
        assert!(
            help.contains("ask, accept-edits, approve-for-me, full-access"),
            "{help}"
        );
    }
    let agents = machine.essorun(&["agents"]).good();
    for line in [
        "  --permission ask  (Ask for approval, without this option)",
        "  --permission accept-edits  (Accept edits, without this option)",
        "        full-access  (\u{1f513} Full access)",
    ] {
        assert!(agents.lines().any(|one| one == line), "{line}: {agents}");
    }
}
