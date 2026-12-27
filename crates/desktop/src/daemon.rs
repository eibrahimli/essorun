//! The app's connection to a daemon on one machine.

use essorun_core::{
    api::{Entry, JobInfo, Problem, ProjectSettings, Reply, Request, SessionInfo, Status},
    id::Id,
};
use futures::{future::BoxFuture, stream::BoxStream};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The name of a machine in saved tabs and in requests.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MachineId(pub String);

/// The name of a session or job on a particular machine.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Key {
    pub machine: MachineId,
    pub id: Id,
}

/// A refusal from the daemon or a failure to hear from it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Failure {
    Refused(Problem),
    Offline,
    NoAnswer,
    UnexpectedReply,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(problem) => out.write_str(&sentence(&problem.to_string())),
            Self::Offline => out.write_str("The machine is offline."),
            Self::NoAnswer => out.write_str("The machine did not answer."),
            Self::UnexpectedReply => out.write_str("The machine sent an unexpected reply."),
        }
    }
}

/// The problems of a daemon begin small and have no full stop. Here they stand alone.
fn sentence(text: &str) -> String {
    let mut letters = text.trim().chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    let text: String = first.chain(letters).collect();
    if text.ends_with(['.', '!', '?']) {
        text
    } else {
        text + "."
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

/// A session, its changed file count and the name of its permission mode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub info: SessionInfo,
    pub changed_files: Option<u32>,
    pub mode: Option<String>,
}

/// A job and the runs already opened by the user.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Job {
    pub info: JobInfo,
    pub seen: Vec<Id>,
}

/// The current state of a machine.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub status: Status,
    /// The name of the permission mode in which each agent starts.
    pub modes: BTreeMap<String, String>,
    pub projects: Vec<ProjectSettings>,
    pub sessions: Vec<Session>,
    pub jobs: Vec<Job>,
}

/// Changes after the first snapshot, in daemon order.
#[derive(Clone, Debug)]
pub enum News {
    Snapshot(Snapshot),
    Session(Session),
    SessionDeleted(Id),
    Job(Job),
    JobDeleted(Id),
}

/// Requests, machine news and append-only history from one daemon.
pub trait Daemon: Send + Sync {
    fn request(&self, request: Request) -> BoxFuture<'static, Result<Reply>>;
    /// The entries after `after`, then each new one. When this ends, the app continues
    /// from its last entry after the next snapshot.
    fn follow(&self, session: Id, after: u64) -> BoxStream<'static, Result<Entry>>;

    // M4 moves machine news (including file counts and permission modes), renaming and seen runs
    // into the shared API.
    /// A snapshot, then all changes. When this ends or fails, the app asks again after a pause.
    fn watch(&self) -> BoxStream<'static, Result<News>>;
    fn rename(&self, session: Id, title: String) -> BoxFuture<'static, Result<Reply>>;
    fn mark_seen(&self, run: Id) -> BoxFuture<'static, Result<Reply>>;

    /// Deletes only the session and unmerged work the user reviewed. Compare what the
    /// user could see: the title, the state, whether it is archived, and the work.
    /// Its newest entry and its times change with every step of the agent.
    fn delete_checked(
        &self,
        _reviewed: SessionInfo,
        _unmerged: Option<String>,
    ) -> BoxFuture<'static, Result<Reply>> {
        Box::pin(async {
            Err(Failure::Refused(Problem::other(
                "This machine cannot safely confirm the deletion.",
            )))
        })
    }
}
