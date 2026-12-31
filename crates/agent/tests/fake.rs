//! The whole way through a real program, with the fake agent.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use essorun_agent::{
    Agent, AgentCommand, AgentEvent, AgentKind, Error, PermissionAsk, SessionLimits, StartOptions,
    ToolState, TurnEnd, process,
};
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};

struct Place {
    state: tempfile::TempDir,
    workspace: tempfile::TempDir,
    temp: tempfile::TempDir,
    outside: tempfile::TempDir,
}

impl Place {
    fn new() -> Self {
        Self {
            state: tempfile::tempdir().unwrap(),
            workspace: tempfile::tempdir().unwrap(),
            temp: tempfile::tempdir().unwrap(),
            outside: tempfile::tempdir().unwrap(),
        }
    }

    /// A folder outside the workspace, with its real path.
    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.outside.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        folder.canonicalize().unwrap()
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
                read_only: vec![self.folder("project.git")],
                attached: None,
                hidden: vec![self.folder("keys")],
            },
            state: self.folder("state"),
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
    let all = process::list().unwrap();
    all.iter().any(|process| process.pid == pid)
}

#[tokio::test]
async fn a_message_gets_its_answer_in_order() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    let opened = agent.open().await.unwrap();
    assert_eq!(place.state_of(&opened.id)["mode"], "workspace-write");
    assert!(opened.settings.iter().all(|setting| setting.id != "mode"));
    agent
        .send("say one\nsay two\ngarbage\nstrange\nsay three")
        .await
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
    agent.send("remember papaya").await.unwrap();
    turn(&mut events).await;
    let pid = agent.pid();
    drop(agent);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!alive(pid));

    let (mut agent, mut events) = place.start(&[]).await;
    agent.continue_session(&id).await.unwrap();
    let mode = &place.state_of(&id)["mode"];
    assert_eq!(mode, "workspace-write", "the limits are set again");
    agent.send("recall").await.unwrap();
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
        agent.send("say hi").await,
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
    let (mut agent, mut events) = Agent::start(&place.command(&[]), options.clone())
        .await
        .unwrap();
    let id = agent.open().await.unwrap().id;
    let first = place.state_of(&id);
    agent.send("say one").await.unwrap();
    turn(&mut events).await;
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
        let keys = place.folder("keys").display().to_string();
        let git = place.folder("project.git").display().to_string();
        assert_eq!(settings["sandbox"]["filesystem"]["denyRead"][0], keys);
        let read_only = &settings["sandbox"]["filesystem"]["denyWrite"][0];
        assert_eq!(read_only, &git);
        let deny = settings["permissions"]["deny"].as_array().unwrap();
        for rule in [format!("Read(/{keys})"), format!("Read(/{keys}/**)")] {
            assert!(deny.contains(&rule.into()), "{deny:?}");
        }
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
    agent.send("ask rm -r something").await.unwrap();
    assert_eq!(turn(&mut events).await.0, "refused");
    agent.send("ask push the branch").await.unwrap();
    let allow = |ask: PermissionAsk| {
        assert_eq!(ask.step.title.as_deref(), Some("push the branch"));
        assert!(ask.allow_once());
    };
    assert_eq!(turn_with(&mut events, allow).await.0, "allowed");
    agent.send("ask nobody").await.unwrap();
    assert_eq!(turn_with(&mut events, drop).await.0, "refused");
    agent.send("ask with a wrong answer").await.unwrap();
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
    agent.send("run echo one; echo two; exit 3").await.unwrap();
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

/// The connectors tell the exit code of a command only to a client that asks for it.
#[tokio::test]
async fn a_blocked_command_tells_its_exit_code() {
    let place = Place::new();
    for kind in AgentKind::ALL {
        let started = Agent::start(&place.command(&[]), place.options(kind)).await;
        let (mut agent, mut events) = started.unwrap();
        agent.open().await.unwrap();
        agent.send("run echo no way out >&2; exit 7").await.unwrap();
        let (mut text, mut exit) = (String::new(), None);
        loop {
            match events.recv().await.expect("the line is open") {
                AgentEvent::Tool(step) => {
                    assert_eq!(step.output, None, "the output is not a text to show");
                    text.push_str(&step.more_output.unwrap_or_default());
                    exit = step.exit.or(exit);
                }
                AgentEvent::TurnEnded(_) => break,
                _ => {}
            }
        }
        assert_eq!((text.as_str(), exit), ("no way out\n", Some(7)), "{kind:?}");
        agent.stop().await;
    }
}

#[tokio::test]
async fn work_can_be_cancelled() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("wait 60000\nsay never").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    agent.cancel().unwrap();
    assert_eq!(turn(&mut events).await, (String::new(), TurnEnd::Cancelled));
    agent.send("say still here").await.unwrap();
    assert_eq!(turn(&mut events).await.0, "still here");
    agent.stop().await;
}

#[tokio::test]
async fn an_error_ends_only_the_turn() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("fail out of credit").await.unwrap();
    assert_eq!(
        turn(&mut events).await,
        ("[out of credit]".into(), TurnEnd::Failed)
    );
    agent.send("say again").await.unwrap();
    assert_eq!(turn(&mut events).await.0, "again");
    agent.stop().await;
}

#[tokio::test]
async fn a_crash_is_noticed() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("crash").await.unwrap();
    let gone = async {
        while let Some(event) = events.recv().await {
            match event {
                AgentEvent::Gone => return,
                // That would look like a normal answer, and somebody could try again.
                AgentEvent::TurnEnded(end) => panic!("the turn ended with {end:?}"),
                _ => {}
            }
        }
        panic!("nobody said that the agent is gone");
    };
    timeout(Duration::from_secs(10), gone).await.unwrap();
    let error = agent.send("say again").await.unwrap_err();
    assert!(matches!(error, Error::Stopped { .. }), "{error}");
    assert!(agent.stop().await.left_running.is_empty());
}

#[tokio::test]
async fn nothing_is_left_running() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("leave 300").await.unwrap();
    let child: i32 = turn(&mut events).await.0.parse().unwrap();
    let pid = agent.pid();
    assert!(alive(child) && alive(pid));
    let report = agent.stop().await;
    assert!(report.left_running.is_empty());
    assert!(!alive(child), "a program in another group was left running");
    assert!(!alive(pid));
}

/// This works only because a release build does not end at once after a panic.
#[tokio::test]
async fn a_panic_of_ours_stops_the_agent_too() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("leave 300").await.unwrap();
    let child: i32 = turn(&mut events).await.0.parse().unwrap();
    let pid = agent.pid();
    let task = tokio::spawn(async move {
        let _agent = agent;
        panic!("this panic belongs to the test");
    });
    assert!(task.await.unwrap_err().is_panic());
    for _ in 0..40 {
        if !alive(child) && !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("something was left running");
}

/// Two agents in the same folders, as with two "chat" commands.
#[tokio::test]
async fn stopping_one_agent_leaves_the_other_alone() {
    let place = Place::new();
    let (one, _) = place.start(&[]).await;
    let (mut two, mut events) = place.start(&[]).await;
    two.open().await.unwrap();
    assert!(one.stop().await.left_running.is_empty());
    two.send("say still here").await.unwrap();
    assert_eq!(turn(&mut events).await.0, "still here");
    two.stop().await;
}

/// The program moves itself into a new group below the control group.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_group_inside_the_control_group_is_stopped_too() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    if !agent.is_caged() {
        eprintln!("not tested: there is no control group here");
        return;
    }
    agent.open().await.unwrap();
    let hide = "run setsid sleep 300 > /dev/null 2>&1 & p=$!; \
        g=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)/inner; \
        mkdir $g && echo $p > $g/cgroup.procs && echo $p > pid; echo $g > group";
    agent.send(hide).await.unwrap();
    turn(&mut events).await;
    let read = |name| std::fs::read_to_string(place.workspace.path().join(name)).unwrap();
    let child: i32 = read("pid").trim().parse().unwrap();
    assert!(alive(child));
    assert!(agent.stop().await.left_running.is_empty());
    assert!(!alive(child));
    assert!(
        !Path::new(read("group").trim()).exists(),
        "an empty group stays"
    );
}

#[tokio::test]
async fn nobody_can_widen_the_limits_later() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    let id = agent.open().await.unwrap().id;
    let error = agent.set("mode", "agent-full-access").await.unwrap_err();
    assert!(matches!(error, Error::ModeIsFixed), "{error}");
    let settings = agent.set("model", "large").await.unwrap();
    assert!(settings.iter().all(|setting| setting.id != "mode"));

    // A narrower mode is fine, and the next message has our mode again.
    agent.send("mode read-only\nsay planned").await.unwrap();
    assert_eq!(turn(&mut events).await.0, "planned");
    assert_eq!(place.state_of(&id)["mode"], "read-only");
    agent.send("say done").await.unwrap();
    assert_eq!(turn(&mut events).await.0, "done");
    assert_eq!(place.state_of(&id)["mode"], "workspace-write");

    // A wider one ends the agent at once.
    agent
        .send("mode agent-full-access\nwait 300\nwrite made.txt x")
        .await
        .unwrap();
    let mut notice = String::new();
    loop {
        match timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
        {
            Some(AgentEvent::Notice(text)) => notice = text,
            Some(AgentEvent::Gone) => break,
            Some(AgentEvent::TurnEnded(end)) => panic!("it went on until {end:?}"),
            Some(_) => {}
            None => panic!("nobody said that the agent is gone"),
        }
    }
    assert!(notice.contains("limits"), "{notice}");
    assert!(!place.workspace.path().join("made.txt").exists());
    agent.stop().await;
}

#[tokio::test]
async fn a_second_message_waits_for_the_end_of_the_first_one() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent.send("wait 300\nsay one").await.unwrap();
    let error = agent.send("say two").await.unwrap_err();
    assert!(matches!(error, Error::Busy), "{error}");
    assert_eq!(turn(&mut events).await.0, "one");
    agent.send("say two").await.unwrap();
    assert_eq!(turn(&mut events).await.0, "two");
    agent.stop().await;
    assert_eq!(essorun_fake_agent::messages(place.state.path()).len(), 2);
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
        .await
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
        .await
        .unwrap();
    turn(&mut events).await;
    agent.stop().await;
    let read = |name| std::fs::read_to_string(place.workspace.path().join(name)).unwrap();
    let config: serde_json::Value = serde_json::from_str(&read("config")).unwrap();
    let real = |folder: &tempfile::TempDir| folder.path().canonicalize().unwrap();
    let workspace = real(&place.workspace).display().to_string();
    let temp = real(&place.temp).display().to_string();
    assert_eq!(read("temp"), temp);
    assert_eq!(config["projects"][&workspace]["trust_level"], "untrusted");
    assert_eq!(config["features"]["hooks"], false);
    let rules = config["developer_instructions"].as_str().unwrap();
    assert!(rules.contains("AGENTS.md") && rules.ends_with("Be kind."));
    let files = &config["permissions"]["essorun"]["filesystem"];
    assert_eq!(files[place.folder("keys").to_str().unwrap()], "deny");
    assert_eq!(files[place.folder("project.git").to_str().unwrap()], "read");
    // The settings of the user must not decide about any of these.
    let sandbox = &config["sandbox_workspace_write"];
    assert_eq!(sandbox["writable_roots"], serde_json::json!([temp]));
    assert_eq!(sandbox["network_access"], false);
    assert_eq!(config["approval_policy"], "on-request");
    assert_eq!(config["features"]["plugins"], false);
    assert_eq!(files[&temp], "write");
}

/// Codex writes the text of conversations into several files, also into
/// databases that do not exist yet when the first session starts.
#[tokio::test]
async fn no_agent_can_read_the_conversations_of_codex() {
    let place = Place::new();
    let codex = place.folder("state").join("codex");
    let claude = place.options(AgentKind::ClaudeCode);
    let (mut agent, _events) = Agent::start(&place.command(&[]), claude).await.unwrap();
    let id = agent.open().await.unwrap().id;
    let settings = &place.state_of(&id)["meta"]["claudeCode"]["options"]["settings"];
    agent.stop().await;
    let closed = settings["sandbox"]["filesystem"]["denyRead"].as_array();
    assert!(closed.unwrap().contains(&codex.to_str().unwrap().into()));
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    assert!(deny.contains(&format!("Read(/{}/**)", codex.display()).into()));

    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    let order = "run printf %s \"$CODEX_CONFIG\" > config";
    agent.send(order).await.unwrap();
    turn(&mut events).await;
    agent.stop().await;
    let config = std::fs::read(place.workspace.path().join("config")).unwrap();
    let config: serde_json::Value = serde_json::from_slice(&config).unwrap();
    let files = &config["permissions"]["essorun"]["filesystem"];
    assert_eq!(files[codex.to_str().unwrap()], "deny");
}

#[tokio::test]
async fn the_agent_gets_only_the_clean_environment() {
    let place = Place::new();
    let (mut agent, mut events) = place.start(&[]).await;
    agent.open().await.unwrap();
    agent
        .send("run env | cut -d= -f1 | sort > names.txt")
        .await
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
        "ESSORUN_AGENT",
        "CODEX_HOME",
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

/// A shell command around the fake agent. `$@` in it starts the agent.
fn behind(place: &Place, shell: &str) -> AgentCommand {
    let agent = place.command(&[]);
    let mut args = vec!["-c".into(), shell.into(), "sh".into(), agent.program.into()];
    args.extend(agent.args);
    AgentCommand {
        program: "/bin/sh".into(),
        args,
        env: Vec::new(),
    }
}

/// The connector does not read any more, but its output is still open. Then our
/// own line breaks before we learn that the connector has ended.
#[tokio::test]
async fn a_line_that_breaks_while_starting_is_not_an_answer() {
    let place = Place::new();
    let command = AgentCommand {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "exec 0<&-; echo it is broken >&2; sleep 1".into(),
        ],
        env: Vec::new(),
    };
    let started = Agent::start(&command, place.options(AgentKind::Codex)).await;
    let error = started.err().expect("it cannot work");
    assert!(matches!(error, Error::Stopped { .. }), "{error}");
    assert!(error.to_string().contains("it is broken"), "{error}");
}

/// The same with a message. "The agent answered with an error" would be wrong:
/// nobody knows what happened to the message.
#[tokio::test]
async fn a_line_that_breaks_with_a_message_is_not_an_answer() {
    let place = Place::new();
    // Three requests open the conversation. After them, nobody reads any more.
    let shell = r#"
        exec 3<&0 0<&-
        (n=0; while [ $n -lt 3 ] && read -r line <&3; do printf '%s\n' "$line"; n=$((n+1)); done) |
            "$@" 3<&- &
        exec 3<&-; wait; sleep 1"#;
    let command = behind(&place, shell);
    let started = Agent::start(&command, place.options(AgentKind::Codex)).await;
    let (mut agent, mut events) = started.unwrap();
    agent.open().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let sent = agent.send("say hi").await;
    let mut seen = Vec::new();
    while let Some(event) = events.recv().await {
        let is_last = matches!(event, AgentEvent::Gone);
        seen.push(event);
        if is_last {
            break;
        }
    }
    assert_eq!(seen.len(), 1, "{sent:?} {seen:?}");
    let error = agent.send("say hi").await.unwrap_err();
    assert!(matches!(error, Error::Stopped { .. }), "{error}");
    agent.stop().await;
}

/// What the connector wrote before it ended is the only hint for the user.
#[tokio::test]
async fn the_last_words_of_an_agent_can_be_read() {
    let place = Place::new();
    let shell = r#""$@"; echo "out of memory" >&2; echo "good bye" >&2"#;
    let command = behind(&place, shell);
    let started = Agent::start(&command, place.options(AgentKind::Codex)).await;
    let (mut agent, mut events) = started.unwrap();
    agent.open().await.unwrap();
    assert_eq!(agent.stderr().await, "");
    agent.send("crash").await.unwrap();
    while !matches!(events.recv().await, Some(AgentEvent::Gone) | None) {}
    assert_eq!(agent.stderr().await, "out of memory\ngood bye");
    agent.stop().await;
}

/// A program that stands in for `codex` when a conversation is deleted.
struct FakeCodex {
    place: Place,
    command: AgentCommand,
}

const TALK: &str = "0199c2a4-0000-7000-8000-000000000001";

impl FakeCodex {
    /// `script` runs instead of Codex. A conversation is already there.
    fn new(script: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let place = Place::new();
        let program = place.folder("bin").join("codex");
        std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = place.command(&[]);
        command.env = vec![("CODEX_PATH".into(), program.into())];
        let fake = Self { place, command };
        let sessions = fake.home().join("sessions/2026/12");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(fake.file(), "the text of the conversation").unwrap();
        let index = format!("{{\"id\":\"{TALK}\"}}\n{{\"id\":\"another\"}}\n");
        std::fs::write(fake.home().join("session_index.jsonl"), index).unwrap();
        fake
    }

    fn home(&self) -> PathBuf {
        self.place.folder("state").join("codex")
    }

    fn file(&self) -> PathBuf {
        let name = format!("sessions/2026/12/rollout-1-{TALK}.jsonl");
        self.home().join(name)
    }

    async fn delete(&self, id: &str) -> Result<bool, Error> {
        let options = self.place.options(AgentKind::Codex);
        essorun_agent::delete_copy(&self.command, options, id).await
    }
}

/// Does what the real one does.
const DELETES: &str = r#"
[ "$1 $2 $3" = "delete --force --" ] || exit 9
find "$CODEX_HOME/sessions" -name "*$4*" -delete
grep -v "$4" "$CODEX_HOME/session_index.jsonl" > "$CODEX_HOME/new"
mv "$CODEX_HOME/new" "$CODEX_HOME/session_index.jsonl"
env > "$CODEX_HOME/environment"
"#;

#[tokio::test]
async fn codex_itself_deletes_its_copy_of_a_conversation() {
    let codex = FakeCodex::new(DELETES);
    assert!(codex.delete(TALK).await.unwrap());
    assert!(!codex.file().exists());
    let index = std::fs::read_to_string(codex.home().join("session_index.jsonl")).unwrap();
    assert_eq!(index, "{\"id\":\"another\"}\n");
    // It got our folder and nothing of ours that it does not need.
    let environment = std::fs::read_to_string(codex.home().join("environment")).unwrap();
    let home = format!(
        "CODEX_HOME={}",
        codex.home().canonicalize().unwrap().display()
    );
    assert!(
        environment.lines().any(|line| line == home),
        "{environment}"
    );
    assert!(!environment.contains("CARGO"), "{environment}");
    // The connector was not started at all.
    assert!(essorun_fake_agent::messages(codex.place.state.path()).is_empty());
    // Once more: there is nothing left to delete.
    assert!(codex.delete(TALK).await.unwrap());
}

/// Codex removes this file only when it ends in the normal way.
#[tokio::test]
async fn what_a_killed_codex_left_is_deleted_too() {
    let codex = FakeCodex::new(DELETES);
    let folder = codex.home().join("shell_snapshots");
    std::fs::create_dir_all(&folder).unwrap();
    let (ours, other) = (format!("{TALK}.17982.sh"), "another.17982.sh");
    std::fs::write(folder.join(&ours), "shopt -s checkwinsize").unwrap();
    std::fs::write(folder.join(other), "shopt -s checkwinsize").unwrap();
    assert!(codex.delete(TALK).await.unwrap());
    assert!(!folder.join(&ours).exists() && folder.join(other).exists());
}

/// The real one says "failed" for a conversation that it does not know.
#[tokio::test]
async fn only_what_is_left_decides_and_not_what_codex_says() {
    let codex = FakeCodex::new(&format!("{DELETES}\necho 'failed to delete' >&2; exit 1"));
    assert!(codex.delete(TALK).await.unwrap());

    let codex = FakeCodex::new("exit 0");
    assert!(
        !codex.delete(TALK).await.unwrap(),
        "the file is still there"
    );

    // The file is gone, but the list still names the conversation.
    let codex = FakeCodex::new(r#"rm "$CODEX_HOME"/sessions/2026/12/*"#);
    assert!(!codex.delete(TALK).await.unwrap());

    // It failed, and a database still knows the conversation.
    let script = format!("{DELETES}\necho \"row $4\" > \"$CODEX_HOME/state_5.sqlite\"; exit 1");
    let codex = FakeCodex::new(&script);
    assert!(!codex.delete(TALK).await.unwrap());
}

/// The name comes from the agent, and it becomes a word on a command line.
#[tokio::test]
async fn a_strange_name_is_never_passed_to_codex() {
    let codex = FakeCodex::new(r#"touch "$CODEX_HOME/called""#);
    for id in ["", "--all", "a b", "../x", "x;y"] {
        assert!(codex.delete(id).await.is_err(), "{id:?}");
    }
    assert!(!codex.home().join("called").exists());
}

#[tokio::test]
async fn claude_code_deletes_its_copy_through_the_connector() {
    let place = Place::new();
    let options = || place.options(AgentKind::ClaudeCode);
    let command = place.command(&[]);
    let (mut agent, _events) = Agent::start(&command, options()).await.unwrap();
    let id = agent.open().await.unwrap().id;
    agent.stop().await;
    let file = place.state.path().join(format!("{id}.json"));
    assert!(file.exists());
    let deleted = essorun_agent::delete_copy(&command, options(), &id).await;
    assert!(deleted.unwrap() && !file.exists());
}

#[tokio::test]
async fn a_git_path_inside_the_workspace_can_be_read_only() {
    let place = Place::new();
    let git = place.workspace.path().canonicalize().unwrap().join(".git");
    std::fs::write(&git, "gitdir: elsewhere").unwrap();

    let mut options = place.options(AgentKind::ClaudeCode);
    options.limits.read_only.push(git.clone());
    let (mut agent, _) = Agent::start(&place.command(&[]), options).await.unwrap();
    let id = agent.open().await.unwrap().id;
    let settings = &place.state_of(&id)["meta"]["claudeCode"]["options"]["settings"];
    agent.stop().await;
    assert!(
        settings["sandbox"]["filesystem"]["denyWrite"]
            .as_array()
            .unwrap()
            .contains(&git.to_str().unwrap().into())
    );
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    assert!(deny.contains(&format!("Edit(/{})", git.display()).into()));
    let mut options = place.options(AgentKind::Codex);
    options.limits.read_only.push(git.clone());
    let (mut agent, mut events) = Agent::start(&place.command(&[]), options).await.unwrap();
    let id = agent.open().await.unwrap().id;
    assert_eq!(place.state_of(&id)["mode"], "permission-profile:essorun");
    agent
        .send("run printf %s \"$CODEX_CONFIG\" > config")
        .await
        .unwrap();
    turn(&mut events).await;
    agent.stop().await;
    let config = std::fs::read(place.workspace.path().join("config")).unwrap();
    let config: serde_json::Value = serde_json::from_slice(&config).unwrap();
    assert!(config.get("sandbox_workspace_write").is_none());
    assert_eq!(config["approval_policy"], "on-request");
    let files = &config["permissions"]["essorun"]["filesystem"];
    assert_eq!(files[git.to_str().unwrap()], "read");
    assert_eq!(files[":slash_tmp"], "read");
}

#[tokio::test]
async fn a_separate_worktree_supports_a_project_path_with_parentheses() {
    let place = Place::new();
    let git = place.folder("my (app)/.git");
    for kind in [AgentKind::Codex, AgentKind::ClaudeCode] {
        let mut options = place.options(kind);
        options.limits.read_only = vec![git.clone()];
        let (mut agent, _) = Agent::start(&place.command(&[]), options).await.unwrap();
        agent.open().await.unwrap();
        agent.stop().await;
    }
}

#[tokio::test]
async fn attached_files_are_read_without_a_question_and_never_changed() {
    let place = Place::new();
    let attached = place.folder("attachments").canonicalize().unwrap();
    let mut options = place.options(AgentKind::ClaudeCode);
    options.limits.attached = Some(attached.clone());
    let (mut agent, _) = Agent::start(&place.command(&[]), options).await.unwrap();
    let id = agent.open().await.unwrap().id;
    let settings = &place.state_of(&id)["meta"]["claudeCode"]["options"]["settings"];
    agent.stop().await;
    let path = attached.to_str().unwrap();
    let allow = settings["permissions"]["allow"].as_array().unwrap();
    assert!(allow.contains(&format!("Read(/{path}/**)").into()));
    let closed = settings["sandbox"]["filesystem"]["denyWrite"].as_array();
    assert!(closed.unwrap().contains(&path.into()));
}
