//! A fault in our own code. The daemon must not go on with half of its parts, and
//! it must not leave agents behind. The service starts it again.

use std::{os::unix::process::ExitStatusExt, time::Duration};

use essorun_core::api::SessionState;
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use serde_json::json;

use crate::machine::{Machine, eventually};

/// The fault happens in the task of the second session, when its first piece comes.
/// The first session has sent two pieces before, and still works.
#[test]
fn after_a_fault_everything_is_ended_and_nothing_is_sent_twice() {
    let mut machine = Machine::new();
    machine.settings["fault_at"] = json!("first-piece:3");
    machine.start();
    machine.add_project();
    let other = machine.start_session("say one\nleave 300\nwait 60000");
    machine.wait_for_word(&other, "one");
    let id = machine.start_session("leave 300\nsay secret-word\nwait 60000");
    let ended = machine.wait_until_ended();
    assert_eq!((ended.code(), ended.signal()), (Some(1), None));
    let left = machine.programs();
    for &pid in &left {
        let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
    }
    assert!(left.is_empty(), "left running: {left:?}");
    let log = machine.log();
    assert!(log.contains("a fault in the program at crates/"), "{log}");
    assert!(!log.contains("secret-word"), "{log}");

    machine.settings["fault_at"] = json!(null);
    machine.start();
    for id in [&other, &id] {
        machine.wait_for(id, SessionState::Interrupted);
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(machine.messages().len(), 2);
    machine.say(&id, "say more");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.messages().len(), 3);
}

/// Before the daemon is ready, nobody waits for faults yet.
#[test]
fn a_fault_at_the_start_ends_the_daemon_too() {
    let mut machine = Machine::new();
    machine.settings["fault_at"] = json!("starting");
    machine.spawn();
    let ended = machine.wait_until_ended();
    assert_eq!(ended.code(), Some(1), "{}", machine.log());
    machine.settings["fault_at"] = json!(null);
    machine.start();
    eventually("nothing is left", || {
        machine.programs().is_empty().then_some(())
    });
}
