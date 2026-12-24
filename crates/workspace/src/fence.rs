//! Runs a command of the user, such as `npm test`, so that it can write only in
//! the workspace. The command itself comes from the user, but the code that it
//! starts may come from an agent.

use std::{path::PathBuf, time::Duration};

use crate::Result;

/// What a command may do.
#[derive(Debug, Clone)]
pub struct Fence {
    /// The command runs here, and may write here.
    pub workspace: PathBuf,
    /// For temporary files. The command may write here.
    pub temp: PathBuf,
    /// A package cache that belongs to Essorun. Only for setup commands.
    pub cache: Option<PathBuf>,
    /// The command may not read these.
    pub hidden: Vec<PathBuf>,
    /// Only for setup commands.
    pub internet: bool,
    /// After this time, everything that the command started is stopped.
    pub longest: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub ended: Ended,
    /// The last part of what the command wrote, both normal and error output.
    pub output: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Well,
    Badly { code: Option<i32> },
    TooLate,
}

impl Fence {
    /// Runs the command in a shell. An error means that the fence itself does
    /// not work. Then nothing was started.
    pub async fn run(&self, _command: &str) -> Result<Outcome> {
        todo!("round 2")
    }
}
