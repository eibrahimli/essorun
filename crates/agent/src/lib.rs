//! Starts a coding agent, talks to it through ACP and stops it completely.
//!
//! One [`Agent`] is one running connector with one conversation. The daemon
//! starts it, reads its [`AgentEvent`]s, answers its [`PermissionAsk`]s and
//! calls [`Agent::stop`] at the end, so that nothing is left running.

// After a panic, `Drop` stops the agents and removes their folders. With "abort"
// nothing of that happens.
#[cfg(panic = "abort")]
compile_error!("Essorun must be built with panic = \"unwind\"");

#[cfg(target_os = "linux")]
#[path = "../../workspace/src/fence/bubblewrap.rs"]
mod bubblewrap;
mod client;
mod command;
mod delete;
mod error;
mod event;
mod fence;
mod mode;
mod own;
pub mod process;
// On Linux the agent only uses this helper for version checks.
#[cfg_attr(target_os = "linux", allow(dead_code))]
#[path = "../../workspace/src/fence/query.rs"]
mod query;
pub mod sandbox;
mod session;

pub use client::{Agent, AgentFeatures, PromptFile, StartOptions};
pub use command::{
    AgentCommand, AgentKind, Installed, VersionWait, clean_environment, stop_version_checks,
};
pub use delete::delete_copy;
pub use error::{Error, Result};
pub use essorun_core::permission::Permission;
pub use event::{
    AgentEvent, Choice, PermissionAsk, PermissionChoice, PermissionKind, Setting, ToolState,
    ToolStep, TurnEnd,
};
pub use fence::clean_covers;
pub use own::{clean_fenced_sessions, delete_fenced_session};
pub use process::StopReport;
pub use session::{OpenedSession, SessionLimits};
