//! Requests, session history and machine news from an Essorun daemon.
//!
//! Use [Line] for this machine. The requests, replies and stream items use the
//! shared protocol types so a later transport can expose the same operations.
//! Each call sends at most one request. Keep its original id if you need to
//! check the outcome of an [Error::Uncertain] or a cancelled request.
//! Use [computer::Computer] to set up or pair a computer, recover its keys,
//! and read or change the signed device list through the server.
//!
//! An older daemon can refuse a request it does not know. A known refusal
//! returns its [Problem]. The shared reply types ignore extra fields where
//! they permit them. An unknown reply or news kind, an unknown required value,
//! or an extra field in a strict type ends the operation with
//! [Failure::UnexpectedReply]. Open a new Watch for a fresh snapshot after a
//! failure. Only explicit deletion rows produce deletion updates.
//!
//! A line includes its newline in the 16 MiB limit in either direction.
//! Connecting and writing each have 15 seconds. Local database requests,
//! including the first history batch, have one minute for a reply.
//! Requests that can wait for programs, cleanup or long-held locks get
//! 30 minutes. The first Watch row uses that budget for agent checks.
//! Each remaining snapshot row gets one minute. After startup, live streams
//! can idle between lines and have one minute to finish a line once it starts.
//! A timeout leaves the outcome uncertain once writing has started.
//!
//! # Tokio and GPUI
//!
//! Poll the async operations on a Tokio runtime with I/O and time enabled.
//! The CLI uses its existing runtime. A GPUI app can keep one shared Tokio
//! runtime with one worker for all machines and run requests and stream reads
//! on its handle. GPUI tasks can await the results through async channels.
//! Use a bounded channel for each stream and abort its Tokio task when the
//! GPUI consumer is dropped, so a task waiting for news closes its socket too.
//! Keep the window thread free of blocking runtime calls.
//!
//! For the desktop adapter, flatten [History::entries] in order and map the
//! first [Update::Snapshot] into the app's snapshot. The local protocol carries
//! changed-file counts but has no default permission mode names or seen-run
//! lists. Map later status and project rows as well as session and job news.

pub mod computer;
mod local;

pub use local::{Follow, Line, Watch, base_folder};

use std::io;

use essorun_core::{
    api::{Entry, JobInfo, News, Problem, ProjectSettings, SessionInfo, Status, WatchedSession},
    id::Id,
};

/// A reason an operation or stream failed.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("{0}")]
    Refused(#[source] Problem),
    #[error("the daemon could not be reached: {0}")]
    Offline(#[source] io::Error),
    #[error("the daemon did not answer: {0}")]
    NoAnswer(#[from] io::Error),
    #[error("{text}")]
    CommandOutcome {
        outcome: essorun_core::api::CommandOutcome,
        text: String,
    },
    #[error("the daemon sent an unexpected reply")]
    UnexpectedReply,
}

/// A request error, with what the client knows about delivery.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The client did not start writing the request.
    #[error("request not sent: {0}")]
    NotSent(#[source] Failure),
    /// The client did not start writing the request.
    #[error("request not sent: {0}")]
    InvalidRequest(#[source] io::Error),
    /// The client started writing, but cannot tell what the daemon did.
    #[error("it is not known whether the daemon received or carried out the request: {0}")]
    Uncertain(#[source] Failure),
    /// The daemon replied with a known problem.
    #[error(transparent)]
    Refused(#[from] Problem),
}

/// A batch of entries and the session state that went with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    pub session: SessionInfo,
    pub entries: Vec<Entry>,
}

/// The initial rows of a machine watch, through the snapshot marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub status: Status,
    pub projects: Vec<ProjectSettings>,
    pub sessions: Vec<WatchedSession>,
    pub jobs: Vec<JobInfo>,
}

/// The snapshot, then changes in daemon order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Snapshot(Snapshot),
    Status(Status),
    Project(ProjectSettings),
    ProjectDeleted(String),
    Session(WatchedSession),
    SessionDeleted(Id),
    Job(JobInfo),
    JobDeleted(Id),
}

impl Update {
    fn from_news(row: News) -> Result<Self, Failure> {
        match row {
            News::Status(status) => Ok(Self::Status(status)),
            News::Project(project) => Ok(Self::Project(project)),
            News::ProjectDeleted(project) => Ok(Self::ProjectDeleted(project)),
            News::Session(session) => Ok(Self::Session(session)),
            News::SessionDeleted(session) => Ok(Self::SessionDeleted(session)),
            News::Job(job) => Ok(Self::Job(job)),
            News::JobDeleted(job) => Ok(Self::JobDeleted(job)),
            News::Snapshot(_) | News::SnapshotDone => Err(Failure::UnexpectedReply),
        }
    }
}
