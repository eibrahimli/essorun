//! The line to the daemon of this Mac.

use crate::daemon::{Daemon, Failure, Job, MachineId, News, Result, Session, Snapshot};
use essorun_client::{Error, Line, Update};
use essorun_core::{
    api::{Entry, Problem, Reply, Request, WatchedSession},
    id::Id,
};
use futures::{
    Stream, StreamExt, TryStreamExt,
    future::BoxFuture,
    stream::{self, BoxStream},
};
use std::{io, sync::Arc};
use tokio::{
    runtime::{Builder, Runtime},
    sync::mpsc,
    task::AbortHandle,
};

const OLDER: &str = "The Essorun that runs on this Mac is older than this app.";

/// The daemon on this Mac, with one worker for all its sockets.
pub struct Local {
    line: Line,
    worker: Arc<Worker>,
}

impl Local {
    pub const NAME: &str = "Mac";

    pub fn id() -> MachineId {
        MachineId("this-mac".into())
    }

    /// Recognises the refusal sent by a daemon that predates machine news.
    pub fn is_older(failure: &Failure) -> bool {
        matches!(failure, Failure::Refused(Problem::Other { text }) if text == OLDER)
    }

    pub fn new(line: Line) -> io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("Essorun daemon line")
            .enable_io()
            .enable_time()
            .build()?;
        Ok(Self {
            line,
            worker: Arc::new(Worker(Some(runtime))),
        })
    }

    fn pipe<T: Send + 'static>(
        &self,
        source: impl Stream<Item = Result<T>> + Send + 'static,
    ) -> BoxStream<'static, Result<T>> {
        let (send, receive) = mpsc::channel(2);
        let task = self.worker.runtime().spawn(async move {
            futures::pin_mut!(source);
            while let Some(item) = source.next().await {
                let failed = item.is_err();
                if send.send(item).await.is_err() || failed {
                    return;
                }
            }
        });
        let running = Running {
            abort: task.abort_handle(),
            _worker: self.worker.clone(),
        };
        stream::unfold((receive, running), |(mut receive, running)| async move {
            receive.recv().await.map(|item| (item, (receive, running)))
        })
        .boxed()
    }
}

struct Worker(Option<Runtime>);

impl Worker {
    fn runtime(&self) -> &Runtime {
        self.0.as_ref().expect("daemon worker")
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

/// Closing the consumer also closes a socket waiting for news.
struct Running {
    abort: AbortHandle,
    _worker: Arc<Worker>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

impl Daemon for Local {
    fn request(&self, request: Request) -> BoxFuture<'static, Result<Reply>> {
        let line = self.line.clone();
        let worker = self.worker.clone();
        Box::pin(async move {
            let task = worker
                .runtime()
                .spawn(async move { line.ask(&request).await });
            let _running = Running {
                abort: task.abort_handle(),
                _worker: worker,
            };
            task.await
                .map_err(|_| Failure::NoAnswer)?
                .map_err(request_failure)
        })
    }

    fn follow(&self, session: Id, after: u64) -> BoxStream<'static, Result<Vec<Entry>>> {
        let line = self.line.clone();
        self.pipe(
            stream::once(async move {
                let follow = line
                    .follow(&session, after)
                    .await
                    .map_err(request_failure)?;
                Ok(stream::unfold(follow, |mut follow| async move {
                    follow.next().await.map(|item| {
                        (
                            item.map(|batch| batch.entries).map_err(stream_failure),
                            follow,
                        )
                    })
                })
                .boxed())
            })
            .try_flatten(),
        )
    }

    fn watch(&self) -> BoxStream<'static, Result<News>> {
        let line = self.line.clone();
        self.pipe(
            stream::once(async move {
                let watch = line.watch().await.map_err(watch_open_failure)?;
                Ok(stream::unfold(watch, |mut watch| async move {
                    watch
                        .next()
                        .await
                        .map(|item| (item.map(news).map_err(watch_failure), watch))
                })
                .boxed())
            })
            .try_flatten(),
        )
    }

    fn mark_seen(&self, _run: Id) -> BoxFuture<'static, Result<Reply>> {
        Box::pin(async {
            Err(Failure::Refused(Problem::other(
                "This daemon does not record seen runs.",
            )))
        })
    }
}

fn request_failure(error: Error) -> Failure {
    match error {
        Error::NotSent(_) => Failure::Offline,
        Error::Uncertain(reason) => stream_failure(reason),
        Error::Refused(problem) => Failure::Refused(problem),
        Error::InvalidRequest(_) => {
            Failure::Refused(Problem::other("This request could not be sent."))
        }
    }
}

fn stream_failure(reason: essorun_client::Failure) -> Failure {
    match reason {
        essorun_client::Failure::Refused(problem) => Failure::Refused(problem),
        essorun_client::Failure::Lookup(error) => {
            Failure::Refused(Problem::other(error.to_string()))
        }
        essorun_client::Failure::UnexpectedReply => Failure::UnexpectedReply,
        essorun_client::Failure::NoAnswer(_) | essorun_client::Failure::Offline(_) => {
            Failure::NoAnswer
        }
    }
}

fn watch_failure(reason: essorun_client::Failure) -> Failure {
    match reason {
        essorun_client::Failure::Refused(Problem::Other { text })
            if text == "Essorun does not understand this request" =>
        {
            Failure::Refused(Problem::other(OLDER))
        }
        reason => stream_failure(reason),
    }
}

fn watch_open_failure(error: Error) -> Failure {
    match error {
        Error::NotSent(essorun_client::Failure::Offline(error))
            if !matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Failure::Refused(Problem::other(
                "This app could not connect to Essorun on this Mac.",
            ))
        }
        error => request_failure(error),
    }
}

fn session(row: WatchedSession) -> Session {
    Session {
        info: row.info,
        changed_files: row.changed_files,
        mode: None,
    }
}

fn news(update: Update) -> News {
    match update {
        Update::Snapshot(snapshot) => News::Snapshot(Snapshot {
            status: snapshot.status,
            modes: Default::default(),
            projects: snapshot.projects,
            sessions: snapshot.sessions.into_iter().map(session).collect(),
            jobs: snapshot
                .jobs
                .into_iter()
                .map(|info| Job { info, seen: None })
                .collect(),
        }),
        Update::Status(status) => News::Status(status),
        Update::Project(project) => News::Project(project),
        Update::ProjectDeleted(project) => News::ProjectDeleted(project),
        Update::Session(row) => News::Session(session(row)),
        Update::SessionDeleted(id) => News::SessionDeleted(id),
        Update::Job(info) => News::Job(Job { info, seen: None }),
        Update::JobDeleted(id) => News::JobDeleted(id),
    }
}

#[cfg(test)]
mod tests;
