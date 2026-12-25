//! Starts an agent for a moment, without a message: to ask for its settings, or
//! to let it delete its copy of a conversation.
//!
//! It works in an empty folder and never sees a project. There is only one of
//! these at a time, and it does not count as one of the open agents.

use std::path::{Path, PathBuf};

use essorun_agent::{Agent, AgentKind, Error, SessionLimits, Setting, StartOptions};
use essorun_core::id::Id;
use essorun_store::daemon::Program;

use crate::{folders, hub::Hub};

/// The settings that an agent offers for a new conversation.
pub async fn settings(hub: &Hub, kind: AgentKind) -> Result<Vec<Setting>, String> {
    let _only_one = hub.short_visit.lock().await;
    let (visit, mut agent) = Visit::start(hub, kind).await?;
    let opened = agent.open().await;
    if let Ok(opened) = &opened {
        // Nothing was said in it. It does not matter when this fails.
        let _ = agent.delete(&opened.id).await;
    }
    visit.end(hub, agent).await;
    let opened = opened.map_err(|error| error.to_string())?;
    Ok(opened.settings)
}

/// `false` means that the copy of the agent stays, or may stay.
pub async fn delete_copy(hub: &Hub, kind: AgentKind, conversation: &str) -> bool {
    let _only_one = hub.short_visit.lock().await;
    let Ok((visit, agent)) = Visit::start(hub, kind).await else {
        return false;
    };
    let deleted = match agent.delete(conversation).await {
        // It was not there any more.
        Err(Error::ConversationMissing) => true,
        deleted => deleted.unwrap_or(false),
    };
    visit.end(hub, agent).await;
    deleted && !is_kept(hub.folders.agents(), conversation.to_owned()).await
}

/// Codex says that it deleted the conversation, but it only moves the file into
/// another folder. We do not touch the files of an agent (decision 0024), but
/// we can see whether one with this name is still there.
async fn is_kept(folder: PathBuf, conversation: String) -> bool {
    let look = move || holds_name(&folder, &conversation);
    // When nobody can look, nobody can promise that it is gone.
    tokio::task::spawn_blocking(look).await.unwrap_or(true)
}

fn holds_name(folder: &Path, part: &str) -> bool {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.into_iter().any(|entry| {
        entry.file_name().to_string_lossy().contains(part)
            // This does not follow links.
            || entry.file_type().is_ok_and(|kind| kind.is_dir())
                && holds_name(&entry.path(), part)
    })
}

struct Visit {
    id: Id,
    folder: PathBuf,
}

impl Visit {
    async fn start(hub: &Hub, kind: AgentKind) -> Result<(Self, Agent), String> {
        let agents = hub.agents.clone();
        // No message is sent, so nothing needs the sandbox.
        let command = tokio::task::spawn_blocking(move || agents.command(kind)).await;
        let command = command.map_err(|error| error.to_string())?;
        let command = command.map_err(|error| error.to_string())?;
        let id = Id::random();
        let folder = hub.folders.temp(&id);
        let (workspace, temp) = (folder.join("workspace"), folder.join("temp"));
        for folder in [&folder, &workspace, &temp] {
            folders::make(folder).map_err(|error| error.to_string())?;
        }
        let visit = Self { id, folder };
        let options = StartOptions {
            kind,
            limits: SessionLimits {
                workspace,
                temp,
                read_only: Vec::new(),
                hidden: vec![hub.folders.private()],
            },
            state: hub.folders.agents(),
            rules: None,
        };
        match Agent::start(&command, options).await {
            Ok((mut agent, _events)) => {
                let numbers = agent.programs();
                let running = essorun_agent::process::list().into_iter();
                let programs =
                    running
                        .filter(|one| numbers.contains(&one.pid))
                        .map(|one| Program {
                            pid: one.pid,
                            started: one.started,
                        });
                hub.remember_programs(&visit.id, programs.collect()).await;
                Ok((visit, agent))
            }
            Err(error) => {
                visit.clean();
                Err(error.to_string())
            }
        }
    }

    async fn end(self, hub: &Hub, agent: Agent) {
        let report = agent.stop().await;
        crate::session::note_the_end(hub, &self.id, &report).await;
        self.clean();
    }

    fn clean(&self) {
        // What stays is empty, and the next start of the daemon removes it.
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
