//! Which agents work on this machine.

use std::path::{Path, PathBuf};

use essorun_agent::{AgentCommand, AgentKind, Installed, Result, sandbox};

/// Finds and checks the agents. The tests have their own.
pub trait Agents: Send + Sync {
    fn command(&self, kind: AgentKind) -> Result<AgentCommand>;

    /// Says why the sandbox of the agent does not work. This starts a few small
    /// programs, so it takes a moment.
    fn sandbox_problem(&self, kind: AgentKind) -> Option<String>;
}

/// The agents that the user installed.
pub struct InstalledAgents {
    pub connectors: PathBuf,
}

impl Agents for InstalledAgents {
    fn command(&self, kind: AgentKind) -> Result<AgentCommand> {
        Installed::find(&self.connectors)?.command(kind)
    }

    fn sandbox_problem(&self, kind: AgentKind) -> Option<String> {
        sandbox::problem(kind)
    }
}

/// Everything that an agent needs is there, or the reason for the user. `temp`
/// is a folder for the temporary files of a session.
pub fn check(agents: &dyn Agents, kind: AgentKind, temp: &Path) -> Result<AgentCommand, String> {
    let command = agents.command(kind).map_err(|error| error.to_string())?;
    let problem = agents.sandbox_problem(kind);
    match problem.or_else(|| too_long(kind, temp)) {
        Some(problem) => Err(format!(
            "the sandbox of {} does not work on this machine: {problem}",
            kind.name()
        )),
        None => Ok(command),
    }
}

/// On Linux, the sandbox of Claude Code makes sockets in the folder for
/// temporary files, and the system allows only short names for them. Claude Code
/// starts anyway, and then every command fails.
fn too_long(kind: AgentKind, temp: &Path) -> Option<String> {
    const LONGEST_NAME: usize = 107;
    const SOCKET: &str = "/claude-socks-0123456789abcdef.sock";
    let is_needed = cfg!(target_os = "linux") && kind == AgentKind::ClaudeCode;
    let length = temp.as_os_str().len() + SOCKET.len();
    (is_needed && length > LONGEST_NAME).then(|| {
        format!(
            "the path of the folder of Essorun is {} letters too long for it",
            length - LONGEST_NAME
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both lengths were tried with the real Claude Code 2.1.358: with 58
    /// letters its commands work, and with 80 letters they do not.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_long_path_is_noticed_before_claude_code_starts() {
        let folder = |length: usize| PathBuf::from("/".repeat(length));
        let problem = |kind, length| too_long(kind, &folder(length));
        assert_eq!(problem(AgentKind::ClaudeCode, 58), None);
        assert!(problem(AgentKind::ClaudeCode, 80).is_some());
        assert_eq!(problem(AgentKind::Codex, 80), None);
    }
}
