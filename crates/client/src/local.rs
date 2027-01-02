use std::{
    io::{self, ErrorKind},
    path::PathBuf,
    time::Duration,
};

use essorun_core::{
    api::{LocalRequest, News, Problem, Reply, Request},
    id::Id,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{Instant, timeout, timeout_at},
};

use crate::{Error, Failure, History, Snapshot, Update};

/// Includes the newline, as on the daemon's side.
const LINE_LIMIT: usize = 16 * 1024 * 1024;
const OPEN_WAIT: Duration = Duration::from_secs(15);
const REPLY_WAIT: Duration = Duration::from_secs(60);
const SLOW_REPLY_WAIT: Duration = Duration::from_secs(30 * 60);

pub(crate) fn reply_wait(request: &Request) -> Duration {
    match request {
        // These paths can wait for programs, workspace cleanup or locks held
        // across slow operations. Session commands also wait in a shared inbox.
        Request::Status
        | Request::Watch
        | Request::AgentSettings { .. }
        | Request::AddProject(_)
        | Request::ChangeProject(_)
        | Request::RemoveProject { .. }
        | Request::Start(_)
        | Request::AddFile { .. }
        | Request::Say { .. }
        | Request::TakeBack { .. }
        | Request::Answer { .. }
        | Request::AnswerSaved { .. }
        | Request::Cancel { .. }
        | Request::Continue { .. }
        | Request::Set { .. }
        | Request::ChangePermission { .. }
        | Request::Archive { .. }
        | Request::Unarchive { .. }
        | Request::Delete { .. }
        | Request::DeleteReviewed(_)
        | Request::AddJob(_)
        | Request::ChangeJob(_)
        | Request::PauseJob { .. }
        | Request::RemoveJob { .. }
        | Request::RunJob { .. }
        | Request::RetryRun { .. } => SLOW_REPLY_WAIT,
        Request::Projects
        | Request::Sessions { .. }
        | Request::Queue { .. }
        | Request::ChangedFiles { .. }
        | Request::Read { .. }
        | Request::Follow { .. }
        | Request::Rename { .. }
        | Request::Jobs
        | Request::Runs { .. }
        | Request::SeeRun { .. } => REPLY_WAIT,
    }
}

fn reply_deadline(request: &Request) -> Instant {
    Instant::now() + reply_wait(request)
}

/// Where Essorun keeps its files on this machine.
pub fn base_folder() -> io::Result<PathBuf> {
    if let Some(folder) = std::env::var_os("ESSORUN_FOLDER") {
        return Ok(folder.into());
    }
    let home = std::env::home_dir().ok_or_else(|| io::Error::other("there is no home folder"))?;
    Ok(home.join(if cfg!(target_os = "macos") {
        "Library/Application Support/Essorun"
    } else {
        ".local/share/essorun"
    }))
}

/// A connection address for the daemon on this machine. Each operation opens
/// its own socket and sends one request.
#[derive(Clone, Debug)]
pub struct Line {
    socket: PathBuf,
}

impl Line {
    /// Use a specific Unix socket.
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    /// Find the local daemon's socket using [base_folder].
    pub fn find() -> io::Result<Self> {
        Ok(Self::new(base_folder()?.join("private/daemon.sock")))
    }

    async fn send(&self, encoded: serde_json::Result<Vec<u8>>) -> Result<Wire, Error> {
        let mut line = encoded.map_err(|error| Error::InvalidRequest(io::Error::other(error)))?;
        if line.len() >= LINE_LIMIT {
            return Err(Error::InvalidRequest(io::Error::new(
                ErrorKind::InvalidInput,
                "this request is too long",
            )));
        }
        line.push(b'\n');

        let mut socket = timeout(OPEN_WAIT, UnixStream::connect(&self.socket))
            .await
            .map_err(io::Error::from)
            .and_then(|connected| connected)
            .map_err(|error| Error::NotSent(Failure::Offline(error)))?;
        timeout(OPEN_WAIT, socket.write_all(&line))
            .await
            .map_err(io::Error::from)
            .and_then(|sent| sent)
            .map_err(|error| Error::Uncertain(Failure::NoAnswer(error)))?;
        Ok(Wire {
            socket: BufReader::new(socket),
            started: Vec::new(),
            line_by: None,
        })
    }

    /// Send a request and read one reply. For ongoing updates, use
    /// [Line::follow] or [Line::watch].
    pub async fn ask(&self, request: &Request) -> Result<Reply, Error> {
        let wire = self.send(serde_json::to_vec(request)).await?;
        Self::answer(wire, reply_deadline(request)).await
    }

    /// Send a pairing or unpairing request once over a private local socket.
    /// Dropping the future closes the socket, including while waiting for a welcome.
    pub async fn local(&self, request: &LocalRequest) -> Result<Reply, Error> {
        let wait = match request {
            LocalRequest::PairStart { .. }
            | LocalRequest::PairWait { .. }
            | LocalRequest::PairAgree { .. }
            | LocalRequest::PairAgreeReviewed { .. }
            | LocalRequest::Move { .. } => SLOW_REPLY_WAIT,
            LocalRequest::Unpair
            | LocalRequest::UnpairReviewed { .. }
            | LocalRequest::PairingReview
            | LocalRequest::MoveSource => REPLY_WAIT,
        };
        let wire = self.send(serde_json::to_vec(request)).await?;
        Self::answer(wire, Instant::now() + wait).await
    }

    async fn answer(mut wire: Wire, by: Instant) -> Result<Reply, Error> {
        wire.read(Some(by)).await.map_err(|failure| match failure {
            Failure::Refused(problem) => Error::Refused(problem),
            failure => Error::Uncertain(failure),
        })
    }

    /// Open a stream for the history after entry `after`, then live history.
    /// Drop the returned value to close its socket.
    pub async fn follow(&self, session: &Id, after: u64) -> Result<Follow, Error> {
        let request = Request::Follow {
            session: session.clone(),
            after,
        };
        let wire = self.send(serde_json::to_vec(&request)).await?;
        Ok(Follow {
            session: session.clone(),
            wire: Some(wire),
            first_by: Some(reply_deadline(&request)),
        })
    }

    /// Open a stream for one complete snapshot, then live machine news.
    /// Drop the returned value to close its socket.
    pub async fn watch(&self) -> Result<Watch, Error> {
        let request = Request::Watch;
        let wire = self.send(serde_json::to_vec(&request)).await?;
        Ok(Watch {
            wire: Some(wire),
            snapshot: None,
            snapshot_row_by: Some(reply_deadline(&request)),
        })
    }
}

/// A session history stream.
pub struct Follow {
    session: Id,
    wire: Option<Wire>,
    first_by: Option<Instant>,
}

impl Follow {
    /// Read the next history batch. The last item is an error with the reason
    /// the stream ended. Cancelling this wait preserves any partial reply.
    pub async fn next(&mut self) -> Option<Result<History, Failure>> {
        let reply = self.wire.as_mut()?.read(self.first_by).await;
        self.first_by = None;
        let item = match reply {
            Ok(Reply::History { session, entries }) if session.id == self.session => {
                Ok(History { session, entries })
            }
            Ok(_) => Err(Failure::UnexpectedReply),
            Err(failure) => Err(failure),
        };
        if item.is_err() {
            self.wire = None;
        }
        Some(item)
    }
}

/// A machine snapshot and news stream.
pub struct Watch {
    wire: Option<Wire>,
    snapshot: Option<Snapshot>,
    /// A deadline for the next snapshot row. After the snapshot, news can be idle.
    snapshot_row_by: Option<Instant>,
}

impl Watch {
    /// Read the complete snapshot or the next change. The last item is an
    /// error with the reason the stream ended. Cancelling this wait preserves
    /// any partial line and any snapshot rows already read.
    pub async fn next(&mut self) -> Option<Result<Update, Failure>> {
        loop {
            let reply = self.wire.as_mut()?.read(self.snapshot_row_by).await;
            let update = match reply {
                Ok(Reply::News(row)) if self.snapshot_row_by.is_some() => self.collect(row),
                Ok(Reply::News(row)) => Update::from_news(row).map(Some),
                Ok(_) => Err(Failure::UnexpectedReply),
                Err(failure) => Err(failure),
            };
            match update {
                Ok(None) => self.snapshot_row_by = Some(Instant::now() + REPLY_WAIT),
                Ok(Some(update)) => return Some(Ok(update)),
                Err(failure) => {
                    self.wire = None;
                    self.snapshot = None;
                    return Some(Err(failure));
                }
            }
        }
    }

    fn collect(&mut self, row: News) -> Result<Option<Update>, Failure> {
        let Some(snapshot) = &mut self.snapshot else {
            let News::Snapshot(status) = row else {
                return Err(Failure::UnexpectedReply);
            };
            self.snapshot = Some(Snapshot {
                status,
                projects: Vec::new(),
                sessions: Vec::new(),
                jobs: Vec::new(),
            });
            return Ok(None);
        };
        match row {
            News::Project(project) => snapshot.projects.push(project),
            News::Session(session) => snapshot.sessions.push(session),
            News::Job(job) => snapshot.jobs.push(job),
            News::SnapshotDone => {
                self.snapshot_row_by = None;
                return Ok(self.snapshot.take().map(Update::Snapshot));
            }
            _ => return Err(Failure::UnexpectedReply),
        }
        Ok(None)
    }
}

struct Wire {
    socket: BufReader<UnixStream>,
    /// Bytes kept by read_until even when its future is cancelled.
    started: Vec<u8>,
    line_by: Option<Instant>,
}

impl Wire {
    async fn read(&mut self, by: Option<Instant>) -> Result<Reply, Failure> {
        let by = match by.or(self.line_by) {
            Some(by) => by,
            None => {
                // A live stream may be quiet. Once a line begins, give it a
                // deadline that survives cancellation of this read.
                self.socket.fill_buf().await?;
                let by = Instant::now() + REPLY_WAIT;
                self.line_by = Some(by);
                by
            }
        };
        let remaining = LINE_LIMIT - self.started.len();
        let mut limited = (&mut self.socket).take(remaining as u64);
        let line = limited.read_until(b'\n', &mut self.started);
        timeout_at(by, line).await.map_err(io::Error::from)??;
        self.line_by = None;
        let line = std::mem::take(&mut self.started);
        if line.last() != Some(&b'\n') {
            return Err(if line.len() == LINE_LIMIT {
                Failure::UnexpectedReply
            } else {
                Failure::NoAnswer(ErrorKind::UnexpectedEof.into())
            });
        }
        match serde_json::from_slice(&line) {
            // Existing local callers also use Failure for streams and may
            // interpret Refused as proof that no work was done.
            Ok(Reply::Problem(Problem::UncertainOutcome { .. })) => Err(Failure::UnexpectedReply),
            Ok(Reply::Problem(problem)) => Err(Failure::Refused(problem)),
            Ok(reply) => Ok(reply),
            Err(_) => Err(Failure::UnexpectedReply),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_core::{
        api::{JobResult, JobSettings},
        schedule::{Repeat, Schedule},
    };
    use tokio::time::sleep;

    #[tokio::test(start_paused = true)]
    async fn requests_that_wait_for_programs_or_job_locks_get_more_time() {
        let job = JobSettings {
            id: Id::random(),
            name: "nightly".into(),
            project: "example".into(),
            agent: "codex".into(),
            message: "Run the checks".into(),
            settings: Default::default(),
            schedule: Schedule {
                repeat: Repeat::Daily {
                    time: "03:00".parse().unwrap(),
                },
                zone: "UTC".into(),
            },
            result: JobResult::PullRequest,
            check: false,
            permission: None,
        };
        let session = Id::random();
        let requests = [
            Request::ChangeProject(essorun_core::api::ChangeProject {
                project: "example".into(),
                main_branch: essorun_core::api::Edit::Remove,
                ..Default::default()
            }),
            Request::AddJob(job.clone()),
            Request::PauseJob {
                job: job.id.clone(),
                paused: true,
            },
            Request::RunJob {
                id: Id::random(),
                job: job.id.clone(),
            },
            Request::ChangeJob(job),
            Request::Continue {
                session: session.clone(),
            },
            Request::RetryRun {
                run: session.clone(),
            },
            Request::Set {
                session,
                setting: "model".into(),
                value: "small".into(),
            },
            Request::Status,
            Request::Watch,
        ];
        let now = Instant::now();
        for request in requests {
            assert_eq!(
                reply_deadline(&request) - now,
                SLOW_REPLY_WAIT,
                "{request:?}"
            );
        }
        let follow = Request::Follow {
            session: Id::random(),
            after: 0,
        };
        assert_eq!(reply_deadline(&follow) - now, REPLY_WAIT);
        let see = Request::SeeRun {
            run: Id::random(),
            ended: essorun_core::api::Moment(1),
        };
        assert_eq!(reply_deadline(&see) - now, REPLY_WAIT);
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_daemon_times_out() {
        let (socket, _daemon) = UnixStream::pair().unwrap();
        let mut wire = Wire {
            socket: BufReader::new(socket),
            started: Vec::new(),
            line_by: None,
        };
        let answer = wire.read(Some(reply_deadline(&Request::Projects))).await;
        assert!(
            matches!(answer, Err(Failure::NoAnswer(error)) if error.kind() == ErrorKind::TimedOut)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_agent_setting_reply_can_outlast_the_ordinary_deadline() {
        let (socket, mut daemon) = UnixStream::pair().unwrap();
        let mut wire = Wire {
            socket: BufReader::new(socket),
            started: Vec::new(),
            line_by: None,
        };
        let request = Request::Set {
            session: Id::random(),
            setting: "model".into(),
            value: "small".into(),
        };
        let (answer, ()) = tokio::join!(wire.read(Some(reply_deadline(&request))), async {
            sleep(REPLY_WAIT + Duration::from_secs(5)).await;
            daemon.write_all(b"\"done\"\n").await.unwrap();
        });
        assert_eq!(answer.unwrap(), Reply::Done);
    }
}
