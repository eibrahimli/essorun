//! Which program is started for which agent, and with which environment.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// The agents that Essorun can start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentKind {
    Codex,
    ClaudeCode,
    #[serde(rename = "opencode")]
    OpenCode,
    Antigravity,
    Gemini,
}

impl AgentKind {
    pub const ALL: [AgentKind; 5] = [
        AgentKind::Codex,
        AgentKind::ClaudeCode,
        AgentKind::OpenCode,
        AgentKind::Antigravity,
        AgentKind::Gemini,
    ];

    /// The name used on the command line and in the database.
    pub fn id(self) -> &'static str {
        match self {
            AgentKind::Codex => "codex",
            AgentKind::ClaudeCode => "claude-code",
            AgentKind::OpenCode => "opencode",
            AgentKind::Antigravity => "antigravity",
            AgentKind::Gemini => "gemini",
        }
    }

    /// The name shown to the user.
    pub fn name(self) -> &'static str {
        match self {
            AgentKind::Codex => "Codex",
            AgentKind::ClaudeCode => "Claude Code",
            AgentKind::OpenCode => "OpenCode",
            AgentKind::Antigravity => "Antigravity CLI",
            AgentKind::Gemini => "Gemini CLI",
        }
    }

    /// The file in which a project keeps its rules for this agent. Under our
    /// limits most agents do not read it by themselves.
    pub fn rules_file(self) -> &'static str {
        match self {
            AgentKind::Codex | AgentKind::OpenCode | AgentKind::Antigravity => "AGENTS.md",
            AgentKind::ClaudeCode => "CLAUDE.md",
            AgentKind::Gemini => "GEMINI.md",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }
}

/// Where the programs are on this machine.
#[derive(Debug, Clone)]
pub struct Installed {
    /// The Node.js program that runs the connectors. Only Codex, Claude Code and
    /// Gemini CLI need it.
    pub node: Option<PathBuf>,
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
            node: find_on(&path, "node").ok(),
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
        let program = match kind {
            AgentKind::Codex | AgentKind::ClaudeCode => command.env.first().map(|(_, one)| one)?,
            _ => command.program.as_os_str(),
        };
        version_problem(kind, &version(kind, Path::new(program)))
            .or_else(|| crate::sandbox::problem(kind))
    }

    pub fn command(&self, kind: AgentKind) -> Result<AgentCommand> {
        let direct = |name: &str, arg: &str| {
            Ok(AgentCommand {
                program: find_on(&self.path, name)?,
                args: vec![arg.into()],
                env: Vec::new(),
            })
        };
        let node = self.node.clone();
        let node = node.ok_or_else(|| Error::ProgramMissing {
            name: "node".into(),
        });
        let (script, variable, program) = match kind {
            AgentKind::OpenCode => return direct("opencode", "acp"),
            AgentKind::Antigravity => return direct("agy", "acp"),
            AgentKind::Gemini => return node.and_then(|_| direct("gemini", "--acp")),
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
            program: node?,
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
        // These were tried. Older ones were not.
        AgentKind::OpenCode => [2, 6, 7],
        AgentKind::Antigravity => [1, 6, 4],
        AgentKind::Gemini => [0, 74, 1],
    }
}

/// Antigravity CLI replaces itself in the background when it may.
const NO_UPDATE: &str = "AGY_CLI_DISABLE_AUTO_UPDATE";
const VERSION_LIMIT: Duration = Duration::from_secs(5);

/// Finds the first text such as `0.180.0` in the answer to `--version`.
fn read_version(text: &str) -> Option<[u32; 3]> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .find_map(|word| {
            let mut numbers = word.split('.').map(|number| number.parse().ok());
            let version = [numbers.next()??, numbers.next()??, numbers.next()??];
            numbers.next().is_none().then_some(version)
        })
}

/// What a program says about its version. Some need many seconds for that, and the
/// daemon asks every minute. So each one is asked once, until its file changes.
/// Only a good answer is remembered: the user repairs a bad one and tries again.
fn version(kind: AgentKind, program: &Path) -> String {
    static KNOWN: Mutex<BTreeMap<PathBuf, (FileMark, String)>> = Mutex::new(BTreeMap::new());
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let file = program.canonicalize().unwrap_or_else(|_| program.into());
    if kind == AgentKind::Gemini
        && let Some(version) = version_of_package(&file, "@google/gemini-cli")
    {
        return version;
    }
    let mark = file_mark(&file);
    if let Some((old, answer)) = known().get(&file)
        && Some(*old) == mark
    {
        return answer.clone();
    }
    let mut command = Command::new(program);
    command
        .arg("--version")
        .env_clear()
        .envs(clean_environment())
        .env(NO_UPDATE, "true");
    let answer =
        crate::query::output_of(command, Instant::now() + VERSION_LIMIT).unwrap_or_default();
    if let Some(mark) = mark
        && version_problem(kind, &answer).is_none()
    {
        known().insert(file, (mark, answer.clone()));
    }
    answer
}

/// Its number, its size, and when it was changed. An installer can choose the
/// time of the content, but not this one.
type FileMark = (u64, u64, i64, i64);

fn file_mark(file: &Path) -> Option<FileMark> {
    use std::os::unix::fs::MetadataExt;
    let data = std::fs::metadata(file).ok()?;
    Some((data.ino(), data.size(), data.ctime(), data.ctime_nsec()))
}

/// The version in the package that a program belongs to.
fn version_of_package(program: &Path, name: &str) -> Option<String> {
    program.ancestors().skip(1).take(3).find_map(|folder| {
        let text = std::fs::read_to_string(folder.join("package.json")).ok()?;
        let package: serde_json::Value = serde_json::from_str(&text).ok()?;
        (package["name"] == name).then(|| package["version"].as_str().map(str::to_owned))?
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

pub(crate) fn find_on(path: &OsString, name: &str) -> Result<PathBuf> {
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
        let opencode = |answer| version_problem(AgentKind::OpenCode, answer);
        assert_eq!(opencode("opencode v2.6.7\n"), None);
        assert!(opencode("1.17.9").unwrap().contains("OpenCode 1.17.9"));
        assert_eq!(version_problem(AgentKind::Antigravity, "1.6.4\n"), None);
        assert_eq!(version_problem(AgentKind::Gemini, "0.74.1\n"), None);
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
            node: Some("/bin/sh".into()),
            connectors: folder.path().into(),
            path: "/bin".into(),
        };
        let error = installed.command(AgentKind::Codex).unwrap_err();
        assert!(matches!(error, Error::ConnectorMissing { .. }));
    }

    /// Only Codex and Claude Code need a connector.
    #[test]
    fn the_other_agents_speak_for_themselves() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        for name in ["opencode", "agy", "gemini"] {
            let file = folder.path().join(name);
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut installed = Installed {
            node: None,
            connectors: folder.path().into(),
            path: folder.path().into(),
        };
        for (kind, name, arg) in [
            (AgentKind::OpenCode, "opencode", "acp"),
            (AgentKind::Antigravity, "agy", "acp"),
            (AgentKind::Gemini, "gemini", "--acp"),
        ] {
            if kind == AgentKind::Gemini {
                let error = installed.command(kind).unwrap_err();
                assert!(error.to_string().starts_with("node"), "{error}");
                installed.node = Some("/bin/node".into());
            }
            let command = installed.command(kind).unwrap();
            assert_eq!(command.program, folder.path().join(name));
            assert_eq!(command.args, [arg]);
        }
    }

    #[test]
    fn a_program_is_asked_for_its_version_only_once() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let (program, asked) = (folder.path().join("opencode"), folder.path().join("asked"));
        let install = |version: &str| {
            let text = format!("#!/bin/sh\necho x >> '{}'\necho {version}", asked.display());
            let new = folder.path().join("new");
            std::fs::write(&new, text).unwrap();
            std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::rename(&new, &program).unwrap();
        };
        let ask = || version(AgentKind::OpenCode, &program).trim().to_owned();
        let times = || std::fs::read_to_string(&asked).unwrap().lines().count();
        install("9.0.1");
        assert_eq!((ask(), ask(), times()), ("9.0.1".into(), "9.0.1".into(), 1));
        // An update counts at once, and a problem is never remembered.
        install("0.0.1");
        assert_eq!((ask(), ask(), times()), ("0.0.1".into(), "0.0.1".into(), 3));
    }

    /// Gemini CLI needs half a minute for its version on a busy machine.
    #[test]
    fn gemini_is_not_started_for_its_version() {
        let folder = tempfile::tempdir().unwrap();
        let package = folder.path().join("gemini-cli");
        std::fs::create_dir_all(package.join("bundle")).unwrap();
        let (program, link) = (
            package.join("bundle/gemini.js"),
            folder.path().join("gemini"),
        );
        std::fs::write(&program, "it cannot be started").unwrap();
        std::os::unix::fs::symlink(&program, &link).unwrap();
        let write = |text: &str| std::fs::write(package.join("package.json"), text).unwrap();
        write(r#"{"name": "@google/gemini-cli", "version": "0.74.1"}"#);
        assert_eq!(version(AgentKind::Gemini, &link), "0.74.1");
        write(r#"{"name": "something-else", "version": "9.9.9"}"#);
        assert_eq!(version(AgentKind::Gemini, &link), "");
    }

    #[test]
    fn relative_folders_on_path_are_not_used() {
        let found = find_on(&"bin:.".into(), "sh");
        assert!(matches!(found, Err(Error::ProgramMissing { .. })));
        assert!(find_on(&".:/bin".into(), "sh").is_ok());
    }
}
