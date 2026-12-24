//! What an agent may do in a conversation, written the way each agent
//! understands it.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use agent_client_protocol::v1::schema::Meta;
use serde_json::{Map, Value, json};

use crate::{AgentKind, Setting};

/// The folders of one session, and what the agent may do with them.
#[derive(Debug, Clone)]
pub struct SessionLimits {
    /// The agent may change files here and nowhere else.
    pub workspace: PathBuf,
    /// A folder for temporary files that belongs to this session only. The
    /// shared `/tmp` stays closed, because other sessions use it too.
    pub temp: PathBuf,
    /// Folders that the agent may read but never change, although its own rules
    /// would allow it. This is the Git folder of the project: with it, an agent
    /// could change the user's own branches. Essorun makes the commits.
    pub read_only: Vec<PathBuf>,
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

/// Codex gets the rules in a variable, and Linux limits the size of those.
const MOST_RULES: usize = 48 * 1024;

/// The mode in which an agent works freely inside its workspace.
pub(crate) fn mode(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Codex => "workspace-write",
        AgentKind::ClaudeCode => "acceptEdits",
    }
}

/// Settings that an agent reads when it starts. They come on top of the clean
/// environment.
pub(crate) fn environment(
    kind: AgentKind,
    limits: &SessionLimits,
    rules: Option<&str>,
) -> Vec<(OsString, OsString)> {
    let mut environment: Vec<(OsString, OsString)> = Vec::new();
    match kind {
        AgentKind::Codex => {
            environment.push(("INITIAL_AGENT_MODE".into(), mode(kind).into()));
            environment.push((
                "CODEX_CONFIG".into(),
                codex(limits, rules).to_string().into(),
            ));
        }
        AgentKind::ClaudeCode => {
            let temp = limits.temp.clone().into_os_string();
            environment.push(("CLAUDE_CODE_TMPDIR".into(), temp));
            // Its own notes would be written outside the workspace.
            environment.push(("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into()));
        }
    }
    environment
}

/// Codex itself allows more than we want, so this closes four holes:
///
/// - Its connector trusts every project. A `.codex` folder in the project could
///   then start programs outside the sandbox. "untrusted" turns that off.
/// - A rule that allows a command would run it outside the sandbox. With a
///   profile of our own, such a command stays inside.
/// - Everybody can use `/tmp`. The session gets a folder of its own instead.
/// - Hooks run outside the sandbox.
///
/// Codex does not read `AGENTS.md` in an "untrusted" project, so Essorun sends
/// the text of it.
fn codex(limits: &SessionLimits, rules: Option<&str>) -> Value {
    let mut files = Map::new();
    files.insert(text(&limits.temp), json!("write"));
    for folder in &limits.read_only {
        files.insert(text(folder), json!("read"));
    }
    for folder in &limits.hidden {
        files.insert(text(folder), json!("deny"));
    }
    let mut projects = Map::new();
    projects.insert(
        text(&limits.workspace),
        json!({ "trust_level": "untrusted" }),
    );
    let mut config = json!({
        "default_permissions": "essorun",
        "permissions": { "essorun": { "extends": ":workspace", "filesystem": files } },
        "sandbox_workspace_write": {
            "exclude_slash_tmp": true,
            "exclude_tmpdir_env_var": true,
        },
        "projects": projects,
        "features": { "hooks": false },
    });
    if let Some(rules) = rules {
        config["developer_instructions"] = json!(introduce(AgentKind::Codex, rules));
    }
    config
}

fn introduce(kind: AgentKind, rules: &str) -> String {
    let file = kind.rules_file();
    let mut end = rules.len().min(MOST_RULES);
    while !rules.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "The rules of this project, from its {file}:\n\n{}",
        &rules[..end]
    )
}

/// Extra settings that go with opening and with continuing a conversation.
pub(crate) fn meta(kind: AgentKind, limits: &SessionLimits, rules: Option<&str>) -> Option<Meta> {
    let mut meta = match kind {
        AgentKind::Codex => return None,
        AgentKind::ClaudeCode => claude_code(limits),
    };
    if let Some(rules) = rules {
        meta["systemPrompt"] = json!({ "append": introduce(kind, rules) });
    }
    meta.as_object().cloned()
}

/// Claude Code reads settings from the user and from the project. Both could
/// open the sandbox or start programs outside of it. The agent can even write
/// the file in the project itself, and it would count at the next start. So no
/// settings file is read at all.
///
/// The price is that Claude Code does not find `CLAUDE.md` by itself any more.
/// That is why Essorun sends the text of it.
fn claude_code(limits: &SessionLimits) -> Value {
    let hidden = limits.hidden.iter().map(|folder| text(folder));
    let no_reading = limits
        .hidden
        .iter()
        // Two slashes mean "from the root of the disk".
        .map(|folder| format!("Read(/{}/**)", text(folder)));
    let read_only = limits.read_only.iter().map(|folder| text(folder));
    json!({
        "claudeCode": { "options": {
            "settingSources": [],
            "strictMcpConfig": true,
            "allowDangerouslySkipPermissions": false,
            "settings": {
                "disableAllHooks": true,
                "sandbox": {
                    "enabled": true,
                    "autoAllowBashIfSandboxed": true,
                    "allowUnsandboxedCommands": false,
                    "failIfUnavailable": true,
                    "filesystem": {
                        "allowWrite": [text(&limits.temp)],
                        "denyWrite": read_only.collect::<Vec<_>>(),
                        "denyRead": hidden.collect::<Vec<_>>(),
                    },
                },
                "permissions": {
                    "blockWritesOutsideWorkingDirectories": true,
                    "deny": no_reading.collect::<Vec<_>>(),
                },
            },
        } },
    })
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
