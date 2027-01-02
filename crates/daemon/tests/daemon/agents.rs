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

/// The user sees why, and the log does not.
#[test]
fn the_last_words_of_an_agent_are_shown() {
    let mut machine = Machine::new();
    machine.set_agent_behind(r#""$@"; echo "private last words" >&2"#);
    machine.start();
    machine.add_project();
    let id = machine.start_session("say half\ncrash");
    machine.wait_for(&id, SessionState::Interrupted);
    let story = machine.story(&id);
    let words = "notice: The last words of the agent:\nprivate last words";
    let at = |text: &str| story.iter().position(|line| line.starts_with(text));
    let place = at(words).unwrap_or_else(|| panic!("{story:#?}"));
    assert!(at("text: half").unwrap() < place && place < at("Interrupted").unwrap());
    assert!(!machine.log().contains("last words"), "{}", machine.log());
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
    machine.wait_for_word(&id, "The agent ended while it had nothing to do");
    assert_eq!(machine.info(&id).state, SessionState::Ready);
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
    machine.settings["agent_problem"] = json!("bubblewrap is not installed");
    machine.start();
    machine.add_project();
    let id = machine.start_session("say one");
    machine.wait_for(&id, SessionState::Failed);
    let story = machine.story(&id).join("\n");
    let reason = "Codex cannot work on this machine: bubblewrap is not installed.";
    assert!(story.contains(reason), "{story}");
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

/// docs/results/step-1-proof.md: "Essorun needs Codex 0.179.0 or newer, and
/// says so."
#[test]
fn an_agent_that_is_too_old_is_named() {
    let mut machine = version_machine();
    version_script(&machine, "codex", "echo codex-cli 0.100.0");
    machine.start();
    let Reply::Status(status) = machine.ask(Request::Status) else {
        panic!()
    };
    let codex = status.agents.iter().find(|one| one.id == "codex").unwrap();
    let problem = codex.problem.clone().unwrap_or_default();
    assert!(problem.contains("too old"), "{codex:?}");
}

fn version_machine() -> Machine {
    let mut machine = Machine::new();
    machine.settings["agent"] = json!([]);
    std::fs::create_dir_all(machine.programs_first()).unwrap();
    for program in ["node", "codex", "claude", "opencode", "agy", "gemini"] {
        version_script(&machine, program, "exit 1");
    }
    let connector = machine
        .folder()
        .join("connectors/node_modules/@agentclientprotocol/codex-acp/dist");
    std::fs::create_dir_all(&connector).unwrap();
    std::fs::write(connector.join("index.js"), "").unwrap();
    machine
}

fn version_script(machine: &Machine, program: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let file = machine.programs_first().join(program);
    std::fs::write(
        &file,
        format!("#!/bin/sh\n[ \"$1\" = --version ] || exit 1\n{script}\n"),
    )
    .unwrap();
    std::fs::set_permissions(file, PermissionsExt::from_mode(0o700)).unwrap();
}

/// Writes its number down at each start, and hangs.
fn hang(machine: &Machine, program: &str) {
    let home = machine.home().display();
    let script = format!("cd '{home}'; echo $$ >> hanging; exec /bin/sleep 300");
    version_script(machine, program, &script);
}

/// The number of each program that was started and hangs, the first one first.
fn hanging(machine: &Machine) -> Vec<i32> {
    let text = std::fs::read_to_string(machine.home().join("hanging")).unwrap_or_default();
    text.lines().map(|line| line.parse().unwrap()).collect()
}

fn problem_of(reply: Reply, id: &str) -> String {
    let Reply::Status(status) = reply else {
        panic!("{reply:?}")
    };
    let agent = status.agents.into_iter().find(|one| one.id == id);
    agent.unwrap().problem.unwrap_or_default()
}

#[test]
fn a_hanging_version_does_not_block_status_or_other_version_checks() {
    let mut machine = version_machine();
    machine.settings["limits"] = json!({ "version": 4000 });
    hang(&machine, "codex");
    let home = machine.home().display();
    version_script(
        &machine,
        "opencode",
        &format!(
            "cd '{home}'; while [ ! -s hanging ]; do /bin/sleep 0.02; done\n\
             if kill -0 \"$(cat hanging)\" 2>/dev/null; then echo opencode 0.1.0; fi"
        ),
    );
    machine.start();
    // More than the daemon has threads for. They share one check.
    std::thread::scope(|scope| {
        let ask = || machine.ask(Request::Status);
        let all: Vec<_> = (0..10).map(|_| scope.spawn(ask)).collect();
        for reply in all {
            let reply = reply.join().unwrap();
            assert!(problem_of(reply.clone(), "codex").contains("which version"));
            // This fake only gives its version while the first program is still alive.
            let opencode = problem_of(reply, "opencode");
            assert!(opencode.contains("too old"), "{opencode}");
        }
    });
    let pids = hanging(&machine);
    assert_eq!(pids.len(), 1, "it was started more than once");
    assert!(!crate::machine::alive(pids[0]));

    // Nobody waits for it again.
    let began = Instant::now();
    let codex = problem_of(machine.ask(Request::Status), "codex");
    assert!(codex.contains("which version"), "{codex}");
    assert!(began.elapsed() < Duration::from_secs(3));
    assert_eq!(hanging(&machine), pids);

    // The user repairs it.
    version_script(&machine, "codex", "echo codex-cli 0.100.0");
    eventually("the repaired program is asked", || {
        let codex = problem_of(machine.ask(Request::Status), "codex");
        codex.contains("too old").then_some(())
    });
}

#[test]
fn a_hanging_version_check_ends_with_the_daemon() {
    let mut machine = version_machine();
    hang(&machine, "codex");
    machine.start();
    let mut device = machine.device();
    device.send(b"\"status\"\n");
    let pid = eventually("it hangs", || hanging(&machine).first().copied());
    let (ended, took) = machine.stop();
    assert!(
        ended.success() && took < Duration::from_secs(10),
        "{took:?}"
    );
    assert!(!crate::machine::alive(pid));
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
