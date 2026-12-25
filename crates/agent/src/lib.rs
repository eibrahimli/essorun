//! Starts a coding agent, talks to it through ACP and stops it completely.
//!
//! One [`Agent`] is one running connector with one conversation. The daemon
//! starts it, reads its [`AgentEvent`]s, answers its [`PermissionAsk`]s and
//! calls [`Agent::stop`] at the end, so that nothing is left running.

mod client;
mod command;
mod delete;
mod error;
mod event;
pub mod process;
pub mod sandbox;
mod session;

pub use client::{Agent, AgentFeatures, StartOptions};
pub use command::{AgentCommand, AgentKind, Installed, clean_environment};
pub use delete::delete_copy;
pub use error::{Error, Result};
pub use event::{
    AgentEvent, Choice, PermissionAsk, PermissionChoice, PermissionKind, Setting, ToolState,
    ToolStep, TurnEnd,
};
pub use process::StopReport;
pub use session::{OpenedSession, SessionLimits};
