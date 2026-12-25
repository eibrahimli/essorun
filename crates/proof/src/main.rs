//! Step 1 of the plan: a tiny program that talks to a real agent and checks
//! the two risks, memory and staying inside the workspace.

mod chat;
mod git;
mod memory;
mod workspace;

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use clap::{Parser, Subcommand};
use essorun_agent::{AgentKind, Installed};
use tokio::signal::unix::{SignalKind, signal};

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
pub fn state(home: &Path) -> Result<PathBuf> {
    let folder = home.join(".cache/essorun-proof");
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// Waits for Ctrl+C, or for the end of the terminal or the machine. It listens
/// from the start, so nothing is missed before somebody waits.
fn interrupted() -> Result<impl Future<Output = ()>> {
    let mut key = signal(SignalKind::interrupt())?;
    let mut end = signal(SignalKind::terminate())?;
    let mut closed = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = key.recv() => {}
            _ = end.recv() => {}
            _ = closed.recv() => {}
        }
    })
}

/// Removes one of our own folders in the home folder.
fn remove(folder: &Path) {
    // A killed agent may need a moment until it writes nothing any more.
    for _ in 0..20 {
        if std::fs::remove_dir_all(folder).is_ok() || !folder.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!("Warning: a test folder in your home folder could not be removed.");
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
