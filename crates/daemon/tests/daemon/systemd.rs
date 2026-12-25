//! The daemon as a real service of the user, with a unit that exists only for
//! this test. It is skipped where systemd does not run for the user.

use std::process::Command;

use essorun_core::{api::SessionState, id::Id};

use crate::machine::{Machine, eventually};

/// Stops the unit, whatever happens in the test.
struct Unit(String);

impl Unit {
    fn show(&self, what: &str) -> String {
        let output = Command::new("systemctl")
            .args(["--user", "show", "--value", "--property", what, &self.0])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn call(&self, what: &str) {
        let _ = Command::new("systemctl")
            .args(["--user", what, &self.0])
            .output();
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        self.call("stop");
        self.call("reset-failed");
    }
}

fn group_of(pid: i32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default()
}

/// The same settings that `essorun daemon install` writes.
fn start(machine: &Machine) -> Option<Unit> {
    let unit = Unit(format!("essorun-test-{}.service", Id::random()));
    let started = Command::new("systemd-run")
        .args(["--user", "--quiet", "--collect", "--unit", &unit.0])
        .args(["-p", "Delegate=yes", "-p", "KillMode=mixed"])
        .args(["-p", "Restart=on-failure", "-p", "RestartSec=200ms"])
        .args(["-p", "LimitCORE=0", "-p", "TimeoutStopSec=15"])
        .arg(format!(
            "--setenv=ESSORUN_FOLDER={}",
            machine.folder().display()
        ))
        .arg(format!("--setenv=ESSORUN_TEST={}", machine.settings))
        .arg(format!(
            "--setenv=PATH={}",
            std::env::var("PATH").unwrap_or_default()
        ))
        .arg(env!("CARGO_BIN_EXE_essorun-daemon"))
        .output();
    let works = started.as_ref().is_ok_and(|output| output.status.success());
    if !works {
        eprintln!("NOT TESTED HERE: systemd does not start services for this user: {started:?}");
        return None;
    }
    machine.wait_until_answers();
    Some(unit)
}

#[test]
fn a_service_puts_each_agent_into_a_group_of_its_own() {
    let machine = Machine::new();
    let Some(unit) = start(&machine) else { return };
    machine.add_project();
    // The second program hides: nothing but the group leads to it.
    let id =
        machine.start_session("leave 300\nrun setsid sleep 301 > /dev/null 2>&1 &\nwait 60000");
    machine.wait_for_word(&id, "text: ");
    eventually("three programs run", || {
        (machine.programs().len() >= 3).then_some(())
    });
    let daemon: i32 = unit.show("MainPID").parse().unwrap();
    assert!(
        group_of(daemon).trim().ends_with("/daemon"),
        "{}",
        group_of(daemon)
    );
    for pid in machine.programs() {
        let group = group_of(pid);
        assert!(group.contains("/essorun-agent-"), "{group}");
    }

    // Killed: systemd ends the agents and starts the daemon again.
    let kill = |pid: i32| {
        let pid = nix::unistd::Pid::from_raw(pid);
        nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL).unwrap();
    };
    kill(daemon);
    eventually("it runs again", || {
        let now: i32 = unit.show("MainPID").parse().unwrap_or(0);
        (now != 0 && now != daemon).then_some(())
    });
    machine.wait_until_answers();
    machine.wait_for(&id, SessionState::Interrupted);
    assert!(machine.programs().is_empty());

    // A normal stop in the middle of an answer. Only the daemon hears about it,
    // so it can save everything and end the agents itself.
    machine.say(&id, "say half\nleave 300\nwait 60000");
    machine.wait_for_word(&id, "text: half");
    unit.call("stop");
    assert!(machine.programs().is_empty());
    assert!(machine.log().is_empty(), "the log is in the journal");
    let Some(_unit) = start(&machine) else { return };
    machine.wait_for(&id, SessionState::Interrupted);
    let story = machine.story(&id).join("\n");
    assert!(!story.contains("stopped unexpectedly"), "{story}");
    assert_eq!(machine.messages().len(), 2);
}
