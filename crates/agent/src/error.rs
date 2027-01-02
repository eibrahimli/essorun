use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What can go wrong with an agent. The texts are shown to the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{name} was not found. Install it, or check that it is on your PATH")]
    ProgramMissing { name: String },

    #[error("the connector is not installed in {}", path.display())]
    ConnectorMissing { path: PathBuf },

    #[error("the agent could not be started: {0}")]
    Start(#[source] std::io::Error),

    #[error("the agent stopped unexpectedly{}", detail(.stderr))]
    Stopped { stderr: String },

    #[error("the agent did not answer in time while Essorun tried to {what}")]
    Timeout { what: &'static str },

    #[error(
        "you are not signed in to this agent on this machine. Sign in with the agent's own program first"
    )]
    SignInNeeded,

    #[error("the agent cannot continue an earlier conversation")]
    CannotContinue,

    #[error("the agent does not know this conversation any more")]
    ConversationMissing,

    #[error("the agent does not offer the {what} \"{id}\"")]
    NotOffered { what: &'static str, id: String },

    #[error("the agent is still working on the last message")]
    Busy,

    /// Stop the agent, start it again with the other mode and continue the
    /// conversation.
    #[error("the agent has to be started again for this permission mode")]
    NeedsNewStart,

    #[error("the mode of an agent belongs to its limits and cannot be changed")]
    ModeIsFixed,

    #[error("the limits of the agent cannot be set: {0}")]
    Limits(String),

    #[error("the agent answered with an error: {0}")]
    Agent(String),
}

fn detail(stderr: &str) -> String {
    let last = stderr.lines().rev().find(|line| !line.trim().is_empty());
    last.map(|line| format!(": {}", line.trim()))
        .unwrap_or_default()
}
