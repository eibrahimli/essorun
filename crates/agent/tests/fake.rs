//! The whole way through a real program, with the fake agent.

use std::{path::Path, time::Duration};

use essorun_agent::{
    Agent, AgentCommand, AgentEvent, AgentKind, Error, PermissionAsk, SessionLimits, StartOptions,
    ToolState, TurnEnd, process,
};
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};

struct Place {
    state: tempfile::TempDir,
    workspace: tempfile::TempDir,
    temp: tempfile::TempDir,
}

impl Place {
    fn new() -> Self {
        Self {
            state: tempfile::tempdir().unwrap(),
            workspace: tempfile::tempdir().unwrap(),
            temp: tempfile::tempdir().unwrap(),
        }
    }

    fn command(&self, extra: &[&str]) -> AgentCommand {
        let mut args = vec!["--state".into(), self.state.path().into()];
        args.extend(extra.iter().map(Into::into));
        AgentCommand {
            program: essorun_fake_agent::path(),
            args,
            env: Vec::new(),
        }
    }

    fn options(&self, kind: AgentKind) -> StartOptions {
        StartOptions {
            kind,
            limits: SessionLimits {
                workspace: self.workspace.path().into(),
                temp: self.temp.path().into(),
                read_only: vec!["/project/.git".into()],
                hidden: vec!["/keys".into()],
            },
            rules: Some("Be kind.".into()),
        }
    }

    async fn start(&self, extra: &[&str]) -> (Agent, UnboundedReceiver<AgentEvent>) {
        let options = self.options(AgentKind::Codex);
        Agent::start(&self.command(extra), options).await.unwrap()
    }

    fn state_of(&self, session: &str) -> serde_json::Value {
        let file = self.state.path().join(format!("{session}.json"));
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }
}

/// Reads until the turn ends. Permission questions are refused.
async fn turn(events: &mut UnboundedReceiver<AgentEvent>) -> (String, TurnEnd) {
    turn_with(events, PermissionAsk::refuse).await
}

async fn turn_with(
    events: &mut UnboundedReceiver<AgentEvent>,
    answer: impl Fn(PermissionAsk),
) -> (String, TurnEnd) {
    let mut text = String::new();
    loop {
        let event = timeout(Duration::from_secs(20), events.recv()).await;
        match event.expect("the agent answers").expect("the line is open") {
            AgentEvent::Text(piece) => text.push_str(&piece),
            AgentEvent::Notice(notice) => text.push_str(&format!("[{notice}]")),
            AgentEvent::Permission(ask) => answer(ask),
            AgentEvent::TurnEnded(end) => return (text, end),
            AgentEvent::Gone => panic!("the agent is gone after: {text}"),
            _ => {}
        }
    }
}

fn alive(pid: i32) -> bool {
    process::list().iter().any(|process| process.pid == pid)
}

#[tokio::test]
async fn a_message_gets_its_answer_in_order() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    let opened = agent.open().await.unwrap();
    let mode = opened.settings.iter().find(|one| one.id == "mode").unwrap();
    assert_eq!(mode.current, "workspace-write");
    agent
        .send("say one\nsay two\ngarbage\nstrange\nsay three")
        .unwrap();
    assert_eq!(
        turn(&mut events).await,
        ("onetwothree".into(), TurnEnd::Done)
    );
    assert_eq!(agent.stop().await, Default::default());
}

#[tokio::test]
async fn a_conversation_continues_after_a_hard_kill() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    let id = agent.open().await.unwrap().id;
    agent.send("remember papaya").unwrap();
    turn(&mut events).await;
    let pid = agent.pid();
    drop(agent);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!alive(pid));

    let (mut agent, mut events) = place.start(&[]).await;
    let opened = agent.continue_session(&id).await.unwrap();
    let mode = opened.settings.iter().find(|one| one.id == "mode").unwrap();
    assert_eq!(mode.current, "workspace-write", "the limits are set again");
    agent.send("recall").unwrap();
    assert_eq!(turn(&mut events).await.0, "papaya");
    agent.stop().await;
}

#[tokio::test]
async fn an_unknown_conversation_is_not_started_again() {
    let place = Place::new();
    let (mut agent, _events) = place.start(&[]).await;
    let error = agent.continue_session("something").await.unwrap_err();
    assert!(matches!(error, Error::ConversationMissing), "{error}");
    assert!(matches!(
        agent.send("say hi"),
        Err(Error::ConversationMissing)
    ));
    agent.stop().await;

    let (mut agent, _events) = place.start(&["--no-continue"]).await;
    let error = agent.continue_session("something").await.unwrap_err();
    assert!(matches!(error, Error::CannotContinue), "{error}");
    agent.stop().await;
    assert!(essorun_fake_agent::messages(place.state.path()).is_empty());
}

#[tokio::test]
async fn claude_code_gets_its_sandbox_settings_both_times() {
    let place = Place::new();
    let options = place.options(AgentKind::ClaudeCode);
    let (mut agent, _events) = Agent::start(&place.command(&[]), options.clone())
        .await
        .unwrap();
    let id = agent.open().await.unwrap().id;
    let first = place.state_of(&id);
    agent.stop().await;
    let (mut agent, _events) = Agent::start(&place.command(&[]), options).await.unwrap();
    agent.continue_session(&id).await.unwrap();
    let second = place.state_of(&id);
    agent.stop().await;
    for state in [first, second] {
        assert_eq!(state["mode"], "acceptEdits");
        let settings = &state["meta"]["claudeCode"]["options"]["settings"];
        assert_eq!(settings["sandbox"]["enabled"], true);
        assert_eq!(settings["sandbox"]["failIfUnavailable"], true);
        assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
        assert_eq!(
            settings["permissions"]["blockWritesOutsideWorkingDirectories"],
            true
        );
        assert_eq!(settings["sandbox"]["filesystem"]["denyRead"][0], "/keys");
        let read_only = &settings["sandbox"]["filesystem"]["denyWrite"][0];
        assert_eq!(read_only, "/project/.git");
        assert_eq!(settings["permissions"]["deny"][0], "Read(//keys/**)");
        assert_eq!(settings["disableAllHooks"], true);
        let options = &state["meta"]["claudeCode"]["options"];
        assert_eq!(options["settingSources"], serde_json::json!([]));
        assert_eq!(options["strictMcpConfig"], true);
        let rules = state["meta"]["systemPrompt"]["append"].as_str().unwrap();
        assert!(rules.contains("CLAUDE.md") && rules.ends_with("Be kind."));
    }
}

#[tokio::test]
async fn permission_is_refused_allowed_or_dropped() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("ask rm -r something").unwrap();
    assert_eq!(turn(&mut events).await.0, "refused");
    agent.send("ask push the branch").unwrap();
    let allow = |ask: PermissionAsk| {
        assert_eq!(ask.step.title.as_deref(), Some("push the branch"));
        assert!(ask.allow_once());
    };
    assert_eq!(turn_with(&mut events, allow).await.0, "allowed");
    agent.send("ask nobody").unwrap();
    assert_eq!(turn_with(&mut events, drop).await.0, "refused");
    agent.send("ask with a wrong answer").unwrap();
    assert_eq!(
        turn_with(&mut events, |ask| ask.choose("made up")).await.0,
        "refused"
    );
    agent.stop().await;
}

#[tokio::test]
async fn the_output_of_a_command_arrives_in_pieces() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("run echo one; echo two; exit 3").unwrap();
    let (mut output, mut exit, mut state) = (String::new(), None, None);
    loop {
        match events.recv().await.expect("the line is open") {
            AgentEvent::Tool(step) => {
                output.push_str(&step.more_output.unwrap_or_default());
                exit = step.exit.or(exit);
                state = step.state.or(state);
            }
            AgentEvent::TurnEnded(_) => break,
            _ => {}
        }
    }
    assert_eq!((output.as_str(), exit), ("one\ntwo\n", Some(3)));
    assert_eq!(state, Some(ToolState::Failed));
    agent.stop().await;
}

#[tokio::test]
async fn work_can_be_cancelled() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("wait 60000\nsay never").unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    agent.cancel().unwrap();
    assert_eq!(turn(&mut events).await, (String::new(), TurnEnd::Cancelled));
    agent.send("say still here").unwrap();
    assert_eq!(turn(&mut events).await.0, "still here");
    agent.stop().await;
}

#[tokio::test]
async fn an_error_ends_only_the_turn() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("fail out of credit").unwrap();
    assert_eq!(
        turn(&mut events).await,
        ("[out of credit]".into(), TurnEnd::Failed)
    );
    agent.send("say again").unwrap();
    assert_eq!(turn(&mut events).await.0, "again");
    agent.stop().await;
}

#[tokio::test]
async fn a_crash_is_noticed() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("crash").unwrap();
    let gone = async {
        while let Some(event) = events.recv().await {
            if matches!(event, AgentEvent::Gone) {
                return;
            }
        }
        panic!("nobody said that the agent is gone");
    };
    timeout(Duration::from_secs(10), gone).await.unwrap();
    assert!(agent.stop().await.left_running.is_empty());
}

#[tokio::test]
async fn nothing_is_left_running() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("leave 300").unwrap();
    let child: i32 = turn(&mut events).await.0.parse().unwrap();
    let pid = agent.pid();
    assert!(alive(child) && alive(pid));
    let report = agent.stop().await;
    assert!(report.left_running.is_empty());
    assert!(!alive(child), "a program in another group was left running");
    assert!(!alive(pid));
}

/// The program starts another one and ends at once, so nobody can see that
/// they belong together. Only a control group finds it.
#[tokio::test]
async fn a_program_that_hides_is_found_in_a_control_group() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    if !agent.is_caged() {
        eprintln!("not tested: there is no control group here");
        return;
    }
    agent.open().await.unwrap();
    agent
        .send("run setsid sleep 300 > /dev/null 2>&1 & echo $! > pid")
        .unwrap();
    turn(&mut events).await;
    let child = std::fs::read_to_string(place.workspace.path().join("pid")).unwrap();
    let child: i32 = child.trim().parse().unwrap();
    assert!(alive(child));
    let report = agent.stop().await;
    assert!(report.left_running.is_empty());
    assert!(!alive(child));
}

#[tokio::test]
async fn codex_gets_limits_that_a_project_cannot_change() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent
        .send("run printf %s \"$CODEX_CONFIG\" > config; printf %s \"$TMPDIR\" > temp")
        .unwrap();
    turn(&mut events).await;
    agent.stop().await;
    let read = |name| std::fs::read_to_string(place.workspace.path().join(name)).unwrap();
    let config: serde_json::Value = serde_json::from_str(&read("config")).unwrap();
    let workspace = place.workspace.path().to_str().unwrap();
    let temp = place.temp.path().to_str().unwrap();
    assert_eq!(read("temp"), temp);
    assert_eq!(config["projects"][workspace]["trust_level"], "untrusted");
    assert_eq!(config["features"]["hooks"], false);
    let rules = config["developer_instructions"].as_str().unwrap();
    assert!(rules.contains("AGENTS.md") && rules.ends_with("Be kind."));
    let files = &config["permissions"]["essorun"]["filesystem"];
    assert_eq!(files["/keys"], "deny");
    assert_eq!(files["/project/.git"], "read");
    assert_eq!(files[temp], "write");
}

#[tokio::test]
async fn the_agent_gets_only_the_clean_environment() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent
        .send("run env | cut -d= -f1 | sort > names.txt")
        .unwrap();
    turn(&mut events).await;
    agent.stop().await;
    let names = std::fs::read_to_string(place.workspace.path().join("names.txt")).unwrap();
    let allowed = [
        "HOME",
        "USER",
        "LOGNAME",
        "SHELL",
        "PATH",
        "TMPDIR",
        "TERM",
        "LANG",
        "TZ",
        // Our own limits for Codex.
        "CODEX_CONFIG",
        "INITIAL_AGENT_MODE",
        // The shell of the fake agent adds these itself.
        "PWD",
        "OLDPWD",
        "SHLVL",
        "_",
    ];
    for name in names.lines() {
        assert!(allowed.contains(&name), "{name} reached the agent");
    }
}

#[tokio::test]
async fn a_missing_login_has_a_clear_error() {
    let place = Place::new();
    let (mut agent, _events) = place.start(&["--signed-out"]).await;
    let error = agent.open().await.unwrap_err();
    assert!(matches!(error, Error::SignInNeeded), "{error}");
    agent.stop().await;
}

#[tokio::test]
async fn a_program_that_ends_at_once_is_an_error() {
    let place = Place::new();
    let command = AgentCommand {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "echo it is broken >&2; exit 1".into()],
        env: Vec::new(),
    };
    let result = Agent::start(&command, place.options(AgentKind::Codex)).await;
    let error = result.err().expect("it cannot work");
    assert!(error.to_string().contains("it is broken"), "{error}");
    assert!(Path::new("/bin/sh").exists());
}
