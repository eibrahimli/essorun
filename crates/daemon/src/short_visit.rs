//! Starts an agent for a moment, without a message: to ask for its settings, or
//! to let it delete its copy of a conversation.
//!
//! It works in an empty folder and never sees a project. There is only one of
//! these at a time, and it does not count as one of the open agents.

use std::path::PathBuf;

use essorun_agent::{
    Agent, AgentCommand, AgentKind, SessionLimits, Setting, StartOptions, delete_copy,
};
use essorun_core::id::Id;

use crate::{folders, hub::Hub, log};

/// The settings that an agent offers for a new conversation.
pub async fn settings(hub: &Hub, kind: AgentKind) -> Result<Vec<Setting>, String> {
    let _only_one = hub.short_visit.lock().await;
    let visit = Visit::prepare(hub, kind).await?;
    let ask = async {
        let (mut agent, _events) = Agent::start(&visit.command, visit.options.clone()).await?;
        let opened = agent.open().await;
        if let Ok(opened) = &opened {
            // Nothing was said in it. It does not matter when this fails.
            let _ = agent.delete(&opened.id).await;
        }
        agent.stop().await;
        opened
    };
    let opened = hub.watched(&visit.id, ask).await;
    Ok(opened.map_err(|error| error.to_string())?.settings)
}

/// `false` means that the copy of the agent stays, or may stay.
pub async fn delete(hub: &Hub, kind: AgentKind, conversation: &str) -> bool {
    let _only_one = hub.short_visit.lock().await;
    let Ok(visit) = Visit::prepare(hub, kind).await else {
        return false;
    };
    let deleting = delete_copy(&visit.command, visit.options.clone(), conversation);
    let deleted = hub.watched(&visit.id, deleting).await;
    if deleted.is_err() {
        log::line("an agent could not delete its copy of a conversation");
    }
    deleted.unwrap_or(false)
}

struct Visit {
    id: Id,
    folder: PathBuf,
    command: AgentCommand,
    options: StartOptions,
}

impl Visit {
    async fn prepare(hub: &Hub, kind: AgentKind) -> Result<Self, String> {
        let agents = hub.agents.clone();
        // A short visit needs the program but skips the separate checks.
        let command = tokio::task::spawn_blocking(move || agents.command(kind)).await;
        let command = command.map_err(|error| error.to_string())?;
        let id = Id::random();
        let folder = hub.folders.temp(&id);
        let (workspace, temp) = (folder.join("workspace"), folder.join("temp"));
        let visit = Self {
            id,
            folder,
            command: command.map_err(|error| error.to_string())?,
            options: StartOptions {
                kind,
                permission: kind.usual_permission(),
                limits: SessionLimits {
                    workspace: workspace.clone(),
                    temp: temp.clone(),
                    read_only: Vec::new(),
                    attached: None,
                    hidden: vec![hub.folders.private()],
                },
                state: hub.folders.agents(),
                rules: None,
            },
        };
        for folder in [&visit.folder, &workspace, &temp] {
            folders::make(folder).map_err(|error| error.to_string())?;
        }
        Ok(visit)
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        // It is empty or nearly empty. What stays, the next daemon removes.
        let _ = essorun_workspace::remove_tree(&self.folder);
    }
}
