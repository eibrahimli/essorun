//! The most important rule: a message never reaches an agent twice, and
//! finished work is never lost. The daemon is killed at every step.

use std::{os::unix::fs::PermissionsExt, time::Duration};

use essorun_core::{
    api::{Item, Problem, Reply, Request, SessionState},
    id::Id,
};

use serde_json::json;

use crate::machine::{Machine, alive, eventually, git};

/// What must have happened after the daemon died and was started again.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Expected {
    /// It never reached the agent, so it is sent now.
    Sent,
    /// Nobody can know, so it is not sent again and the user is told.
    Unknown,
    /// The answer was already saved.
    Finished,
}

/// The daemon dies at `point` while it starts a session.
fn dies_at(point: &str, expected: Expected) {
    let mut machine = Machine::new();
    machine.start();
    machine.add_project();
    machine.stop();
    machine.start_and_die_at(point);
    machine.wait_until_answers();
    let new = machine.new_session("say the answer");
    let id = new.id.clone();
    let mut device = machine.device();
    let line = serde_json::to_string(&Request::Start(new.clone())).unwrap() + "\n";
    device.send(line.as_bytes());
    machine.wait_until_dead();

    machine.start();
    // The device got no answer, or lost it, so it asks again.
    let reply = machine.ask(Request::Start(new));
    assert!(matches!(reply, Reply::Session(_)), "{point}: {reply:?}");
    check(&machine, &id, point, expected);

    // And everything stays like that.
    machine.kill();
    machine.start();
    check(&machine, &id, point, expected);

    // The user can go on in any case.
    machine.say(&id, "say more");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(count(&machine, "say more"), 1, "{point}");
}

fn check(machine: &Machine, id: &Id, point: &str, expected: Expected) {
    let sent = count(machine, "say the answer");
    match expected {
        Expected::Sent | Expected::Finished => {
            machine.wait_for(id, SessionState::Ready);
            assert_eq!(count(machine, "say the answer"), 1, "{point}");
            let story = machine.story(id).join("\n");
            assert!(story.contains("text: the answer"), "{point}: {story}");
            let told = story.matches("had not reached the agent").count();
            let expected = usize::from(expected == Expected::Sent);
            assert_eq!(told, expected, "{point}: {story}");
        }
        Expected::Unknown => {
            machine.wait_for(id, SessionState::Interrupted);
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(count(machine, "say the answer"), sent, "{point}");
            assert!(sent <= 1, "{point}");
            let story = machine.story(id).join("\n");
            assert!(story.contains("not sent again"), "{point}: {story}");
        }
    }
}

fn count(machine: &Machine, message: &str) -> usize {
    let messages = machine.messages();
    messages.iter().filter(|one| *one == message).count()
}

#[test]
fn dies_before_the_message_is_sent() {
    for point in [
        "session-saved",
        "preparing",
        "workspace-made",
        "prepared",
        "agent-started",
        "conversation-opened",
        "conversation-saved",
        "before-sending",
    ] {
        dies_at(point, Expected::Sent);
    }
}

#[test]
fn dies_while_the_message_is_on_its_way() {
    for point in ["sending-saved", "sent", "first-piece", "turn-ended"] {
        dies_at(point, Expected::Unknown);
    }
}

#[test]
fn dies_after_the_answer_was_saved() {
    dies_at("done-saved", Expected::Finished);
}

#[test]
fn a_follow_up_with_a_lost_reply_is_never_sent_twice() {
    for (point, expected, sent) in [
        ("before-sending", SessionState::Ready, 1),
        ("sending-saved", SessionState::Interrupted, 0),
        ("done-saved", SessionState::Ready, 1),
    ] {
        let mut machine = Machine::running();
        let session = machine.start_session("say first");
        machine.wait_for(&session, SessionState::Ready);
        machine.stop();
        machine.start_and_die_at(point);
        machine.wait_until_answers();
        let follow = Request::Say {
            session: session.clone(),
            id: Id::random(),
            text: "write result.txt kept\nsay second".into(),
            queue: false,
            files: Vec::new(),
        };
        let line = serde_json::to_string(&follow).unwrap() + "\n";
        machine.device().send(line.as_bytes());
        machine.wait_until_dead();

        machine.start();
        let info = machine.wait_for(&session, expected);
        assert_eq!(machine.ask(follow), Reply::Done, "{point}");
        let story = machine.story(&session);
        assert!(story.contains(&"text: first".into()), "{point}: {story:?}");
        if expected == SessionState::Interrupted {
            assert!(
                story.join("\n").contains("not sent again"),
                "{point}: {story:?}"
            );
            assert!(!info.workspace.join("result.txt").exists());
        } else {
            assert!(story.contains(&"text: second".into()), "{point}: {story:?}");
            assert_eq!(
                std::fs::read_to_string(info.workspace.join("result.txt")).unwrap(),
                "kept\n"
            );
        }
        // A later successful turn proves the restored connector was usable.
        machine.say(&session, "say third");
        machine.wait_for(&session, SessionState::Ready);
        assert_eq!(
            count(&machine, "write result.txt kept | say second"),
            sent,
            "{point}"
        );
        assert_eq!(count(&machine, "say third"), 1, "{point}");
    }
}

/// The agent does not keep a conversation without a message, so there is
/// nothing to continue. No message was sent, so a new one is fine.
#[test]
fn an_empty_conversation_may_be_lost() {
    let mut machine = Machine::new();
    machine.set_agent(&["--forgetful"]);
    machine.start();
    machine.add_project();
    machine.stop();
    machine.start_and_die_at("conversation-saved");
    machine.wait_until_answers();
    let new = machine.new_session("say hello");
    let line = serde_json::to_string(&Request::Start(new.clone())).unwrap() + "\n";
    machine.device().send(line.as_bytes());
    machine.wait_until_dead();
    machine.start();
    machine.wait_for(&new.id, SessionState::Ready);
    assert_eq!(machine.messages(), ["say hello"]);

    // But a conversation with messages must never start again from nothing.
    machine.restart();
    machine.say(&new.id, "say more");
    machine.wait_for(&new.id, SessionState::Failed);
    assert_eq!(machine.messages(), ["say hello"]);
}

#[test]
fn killed_in_the_middle_of_an_answer() {
    let mut machine = Machine::running();
    let id = machine.start_session("say half\nwrite made.txt x\nwait 60000\nsay never");
    machine.wait_for_word(&id, "made.txt");
    machine.kill();
    machine.start();
    let info = machine.wait_for(&id, SessionState::Interrupted);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("text: half"), "what was there is kept");
    assert!(info.workspace.join("made.txt").exists());
    assert_eq!(machine.messages().len(), 1);
    // The same conversation goes on.
    machine.say(&id, "remember papaya");
    machine.wait_for(&id, SessionState::Ready);
    machine.restart();
    machine.say(&id, "recall");
    machine.wait_for(&id, SessionState::Ready);
    assert!(machine.story(&id).contains(&"text: papaya".into()));
    assert_eq!(machine.messages().len(), 3);
}

#[test]
fn killed_while_a_question_waits() {
    let mut machine = Machine::running();
    let id = machine.start_session("ask delete everything\nsay never");
    let question = machine.wait_for_question(&id);
    machine.kill();
    machine.start();
    machine.wait_for(&id, SessionState::Interrupted);
    let gone = Reply::Problem(Problem::QuestionGone);
    assert_eq!(machine.answer(&id, question, "yes"), gone);
    let closed = machine.history(&id).into_iter().any(|entry| {
        let nobody = Item::Answered {
            question,
            choice: None,
        };
        entry.item == nobody
    });
    assert!(closed, "{:#?}", machine.story(&id));
    assert_eq!(machine.messages().len(), 1);
}

#[test]
fn dies_with_a_question_or_right_after_the_answer() {
    for point in ["question-saved", "answer-saved"] {
        let mut machine = Machine::running();
        machine.stop();
        machine.start_and_die_at(point);
        machine.wait_until_answers();
        let id = machine.start_session("ask something\nsay never");
        if point == "answer-saved" {
            let question = machine.wait_for_question(&id);
            let request = Request::Answer {
                session: id.clone(),
                question,
                choice: "yes".into(),
            };
            let line = serde_json::to_string(&request).unwrap() + "\n";
            machine.device().send(line.as_bytes());
        }
        machine.wait_until_dead();
        machine.start();
        machine.wait_for(&id, SessionState::Interrupted);
        assert_eq!(machine.messages().len(), 1, "{point}");
    }
}

#[test]
fn killed_during_the_setup() {
    let mut machine = Machine::running();
    let mut settings = machine.project_settings();
    settings.name = "slow".into();
    let ready = machine.home().join("ready");
    // It fails when somebody runs it a second time in the same workspace.
    settings.setup = Some(format!(
        "mkdir once && while [ ! -e '{}' ]; do sleep 0.1; done",
        ready.display()
    ));
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);
    let mut new = machine.new_session("say hello");
    new.project = "slow".into();
    let id = new.id.clone();
    machine.ask(Request::Start(new));
    let workspace = machine.info(&id).workspace;
    let began = || workspace.join("once").exists().then_some(());
    eventually("the setup runs", began);
    machine.kill();
    machine.start();
    eventually("the setup runs again", began);
    // The old one is gone, and only the new one is there.
    assert_eq!(machine.messages().len(), 0);
    std::fs::write(ready, "").unwrap();
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.messages(), ["say hello"]);
}

/// The normal way to stop: nothing is sent twice either, and the user sees why.
#[test]
fn stopped_in_the_middle_of_an_answer() {
    let mut machine = Machine::running();
    let id = machine.start_session("say half\nleave 300\nwait 60000");
    let asks = machine.start_session("ask something");
    machine.wait_for_word(&id, "text: half");
    machine.wait_for_question(&asks);
    let (ended, took) = machine.stop();
    assert!(ended.success(), "{}", machine.log());
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert!(machine.programs().is_empty());
    machine.start();
    for id in [&id, &asks] {
        machine.wait_for(id, SessionState::Interrupted);
    }
    assert!(machine.story(&id).join("\n").contains("text: half"));
    assert!(machine.story(&asks).contains(&"answered: -".into()));
    assert_eq!(machine.messages().len(), 2);
}

#[test]
fn a_delete_goes_on_after_every_kill() {
    for point in ["deleting-saved", "copy-deleted", "workspace-removed"] {
        let mut machine = Machine::running();
        let id = machine.start_session("write new.txt x");
        let workspace = machine.wait_for(&id, SessionState::Ready).workspace;
        machine.stop();
        machine.start_and_die_at(point);
        machine.wait_until_answers();
        let request = Request::Delete {
            session: id.clone(),
            anyway: true,
        };
        let line = serde_json::to_string(&request).unwrap() + "\n";
        machine.device().send(line.as_bytes());
        machine.wait_until_dead();
        machine.start();
        eventually("the workspace is gone", || {
            (!workspace.exists()).then_some(())
        });
        let list = machine.ask(Request::Sessions { archived: false });
        assert_eq!(list, Reply::Sessions(Vec::new()), "{point}");
        assert_eq!(machine.messages().len(), 1);
    }
}

#[test]
fn an_interrupted_delete_removes_read_only_temp_files_on_restart() {
    let mut machine = Machine::running();
    let id = machine.start_session(
        "run mkdir \"$TMPDIR/stuck\" && touch \"$TMPDIR/stuck/file\" && chmod 555 \"$TMPDIR/stuck\"",
    );
    machine.wait_for(&id, SessionState::Ready);
    let temp = machine.folder().join("temp").join(id.as_str());
    let stuck = temp.join("stuck");
    assert!(stuck.join("file").is_file());
    assert_eq!(
        stuck.metadata().unwrap().permissions().mode() & 0o777,
        0o555
    );
    machine.stop();
    machine.start_and_die_at("copy-deleted");
    machine.wait_until_answers();
    let request = Request::Delete {
        session: id.clone(),
        anyway: true,
    };
    let line = serde_json::to_string(&request).unwrap() + "\n";
    machine.device().send(line.as_bytes());
    machine.wait_until_dead();
    assert!(temp.join("stuck/file").is_file());

    machine.start();
    eventually("the temporary files are gone after restart", || {
        (!temp.exists()).then_some(())
    });
    machine.stop();
    let database = machine.folder().join("private/daemon.db");
    let store = essorun_store::daemon::DaemonStore::open(&database).unwrap();
    assert!(!store.session_ids().unwrap().contains(&id));
}

/// Two messages wait, because the agent could not start. Then it can.
fn two_messages(first: &str, second: &str) -> (Machine, Id) {
    let mut machine = Machine::new();
    machine.set_agent(&["--signed-out"]);
    machine.start();
    machine.add_project();
    let id = machine.start_session(first);
    machine.wait_for(&id, SessionState::Failed);
    let told = machine.story(&id).pop().unwrap();
    assert!(
        told.contains("still waits") && told.contains("Continue"),
        "{told}"
    );
    machine.stop();
    machine.set_agent(&[]);
    machine.start();
    machine.say(&id, second);
    (machine, id)
}

fn go_on(machine: &Machine, session: &Id) -> Reply {
    let session = session.clone();
    machine.ask(Request::Continue { session })
}

fn cancel(machine: &Machine, session: &Id) -> Reply {
    let session = session.clone();
    machine.ask(Request::Cancel { session })
}

/// The first message is interrupted. The user must learn that the second one
/// was not sent, or would write it again and have it twice.
#[test]
fn what_waits_behind_an_interrupted_message_is_named_and_not_sent() {
    for how in ["kill", "stop", "crash", "hang"] {
        let first = match how {
            "crash" => "say one\nwait 300\ncrash",
            "hang" => "say one\nrun sleep 300",
            _ => "say one\nwait 60000",
        };
        let (mut machine, id) = two_messages(first, "say pay the bill");
        machine.wait_for_word(&id, "text: one");
        match how {
            "kill" => machine.kill(),
            "stop" => drop(machine.stop()),
            "hang" => {
                machine.wait_for_word(&id, "sleep 300");
                assert_eq!(cancel(&machine, &id), Reply::Done);
            }
            _ => {}
        }
        if ["kill", "stop"].contains(&how) {
            machine.start();
        }
        machine.wait_for(&id, SessionState::Interrupted);
        let told = machine.story(&id).pop().unwrap();
        for part in [
            "the message \"say one\"",
            "\"say pay the bill\" was not sent and still waits",
            "goes to the agent before your next one",
        ] {
            assert!(told.contains(part), "{how}: {told}");
        }
        assert!(!told.contains("Send a new message"), "{how}: {told}");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(machine.messages().len(), 1, "{how}: it was sent by itself");

        assert_eq!(go_on(&machine, &id), Reply::Done);
        machine.wait_for(&id, SessionState::Ready);
        assert_eq!(count(&machine, "say pay the bill"), 1, "{how}");
        let reply = go_on(&machine, &id);
        assert!(matches!(reply, Reply::Problem(_)), "{how}: {reply:?}");
    }
}

/// The user stops the agent. It must not begin with something else.
#[test]
fn after_a_cancel_nothing_is_sent_by_itself() {
    let (machine, id) = two_messages("say one\nwait 60000", "say two");
    machine.wait_for_word(&id, "text: one");
    assert_eq!(cancel(&machine, &id), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    let told = machine.story(&id).pop().unwrap();
    assert!(told.contains("You stopped the agent."), "{told}");
    assert!(told.contains("\"say two\" was not sent"), "{told}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(machine.messages().len(), 1, "the agent works again");
    // It waits until the next message, and goes first.
    machine.say(&id, "say three");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.messages()[1..], ["say two", "say three"]);
    let story = machine.story(&id);
    let end = [
        "user: say three",
        "Working",
        "text: two",
        "Working: Now the message \"say three\" is sent.",
        "text: three",
        "Ready",
    ];
    assert_eq!(story[story.len() - end.len()..], end);
}

/// The same before the first message was sent: it waits, and a second cancel
/// drops it.
#[test]
fn a_cancel_before_sending_keeps_the_message_until_it_is_dropped() {
    let machine = Machine::with_limits(json!({ "working": 1 }));
    let works = machine.start_session("wait 60000");
    machine.wait_for(&works, SessionState::Working);
    let waits = machine.start_session("say later");
    machine.wait_for(&waits, SessionState::Waiting);
    assert_eq!(cancel(&machine, &waits), Reply::Done);
    machine.wait_for(&waits, SessionState::Ready);
    let told = machine.story(&waits).pop().unwrap();
    assert!(told.contains("\"say later\" was not sent"), "{told}");
    assert_eq!(cancel(&machine, &waits), Reply::Done);
    let told = machine.story(&waits).pop().unwrap();
    assert!(
        told.contains("You dropped what still waited: \"say later\""),
        "{told}"
    );
    assert_eq!(cancel(&machine, &works), Reply::Done);
    machine.wait_for(&works, SessionState::Ready);
    machine.say(&waits, "say new");
    machine.wait_for(&waits, SessionState::Ready);
    assert_eq!(count(&machine, "say later"), 0);
}

/// An error of the agent ends the work too. The next message may only make sense
/// after the first one worked.
#[test]
fn after_an_error_nothing_is_sent_by_itself() {
    let (machine, id) = two_messages("say one\nfail no credit", "say two");
    machine.wait_for_word(&id, "no credit");
    machine.wait_for(&id, SessionState::Failed);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(machine.messages().len(), 1);
    let told = machine.story(&id).pop().unwrap();
    assert!(told.contains("\"say two\" was not sent"), "{told}");
    // An archived session is opened again, as with a message.
    let session = id.clone();
    machine.ask(Request::Archive { session });
    assert_eq!(go_on(&machine, &id), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    assert!(!machine.info(&id).archived);
    assert_eq!(machine.messages().len(), 2);
}

/// Git is slow in a large project. The user must not wait for it, and it must
/// not come back after the session is gone.
#[test]
fn a_session_is_deleted_while_git_makes_its_workspace() {
    let machine = Machine::running();
    slow_checkout(&machine, 1);
    let id = machine.start_session("say never");
    let workspace = machine.info(&id).workspace;
    eventually("Git works", || {
        workspace.join("git-started").exists().then_some(())
    });
    let request = Request::Delete {
        session: id,
        anyway: true,
    };
    assert_eq!(machine.ask(request), Reply::Done);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!workspace.exists());
    assert_eq!(git(&machine.project(), &["branch", "--list"]), "* main");
}

/// The Git command of a killed daemon goes on without it. It is found by the
/// number that was saved while it worked.
#[test]
fn killed_while_git_makes_the_workspace() {
    let mut machine = Machine::with_limits(json!({ "look": 50 }));
    let attributes = slow_checkout(&machine, 300);
    let id = machine.start_session("say hello");
    let started = machine.info(&id).workspace.join("git-started");
    let filter: i32 = eventually("Git works", || {
        std::fs::read_to_string(&started).ok()?.trim().parse().ok()
    });
    let runs = || alive(filter);
    machine.wait_until_saved(filter);
    machine.kill();
    assert!(runs(), "the test proves something");
    std::fs::remove_file(attributes).unwrap();
    machine.start();
    assert!(!runs(), "it went on");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.messages(), ["say hello"]);
}

fn slow_checkout(machine: &Machine, seconds: u32) -> std::path::PathBuf {
    let project = machine.project();
    let attributes = project.join(".git/info/attributes");
    std::fs::write(&attributes, "AGENTS.md filter=slow\n").unwrap();
    let slow = format!("echo $$ > git-started; sleep {seconds}; cat");
    git(&project, &["config", "filter.slow.smudge", &slow]);
    attributes
}
