//! Which program is started for which agent, and with which environment.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// The agents that Essorun can start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentKind {
    Codex,
    ClaudeCode,
}

impl AgentKind {
    pub const ALL: [AgentKind; 2] = [AgentKind::Codex, AgentKind::ClaudeCode];

    /// The name used on the command line and in the database.
    pub fn id(self) -> &'static str {
        match self {
            AgentKind::Codex => "codex",
            AgentKind::ClaudeCode => "claude-code",
        }
    }

    /// The name shown to the user.
    pub fn name(self) -> &'static str {
        match self {
            AgentKind::Codex => "Codex",
            AgentKind::ClaudeCode => "Claude Code",
        }
    }

    /// The file in which a project keeps its rules for this agent. Under our
    /// limits the agents do not read it by themselves.
    pub fn rules_file(self) -> &'static str {
        match self {
            AgentKind::Codex => "AGENTS.md",
            AgentKind::ClaudeCode => "CLAUDE.md",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }
}

/// Where the programs are on this machine.
#[derive(Debug, Clone)]
pub struct Installed {
    /// The Node.js program that runs the connectors.
    pub node: PathBuf,
    /// The folder with `node_modules`, made with `npm ci`.
    pub connectors: PathBuf,
    /// The value of PATH that is used to find the agents and that they get.
    pub path: OsString,
}

impl Installed {
    /// Looks for Node.js on `PATH`.
    pub fn find(connectors: impl Into<PathBuf>) -> Result<Self> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        Ok(Self {
            node: find_on(&path, "node")?,
            connectors: connectors.into(),
            path,
        })
    }

    pub fn command(&self, kind: AgentKind) -> Result<AgentCommand> {
        let (script, variable, program) = match kind {
            AgentKind::Codex => (
                "@agentclientprotocol/codex-acp/dist/index.js",
                "CODEX_PATH",
                "codex",
            ),
            AgentKind::ClaudeCode => (
                "@agentclientprotocol/claude-agent-acp/dist/index.js",
                "CLAUDE_CODE_EXECUTABLE",
                "claude",
            ),
        };
        let script = self.connectors.join("node_modules").join(script);
        if !script.is_file() {
            return Err(Error::ConnectorMissing {
                path: self.connectors.clone(),
            });
        }
        let program = find_on(&self.path, program)?;
        Ok(AgentCommand {
            program: self.node.clone(),
            args: vec![script.into_os_string()],
            env: vec![(variable.into(), program.into_os_string())],
        })
    }
}

/// One program to start. The environment in `env` comes on top of the clean one.
#[derive(Debug, Clone)]
pub struct AgentCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

/// The only variables that an agent gets from us. Anything else, such as keys
/// in the environment of the daemon, stays away from it.
const PASSED_ON: [&str; 9] = [
    "HOME", "USER", "LOGNAME", "SHELL", "PATH", "TMPDIR", "TERM", "LANG", "TZ",
];

pub fn clean_environment() -> Vec<(OsString, OsString)> {
    PASSED_ON
        .iter()
        .filter_map(|name| Some(((*name).into(), std::env::var_os(name)?)))
        .collect()
}

fn find_on(path: &OsString, name: &str) -> Result<PathBuf> {
    std::env::split_paths(path)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|file| is_program(file))
        .ok_or_else(|| Error::ProgramMissing { name: name.into() })
}

fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.metadata()
        .is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_can_be_read_back() {
        for kind in AgentKind::ALL {
            assert_eq!(AgentKind::from_id(kind.id()), Some(kind));
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.id()));
        }
        assert_eq!(AgentKind::from_id("something"), None);
    }

    #[test]
    fn only_the_listed_variables_are_passed_on() {
        for (name, _) in clean_environment() {
            assert!(PASSED_ON.contains(&name.to_str().unwrap()));
        }
    }

    #[test]
    fn a_missing_connector_is_named() {
        let folder = tempfile::tempdir().unwrap();
        let installed = Installed {
            node: "/bin/sh".into(),
            connectors: folder.path().into(),
            path: "/bin".into(),
        };
        let error = installed.command(AgentKind::Codex).unwrap_err();
        assert!(matches!(error, Error::ConnectorMissing { .. }));
    }

    #[test]
    fn relative_folders_on_path_are_not_used() {
        let found = find_on(&"bin:.".into(), "sh");
        assert!(matches!(found, Err(Error::ProgramMissing { .. })));
        assert!(find_on(&".:/bin".into(), "sh").is_ok());
    }
}
