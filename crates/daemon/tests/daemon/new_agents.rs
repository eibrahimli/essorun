//! Permission changes and conversation lifetime for the three new agents.

use std::{fs, os::unix::fs::MetadataExt, path::Path};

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

#[test]
fn fenced_folders_are_cleaned_after_a_crash() {
    let mut machine = Machine::new();
    let home = machine.home().join("user");
    std::fs::create_dir(&home).unwrap();
    machine.settings["agent_env"] = json!({
        "HOME": home, "ESSORUN_OPEN_FOLDER": machine.fake()
    });
    let preexisting = machine.project().join(".agent");
    std::fs::create_dir(&preexisting).unwrap();
    let filled = machine.project().join("_agents");
    machine.start_and_die_at("agent-started");
    machine.wait_until_answers();
    machine.add_project();
    let mut new = machine.new_session("say hi");
    new.agent = "antigravity".into();
    new.new_worktree = false;
    let session = new.id.clone();
    assert!(matches!(
        machine.ask(Request::Start(new)),
        Reply::Session(_)
    ));
    machine.wait_until_dead();
    assert_eq!(conversation(&machine, &session), None);
    let made = machine.project().join(".agents");
    assert!(made.is_dir());
    let one = || {
        let data = made.symlink_metadata().ok()?;
        Some((data.ino(), data.created().ok()))
    };
    let before = one();
    std::fs::write(filled.join("keep"), "sample").unwrap();

    let fenced = machine.folder().join("private/agents/fenced");
    let sessions = fenced.join("antigravity");
    assert_eq!(std::fs::read_dir(&sessions).unwrap().count(), 1);
    let shared = fenced.join("opencode/data");
    std::fs::create_dir_all(&shared).unwrap();
    let database = shared.join("opencode.db");
    std::fs::write(&database, "sample").unwrap();
    let orphan = fenced
        .join("opencode-sessions")
        .join("0123456789abcdef0123456789abcdef");
    std::fs::create_dir_all(&orphan).unwrap();

    machine.start();
    // The message goes on by itself, so the next agent can have made a new one already.
    assert_ne!(one(), before);
    assert!(preexisting.is_dir() && filled.join("keep").is_file());
    assert!(!orphan.exists());
    assert_eq!(std::fs::read(&database).unwrap(), b"sample");
    assert_eq!(std::fs::read_dir(&sessions).unwrap().count(), 1);
    assert_eq!(
        machine.ask(Request::Delete {
            session,
            anyway: true
        }),
        Reply::Done
    );
    assert_eq!(std::fs::read_dir(&sessions).unwrap().count(), 0);
    assert_eq!(std::fs::read(database).unwrap(), b"sample");
}

/// On a Mac, an agent could do this in some sandboxes. The next start must not open
/// what the link leads to.
#[test]
fn a_link_in_the_place_of_a_workspace_is_refused() {
    let mut machine = machine_for("gemini");
    let mut new = machine.new_session("say hi");
    new.agent = "gemini".into();
    let session = new.id.clone();
    let reply = machine.ask(Request::Start(new));
    assert!(matches!(reply, Reply::Session(_)), "{reply:?}");
    let workspace = machine.wait_for(&session, SessionState::Ready).workspace;
    machine.kill();
    let elsewhere = machine.home().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::rename(&workspace, machine.home().join("aside")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &workspace).unwrap();
    machine.start();
    machine.say(&session, "write made.txt x");
    machine.wait_for(&session, SessionState::Failed);
    assert_eq!(machine.messages(), ["say hi"]);
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}
