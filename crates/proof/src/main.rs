//! Step 1 of the plan: a tiny program that talks to a real agent and checks
//! the two risks, memory and staying inside the workspace.

mod chat;
mod memory;
mod workspace;

use std::{path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};
use essorun_agent::{AgentKind, Installed};

pub type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;

/// Tries out a coding agent the way Essorun will use it.
#[derive(Parser)]
#[command(name = "essorun-proof", version)]
struct Arguments {
    /// The folder of the connectors, in which you ran "npm ci".
    #[arg(long, global = true, default_value = "connectors")]
    connectors: PathBuf,
    #[command(subcommand)]
    what: What,
}

#[derive(Subcommand)]
enum What {
    /// Send one message and show the answer.
    Chat(chat::Options),
    /// Measure how much memory sessions use.
    Memory(memory::Options),
    /// Check that an agent cannot change files outside its workspace.
    Workspace(workspace::Options),
}

/// Where an agent keeps the conversations of this program. It stays, so that
/// they can be continued.
pub fn state(home: &std::path::Path) -> Result<PathBuf> {
    let folder = home.join(".cache/essorun-proof");
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// Reads the name of an agent on the command line.
pub fn agent(name: &str) -> std::result::Result<AgentKind, String> {
    AgentKind::from_id(name).ok_or_else(|| {
        let names: Vec<&str> = AgentKind::ALL.iter().map(|kind| kind.id()).collect();
        format!("choose one of: {}", names.join(", "))
    })
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments = Arguments::parse();
    let result = async {
        let connectors = std::path::absolute(&arguments.connectors)?;
        let installed = Installed::find(connectors)?;
        match arguments.what {
            What::Chat(options) => chat::run(&installed, options).await,
            What::Memory(options) => memory::run(&installed, options).await,
            What::Workspace(options) => workspace::run(&installed, options).await,
        }
    };
    match result.await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}
