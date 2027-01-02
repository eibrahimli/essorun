//! Which agents work on this machine.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use essorun_agent::{AgentCommand, AgentKind, Installed, Result, VersionWait};

/// Finds and checks the agents. The tests have their own.
pub trait Agents: Send + Sync {
    fn command(&self, kind: AgentKind) -> Result<AgentCommand>;

    /// Says why the agent cannot work here, for example because it is too old or
    /// because its sandbox does not work. This starts a few small programs, so
    /// it takes a moment.
    fn problem(&self, kind: AgentKind) -> Option<String>;

    /// Something about all agents that the user should know.
    fn warning(&self) -> Option<String>;
}

/// The agents that the user installed.
pub struct InstalledAgents {
    connectors: PathBuf,
    version_wait: VersionWait,
    good: Good,
}

impl InstalledAgents {
    /// `version` is the longest time for a program to say its version.
    pub fn new(connectors: PathBuf, version: Duration) -> Self {
        Self {
            connectors,
            version_wait: VersionWait {
                longest: version,
                ..VersionWait::default()
            },
            good: Good::default(),
        }
    }
}

/// How long a good check counts.
const REMEMBERED: Duration = Duration::from_secs(60);

/// Remembers which agents were fine a moment ago. A problem is not remembered:
/// the user repairs it and tries again at once.
#[derive(Default)]
struct Good(Mutex<HashMap<AgentKind, Instant>>);

impl Good {
    fn problem(&self, kind: AgentKind, check: impl FnOnce() -> Option<String>) -> Option<String> {
        let seen = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let when = seen().get(&kind).copied();
        if when.is_some_and(|when| when.elapsed() < REMEMBERED) {
            return None;
        }
        let problem = check();
        if problem.is_none() {
            seen().insert(kind, Instant::now());
        }
        problem
    }
}

impl Agents for InstalledAgents {
    fn command(&self, kind: AgentKind) -> Result<AgentCommand> {
        Installed::find(&self.connectors)?.command(kind)
    }

    fn problem(&self, kind: AgentKind) -> Option<String> {
        self.good
            .problem(kind, || match Installed::find(&self.connectors) {
                Ok(installed) => Installed {
                    version_wait: self.version_wait,
                    ..installed
                }
                .problem(kind),
                Err(error) => Some(error.to_string()),
            })
    }

    fn warning(&self) -> Option<String> {
        connectors_warning(&self.connectors)
    }
}

/// The versions of the connectors that this daemon was tested with. The command
/// "essorun connectors install" installs them, and copies this file.
const WANTED: &str = include_str!("../../../connectors/package-lock.json");

/// Others can work too, so this stops nothing.
fn connectors_warning(folder: &Path) -> Option<String> {
    let what = match std::fs::read_to_string(folder.join("package-lock.json")) {
        Ok(found) if found == WANTED => return None,
        Ok(_) => "The connectors for the agents do not fit to this version of Essorun.",
        Err(_) => "The connectors for the agents are missing.",
    };
    Some(format!(
        "{what} Install the right ones with: essorun connectors install"
    ))
}

/// Everything that an agent needs is there, or the reason for the user. `temp`
/// is a folder for the temporary files of a session.
pub fn check(agents: &dyn Agents, kind: AgentKind, temp: &Path) -> Result<AgentCommand, String> {
    let command = agents.command(kind).map_err(|error| error.to_string())?;
    let problem = agents.problem(kind).or_else(|| too_long(kind, temp));
    problem.map_or(Ok(command), Err)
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
            "the path of the folder of Essorun is {} letters too long for the sandbox of Claude Code",
            length - LONGEST_NAME
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_good_check_is_remembered() {
        let good = Good::default();
        let mut checks = 0;
        let mut ask = |kind, answer: Option<&str>| {
            good.problem(kind, || {
                checks += 1;
                answer.map(str::to_owned)
            })
        };
        assert!(ask(AgentKind::Codex, Some("too old")).is_some());
        assert_eq!(ask(AgentKind::Codex, None), None);
        assert_eq!(ask(AgentKind::Codex, Some("not asked")), None);
        assert!(ask(AgentKind::ClaudeCode, Some("another one")).is_some());
        assert_eq!(checks, 3);
    }

    #[test]
    fn missing_and_other_connectors_are_noticed() {
        let folder = tempfile::tempdir().unwrap();
        let warning = || connectors_warning(folder.path());
        assert!(warning().unwrap().contains("missing"));
        let file = folder.path().join("package-lock.json");
        std::fs::write(&file, "{}").unwrap();
        assert!(warning().unwrap().contains("do not fit"));
        std::fs::write(&file, WANTED).unwrap();
        assert_eq!(warning(), None);
    }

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
