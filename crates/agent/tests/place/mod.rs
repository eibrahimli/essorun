//! Folders for one test, and the fake agent in them.

// Not every file of tests needs all of it.
#![allow(dead_code)]

use std::{path::PathBuf, time::Duration};

use essorun_agent::{
    Agent, AgentCommand, AgentEvent, AgentKind, PermissionAsk, SessionLimits, StartOptions,
    TurnEnd, process,
};
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};

pub struct Place {
    pub state: tempfile::TempDir,
    pub workspace: tempfile::TempDir,
    pub temp: tempfile::TempDir,
    pub outside: tempfile::TempDir,
}

impl Place {
    pub fn new() -> Self {
        Self {
            state: tempfile::tempdir().unwrap(),
            workspace: tempfile::tempdir().unwrap(),
            temp: tempfile::tempdir().unwrap(),
            // Behind a fence, nothing else of `/tmp` can be seen at all.
            outside: tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap(),
        }
    }

    /// A folder outside the workspace, with its real path.
    pub fn folder(&self, name: &str) -> PathBuf {
        let folder = self.outside.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        folder.canonicalize().unwrap()
    }

    pub fn command(&self, extra: &[&str]) -> AgentCommand {
        // The Linux fence replaces /tmp, including any links to other folders.
        let state = self.state.path().canonicalize().unwrap();
        let mut args = vec!["--state".into(), state.into()];
        args.extend(extra.iter().map(Into::into));
        AgentCommand {
            program: essorun_fake_agent::path(),
            args,
            // The fake agent keeps its conversations in a place of its own.
            env: vec![("ESSORUN_OPEN_FOLDER".into(), self.state.path().into())],
        }
    }

    pub fn options(&self, kind: AgentKind) -> StartOptions {
        StartOptions {
            kind,
            permission: kind.usual_permission(),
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

    pub async fn start(&self, extra: &[&str]) -> (Agent, UnboundedReceiver<AgentEvent>) {
        let options = self.options(AgentKind::Codex);
        Agent::start(&self.command(extra), options).await.unwrap()
    }

    pub fn state_of(&self, session: &str) -> serde_json::Value {
        // Some agents have a folder for each session, and its name comes first.
        let session = session.rsplit('/').next().unwrap();
        let file = self.state.path().join(format!("{session}.json"));
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }
}

/// Reads until the turn ends. Permission questions are refused.
pub async fn turn(events: &mut UnboundedReceiver<AgentEvent>) -> (String, TurnEnd) {
    turn_with(events, PermissionAsk::refuse).await
}

pub async fn turn_with(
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

pub fn alive(pid: i32) -> bool {
    let all = process::list().unwrap();
    all.iter().any(|process| process.pid == pid)
}
