//! How many agents work and are open at the same time.

use std::time::Duration;

use essorun_core::{
    api::{Reply, Request, SessionState},
    id::Id,
};
use serde_json::json;

use crate::machine::{Machine, eventually};

fn numbers(machine: &Machine) -> (u32, u32) {
    match machine.ask(Request::Status) {
        Reply::Status(status) => (status.sessions_working, status.sessions_open),
        other => panic!("{other:?}"),
    }
}

/// `wait-for <file>` in the words of the fake agent.
fn until(machine: &Machine, file: &str) -> String {
    let file = machine.home().join(file);
    format!(
        "run while [ ! -e '{}' ]; do sleep 0.05; done",
        file.display()
    )
}

fn open(machine: &Machine, file: &str) {
    std::fs::write(machine.home().join(file), "").unwrap();
}

#[test]
fn the_fourth_agent_waits_and_starts_by_itself() {
    let machine = Machine::running();
    let busy: Vec<Id> = (0..3)
        .map(|number| machine.start_session(&until(&machine, &format!("go-{number}"))))
        .collect();
    for id in &busy {
        machine.wait_for(id, SessionState::Working);
    }
    let fourth = machine.start_session("say fourth");
    machine.wait_for(&fourth, SessionState::Waiting);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(machine.info(&fourth).state, SessionState::Waiting);
    assert_eq!(numbers(&machine), (3, 3));
    open(&machine, "go-1");
    machine.wait_for(&fourth, SessionState::Ready);
    assert_eq!(machine.info(&busy[0]).state, SessionState::Working);
    open(&machine, "go-0");
    open(&machine, "go-2");
    for id in &busy {
        machine.wait_for(id, SessionState::Ready);
    }
    assert_eq!(numbers(&machine), (0, 4), "they stay open for a while");
}

#[test]
fn a_question_takes_no_place_and_its_answer_waits_for_one() {
    let machine = Machine::with_limits(json!({ "working": 1 }));
    let asks = machine.start_session("ask something\nsay after the answer");
    let question = machine.wait_for_question(&asks);
    assert_eq!(numbers(&machine), (0, 1));
    let works = machine.start_session(&until(&machine, "go"));
    machine.wait_for(&works, SessionState::Working);
    // The answer is saved at once, but the agent goes on only later.
    assert_eq!(machine.answer(&asks, question, "yes"), Reply::Done);
    machine.wait_for(&asks, SessionState::Waiting);
    assert_eq!(numbers(&machine), (1, 2));
    // It was here first, so a new session comes after it.
    let new = machine.start_session("say new");
    machine.wait_for(&new, SessionState::Waiting);
    open(&machine, "go");
    machine.wait_for(&asks, SessionState::Ready);
    machine.wait_for(&new, SessionState::Ready);
    let story = machine.story(&asks).join("\n");
    assert!(story.contains("text: allowedafter the answer"), "{story}");
}

#[test]
fn the_total_limit_counts_questions_and_makes_room_from_idle_agents() {
    let machine = Machine::with_limits(json!({ "working": 2, "open": 2 }));
    let idle = machine.start_session("remember papaya");
    machine.wait_for(&idle, SessionState::Ready);
    let asks = machine.start_session("ask one");
    let question = machine.wait_for_question(&asks);
    assert_eq!(numbers(&machine), (0, 2));
    // The idle agent goes, although its time is not over.
    let asks_too = machine.start_session("ask two");
    machine.wait_for_question(&asks_too);
    assert_eq!(numbers(&machine), (0, 2));
    // Now all wait for the user, so nobody can make room.
    machine.say(&idle, "recall");
    machine.wait_for(&idle, SessionState::Waiting);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(machine.info(&idle).state, SessionState::Waiting);
    assert_eq!(numbers(&machine), (0, 2));
    assert_eq!(machine.answer(&asks, question, "no"), Reply::Done);
    machine.wait_for(&idle, SessionState::Ready);
    assert!(machine.story(&idle).contains(&"text: papaya".into()));
    assert_eq!(numbers(&machine), (0, 2));
}

#[test]
fn an_idle_agent_is_stopped_and_continues_with_the_next_message() {
    let machine = Machine::with_limits(json!({ "idle": 300 }));
    let id = machine.start_session("remember papaya");
    machine.wait_for(&id, SessionState::Ready);
    eventually("the agent is stopped and gives its place back", || {
        (numbers(&machine) == (0, 0)).then_some(())
    });
    assert!(machine.programs().is_empty());
    assert_eq!(machine.info(&id).state, SessionState::Ready);
    machine.say(&id, "recall");
    machine.wait_for(&id, SessionState::Ready);
    assert!(machine.story(&id).contains(&"text: papaya".into()));
}

#[test]
fn an_agent_that_waits_for_an_answer_stays_open() {
    let machine = Machine::with_limits(json!({ "idle": 200 }));
    let id = machine.start_session("ask something");
    let question = machine.wait_for_question(&id);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(numbers(&machine), (0, 1));
    assert_eq!(machine.answer(&id, question, "yes"), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
}

#[test]
fn a_waiting_session_can_be_cancelled_or_deleted() {
    let machine = Machine::with_limits(json!({ "working": 1 }));
    let works = machine.start_session(&until(&machine, "go"));
    machine.wait_for(&works, SessionState::Working);
    let cancelled = machine.start_session("say never one");
    let deleted = machine.start_session("say never two");
    machine.wait_for(&cancelled, SessionState::Waiting);
    machine.wait_for(&deleted, SessionState::Waiting);
    // The first cancel stops it, and the second one drops the message.
    for _ in 0..2 {
        let session = cancelled.clone();
        assert_eq!(machine.ask(Request::Cancel { session }), Reply::Done);
        machine.wait_for(&cancelled, SessionState::Ready);
    }
    let request = Request::Delete {
        session: deleted,
        anyway: true,
    };
    assert_eq!(machine.ask(request), Reply::Done);
    open(&machine, "go");
    machine.wait_for(&works, SessionState::Ready);
    // The place is free again.
    machine.say(&cancelled, "say later");
    machine.wait_for(&cancelled, SessionState::Ready);
    assert_eq!(machine.messages().len(), 2);
    assert_eq!(numbers(&machine).0, 0);
}
