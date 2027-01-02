//! The app's connection to a daemon on one machine.

use essorun_core::{
    api::{
        Entry, JobInfo, Moment, Problem, ProjectSettings, Reply, Request, RunInfo, RunState,
        SessionInfo, Status,
    },
    id::Id,
};
use futures::{future::BoxFuture, stream::BoxStream};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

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

pub const MAC_NOT_RUNNING: &str = "Essorun is not running on this Mac.";

impl Failure {
    /// Says whether the daemon could have deleted a session without replying.
    pub fn delete_title(&self) -> &'static str {
        match self {
            Self::NoAnswer | Self::UnexpectedReply => "Deletion could not be confirmed.",
            Self::Offline | Self::Refused(_) => "Not deleted.",
        }
    }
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
pub(crate) fn sentence(text: &str) -> String {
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

/// The runs of a job that are over and need the user: every interrupted one, and
/// the results that were opened on no device. Runs that did nothing are not here.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Unseen {
    /// The interrupted ones first, then the newest. Only results are ever left out.
    pub runs: Vec<RunInfo>,
    /// How many there are in all.
    pub count: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Job {
    pub info: JobInfo,
    /// `None` when the daemon does not remember what the user has seen.
    pub unseen: Option<Unseen>,
}

/// The one place to change when `JobInfo` says which runs were not seen.
impl From<JobInfo> for Job {
    fn from(info: JobInfo) -> Self {
        Self { info, unseen: None }
    }
}

impl Job {
    /// All runs that the news tells about, each one once.
    pub fn runs(&self) -> impl Iterator<Item = &RunInfo> {
        let last = &self.info.last_runs;
        let active = self.info.active_run.as_deref();
        let active = active.filter(|run| last.iter().all(|one| one.id != run.id));
        let unseen = self.unseen.iter().flat_map(|unseen| &unseen.runs);
        let unseen = unseen.filter(move |run| {
            last.iter().all(|one| one.id != run.id) && active.is_none_or(|one| one.id != run.id)
        });
        last.iter().chain(active).chain(unseen)
    }

    pub fn run(&self, id: &Id) -> Option<&RunInfo> {
        self.runs().find(|run| run.id == *id)
    }

    pub fn is_unseen(&self, run: &Id) -> bool {
        let unseen = self.unseen.as_ref();
        unseen.is_some_and(|unseen| unseen.runs.iter().any(|one| one.id == *run))
    }

    /// Takes a result off the list, unless it ended again after the end that was
    /// seen. An interrupted run stays until it goes on.
    pub fn saw(&mut self, run: &Id, ended: Moment) {
        if let Some(unseen) = &mut self.unseen {
            let before = unseen.runs.len();
            (unseen.runs).retain(|one| {
                one.id != *run
                    || one.state == RunState::Interrupted
                    || one.ended.is_some_and(|end| end > ended)
            });
            let gone = u32::try_from(before - unseen.runs.len()).unwrap_or(u32::MAX);
            unseen.count = unseen.count.saturating_sub(gone);
        }
    }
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
    Status(Status),
    Project(ProjectSettings),
    ProjectDeleted(String),
    Session(Session),
    SessionDeleted(Id),
    Job(Job),
    JobDeleted(Id),
}

/// Requests, machine news and append-only history from one daemon.
pub trait Daemon: Send + Sync {
    fn request(&self, request: Request) -> BoxFuture<'static, Result<Reply>>;
    /// An app timer for a daemon that does not bound its own reply times.
    fn request_timeout(&self, _request: &Request) -> Option<Duration> {
        None
    }

    /// Batches of entries after `after`, then live entries in order.
    fn follow(&self, session: Id, after: u64) -> BoxStream<'static, Result<Vec<Entry>>>;

    /// A snapshot, then all changes. When this ends or fails, the app asks again after a pause.
    fn watch(&self) -> BoxStream<'static, Result<News>>;
    /// Says that the user has seen this end of a run. Asking twice is harmless, and
    /// a run that has ended again stays not seen.
    fn see_run(&self, run: Id, ended: Moment) -> BoxFuture<'static, Result<Reply>>;
}
