//! Permission changes and conversation lifetime for the three new agents.

use std::{fs, path::Path};

use essorun_core::{
    api::{Reply, Request, SessionState},
    id::Id,
    permission::Permission::{self, AcceptEdits, Ask, FullAccess},
};
use essorun_store::daemon::DaemonStore;
use serde_json::{Value, json};

use crate::{
    machine::{Machine, eventually},
    permission::{has_changed, machine_that_notes_modes, modes},
};

pub fn machine_for(agent: &str) -> Machine {
    let mut machine = machine_that_notes_modes("0");
    let args = machine.settings["agent"].as_array_mut().unwrap();
    match agent {
        "antigravity" => args.push(json!("--no-delete")),
        "gemini" => args.extend([json!("--no-delete"), json!("--old-style")]),
        _ => {}
    }
    let fake = machine.fake();
    if agent == "opencode" {
        let config = fake.join("opencode-config");
        machine.set_agent_behind(&format!(
            "printf '%s' \"$OPENCODE_CONFIG_CONTENT\" > '{}'; exec \"$@\"",
            config.display()
        ));
    }
    machine.settings["agent_env"]["ESSORUN_OPEN_FOLDER"] = json!(fake);
    machine.start();
    machine.add_project();
    machine
}

pub fn conversation(machine: &Machine, session: &Id) -> Option<String> {
    let store = DaemonStore::open_to_read(&machine.folder().join("private/daemon.db")).unwrap();
    store
        .details(session)
        .unwrap()
        .and_then(|details| details.conversation)
}

fn check_lifetime(agent: &str, careful: Permission, careful_mode: &str, full_mode: &str) {
    let mut machine = machine_for(agent);
    let first = "remember apricot";
    let mut new = machine.new_session(first);
    new.agent = agent.into();
    new.permission = Some(FullAccess);
    let session = new.id.clone();
    let reply = machine.ask(Request::Start(new));
    assert!(matches!(reply, Reply::Session(_)), "{reply:?}");
    let ready = machine.wait_for(&session, SessionState::Ready);
    assert_eq!(ready.permission, Some(FullAccess));
    let stored = conversation(&machine, &session).unwrap();
    let (key, name) = stored.split_once('/').unwrap();
    assert_eq!(key.len(), 32);
    assert!(!name.contains('/'));
    let state = machine.fake().join(format!("{name}.json"));
    let config = machine.fake().join("opencode-config");
    let mode = || {
        let read = |file: &Path| serde_json::from_slice::<Value>(&fs::read(file).unwrap()).unwrap();
        if agent == "opencode" {
            // Both choices use OpenCode's Build agent. Its settings set the limits.
            read(&config)["permission"]["*"].clone()
        } else {
            read(&state)["mode"].clone()
        }
    };
    assert_eq!(mode(), full_mode);

    has_changed(&machine, &session, careful);
    eventually("the idle agent is gone", || {
        machine.programs().is_empty().then_some(())
    });
    let work = "say working\nrun while [ ! -f release ]; do /bin/sleep 0.05; done\nrecall";
    machine.say(&session, work);
    machine.wait_for_word(&session, "text: working");
    assert_eq!(machine.info(&session).state, SessionState::Working);
    assert_eq!(mode(), careful_mode);
    has_changed(&machine, &session, FullAccess);
    let queued = "recall\nleave 300";
    let reply = machine.ask(Request::Say {
        id: Id::random(),
        session: session.clone(),
        text: queued.into(),
        files: Vec::new(),
        queue: true,
    });
    assert!(matches!(reply, Reply::Queued { .. }), "{reply:?}");
    assert_eq!(modes(&machine), ["full-access", careful.word()]);
    assert_eq!(mode(), careful_mode);
    fs::write(ready.workspace.join("release"), "").unwrap();
    machine.wait_for(&session, SessionState::Ready);
    assert_eq!(mode(), full_mode);
    assert_eq!(
        conversation(&machine, &session).as_deref(),
        Some(stored.as_str())
    );
    #[cfg(target_os = "linux")]
    assert!(
        machine.programs().len() >= 2,
        "the agent left a program running"
    );

    machine.kill();
    machine.start();
    assert_eq!(machine.info(&session).permission, Some(FullAccess));
    eventually("the old agent and its programs are gone", || {
        machine.programs().is_empty().then_some(())
    });
    let again = "recall";
    let after = machine.info(&session).newest;
    machine.say(&session, again);
    machine.wait_for(&session, SessionState::Ready);
    assert!(
        crate::machine::story(&machine.read(&session, after, 100).1)
            .contains(&"text: apricot".into())
    );
    assert_eq!(
        conversation(&machine, &session).as_deref(),
        Some(stored.as_str())
    );
    assert_eq!(mode(), full_mode);
    assert_eq!(
        modes(&machine),
        ["full-access", careful.word(), "full-access", "full-access"]
    );

    let base = machine.folder().join("private/agents/fenced");
    let folder = base
        .join(if agent == "opencode" {
            "opencode-sessions"
        } else {
            agent
        })
        .join(key);
    assert!(folder.is_dir());
    assert_eq!(
        machine.ask(Request::Delete {
            session: session.clone(),
            anyway: true
        }),
        Reply::Done
    );
    assert!(!folder.exists());
    if agent == "opencode" {
        assert!(!state.exists(), "OpenCode should remove its own copy");
    }
    assert!(conversation(&machine, &session).is_none());
    // The fake agent writes one line per message.
    let expected = [first, work, queued, again].map(|message| message.replace('\n', " | "));
    assert_eq!(machine.messages(), expected);
    assert!(machine.programs().is_empty());
    assert!(machine.stop().0.success());
    assert!(machine.programs().is_empty());
}

#[test]
fn opencode_reopens_in_the_selected_mode_and_deletes_its_copy() {
    check_lifetime("opencode", Ask, "ask", "allow");
}

#[test]
fn antigravity_reopens_in_the_selected_mode_and_deletes_its_copy() {
    check_lifetime("antigravity", AcceptEdits, "accept-edits", "default");
}

#[test]
fn gemini_reopens_in_the_selected_mode_and_deletes_its_copy() {
    check_lifetime("gemini", AcceptEdits, "autoEdit", "yolo");
}
