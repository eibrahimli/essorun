//! Sends one message and shows the answer. With `--continue` it goes on with
//! an earlier conversation, also after a restart.

use std::{io::Write, path::PathBuf};

use essorun_agent::{
    Agent, AgentEvent, AgentKind, Installed, SessionLimits, StartOptions, TurnEnd,
};

use crate::Result;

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
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub async fn run(installed: &Installed, options: Options) -> Result<bool> {
    if let Some(problem) = essorun_agent::sandbox::problem(options.agent) {
        eprintln!("Warning: {problem}");
    }
    let workspace = match options.workspace {
        Some(workspace) => workspace.canonicalize()?,
        None => std::env::current_dir()?,
    };
    let rules = std::fs::read_to_string(workspace.join(options.agent.rules_file())).ok();
    // Every start gets folders of its own, and they are removed at the end.
    let home = std::env::home_dir().ok_or("the home folder is unknown")?;
    let folders = Folders(home.join(format!(".essorun-chat-{}", std::process::id())));
    let (temp, hidden) = (folders.0.join("temp"), folders.0.join("hidden"));
    std::fs::create_dir_all(&temp)?;
    std::fs::create_dir(&hidden)?;
    let start = StartOptions {
        kind: options.agent,
        limits: SessionLimits {
            workspace,
            temp,
            read_only: Vec::new(),
            hidden: vec![hidden],
        },
        state: crate::state(&home)?,
        rules,
    };
    let command = installed.command(options.agent)?;
    let (mut agent, mut events) = Agent::start(&command, start).await?;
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
    if options.kill {
        drop(agent);
    } else {
        let report = agent.stop().await;
        if !report.left_running.is_empty() {
            println!("Still running: {:?}", report.left_running);
            return Ok(false);
        }
    }
    Ok(end == TurnEnd::Done)
}
