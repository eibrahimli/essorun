//! Sends one message and shows the answer. With `--continue` it goes on with
//! an earlier conversation, also after a restart.

use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

use essorun_agent::{
    Agent, AgentCommand, AgentEvent, AgentKind, Installed, SessionLimits, StartOptions, TurnEnd,
};
use nix::fcntl::OFlag;

use crate::{Result, git};

/// More than this is not sent anyway.
const MOST_RULES: u64 = 64 * 1024;

#[derive(clap::Args)]
pub struct Options {
    /// codex or claude-code
    #[arg(long, value_parser = crate::agent)]
    agent: AgentKind,
    /// The folder in which the agent may work. The current folder if left out.
    #[arg(long)]
    workspace: Option<PathBuf>,
    /// Go on with the conversation that has this number.
    #[arg(long = "continue", value_name = "NUMBER")]
    earlier: Option<String>,
    /// Choose a setting that the agent offers, such as model=small.
    #[arg(long = "set", value_name = "SETTING=VALUE")]
    settings: Vec<String>,
    /// Show the settings that the agent offers, and send nothing.
    #[arg(long)]
    show_settings: bool,
    /// Stop everything the hard way after the answer, like a power cut.
    #[arg(long)]
    kill: bool,
    /// What you want to say.
    #[arg(required_unless_present = "show_settings")]
    message: Option<String>,
}

struct Folders(PathBuf);

impl Drop for Folders {
    fn drop(&mut self) {
        crate::remove(&self.0);
    }
}

pub async fn run(installed: &Installed, options: Options) -> Result<bool> {
    // From now on, Ctrl+C does not end this program at once.
    let interrupted = crate::interrupted()?;
    if let Some(problem) = installed.problem(options.agent) {
        return Err(problem.into());
    }
    let command = installed.command(options.agent)?;
    let home = std::env::home_dir().ok_or("the home folder is unknown")?;
    chat(&command, &options, &home, interrupted).await
}

/// At the end, and also after an error or when `interrupted` is ready, the agent
/// is stopped and its folders are removed.
async fn chat(
    command: &AgentCommand,
    options: &Options,
    home: &Path,
    interrupted: impl Future<Output = ()>,
) -> Result<bool> {
    let workspace = match &options.workspace {
        Some(workspace) => workspace.canonicalize()?,
        None => std::env::current_dir()?.canonicalize()?,
    };
    let rules = read_rules(&workspace, options.agent.rules_file()).unwrap_or_else(|problem| {
        eprintln!("[notice] {problem}, so its text is not sent.");
        None
    });
    let read_only = git::outside(&workspace)?;
    // Every start gets folders of its own.
    let folders = Folders(home.join(format!(".essorun-chat-{}", std::process::id())));
    let (temp, hidden) = (folders.0.join("temp"), folders.0.join("hidden"));
    fs::create_dir_all(&temp)?;
    fs::create_dir(&hidden)?;
    let start = StartOptions {
        kind: options.agent,
        permission: options.agent.usual_permission(),
        limits: SessionLimits {
            workspace,
            temp,
            read_only,
            attached: None,
            hidden: vec![hidden],
        },
        state: crate::state(home)?,
        rules,
    };
    let mut started = None;
    let result = tokio::select! {
        result = talk(command, start, options, &mut started) => result,
        () = interrupted => Err("interrupted, and the agent was told to stop".into()),
    };
    let Some(agent) = started else {
        return result;
    };
    if options.kill {
        drop(agent);
        return result;
    }
    let report = agent.stop().await;
    if !report.left_running.is_empty() {
        println!("Still running: {:?}", report.left_running);
        return result.and(Ok(false));
    }
    if report.no_answer {
        println!("The system did not say whether programs still run.");
        return result.and(Ok(false));
    }
    result
}

/// Reads the rules of the project. An earlier agent could write in the workspace,
/// and here no sandbox stops us from reading a hidden file for it. So this never
/// leaves the workspace. A link may only name a file next to it, such as
/// `AGENTS.md` for `CLAUDE.md`.
fn read_rules(workspace: &Path, name: &str) -> Result<Option<String>> {
    let mut path = workspace.join(name);
    if let Ok(target) = fs::read_link(&path) {
        let mut parts = target.components();
        let (Some(Component::Normal(near)), None) = (parts.next(), parts.next()) else {
            return Err(format!("{name} is a link to another folder").into());
        };
        path = workspace.join(near);
    }
    // The system refuses a link here, also one that was made just now.
    let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits())
        .open(path);
    let file = match file {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(format!("{name} cannot be read safely").into()),
    };
    // A second name can belong to a file somewhere else.
    let data = file.metadata()?;
    if !data.is_file() || data.nlink() != 1 {
        return Err(format!("{name} is not a normal file of its own").into());
    }
    let mut text = Vec::new();
    file.take(MOST_RULES).read_to_end(&mut text)?;
    Ok(Some(String::from_utf8_lossy(&text).into_owned()))
}

/// Leaves the agent in `started`, whatever happens.
async fn talk(
    command: &AgentCommand,
    start: StartOptions,
    options: &Options,
    started: &mut Option<Agent>,
) -> Result<bool> {
    let (agent, mut events) = Agent::start(command, start).await?;
    let agent = started.insert(agent);
    let mut session = match &options.earlier {
        Some(id) => agent.continue_session(id).await?,
        None => agent.open().await?,
    };
    for setting in &options.settings {
        let (name, value) = setting
            .split_once('=')
            .ok_or("write a setting as name=value")?;
        session.settings = agent.set(name, value).await?;
    }
    if options.show_settings {
        for setting in &session.settings {
            println!("{} ({}), now {}", setting.id, setting.name, setting.current);
            for choice in &setting.choices {
                println!("    {} ({})", choice.id, choice.name);
            }
        }
    }
    let mut end = TurnEnd::Done;
    if let Some(message) = &options.message {
        agent.send(message).await?;
        end = loop {
            match events.recv().await {
                Some(AgentEvent::Text(text)) => {
                    print!("{text}");
                    std::io::stdout().flush()?;
                }
                Some(AgentEvent::Tool(step)) => {
                    if let Some(title) = step.title {
                        println!("\n[tool] {title}");
                    }
                }
                Some(AgentEvent::Notice(notice)) => println!("\n[notice] {notice}"),
                Some(AgentEvent::Permission(ask)) => {
                    let title = ask.step.title.clone().unwrap_or_default();
                    println!("\n[refused] The agent asked for permission: {title}");
                    ask.refuse();
                }
                Some(AgentEvent::TurnEnded(end)) => break end,
                Some(AgentEvent::Gone) | None => return Err("the agent stopped".into()),
                Some(_) => {}
            }
        };
        println!();
    }
    println!("Conversation: {}", session.id);
    Ok(end == TurnEnd::Done)
}

#[cfg(test)]
mod tests {
    use std::{future::pending, os::unix::fs::symlink, time::Duration};

    use essorun_agent::process;
    use tokio::time::sleep;

    use super::*;

    struct Place {
        /// Of the fake agent.
        state: tempfile::TempDir,
        home: tempfile::TempDir,
        workspace: PathBuf,
    }

    impl Place {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let workspace = home.path().canonicalize().unwrap().join("workspace");
            fs::create_dir(&workspace).unwrap();
            Self {
                state: tempfile::tempdir().unwrap(),
                home,
                workspace,
            }
        }

        async fn chat(
            &self,
            agent: AgentKind,
            message: &str,
            interrupted: impl Future<Output = ()>,
        ) -> Result<bool> {
            let command = AgentCommand {
                program: essorun_fake_agent::path(),
                args: vec!["--state".into(), self.state.path().into()],
                env: Vec::new(),
            };
            let options = Options {
                agent,
                workspace: Some(self.workspace.clone()),
                earlier: None,
                settings: Vec::new(),
                show_settings: false,
                kill: false,
                message: Some(message.into()),
            };
            chat(&command, &options, self.home.path(), interrupted).await
        }

        /// What the fake agent was told when the only conversation began.
        fn told(&self) -> serde_json::Value {
            let files = fs::read_dir(self.state.path()).unwrap().flatten();
            let mut files = files.map(|entry| entry.path());
            let file = files.find(|file| file.extension().is_some_and(|end| end == "json"));
            serde_json::from_slice(&fs::read(file.unwrap()).unwrap()).unwrap()
        }

        fn assert_no_folder(&self) {
            for entry in fs::read_dir(self.home.path()).unwrap() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                assert!(!name.starts_with(".essorun-chat"), "{name} stays");
            }
        }
    }

    #[tokio::test]
    async fn a_link_never_sends_a_hidden_file_to_the_model() {
        let place = Place::new();
        let login = place.home.path().join("login");
        fs::write(&login, "SECRET").unwrap();
        symlink(&login, place.workspace.join("CLAUDE.md")).unwrap();
        let done = place.chat(AgentKind::ClaudeCode, "say hello", pending());
        assert!(done.await.unwrap());
        let told = place.told().to_string();
        assert!(
            !told.contains("SECRET") && !told.contains("systemPrompt"),
            "{told}"
        );
    }

    #[test]
    fn rules_are_read_only_from_the_workspace() {
        let place = Place::new();
        let read = || read_rules(&place.workspace, "CLAUDE.md");
        let file = place.workspace.join("CLAUDE.md");
        let again = |make: &dyn Fn()| {
            let _ = fs::remove_file(&file);
            make();
            read()
        };
        assert_eq!(read().unwrap(), None);
        let kept = again(&|| fs::write(&file, "Be kind.").unwrap());
        assert_eq!(kept.unwrap().as_deref(), Some("Be kind."));
        // Many projects have one file for all agents.
        fs::write(place.workspace.join("AGENTS.md"), "For all.").unwrap();
        let near = again(&|| symlink("AGENTS.md", &file).unwrap());
        assert_eq!(near.unwrap().as_deref(), Some("For all."));

        let outside = place.home.path().join("login");
        fs::write(&outside, "SECRET").unwrap();
        assert!(again(&|| symlink(&outside, &file).unwrap()).is_err());
        assert!(again(&|| symlink("../login", &file).unwrap()).is_err());
        assert!(again(&|| fs::hard_link(&outside, &file).unwrap()).is_err());
        // One link after the other.
        symlink(&outside, place.workspace.join("second")).unwrap();
        assert!(again(&|| symlink("second", &file).unwrap()).is_err());
        // Nobody writes into this one, so a normal read would wait forever.
        let pipe = || {
            let made = std::process::Command::new("mkfifo").arg(&file).status();
            assert!(made.unwrap().success());
        };
        assert!(again(&pipe).is_err());
    }

    #[tokio::test]
    async fn the_original_project_of_a_worktree_is_read_only() {
        let place = Place::new();
        let project = place.home.path().canonicalize().unwrap().join("project");
        fs::create_dir(&project).unwrap();
        let workspace = place.workspace.to_str().unwrap();
        for args in [
            &["init", "--quiet", "--initial-branch=main"][..],
            &["commit", "--quiet", "--allow-empty", "--message", "Start"],
            &["worktree", "add", "--quiet", "-b", "work", workspace],
        ] {
            git::run(&project, args).unwrap();
        }
        let done = place.chat(AgentKind::ClaudeCode, "say hello", pending());
        assert!(done.await.unwrap());
        let told = place.told();
        let settings = &told["meta"]["claudeCode"]["options"]["settings"];
        let closed = settings["sandbox"]["filesystem"]["denyWrite"].as_array();
        let git = project.join(".git").to_str().unwrap().into();
        assert!(closed.unwrap().contains(&git), "{closed:?}");
    }

    #[tokio::test]
    async fn ctrl_c_stops_the_agent_and_removes_the_folder() {
        let place = Place::new();
        for time in [0, 5, 50] {
            let soon = sleep(Duration::from_millis(time));
            let result = place.chat(AgentKind::Codex, "wait 60000", soon).await;
            assert!(result.unwrap_err().to_string().contains("interrupted"));
            place.assert_no_folder();
        }
        let file = place.workspace.join("pid");
        let child = || fs::read_to_string(&file).ok()?.trim().parse::<i32>().ok();
        let works = async {
            while child().is_none() {
                sleep(Duration::from_millis(20)).await;
            }
        };
        let order = "run sleep 300 > /dev/null 2>&1 & echo $! > pid\nwait 60000";
        let result = place.chat(AgentKind::Codex, order, works).await;
        assert!(result.unwrap_err().to_string().contains("interrupted"));
        place.assert_no_folder();
        let child = child().unwrap();
        let left = process::list()
            .unwrap()
            .iter()
            .any(|process| process.pid == child);
        assert!(!left, "a command of the agent was left running");
    }
}
