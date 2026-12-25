//! The most important rule: a message never reaches an agent twice, and
//! finished work is never lost. The daemon is killed at every step.

use std::{collections::BTreeMap, time::Duration};

use essorun_agent::process;
use essorun_core::{
    api::{Item, Problem, Reply, Request, SessionState},
    id::Id,
};

use serde_json::json;

use crate::machine::{Machine, eventually, git, real_workspaces};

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

/// A small random number generator, so that a failed run can be repeated.
struct Chance(u64);

impl Chance {
    fn below(&mut self, most: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % most
    }
}

#[test]
fn killed_at_random_moments() {
    let seed = std::env::var("ESSORUN_SEED").ok();
    let seed = seed.and_then(|seed| seed.parse().ok()).unwrap_or_else(|| {
        let now = essorun_core::api::Moment::now().0;
        now.unsigned_abs() | 1
    });
    eprintln!("to repeat this: ESSORUN_SEED={seed}");
    let mut chance = Chance(seed);
    let mut machine = Machine::running();
    let first: Vec<Id> = (0..3)
        .map(|number| machine.start_session(&format!("say first-{number}")))
        .collect();
    // Every message that the daemon accepted, or perhaps accepted.
    let mut messages: BTreeMap<String, Id> = first
        .iter()
        .enumerate()
        .map(|(number, id)| (format!("say first-{number}"), id.clone()))
        .collect();
    for round in 0..14 {
        std::thread::sleep(Duration::from_millis(chance.below(500)));
        for (number, id) in first.iter().enumerate() {
            let text = format!("say {round}-{number} | wait 30 | say end-{round}-{number}");
            let request = Request::Say {
                id: Id::random(),
                session: id.clone(),
                text: text.replace(" | ", "\n"),
            };
            if machine.ask(request) == Reply::Done {
                messages.insert(text, id.clone());
            }
            std::thread::sleep(Duration::from_millis(chance.below(40)));
        }
        machine.kill();
        machine.start();
    }
    // Everything that waits is sent now, and nothing else.
    for id in &first {
        eventually("it comes to rest", || {
            let state = machine.info(id).state;
            matches!(state, SessionState::Ready | SessionState::Interrupted).then_some(())
        });
        if machine.info(id).state == SessionState::Interrupted {
            machine.say(id, "say go on");
            machine.wait_for(id, SessionState::Ready);
        }
    }
    let sent = machine.messages();
    let (mut answered, mut unknown) = (0, 0);
    for (text, id) in &messages {
        let times = sent.iter().filter(|one| *one == text).count();
        assert!(times <= 1, "{text} was sent {times} times");
        let story = machine.story(id);
        let from = story
            .iter()
            .position(|line| *line == format!("user: {}", text.replace(" | ", "\n")))
            .unwrap_or_else(|| panic!("{text} is not in the history: {story:#?}"));
        let end = story[from..]
            .iter()
            .find(|line| line.starts_with("Ready") || line.starts_with("Interrupted"))
            .unwrap_or_else(|| panic!("{text} has no end: {story:#?}"));
        if end.starts_with("Interrupted") {
            unknown += 1;
        } else {
            assert_eq!(times, 1, "{text} was lost: {story:#?}");
            answered += 1;
        }
    }
    let stories = first.iter().map(|id| machine.story(id).join("\n"));
    let resumed = stories.map(|story| story.matches("had not reached").count());
    eprintln!(
        "{answered} answered, {unknown} interrupted; {} times a message waited during a restart",
        resumed.sum::<usize>()
    );
    assert!(answered > 0);
}

/// Git is slow in a large project. The user must not wait for it, and it must
/// not come back after the session is gone.
#[test]
fn a_session_is_deleted_while_git_makes_its_workspace() {
    if real_workspaces() {
        eprintln!("not tested here: a hook makes Git slow, and the real ones use no hooks");
        return;
    }
    let machine = Machine::running();
    let hook = machine.project().join(".git/hooks/post-checkout");
    std::fs::write(&hook, "#!/bin/sh\nsleep 1\n").unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&hook, mode).unwrap();
    let id = machine.start_session("say never");
    let workspace = machine.info(&id).workspace;
    eventually("Git works", || workspace.exists().then_some(()));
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
    if real_workspaces() {
        eprintln!("not tested here: a hook makes Git slow, and the real ones use no hooks");
        return;
    }
    let mut machine = Machine::with_limits(json!({ "look": 50 }));
    let hook = machine.project().join(".git/hooks/post-checkout");
    let first = machine.home().join("first");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n[ -e '{0}' ] && exit 0\necho $$ > '{0}'\nsleep 300\n",
            first.display()
        ),
    )
    .unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&hook, mode).unwrap();
    let id = machine.start_session("say hello");
    let hook: i32 = eventually("Git works", || {
        std::fs::read_to_string(&first).ok()?.trim().parse().ok()
    });
    let runs = || process::list().iter().any(|one| one.pid == hook);
    std::thread::sleep(Duration::from_millis(300));
    machine.kill();
    assert!(runs(), "the test proves something");
    machine.start();
    assert!(!runs(), "it went on");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.messages(), ["say hello"]);
}
