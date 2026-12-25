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

    /// Says why this agent cannot work here, in words for the user. `None`
    /// means that all is well. It starts a few small programs, so ask it before
    /// a session starts and not all the time.
    pub fn problem(&self, kind: AgentKind) -> Option<String> {
        let command = match self.command(kind) {
            Ok(command) => command,
            Err(error) => return Some(error.to_string()),
        };
        let program = command.env.first().map(|(_, program)| program)?;
        let answer = std::process::Command::new(program)
            .arg("--version")
            .env_clear()
            .envs(clean_environment())
            .stdin(std::process::Stdio::null())
            .output();
        let answer = answer.map(|output| output.stdout).unwrap_or_default();
        version_problem(kind, &String::from_utf8_lossy(&answer))
            .or_else(|| crate::sandbox::problem(kind))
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

/// The oldest version of an agent that works well with Essorun.
fn oldest(kind: AgentKind) -> [u32; 3] {
    match kind {
        // Older ones do not report a command that the sandbox refuses at once.
        // It would be missing in the conversation.
        AgentKind::Codex => [0, 179, 0],
        // The connector needs this one.
        AgentKind::ClaudeCode => [2, 1, 327],
    }
}

/// Finds the first text such as `0.180.0` in the answer to `--version`.
fn read_version(text: &str) -> Option<[u32; 3]> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .find_map(|word| {
            let mut numbers = word.split('.').map(|number| number.parse().ok());
            let version = [numbers.next()??, numbers.next()??, numbers.next()??];
            numbers.next().is_none().then_some(version)
        })
}

fn version_problem(kind: AgentKind, answer: &str) -> Option<String> {
    let name = kind.name();
    let Some(found) = read_version(answer) else {
        return Some(format!("{name} did not say which version it is"));
    };
    let show = |[one, two, three]: [u32; 3]| format!("{one}.{two}.{three}");
    let needed = oldest(kind);
    (found < needed).then(|| {
        format!(
            "{name} {} is too old. Essorun needs {} or newer. Update it and try again",
            show(found),
            show(needed)
        )
    })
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
    fn an_agent_that_is_too_old_is_named_with_both_versions() {
        let codex = |answer| version_problem(AgentKind::Codex, answer);
        assert_eq!(codex("codex-cli 0.179.0\n"), None);
        assert_eq!(codex("codex-cli 0.180.0-beta.1\n"), None);
        assert_eq!(codex("codex-cli 1.0.0"), None);
        let old = codex("codex-cli 0.178.0\n").unwrap();
        assert!(old.contains("0.178.0") && old.contains("0.179.0"), "{old}");
        for unclear in ["", "codex-cli", "codex 0.180", "1.2.3.4"] {
            assert!(
                codex(unclear).unwrap().contains("which version"),
                "{unclear}"
            );
        }
        let claude = |answer| version_problem(AgentKind::ClaudeCode, answer);
        assert_eq!(claude("2.1.358 (Claude Code)"), None);
        assert!(claude("2.1.326 (Claude Code)").is_some());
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
