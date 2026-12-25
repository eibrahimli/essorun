//! The whole way of a user, from the first project to deleting a session.

use std::process::Stdio;

use crate::machine::{Machine, eventually};

#[test]
fn the_whole_way() {
    let mut machine = Machine::new();
    machine.start();
    let added = machine.essorun(&["project", "add", "my-app"]).good();
    assert!(added.contains("my-app"), "{added}");
    let list = machine.essorun(&["project", "list"]).good();
    assert!(list.contains("my-app") && list.contains("main"), "{list}");

    let start = ["start", "--project", "my-app", "--agent", "codex"];
    let message = "remember papaya\nask push the branch\nsay done";
    let started = machine.essorun(&[&start[..], &[message]].concat()).good();
    let session = started
        .split("essorun open ")
        .nth(1)
        .expect("it says how to go on");
    let session = session.split_whitespace().next().unwrap();

    // It ends when the agent waits for us.
    let open = machine.settled(session);
    assert!(open.contains("> remember papaya"), "{open}");
    assert!(open.contains("I will remember it"), "{open}");
    assert!(open.contains("push the branch"), "{open}");
    assert!(
        open.contains("1  Allow") && open.contains("2  Refuse"),
        "{open}"
    );
    let list = machine.essorun(&["list"]).good();
    assert!(
        list.contains("needs you") && list.contains(session),
        "{list}"
    );

    machine.essorun(&["answer", session, "1"]).good();
    let open = machine.settled(session);
    assert!(open.contains("allowed") && open.contains("done"), "{open}");

    // Close everything, come back and continue.
    machine.stop();
    machine.start();
    machine.essorun(&["say", session, "recall"]).good();
    let open = machine.settled(session);
    assert!(open.contains("papaya\n"), "{open}");
    assert!(open.contains("[ready]"), "{open}");

    machine.essorun(&["archive", session]).good();
    let list = machine.essorun(&["list"]).good();
    assert!(!list.contains(session), "{list}");
    let list = machine.essorun(&["list", "--archived"]).good();
    assert!(list.contains(session), "{list}");
    machine.essorun(&["unarchive", session]).good();
    assert!(machine.essorun(&["list"]).good().contains(session));

    let deleted = machine.essorun(&["delete", session]).good();
    assert!(deleted.contains("deleted"), "{deleted}");
    assert!(!machine.essorun(&["list"]).good().contains(session));
    machine.essorun(&["project", "remove", "my-app"]).good();
    assert_eq!(machine.messages().len(), 2);
}

/// "Try it" of step 2: start a session, close the terminal, come back and
/// continue.
#[test]
fn closing_the_terminal_does_not_stop_the_work() {
    let machine = Machine::running();
    let session = machine.session("say first\nwait 1500\nsay second");
    let mut open = machine
        .command(&["open", &session])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    open.kill().unwrap();
    open.wait().unwrap();
    let all = machine.settled(&session);
    assert!(all.contains("first") && all.contains("second"), "{all}");
}

#[test]
fn messages_and_answers_can_be_typed() {
    let machine = Machine::running();
    let session = machine.session("remember papaya");
    machine.settled(&session);
    let typed = "\nask delete it\n";
    let open = machine.typing(&["open", &session], typed).good();
    assert!(open.contains("? The agent asks"), "{open}");
    // Text is not an answer, so nothing is sent by mistake.
    let open = machine.typing(&["open", &session], "say no\n").good();
    assert!(open.contains("number"), "{open}");
    let open = machine.typing(&["open", &session], "2\n").good();
    assert!(open.contains("refused"), "{open}");
    let open = machine.typing(&["open", &session], "recall\n").good();
    assert!(open.contains("papaya"), "{open}");
    assert_eq!(machine.messages().len(), 3);

    let all = ["start", "--project", "my-app", "--agent", "codex", "--open"];
    let open = machine
        .essorun(&[&all[..], &["say at once"]].concat())
        .good();
    assert!(open.contains("at once\n"), "{open}");
}

#[test]
fn a_session_is_found_by_its_first_letters() {
    let machine = Machine::running();
    let one = machine.session("say one");
    let two = machine.session("say two");
    let same = one.chars().zip(two.chars());
    let same = same.take_while(|(a, b)| a == b).count();
    let open = machine.settled(&one[..=same]);
    assert!(open.contains("one\n"), "{open}");
    let error = machine.essorun(&["open", "zzzzzz"]).bad();
    assert!(error.contains("no session"), "{error}");
    let error = machine.essorun(&["open", ""]).bad();
    assert!(error.contains("2 sessions"), "{error}");
    // Also an archived one.
    machine.essorun(&["archive", &one]).good();
    machine.essorun(&["open", &one[..=same]]).good();
}

#[test]
fn work_that_is_not_merged_is_only_deleted_on_purpose() {
    let machine = Machine::running();
    let session = machine.session("write new.txt hello");
    machine.settled(&session);
    let error = machine.essorun(&["delete", &session]).bad();
    assert!(error.contains("1 changed file"), "{error}");
    assert!(error.contains("--anyway"), "{error}");
    assert!(machine.essorun(&["list"]).good().contains(&session[..6]));
    machine.essorun(&["delete", &session, "--anyway"]).good();
}

#[test]
fn work_can_be_cancelled() {
    let machine = Machine::running();
    let session = machine.session("say begin\nwait 60000");
    eventually("it works", || {
        let list = machine.essorun(&["list"]).good();
        list.contains("working").then_some(())
    });
    machine.essorun(&["cancel", &session]).good();
    let open = machine.settled(&session);
    assert!(open.contains("You stopped"), "{open}");
}

#[test]
fn agents_and_status_are_shown() {
    let machine = Machine::running();
    let agents = machine.essorun(&["agents"]).good();
    assert!(agents.contains("Codex") && agents.contains("Claude Code"));
    assert!(
        agents.contains("large") && agents.contains("model"),
        "{agents}"
    );
    let status = machine.essorun(&["status"]).good();
    assert!(status.contains("running"), "{status}");
    assert!(status.contains("at work: 0"), "{status}");
    let status = machine.json(&["status"]);
    assert_eq!(status["status"]["sessions_working"], 0);
}

#[test]
fn a_choice_can_be_made_at_the_start() {
    let machine = Machine::running();
    let start = ["start", "--project", "my-app", "--agent", "codex", "--open"];
    let with = |set: &str| machine.essorun(&[&start[..], &["--set", set, "say hi"]].concat());
    assert!(with("model=large").good().contains("[ready]"));
    assert!(with("model=huge").good().contains("[failed]"));
    let error = with("model").bad();
    assert!(error.contains("model=..."), "{error}");
}

#[test]
fn mistakes_have_clear_texts() {
    let mut machine = Machine::new();
    let error = machine.essorun(&["list"]).bad();
    assert!(error.contains("not running"), "{error}");
    assert!(error.contains("essorun daemon"), "{error}");
    machine.start();
    let error = machine.essorun(&["project", "add", "fake"]).bad();
    assert!(error.contains("git init"), "{error}");
    let error = machine.essorun(&["project", "add", "nothing"]).bad();
    assert!(error.contains("nothing"), "{error}");
    let start = ["start", "--project", "x", "--agent", "codex", "hi"];
    let error = machine.essorun(&start).bad();
    assert!(error.contains("\"x\""), "{error}");
    let list = machine.essorun(&["list"]).good();
    assert!(list.contains("no sessions"), "{list}");
}
