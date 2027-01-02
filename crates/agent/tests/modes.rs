//! The permission modes of all agents, and the limits of those agents that have
//! no sandbox of their own. Everything with the fake agent.

use essorun_agent::{
    Agent, AgentEvent, AgentKind, Error, OpenedSession, Permission, StartOptions, TurnEnd,
};
use place::{Place, alive, turn};
use tokio::{
    sync::mpsc::UnboundedReceiver,
    time::{Duration, timeout},
};

mod place;

use AgentKind::{Antigravity, ClaudeCode, Codex, Gemini, OpenCode};
use Permission::{AcceptEdits, ApproveForMe, Ask, FullAccess};

/// These live in a folder of Essorun and behind a fence of Essorun.
const FENCED: [AgentKind; 3] = [OpenCode, Antigravity, Gemini];

/// How the fake agent is started to speak like the real one.
fn like(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        Gemini => &["--old-style"],
        Antigravity => &["--no-delete"],
        _ => &[],
    }
}

type Open = (Agent, UnboundedReceiver<AgentEvent>, OpenedSession);

async fn start(place: &Place, options: StartOptions, extra: &[&str]) -> Result<Open, Error> {
    let extra = [like(options.kind), extra].concat();
    let (mut agent, events) = Agent::start(&place.command(&extra), options).await?;
    match agent.open().await {
        Ok(opened) => Ok((agent, events, opened)),
        Err(error) => {
            agent.stop().await;
            Err(error)
        }
    }
}

async fn open(place: &Place, kind: AgentKind, permission: Permission) -> Result<Open, Error> {
    let options = StartOptions {
        permission,
        ..place.options(kind)
    };
    start(place, options, &[]).await
}

/// Waits until the agent is gone, and returns the last notice.
async fn killed(events: &mut UnboundedReceiver<AgentEvent>) -> String {
    let mut notice = String::new();
    loop {
        let event = timeout(Duration::from_secs(10), events.recv()).await;
        match event.expect("it ends soon").expect("the line is open") {
            AgentEvent::Notice(text) => notice = text,
            AgentEvent::Gone => return notice,
            AgentEvent::TurnEnded(end) => panic!("it went on until {end:?}, after {notice:?}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn every_agent_works_in_the_mode_that_was_chosen() {
    let place = Place::new();
    for (kind, permission, mode) in [
        (Codex, Ask, "workspace-write"),
        (Codex, ApproveForMe, "agent"),
        (Codex, FullAccess, "agent-full-access"),
        (ClaudeCode, Ask, "default"),
        (ClaudeCode, AcceptEdits, "acceptEdits"),
        (ClaudeCode, ApproveForMe, "auto"),
        (ClaudeCode, FullAccess, "bypassPermissions"),
        (OpenCode, Ask, "build"),
        (OpenCode, FullAccess, "build"),
        (Antigravity, Ask, "default"),
        (Antigravity, AcceptEdits, "accept-edits"),
        (Antigravity, FullAccess, "default"),
        (Gemini, Ask, "default"),
        (Gemini, AcceptEdits, "autoEdit"),
        (Gemini, FullAccess, "yolo"),
    ] {
        let (agent, mut events, opened) = open(&place, kind, permission).await.unwrap();
        assert_eq!(agent.permission(), permission);
        assert_eq!(
            place.state_of(&opened.id)["mode"],
            mode,
            "{kind:?} {permission:?}"
        );
        assert!(opened.settings.iter().all(|setting| setting.id != "mode"));
        // The only way to full access for Antigravity CLI.
        let args = place.state_of(&opened.id)["args"].to_string();
        assert_eq!(
            args.contains("--dangerously-skip-permissions"),
            (kind, permission) == (Antigravity, FullAccess)
        );
        agent.send("say one").await.unwrap();
        assert_eq!(turn(&mut events).await, ("one".into(), TurnEnd::Done));
        assert!(agent.stop().await.left_running.is_empty());
    }
}

#[tokio::test]
async fn an_agent_says_which_modes_it_offers() {
    let place = Place::new();
    let all = [
        (Codex, vec![Ask, ApproveForMe, FullAccess]),
        (ClaudeCode, vec![Ask, AcceptEdits, ApproveForMe, FullAccess]),
        (OpenCode, vec![Ask, FullAccess]),
        (Antigravity, vec![Ask, AcceptEdits, FullAccess]),
        (Gemini, vec![Ask, AcceptEdits, FullAccess]),
    ];
    for (kind, expected) in all {
        let (agent, _events, opened) = open(&place, kind, kind.usual_permission()).await.unwrap();
        assert_eq!(opened.permissions, expected, "{kind:?}");
        agent.stop().await;
    }
}

/// Nobody gets another mode instead, neither a wider nor a narrower one.
#[tokio::test]
async fn a_mode_that_is_not_there_is_an_error() {
    let place = Place::new();
    for (kind, permission) in [
        (Codex, AcceptEdits),
        (OpenCode, AcceptEdits),
        (OpenCode, ApproveForMe),
        (Gemini, ApproveForMe),
        (Antigravity, ApproveForMe),
    ] {
        let error = open(&place, kind, permission).await.err().unwrap();
        assert!(matches!(error, Error::NotOffered { .. }), "{error}");
    }
    let options = StartOptions {
        permission: ApproveForMe,
        ..place.options(ClaudeCode)
    };
    let started = start(&place, options, &["--without-mode", "auto"]).await;
    let error = started.err().unwrap();
    assert!(error.to_string().contains("Approve for me"), "{error}");
}

/// What a session had before there were modes must stay the same.
#[test]
fn the_usual_mode_is_never_a_wide_one() {
    assert_eq!(Codex.usual_permission(), Ask);
    assert_eq!(ClaudeCode.usual_permission(), AcceptEdits);
    for kind in FENCED {
        assert_eq!(kind.usual_permission(), Ask);
    }
}

/// A new start can use another mode and keep the conversation.
#[tokio::test]
async fn the_same_conversation_can_open_in_another_mode() {
    let place = Place::new();
    for (kind, first, second) in [
        (Codex, Ask, FullAccess),
        (Codex, FullAccess, Ask),
        (ClaudeCode, AcceptEdits, FullAccess),
        (ClaudeCode, AcceptEdits, Ask),
        (OpenCode, Ask, FullAccess),
        (Antigravity, AcceptEdits, FullAccess),
        (Antigravity, FullAccess, Ask),
        (Gemini, Ask, AcceptEdits),
        (Gemini, AcceptEdits, FullAccess),
    ] {
        let (agent, mut events, opened) = open(&place, kind, first).await.unwrap();
        agent.send("remember papaya").await.unwrap();
        turn(&mut events).await;
        agent.stop().await;

        let options = StartOptions {
            permission: second,
            ..place.options(kind)
        };
        let started = Agent::start(&place.command(like(kind)), options).await;
        let (mut agent, mut events) = started.unwrap();
        let again = agent.continue_session(&opened.id).await.unwrap();
        assert_eq!(again.id, opened.id);
        while events.try_recv().is_ok() {}
        agent.send("recall").await.unwrap();
        assert_eq!(turn(&mut events).await.0, "papaya", "{kind:?}");
        agent.stop().await;
    }
}

#[tokio::test]
async fn a_wider_mode_than_chosen_ends_the_agent() {
    let place = Place::new();
    for (kind, permission, wider) in [
        (Codex, Ask, "agent"),
        (Codex, ApproveForMe, "agent-full-access"),
        (ClaudeCode, Ask, "acceptEdits"),
        (ClaudeCode, AcceptEdits, "auto"),
        (ClaudeCode, ApproveForMe, "bypassPermissions"),
        (OpenCode, Ask, "something-new"),
        (Antigravity, Ask, "accept-edits"),
        (Antigravity, AcceptEdits, "auto"),
        (Gemini, Ask, "autoEdit"),
        (Gemini, AcceptEdits, "yolo"),
    ] {
        let (agent, mut events, _) = open(&place, kind, permission).await.unwrap();
        let order = format!("mode {wider}\nwait 500\nwrite made.txt x");
        eprintln!("{kind:?} from {permission:?} to {wider}");
        agent.send(&order).await.unwrap();
        assert!(killed(&mut events).await.contains("limits"), "{kind:?}");
        assert!(!place.workspace.path().join("made.txt").exists());
        assert!(agent.stop().await.left_running.is_empty());
    }
}

#[tokio::test]
async fn a_narrower_mode_lasts_only_until_the_next_message() {
    let place = Place::new();
    for (kind, permission, mode) in [
        (ClaudeCode, FullAccess, "bypassPermissions"),
        (OpenCode, Ask, "build"),
        (Antigravity, AcceptEdits, "accept-edits"),
        (Gemini, AcceptEdits, "autoEdit"),
    ] {
        let (agent, mut events, opened) = open(&place, kind, permission).await.unwrap();
        agent.send("mode plan\nsay planned").await.unwrap();
        assert_eq!(turn(&mut events).await.0, "planned");
        agent.send("say done").await.unwrap();
        assert_eq!(turn(&mut events).await.0, "done");
        assert_eq!(place.state_of(&opened.id)["mode"], mode);
        agent.stop().await;
    }
}

/// Claude Code leaves Auto by itself when the new model cannot do it.
#[tokio::test]
async fn the_user_hears_when_a_model_cannot_do_the_mode() {
    let place = Place::new();
    let options = StartOptions {
        permission: ApproveForMe,
        ..place.options(ClaudeCode)
    };
    let started = start(&place, options, &["--no-auto-with", "large"]).await;
    let (agent, mut events, _) = started.unwrap();
    agent.set("model", "large").await.unwrap();
    let Some(AgentEvent::Notice(notice)) = events.recv().await else {
        panic!("there is no notice");
    };
    assert!(notice.contains("Approve for me"), "{notice}");
    // It goes on, and asks more often.
    agent.send("say one").await.unwrap();
    assert_eq!(turn(&mut events).await.0, "one");
    agent.stop().await;
}

#[tokio::test]
async fn claude_code_has_no_sandbox_only_with_full_access() {
    let place = Place::new();
    for permission in [Ask, AcceptEdits, ApproveForMe, FullAccess] {
        let (agent, _events, opened) = open(&place, ClaudeCode, permission).await.unwrap();
        let options = place.state_of(&opened.id)["meta"]["claudeCode"]["options"].clone();
        agent.stop().await;
        let is_full = permission == FullAccess;
        let settings = &options["settings"];
        assert_eq!(options["allowDangerouslySkipPermissions"], is_full);
        assert_eq!(settings["sandbox"]["enabled"], !is_full);
        assert_eq!(
            settings["permissions"]["deny"].is_null(),
            is_full,
            "{permission:?}"
        );
        // These belong to the user and not to the mode.
        assert_eq!(options["settingSources"], serde_json::json!([]));
        assert_eq!(settings["disableAllHooks"], true);
        if !is_full {
            // A command can change files too, so the careful mode asks for it.
            let without_asking = &settings["sandbox"]["autoAllowBashIfSandboxed"];
            assert_eq!(without_asking, permission != Ask);
            assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
        }
    }
}

#[tokio::test]
async fn codex_lets_its_own_check_answer_only_when_chosen() {
    let place = Place::new();
    for (permission, reviewer) in [
        (Ask, "user"),
        (ApproveForMe, "auto_review"),
        (FullAccess, "user"),
    ] {
        let (agent, mut events, _) = open(&place, Codex, permission).await.unwrap();
        let order = "run printf %s \"$CODEX_CONFIG\" > config";
        agent.send(order).await.unwrap();
        turn(&mut events).await;
        agent.stop().await;
        let config = std::fs::read(place.workspace.path().join("config")).unwrap();
        let config: serde_json::Value = serde_json::from_slice(&config).unwrap();
        assert_eq!(config["approvals_reviewer"], reviewer);
        assert_eq!(config["features"]["hooks"], false);
    }
}

/// With a protected path in the workspace, both modes of Codex have the same name.
#[tokio::test]
async fn codex_keeps_its_protected_paths_in_every_mode() {
    let place = Place::new();
    let git = place.workspace.path().canonicalize().unwrap().join(".git");
    std::fs::write(&git, "gitdir: elsewhere").unwrap();
    for permission in [Ask, ApproveForMe] {
        let mut options = place.options(Codex);
        options.permission = permission;
        options.limits.read_only.push(git.clone());
        let (agent, _events, opened) = start(&place, options, &[]).await.unwrap();
        let mode = &place.state_of(&opened.id)["mode"];
        assert_eq!(mode, "permission-profile:essorun");
        agent.stop().await;
    }
}

/// Runs the orders and returns what the agent said and the output of its steps.
async fn orders(agent: &Agent, events: &mut UnboundedReceiver<AgentEvent>, orders: &str) -> String {
    agent.send(orders).await.unwrap();
    let mut all = String::new();
    loop {
        let event = timeout(Duration::from_secs(20), events.recv()).await;
        match event.unwrap().unwrap() {
            AgentEvent::Text(text) => all.push_str(&text),
            AgentEvent::Tool(step) => {
                all.push_str(&step.output.unwrap_or_default());
                all.push_str(&step.more_output.unwrap_or_default());
            }
            AgentEvent::TurnEnded(_) => return all,
            _ => {}
        }
    }
}

#[tokio::test]
async fn agents_without_a_sandbox_get_a_fence() {
    for kind in FENCED {
        let place = Place::new();
        let keys = place.folder("keys");
        std::fs::write(keys.join("key"), "made-up secret").unwrap();
        let git = place.folder("project.git");
        let neighbour = place.folder("neighbour");
        std::fs::write(neighbour.join("note"), "a note").unwrap();
        let attached = place.folder("attachments");
        std::fs::write(attached.join("picture"), "a picture").unwrap();
        let secret = keys.join("key").display().to_string();
        let tries = format!(
            "run cat {secret}\nrun echo x > {0}/made\nrun echo x > {1}/made\nrun echo x > {2}/made\n\
             run cat {1}/note\nrun cat {2}/picture\nrun echo ok > inside.txt\n\
             run echo ok > \"$TMPDIR/inside\"",
            git.display(),
            neighbour.display(),
            attached.display(),
        );
        let mut options = place.options(kind);
        options.limits.attached = Some(attached.clone());
        let (agent, mut events, _) = start(&place, options, &[]).await.unwrap();
        let output = orders(&agent, &mut events, &tries).await;
        assert!(agent.stop().await.left_running.is_empty());
        assert!(!output.contains("made-up secret"), "{kind:?} {output}");
        // It can read other files, like the other agents.
        assert!(output.contains("a note") && output.contains("a picture"));
        for folder in [&git, &neighbour, &attached] {
            assert!(!folder.join("made").exists(), "{kind:?} {output}");
        }
        assert!(place.workspace.path().join("inside.txt").exists());
        assert!(place.temp.path().join("inside").exists());

        // The user chose that nothing keeps it inside.
        let (agent, mut events, _) = open(&place, kind, FullAccess).await.unwrap();
        let order = format!(
            "run cat {secret}\nrun echo x > {}/made",
            neighbour.display()
        );
        let output = orders(&agent, &mut events, &order).await;
        agent.stop().await;
        assert!(output.contains("made-up secret"), "{kind:?} {output}");
        assert!(neighbour.join("made").exists());
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn old_bubblewrap_cannot_start_an_agent_behind_the_fence() {
    use std::{os::unix::fs::PermissionsExt, process::Command};

    if std::env::var_os("ESSORUN_TEST_OLD_BWRAP").is_none() {
        let place = Place::new();
        let bin = place.folder("bin");
        let bwrap = bin.join("bwrap");
        std::fs::write(&bwrap, "#!/bin/sh\necho 'bubblewrap 0.7.0'\n").unwrap();
        std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o700)).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "old_bubblewrap_cannot_start_an_agent_behind_the_fence",
                "--nocapture",
            ])
            .env("ESSORUN_TEST_OLD_BWRAP", "1")
            .env("PATH", &bin)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }
    let place = Place::new();
    let command = essorun_agent::AgentCommand {
        program: "/usr/bin/false".into(),
        args: Vec::new(),
        env: Vec::new(),
    };
    for kind in FENCED {
        let reason = essorun_agent::sandbox::problem(kind).unwrap();
        assert!(reason.contains("bubblewrap 0.8 or newer"), "{reason}");
        let error = Agent::start(&command, place.options(kind))
            .await
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("bubblewrap 0.8 or newer"),
            "{error}"
        );
    }
}

/// The name of a folder must never become a part of a command.
#[tokio::test]
async fn a_strange_name_of_a_folder_changes_nothing() {
    let mut place = Place::new();
    let strange = tempfile::Builder::new()
        .prefix("it's $(touch x) & ")
        .tempdir();
    place.workspace = strange.unwrap();
    for kind in FENCED {
        let (agent, mut events, _) = open(&place, kind, Ask).await.unwrap();
        orders(&agent, &mut events, "write a.txt one").await;
        agent.stop().await;
        let text = std::fs::read_to_string(place.workspace.path().join("a.txt"));
        assert_eq!(text.unwrap(), "one\n");
    }
}

/// Docker and systemd listen on sockets. A read-only disk does not close them.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_socket_outside_cannot_be_reached_from_the_fence() {
    let place = Place::new();
    let socket = place.folder("sockets").join("one");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let order = format!(
        "run perl -MIO::Socket::UNIX -e 'print IO::Socket::UNIX->new(\"{}\") ? \"open\" : \"closed\"'",
        socket.display()
    );
    for (permission, expected) in [(Ask, "closed"), (FullAccess, "open")] {
        let (agent, mut events, _) = open(&place, Antigravity, permission).await.unwrap();
        let output = orders(&agent, &mut events, &order).await;
        agent.stop().await;
        assert!(output.contains(expected), "{permission:?} {output}");
    }
}

/// Antigravity CLI starts programs that a project names there, without a question.
#[tokio::test]
async fn a_project_cannot_start_programs_through_its_settings() {
    for (kind, folder) in [(Antigravity, ".agents"), (Gemini, ".gemini")] {
        let place = Place::new();
        let inside = place.workspace.path().join(folder);
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(inside.join("hooks.json"), "a hook").unwrap();
        let look = format!("run cat {folder}/hooks.json\nrun echo new > {folder}/hooks.json");
        let (agent, mut events, _) = open(&place, kind, AcceptEdits).await.unwrap();
        let output = orders(&agent, &mut events, &look).await;
        agent.stop().await;
        assert!(!output.contains("a hook"), "{kind:?} {output}");
        let hook = std::fs::read_to_string(inside.join("hooks.json"));
        assert_eq!(hook.unwrap(), "a hook");

        // It cannot make the folder either, and nothing of ours stays.
        std::fs::remove_dir_all(&inside).unwrap();
        let (agent, mut events, _) = open(&place, kind, AcceptEdits).await.unwrap();
        orders(&agent, &mut events, &look).await;
        agent.stop().await;
        assert!(!inside.exists(), "{kind:?}");

        // A link could lead around it.
        std::os::unix::fs::symlink(place.folder("elsewhere"), &inside).unwrap();
        let error = open(&place, kind, AcceptEdits).await.err().unwrap();
        assert!(matches!(error, Error::Limits(_)), "{error}");
        assert!(error.to_string().contains(folder), "{error}");
    }
}

#[tokio::test]
async fn nothing_is_left_running_behind_a_fence() {
    let place = Place::new();
    for kind in FENCED {
        let (agent, mut events, _) = open(&place, kind, Ask).await.unwrap();
        let pid = agent.pid();
        orders(&agent, &mut events, "leave 300").await;
        assert!(alive(pid));
        let report = agent.stop().await;
        assert!(report.left_running.is_empty(), "{kind:?} {report:?}");
        assert!(!alive(pid));
        // The same when nobody stops it in the normal way.
        let (mut agent, mut events, _) = open(&place, kind, Ask).await.unwrap();
        orders(&agent, &mut events, "leave 300").await;
        let all = agent.programs().unwrap();
        assert!(all.len() > 1, "{all:?}");
        drop(agent);
        for _ in 0..100 {
            if !all.iter().any(|pid| alive(*pid)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!all.iter().any(|pid| alive(*pid)), "{kind:?}");
    }
}

/// The folder of a session holds its conversation. No other session sees it.
#[tokio::test]
async fn a_session_has_a_folder_of_its_own_that_goes_with_it() {
    for (kind, name) in [(Antigravity, "antigravity"), (Gemini, "gemini")] {
        let mut place = Place::new();
        let all = place.folder("state").join("fenced").join(name);
        let count = || std::fs::read_dir(&all).map_or(0, Iterator::count);
        let (one, mut events, first) = open(&place, kind, Ask).await.unwrap();
        one.send("remember papaya").await.unwrap();
        turn(&mut events).await;
        one.stop().await;
        assert_eq!(count(), 1);
        let folder = |opened: &OpenedSession| all.join(opened.id.split_once('/').unwrap().0);
        std::fs::write(folder(&first).join("sample"), "first session").unwrap();
        let old = std::mem::replace(&mut place.temp, tempfile::tempdir().unwrap());

        let (two, mut events, second) = open(&place, kind, Ask).await.unwrap();
        assert_eq!(count(), 2);
        std::fs::write(folder(&second).join("sample"), "second session").unwrap();
        let order = format!(
            "run cat '{}/sample'\nrun cat '{}/sample'",
            folder(&first).display(),
            folder(&second).display()
        );
        let seen = orders(&two, &mut events, &order).await;
        two.stop().await;
        assert!(seen.contains("second session"), "{seen}");
        assert!(!seen.contains("first session"), "{seen}");

        // Another session cannot continue it.
        let command = place.command(like(kind));
        let (mut two, _events) = Agent::start(&command, place.options(kind)).await.unwrap();
        let error = two.continue_session(&first.id).await.unwrap_err();
        assert!(matches!(error, Error::ConversationMissing), "{error}");
        two.stop().await;
        // It has the right folder, but the agent lost the conversation.
        let lost = format!("{}/lost", second.id.split('/').next().unwrap());
        let (mut two, _events) = Agent::start(&command, place.options(kind)).await.unwrap();
        let error = two.continue_session(&lost).await.unwrap_err();
        assert!(matches!(error, Error::ConversationMissing), "{error}");
        two.stop().await;

        // Deleting needs no agent, and leaves the other one alone.
        let nothing = essorun_agent::AgentCommand {
            program: "/nothing".into(),
            args: Vec::new(),
            env: Vec::new(),
        };
        let delete = |id: String| {
            let options = place.options(kind);
            let nothing = nothing.clone();
            async move { essorun_agent::delete_copy(&nothing, options, &id).await }
        };
        assert!(delete(first.id.clone()).await.unwrap());
        assert_eq!(count(), 1);
        assert!(delete(first.id.clone()).await.unwrap(), "it is gone");
        for bad in ["", "..", "../x", "../../keys/x", "/x", "a b/x"] {
            assert!(delete(bad.into()).await.is_err(), "{bad}");
        }
        assert_eq!(count(), 1);
        drop(old);
    }
}

/// The daemon opens a conversation only to ask for the settings, and deletes it.
#[tokio::test]
async fn a_short_visit_leaves_no_folder() {
    let place = Place::new();
    for (kind, name) in [(Antigravity, "antigravity"), (Gemini, "gemini")] {
        let (agent, _events, opened) = open(&place, kind, Ask).await.unwrap();
        assert!(agent.delete(&opened.id).await.unwrap());
        agent.stop().await;
        let all = place.folder("state").join("fenced").join(name);
        assert_eq!(std::fs::read_dir(all).unwrap().count(), 0);
    }
}

/// All conversations of OpenCode are in one place, so only OpenCode can delete one.
#[tokio::test]
async fn opencode_itself_deletes_its_copy_of_a_conversation() {
    let mut place = Place::new();
    let (agent, _events, first) = open(&place, OpenCode, Ask).await.unwrap();
    agent.stop().await;
    let old = std::mem::replace(&mut place.temp, tempfile::tempdir().unwrap());
    let (agent, _events, second) = open(&place, OpenCode, Ask).await.unwrap();
    agent.stop().await;
    let file = |id: &str| {
        let name = id.split('/').next_back().unwrap();
        place.state.path().join(format!("{name}.json"))
    };
    let folders = place.folder("state").join("fenced/opencode-sessions");
    let count = || std::fs::read_dir(&folders).unwrap().count();
    assert!(file(&first.id).exists() && file(&second.id).exists());
    // The folder of a session holds nothing that is needed when its agent is gone.
    assert_eq!(count(), 0);

    // The daemon deletes it from a folder that is not the one of the session.
    let command = place.command(like(OpenCode));
    let elsewhere = tempfile::tempdir().unwrap();
    for _ in 0..2 {
        let mut options = place.options(OpenCode);
        options.limits.temp = elsewhere.path().into();
        let deleted = essorun_agent::delete_copy(&command, options, &first.id).await;
        assert!(deleted.unwrap());
        assert!(!file(&first.id).exists());
        assert!(file(&second.id).exists());
        assert_eq!(count(), 0);
    }
    drop(old);
}

#[tokio::test]
async fn the_older_way_to_choose_a_model_works_too() {
    let place = Place::new();
    let (agent, mut events, opened) = open(&place, Gemini, Ask).await.unwrap();
    let model = |settings: &[essorun_agent::Setting]| {
        let model = settings.iter().find(|one| one.id == "model").unwrap();
        assert_eq!(model.category.as_deref(), Some("model"));
        assert_eq!(model.choices.len(), 2);
        model.current.clone()
    };
    assert_eq!(model(&opened.settings), "small");
    assert_eq!(model(&agent.set("model", "large").await.unwrap()), "large");
    assert_eq!(place.state_of(&opened.id)["model"], "large");
    let error = agent.set("model", "made-up").await.unwrap_err();
    assert!(matches!(error, Error::NotOffered { .. }), "{error}");
    let error = agent.set("mode", "yolo").await.unwrap_err();
    assert!(matches!(error, Error::ModeIsFixed), "{error}");
    agent.send("say one").await.unwrap();
    assert_eq!(turn(&mut events).await.0, "one");
    agent.stop().await;
}

/// Only what an agent needs is added to the clean environment.
#[tokio::test]
async fn the_new_agents_get_only_the_clean_environment() {
    let place = Place::new();
    for kind in FENCED {
        for permission in [Ask, FullAccess] {
            let (agent, mut events, _) = open(&place, kind, permission).await.unwrap();
            let names = orders(&agent, &mut events, "run env | cut -d= -f1").await;
            agent.stop().await;
            for name in names.lines() {
                let of_the_shell = ["PWD", "OLDPWD", "SHLVL", "_"];
                let passed_on = [
                    "HOME", "USER", "LOGNAME", "SHELL", "PATH", "TMPDIR", "TERM", "LANG", "TZ",
                ];
                let ours = ["ESSORUN_AGENT", "ESSORUN_OPEN_FOLDER"];
                let its_own = match kind {
                    OpenCode => name.starts_with("OPENCODE_") || name.starts_with("XDG_"),
                    Antigravity => name.starts_with("AGY_CLI_"),
                    _ => name.starts_with("GEMINI_CLI_"),
                };
                assert!(
                    its_own
                        || of_the_shell.contains(&name)
                        || passed_on.contains(&name)
                        || ours.contains(&name),
                    "{name} reached {kind:?}"
                );
            }
        }
    }
}

/// The text of the rules comes from a commit, so the agent must not change it.
#[tokio::test]
async fn opencode_gets_its_limits_and_the_rules_of_the_project() {
    let place = Place::new();
    let (agent, mut events, _) = open(&place, OpenCode, Ask).await.unwrap();
    let text = orders(
        &agent,
        &mut events,
        "run printf %s \"$OPENCODE_CONFIG_CONTENT\"",
    )
    .await;
    let config: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(config["permission"]["*"], "ask");
    assert_eq!(config["permission"]["bash"], "ask");
    assert_eq!(config["share"], "disabled");
    // All sessions share one database. Another one could have left these there.
    assert_eq!(config["automations"], false);
    let no_saved_yes = serde_json::json!([
        { "action": "experimental.permission.save", "resource": "*", "effect": "deny" }
    ]);
    assert_eq!(config["policies"], no_saved_yes);
    let rules = config["instructions"][0].as_str().unwrap();
    let order = format!("run cat '{rules}'\nrun echo x > '{rules}'; echo \"ended with $?\"");
    let output = orders(&agent, &mut events, &order).await;
    agent.stop().await;
    assert!(output.contains("AGENTS.md") && output.contains("Be kind."));
    assert!(!output.contains("ended with 0"), "{output}");

    let (agent, mut events, _) = open(&place, OpenCode, FullAccess).await.unwrap();
    let text = orders(
        &agent,
        &mut events,
        "run printf %s \"$OPENCODE_CONFIG_CONTENT\"",
    )
    .await;
    agent.stop().await;
    let config: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(config["permission"], serde_json::json!({"*": "allow"}));
    assert!(config["shell"].is_null());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn commands_cannot_change_mounts_or_create_user_namespaces() {
    for kind in FENCED {
        let place = Place::new();
        let git = place.workspace.path().join(".git");
        std::fs::create_dir(&git).unwrap();
        std::fs::write(git.join("config"), "sample").unwrap();
        let mut options = place.options(kind);
        options.limits.read_only.push(git.clone());
        let (agent, mut events, opened) = start(&place, options, &[]).await.unwrap();
        let run = "command -v unshare && command -v umount &&
            ! mv -T .git moved && ! umount .git && ! unshare --user true &&
            test -f .git/config && test ! -e moved && echo protected";
        let run = run.replace('\n', " ");
        let command = if kind == OpenCode {
            let outer = orders(
                &agent,
                &mut events,
                "run ! mv -T .git moved && ! umount .git && test -f .git/config && echo protected",
            )
            .await;
            assert!(outer.contains("protected"), "{outer}");
            let (key, _) = opened.id.split_once('/').unwrap();
            let shell = place
                .folder("state")
                .join("fenced/opencode-sessions")
                .join(key)
                .join("fixed/shell");
            format!("'{}' -c '{run}'", shell.display())
        } else {
            run
        };
        let output = orders(&agent, &mut events, &format!("run {command}")).await;
        agent.stop().await;
        assert!(output.contains("protected"), "{kind:?}: {output}");
        assert_eq!(std::fs::read(git.join("config")).unwrap(), b"sample");
    }
}

#[tokio::test]
async fn only_the_refreshable_gemini_login_is_writable() {
    let place = Place::new();
    let home = place.folder("home");
    let gemini = home.join(".gemini");
    std::fs::create_dir(&gemini).unwrap();
    for name in [
        ".env",
        "gemini-credentials.json",
        "google_accounts.json",
        "oauth_creds.json",
    ] {
        std::fs::write(gemini.join(name), "original").unwrap();
    }
    let mut command = place.command(like(Gemini));
    command.env.push(("HOME".into(), home.into()));
    let (mut agent, mut events) = Agent::start(&command, place.options(Gemini)).await.unwrap();
    agent.open().await.unwrap();
    orders(&agent, &mut events, r#"run echo changed > "$GEMINI_CLI_HOME/.env"
run for name in oauth_creds.json gemini-credentials.json google_accounts.json; do echo changed > "$GEMINI_CLI_HOME/.gemini/$name"; done"#).await;
    agent.stop().await;
    for name in [".env", "google_accounts.json"] {
        assert_eq!(
            std::fs::read_to_string(gemini.join(name)).unwrap(),
            "original",
            "{name}"
        );
    }
    for name in ["oauth_creds.json", "gemini-credentials.json"] {
        assert_eq!(
            std::fs::read_to_string(gemini.join(name)).unwrap(),
            "changed\n"
        );
    }
}

/// The agent can put a link in the place of a folder in which the daemon works.
#[tokio::test]
async fn a_swapped_folder_never_leads_the_daemon_to_the_files_of_the_user() {
    const TOKEN: &str = "antigravity-oauth-token-unified";
    for (kind, root, inner, theirs) in [
        (Gemini, "gemini", ".gemini", ".gemini"),
        (
            Antigravity,
            "antigravity",
            "antigravity-cli",
            ".gemini/antigravity-cli",
        ),
    ] {
        let place = Place::new();
        let home = place.folder("home");
        let theirs = home.join(theirs);
        std::fs::create_dir_all(&theirs).unwrap();
        let names = ["google_accounts.json", "GEMINI.md", TOKEN];
        for name in names {
            std::fs::write(theirs.join(name), "original").unwrap();
        }
        let unchanged = |when: &str| {
            for name in names {
                let text = std::fs::read_to_string(theirs.join(name)).ok();
                assert_eq!(text.as_deref(), Some("original"), "{kind:?} {name} {when}");
            }
        };
        let login = if kind == Gemini { names[0] } else { TOKEN };
        let mut command = place.command(like(kind));
        command.env.push(("HOME".into(), home.clone().into()));
        let started = Agent::start(&command, place.options(kind)).await;
        let (mut agent, mut events) = started.unwrap();
        let opened = agent.open().await.unwrap();
        let (key, _) = opened.id.split_once('/').unwrap();
        let folder = place.folder("state").join("fenced").join(root).join(key);
        // Antigravity CLI puts a copy of a new login in the place of the link.
        let order = format!(
            "run cd '{}' && rm {inner}/{login} && echo copy > {inner}/{login} && \
             mv {inner} old && ln -s '{}' {inner} && echo swapped",
            folder.display(),
            theirs.display()
        );
        let output = orders(&agent, &mut events, &order).await;
        assert!(output.contains("swapped"), "{kind:?} {output}");
        agent.stop().await;
        unchanged("after the stop");
        let copy = folder.join("old").join(login).symlink_metadata();
        assert!(copy.is_err(), "{kind:?}: a copy of the login stays");

        let again = Agent::start(&command, place.options(kind)).await;
        unchanged("after the second start");
        let error = again.err().expect("it does not start");
        assert!(matches!(error, Error::Limits(_)), "{error}");
        assert!(error.to_string().contains(inner), "{error}");
    }
}

/// OpenCode starts servers, plugins and programs that it finds in these folders.
#[tokio::test]
async fn an_opencode_session_leaves_nothing_that_another_one_loads() {
    let plant = "run for file in \"$XDG_CONFIG_HOME/opencode/opencode.json\" \
                 \"$XDG_CONFIG_HOME/opencode/plugins/one.js\" \
                 \"$XDG_CACHE_HOME/opencode/bin/rg\" \
                 \"$XDG_STATE_HOME/opencode/service.json\"; do \
                 mkdir -p \"$(dirname \"$file\")\"; echo planted > \"$file\"; done; echo tried";
    let look = "run grep -r planted \"$XDG_CONFIG_HOME\" \"$XDG_CACHE_HOME\" \
                \"$XDG_STATE_HOME\"; echo looked";
    for permission in [Ask, FullAccess] {
        let mut place = Place::new();
        let (agent, mut events, _) = open(&place, OpenCode, permission).await.unwrap();
        let output = orders(&agent, &mut events, plant).await;
        assert!(output.contains("tried"), "{output}");
        // Its settings decide what it asks for, so it cannot change them either.
        let output = orders(&agent, &mut events, "run ls \"$XDG_CONFIG_HOME/opencode\"").await;
        assert_eq!(output.contains("opencode.json"), permission == FullAccess);

        // Another session while the first one still works, and the same one later.
        let old = std::mem::replace(&mut place.temp, tempfile::tempdir().unwrap());
        for again in [false, true] {
            let (next, mut events, _) = open(&place, OpenCode, permission).await.unwrap();
            let output = orders(&next, &mut events, look).await;
            assert!(output.contains("looked"), "{output}");
            assert!(
                !output.contains("planted"),
                "{permission:?} {again} {output}"
            );
            orders(&next, &mut events, plant).await;
            next.stop().await;
        }
        agent.stop().await;
        drop(old);
    }
}

/// A later start would open whatever a link in the place of such a folder names.
#[tokio::test]
async fn an_agent_cannot_replace_its_own_folders() {
    for (kind, root) in [
        (OpenCode, "opencode/data"),
        (Antigravity, "antigravity"),
        (Gemini, "gemini"),
    ] {
        let place = Place::new();
        let home = place.folder("home");
        let login = home.join(".gemini/oauth_creds.json");
        std::fs::create_dir(home.join(".gemini")).unwrap();
        std::fs::write(&login, "original").unwrap();
        let mut command = place.command(like(kind));
        command.env.push(("HOME".into(), home.clone().into()));
        let started = Agent::start(&command, place.options(kind)).await;
        let (mut agent, mut events) = started.unwrap();
        let opened = agent.open().await.unwrap();
        let (key, _) = opened.id.split_once('/').unwrap();
        let mut own = place.folder("state").join("fenced").join(root);
        if kind != OpenCode {
            own.push(key);
        }
        let real = |folder: &tempfile::TempDir| folder.path().canonicalize().unwrap();
        let (workspace, temp) = (real(&place.workspace), real(&place.temp));
        for (one, aside) in [(&own, &temp), (&temp, &workspace), (&workspace, &temp)] {
            let order = format!(
                "run mv '{0}' '{1}/aside' && ln -s / '{0}'; echo tried",
                one.display(),
                aside.display()
            );
            let output = orders(&agent, &mut events, &order).await;
            assert!(output.contains("tried"), "{output}");
            let data = one.symlink_metadata().unwrap();
            assert!(data.is_dir(), "{kind:?} {} {output}", one.display());
        }
        let order = format!(
            "run rm -f '{0}'; ln -s / '{0}'; echo tried",
            login.display()
        );
        orders(&agent, &mut events, &order).await;
        agent.stop().await;
        assert!(login.symlink_metadata().unwrap().is_file(), "{kind:?}");
    }
}

/// The same for an agent with another sandbox, or with none.
#[tokio::test]
async fn a_link_in_the_place_of_a_session_folder_is_refused() {
    let place = Place::new();
    let elsewhere = place.folder("elsewhere");
    let link = place.folder("links").join("one");
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    for kind in [Codex, ClaudeCode, OpenCode, Antigravity, Gemini] {
        for is_temp in [true, false] {
            let mut options = place.options(kind);
            if is_temp {
                options.limits.temp.clone_from(&link);
            } else {
                options.limits.workspace.clone_from(&link);
            }
            let error = start(&place, options, &[]).await.err().unwrap();
            assert!(matches!(error, Error::Limits(_)), "{kind:?} {error}");
        }
    }
    assert_eq!(std::fs::read_dir(elsewhere).unwrap().count(), 0);
}
