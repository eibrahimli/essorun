//! Agents that do not work as they should.

use std::time::{Duration, Instant};

use essorun_core::api::{Entry, Item, Reply, Request, SessionState};
use serde_json::json;

use crate::machine::{Machine, eventually};

#[test]
fn an_agent_that_does_not_react_to_cancel_is_ended() {
    let machine = Machine::with_limits(json!({ "cancel": 500 }));
    // It hangs in a command and does not listen.
    let id = machine.start_session("remember papaya\nrun sleep 300");
    machine.wait_for_word(&id, "sleep 300");
    let session = id.clone();
    assert_eq!(machine.ask(Request::Cancel { session }), Reply::Done);
    let began = Instant::now();
    machine.wait_for(&id, SessionState::Interrupted);
    assert!(began.elapsed() < Duration::from_secs(12));
    assert!(machine.programs().is_empty());
    machine.say(&id, "recall");
    machine.wait_for(&id, SessionState::Ready);
    assert!(machine.story(&id).contains(&"text: papaya".into()));
    assert_eq!(machine.messages().len(), 2);
}

#[test]
fn an_agent_that_crashes_does_not_get_the_message_again() {
    let machine = Machine::running();
    let id = machine.start_session("remember papaya");
    machine.wait_for(&id, SessionState::Ready);
    machine.say(&id, "say half\ncrash");
    machine.wait_for(&id, SessionState::Interrupted);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("text: half"), "{story}");
    assert!(story.contains("stopped unexpectedly"), "{story}");
    machine.say(&id, "recall");
    machine.wait_for(&id, SessionState::Ready);
    assert!(machine.story(&id).contains(&"text: papaya".into()));
    assert_eq!(machine.messages().len(), 3);
}

/// For example because the system had no memory left. Nothing was lost.
#[test]
fn an_agent_that_dies_while_it_is_idle_is_started_again() {
    let machine = Machine::running();
    let id = machine.start_session("remember papaya");
    machine.wait_for(&id, SessionState::Ready);
    for pid in machine.programs() {
        let pid = nix::unistd::Pid::from_raw(pid);
        nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL).unwrap();
    }
    machine.say(&id, "recall");
    machine.wait_for(&id, SessionState::Ready);
    assert!(machine.story(&id).contains(&"text: papaya".into()));
    assert_eq!(machine.messages().len(), 2);
}

#[test]
fn an_error_of_the_agent_is_shown_and_the_session_goes_on() {
    let machine = Machine::running();
    let id = machine.start_session("fail out of credit");
    machine.wait_for(&id, SessionState::Failed);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("out of credit"), "{story}");
    machine.say(&id, "say again");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(
        machine.messages().len(),
        2,
        "the failed one is not repeated"
    );
}

#[test]
fn an_agent_that_is_signed_out_says_so_and_nothing_is_lost() {
    let mut machine = Machine::new();
    let signed_in = machine.home().join("signed-in");
    machine.set_agent_behind(&format!(
        r#"if [ -e '{}' ]; then exec "$@"; else exec "$@" --signed-out; fi"#,
        signed_in.display()
    ));
    machine.start();
    machine.add_project();
    let id = machine.start_session("say one");
    machine.wait_for(&id, SessionState::Failed);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("not signed in"), "{story}");
    assert!(machine.programs().is_empty());
    std::fs::write(signed_in, "").unwrap();
    machine.say(&id, "say two");
    machine.wait_for_word(&id, "text: two");
    assert_eq!(machine.messages(), ["say one", "say two"]);
}

#[test]
fn an_agent_whose_sandbox_does_not_work_is_never_started() {
    let mut machine = Machine::new();
    machine.settings["sandbox_problem"] = json!("bubblewrap is not installed");
    machine.start();
    machine.add_project();
    let id = machine.start_session("say one");
    machine.wait_for(&id, SessionState::Failed);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("bubblewrap is not installed"), "{story}");
    let conversations = std::fs::read_dir(machine.fake()).unwrap().count();
    assert_eq!(conversations, 0, "it was started");
    let Reply::Status(status) = machine.ask(Request::Status) else {
        panic!("no status")
    };
    let problem = status.agents[0].problem.as_deref().unwrap();
    assert!(problem.contains("bubblewrap is not installed"), "{problem}");
}

#[test]
fn an_agent_that_cannot_be_started_is_named() {
    let mut machine = Machine::new();
    machine.settings["agent"] = json!(["/bin/sh", "-c", "echo it is broken >&2; exit 3"]);
    machine.start();
    machine.add_project();
    let id = machine.start_session("say one");
    machine.wait_for(&id, SessionState::Failed);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("it is broken"), "{story}");
}

#[test]
fn strange_lines_of_an_agent_do_no_harm() {
    let machine = Machine::running();
    let id = machine.start_session("garbage\nstrange\nthink hm\nnotice careful\nsay fine");
    machine.wait_for(&id, SessionState::Ready);
    let story = machine.story(&id);
    for line in ["thought: hm", "notice: careful", "text: fine"] {
        assert!(story.contains(&line.into()), "{story:#?}");
    }
}

#[test]
fn an_agent_that_widens_its_limits_is_ended() {
    let machine = Machine::running();
    let id = machine.start_session("mode full-access\nwait 2000\nwrite made.txt x");
    let info = machine.wait_for(&id, SessionState::Interrupted);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("limits"), "{story}");
    assert!(!info.workspace.join("made.txt").exists());
}

/// Some agents run several tools at once, and each one can need permission.
#[test]
fn an_agent_can_ask_two_things_at_once() {
    let mut machine = Machine::new();
    machine.set_agent_behind(
        r#""$@" | sed -u '/request_permission/{p;s/"ask-1"/"ask-other"/g;s/one/two/g;}'"#,
    );
    machine.start();
    machine.add_project();
    let id = machine.start_session("ask one\nsay after both");
    let questions = eventually("two questions", || {
        let is_question = |entry: &Entry| matches!(entry.item, Item::Question { .. });
        let all = machine.history(&id).into_iter().filter(is_question);
        let all: Vec<u64> = all.map(|entry| entry.number).collect();
        (all.len() == 2).then_some(all)
    });
    assert_eq!(machine.answer(&id, questions[1], "no"), Reply::Done);
    assert_eq!(machine.info(&id).state, SessionState::NeedsYou);
    assert_eq!(machine.answer(&id, questions[0], "yes"), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("text: allowedafter both"), "{story}");
}

/// What an agent leaves running is ended with the agent, not before.
#[cfg(target_os = "linux")]
#[test]
fn programs_in_the_background_end_with_the_agent() {
    let machine = Machine::with_limits(json!({ "idle": 1500 }));
    let id = machine.start_session("leave 300");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.programs().len(), 2);
    eventually("everything has ended", || {
        machine.programs().is_empty().then_some(())
    });
}
