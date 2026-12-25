//! Starts jobs at their planned times, and answers the requests about them.
//!
//! # No planned time runs twice
//!
//! 1. The next time of a job is in the database, and only [`Schedule::step`]
//!    decides about it. It is never calculated from the clock again, so a clock
//!    that goes back finds nothing that already ran.
//! 2. The store saves the new run, its session with the message, and the next
//!    time in one transaction on the disk. It refuses a second run for the same
//!    time. Only after that is the session woken up.
//! 3. From there on, the message of the job is a normal message of a session. It
//!    can be taken only once (see `session`).
//!
//! When the daemon dies before the transaction, the time is still the next one,
//! and a new daemon decides again. When it dies after that, the run is there, and
//! `essorun_store::daemon` says in `recovery` how it goes on.
//!
//! [`Schedule::step`]: essorun_core::schedule::Schedule::step

use std::{pin::pin, sync::Arc, time::Duration};

use essorun_agent::AgentKind;
use essorun_core::{
    api::{JobInfo, JobResult, JobSettings, Moment, Problem, Reply},
    id::Id,
    schedule::Skipped,
};
use essorun_store::daemon::{Added, Changed, Decided, Planned, RunNow};
use tokio::time::sleep;

use crate::{
    daemon::{Daemon, check_message, not_found, other},
    log, point,
    session::{Command, Needs, open_project, stopping},
    words,
};

const LONGEST_NAME: usize = 64;
const MOST_RUNS: u32 = 1000;
/// When the database does not work, the next try comes after this time.
const PAUSE: Duration = Duration::from_secs(1);

/// Runs until the daemon ends.
pub async fn keep_time(daemon: Arc<Daemon>) {
    let hub = &daemon.hub;
    let mut stopped = pin!(hub.stopped());
    loop {
        let wait = match daemon.start_due_jobs().await {
            // A clock that is changed, or a computer that sleeps, is noticed
            // because we never wait longer than this.
            Ok(next) => next.map_or(hub.limits.clock, |next| {
                let left = next.0.saturating_sub(hub.clock.now().0).max(1);
                Duration::from_millis(left.unsigned_abs()).min(hub.limits.clock)
            }),
            Err(error) => {
                log::store("the jobs could not be looked at", &error);
                PAUSE
            }
        };
        tokio::select! {
            () = &mut stopped => return,
            () = sleep(wait) => {}
            () = hub.jobs_changed.notified() => {}
        }
    }
}

impl Daemon {
    /// Decides about every job whose time has come, and returns the next time.
    async fn start_due_jobs(&self) -> essorun_store::Result<Option<Moment>> {
        let hub = &self.hub;
        let now = hub.clock.now();
        let due = hub.database.read(move |store| store.due_jobs(now)).await?;
        let mut trouble = None;
        for job in due {
            let full = hub.disk_warning();
            let (id, plan) = (Id::random(), self.plan());
            let run = id.clone();
            point("time-came");
            let decided = hub.database.change(move |store| {
                let plan = |job: &JobSettings, at| plan(&run, job, at);
                store.decide(&job, &run, now, full.as_deref(), &plan, &why)
            });
            match decided.await {
                Ok(Decided::Started(_)) => {
                    point("run-saved");
                    log::session(&id, "a job started it");
                    self.wake(&id).await;
                }
                Ok(Decided::Skipped(_)) => log::line("a run of a job was skipped"),
                Ok(Decided::Wait) => {}
                // The other jobs still have their turn.
                Err(error) => trouble = Some(error),
            }
        }
        match trouble {
            Some(trouble) => Err(trouble),
            None => hub.database.read(|store| store.next_time()).await,
        }
    }

    /// Chooses the names for the session of a run.
    fn plan(&self) -> impl Fn(&Id, &JobSettings, Moment) -> Planned + Send + 'static {
        let folders = self.hub.folders.clone();
        move |run, job, at| Planned {
            title: words::run_title(job),
            branch: words::run_branch(job, at),
            workspace: folders.workspace(run),
        }
    }

    async fn wake(&self, run: &Id) {
        // An error means that the daemon ends. The next one goes on.
        let _ = self.session(run).send(Command::Go).await;
    }

    pub(crate) async fn add_job(&self, job: JobSettings) -> Reply {
        // The same request can come a second time, so look for that first.
        let id = job.id.clone();
        match self.hub.database.read(move |store| store.job(&id)).await {
            Ok(Some(job)) => return Reply::Job(job),
            Ok(None) => {}
            Err(error) => return other(error),
        }
        let now = self.hub.clock.now();
        if let Err(wrong) = job.schedule.check(now) {
            return other(wrong);
        }
        if let Some(refused) = self.check_job(&job).await {
            return refused;
        }
        let (id, name, project) = (job.id.clone(), job.name.clone(), job.project.clone());
        let added = self
            .hub
            .database
            .change(move |store| store.add_job(&job, now))
            .await;
        self.hub.jobs_changed.notify_one();
        match added {
            Ok(Added::New(job) | Added::Exists(job)) => Reply::Job(job),
            Ok(Added::Removed) => not_found("job", id.as_str()),
            Ok(Added::NameInUse) => name_in_use(name),
            Ok(Added::NoProject) => not_found("project", &project),
            Err(error) => other(error),
        }
    }

    pub(crate) async fn change_job(&self, job: JobSettings) -> Reply {
        let id = job.id.clone();
        let old = match self.hub.database.read(move |store| store.job(&id)).await {
            Ok(Some(old)) => old,
            Ok(None) => return not_found("job", job.id.as_str()),
            Err(error) => return other(error),
        };
        let now = self.hub.clock.now();
        // A job that runs once and is over can still get another message.
        if old.job.schedule != job.schedule
            && let Err(wrong) = job.schedule.check(now)
        {
            return other(wrong);
        }
        if let Some(refused) = self.check_job(&job).await {
            return refused;
        }
        let (id, name, project) = (job.id.clone(), job.name.clone(), job.project.clone());
        let changed = self
            .hub
            .database
            .change(move |store| store.change_job(&job, now))
            .await;
        self.hub.jobs_changed.notify_one();
        match changed {
            Ok(Changed::Done(job)) => Reply::Job(*job),
            Ok(Changed::Missing) => not_found("job", id.as_str()),
            Ok(Changed::NameInUse) => name_in_use(name),
            Ok(Changed::NoProject) => not_found("project", &project),
            Err(error) => other(error),
        }
    }

    /// Says now what would otherwise go wrong at night.
    async fn check_job(&self, job: &JobSettings) -> Option<Reply> {
        let name = job.name.trim();
        if name.is_empty() || name.chars().count() > LONGEST_NAME {
            return Some(other("the name of a job needs 1 to 64 letters"));
        }
        if name != job.name || name.chars().any(char::is_control) {
            return Some(other(
                "the name of a job is one line, without spaces at its ends",
            ));
        }
        if let Some(refused) = check_message(&job.message) {
            return Some(refused);
        }
        if AgentKind::from_id(&job.agent).is_none() {
            return Some(not_found("agent", &job.agent));
        }
        if job.settings.contains_key("mode") {
            return Some(other(essorun_agent::Error::ModeIsFixed));
        }
        let project = match self.hub.project(&job.project).await {
            Ok(Some(project)) => project,
            Ok(None) => return Some(not_found("project", &job.project)),
            Err(error) => return Some(other(error)),
        };
        if job.check && project.check.is_none() {
            return Some(other(
                "this project has no check command. Run essorun schedule without --check",
            ));
        }
        if job.result == JobResult::PullRequest {
            return self.check_host(&job.project).await.err().map(other);
        }
        None
    }

    /// Can there be a pull request in this project?
    async fn check_host(&self, project: &str) -> Result<(), String> {
        let project = open_project(&self.hub, project, Needs::Nothing).await;
        let project = project.map_err(|error| error.to_string())?;
        let remote = project.remote().await.map_err(|error| error.to_string())?;
        let remote = remote.ok_or(words::NO_REMOTE)?;
        let place = remote.pull_request("").await.ok_or(words::NO_HOST)?;
        place.check_login().await.map_err(|error| error.to_string())
    }

    pub(crate) async fn jobs(&self) -> Reply {
        let jobs = self.hub.database.read(|store| store.jobs()).await;
        jobs.map_or_else(other, Reply::Jobs)
    }

    pub(crate) async fn pause_job(&self, job: Id, paused: bool) -> Reply {
        let (id, now) = (job.clone(), self.hub.clock.now());
        let done = self
            .hub
            .database
            .change(move |store| store.pause_job(&id, paused, now))
            .await;
        self.hub.jobs_changed.notify_one();
        match done {
            Ok(Some(job)) => Reply::Job(job),
            Ok(None) => not_found("job", job.as_str()),
            Err(error) => other(error),
        }
    }

    pub(crate) async fn remove_job(&self, job: Id) -> Reply {
        let id = job.clone();
        let removed = self.hub.database.change(move |store| store.remove_job(&id));
        match removed.await {
            Ok(true) => Reply::Done,
            Ok(false) => not_found("job", job.as_str()),
            Err(error) => other(error),
        }
    }

    pub(crate) async fn run_job(&self, id: Id, job: Id) -> Reply {
        if *self.hub.stopping.borrow() {
            return stopping();
        }
        // An old request is answered also when the disk is full.
        let find = id.clone();
        let known = self.hub.database.read(move |store| store.run(&find)).await;
        if matches!(known, Ok(None))
            && let Some(warning) = self.hub.disk_warning()
        {
            return other(format!("{warning} No new run starts before that changes"));
        }
        let (run, job_id) = (id.clone(), job.clone());
        let (now, plan) = (self.hub.clock.now(), self.plan());
        let started = self.hub.database.change(move |store| {
            let plan = |job: &JobSettings, at| plan(&run, job, at);
            store.run_now(&run, &job_id, now, &plan)
        });
        match started.await {
            Ok(RunNow::New(run)) => {
                point("run-saved");
                log::session(&id, "the user started a job");
                self.wake(&id).await;
                Reply::Run(run)
            }
            Ok(RunNow::Exists(run)) => Reply::Run(run),
            Ok(RunNow::Busy) => Reply::Problem(Problem::JobBusy),
            Ok(RunNow::NoJob) => not_found("job", job.as_str()),
            Ok(RunNow::IdInUse) => other("this id belongs to something else"),
            Err(error) => other(error),
        }
    }

    pub(crate) async fn runs(&self, job: Id, before: Option<Id>, most: u32) -> Reply {
        let id = job.clone();
        let most = most.min(MOST_RUNS);
        let runs = self
            .hub
            .database
            .read(move |store| store.runs(&id, before.as_ref(), most));
        match runs.await {
            Ok(Some(runs)) => Reply::Runs(runs),
            Ok(None) => not_found("job", job.as_str()),
            Err(error) => other(error),
        }
    }

    pub(crate) async fn retry_run(&self, run: Id) -> Reply {
        let find = run.clone();
        match self.hub.database.read(move |store| store.run(&find)).await {
            Ok(Some(found)) if found.info.session.is_some() => {
                self.ask_session(&run, |reply| Command::Retry { reply })
                    .await
            }
            Ok(Some(_)) => Reply::Problem(Problem::NothingToRetry),
            Ok(None) => not_found("run", run.as_str()),
            Err(error) => other(error),
        }
    }

    pub(crate) async fn retry_run_by_prefix(&self, prefix: String, job: Option<Id>) -> Reply {
        let start = prefix.clone();
        let found = self
            .hub
            .database
            .read(move |store| store.run_ids(&start, job.as_ref()))
            .await;
        match found.as_deref() {
            Ok([run]) => self.retry_run(run.clone()).await,
            Ok([]) => not_found("run", &prefix),
            Ok(_) => other("several runs start with those letters. Use more of the run id"),
            Err(error) => other(error),
        }
    }

    /// Jobs that would wait too long, because the clock was far ahead for a
    /// moment and their next time was saved then. Nothing runs twice, but the
    /// user must know it.
    pub(crate) async fn clock_warnings(&self) -> Vec<String> {
        let now = self.hub.clock.now();
        let jobs = self.hub.database.read(|store| store.jobs()).await;
        let waits = |job: &JobInfo| {
            let next = job.next?;
            let normal = job.job.schedule.next_after(now)?;
            (normal < next).then(|| words::clock_went_back(&job.job, next))
        };
        jobs.unwrap_or_default().iter().filter_map(waits).collect()
    }
}

fn name_in_use(name: String) -> Reply {
    let what = "job".into();
    Reply::Problem(Problem::Exists { what, name })
}

fn why(skipped: Skipped) -> String {
    match skipped {
        Skipped::Missed => {
            "Essorun or this machine was off at this time, and the run would be more than 10 \
             minutes late."
        }
        Skipped::StillBusy => "The run before it was not over yet.",
    }
    .into()
}
