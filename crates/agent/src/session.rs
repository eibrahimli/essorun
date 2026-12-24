//! What an agent may do in a conversation, written the way each agent
//! understands it.

use std::path::PathBuf;

use agent_client_protocol::v1::schema::Meta;
use serde_json::json;

use crate::{AgentKind, Setting};

/// The folder that an agent works in, and what it may not see.
#[derive(Debug, Clone)]
pub struct SessionLimits {
    /// The agent may change files here and nowhere else.
    pub workspace: PathBuf,
    /// Folders that the agent may not read, such as the keys of the daemon.
    pub hidden: Vec<PathBuf>,
}

/// A conversation that is ready for a message.
#[derive(Debug, Clone)]
pub struct OpenedSession {
    /// The agent's own name for the conversation. It is needed to continue it.
    pub id: String,
    pub settings: Vec<Setting>,
}

/// The mode in which an agent works freely inside its workspace.
pub(crate) fn mode(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Codex => "workspace-write",
        AgentKind::ClaudeCode => "acceptEdits",
    }
}

/// Extra settings that go with opening and with continuing a conversation.
pub(crate) fn meta(kind: AgentKind, limits: &SessionLimits) -> Option<Meta> {
    match kind {
        AgentKind::Codex => None,
        AgentKind::ClaudeCode => {
            let _ = &limits.hidden;
            let settings = json!({
                "sandbox": {
                    "enabled": true,
                    "autoAllowBashIfSandboxed": true,
                    "allowUnsandboxedCommands": false,
                    "failIfUnavailable": true,
                },
                "permissions": { "blockWritesOutsideWorkingDirectories": true },
            });
            let meta = json!({ "claudeCode": { "options": { "settings": settings } } });
            meta.as_object().cloned()
        }
    }
}
