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
    api::{JobInfo, JobRemoval, JobResult, JobSettings, Moment, Problem, Reply, RunState},
    id::Id,
    schedule::Skipped,
};
use essorun_store::daemon::{Added, Changed, DaemonStore, Decided, Planned, Run, RunNow};
use essorun_workspace::{Project, PullRequest, PushedBranch, Remote, RemovedBranch};
use tokio::time::{Instant, sleep};

use crate::{
    daemon::{Daemon, check_message, not_found, other},
    log, point,
    session::{Command, Needs, deletion_warning, open_project, saved_remote, stopping},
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
        // When it does not work now, it does the next time.
        let _ = hub.database.change(DaemonStore::clear_deleted_text).await;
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
        let mut deferred = false;
        for job in due {
            let Some(_job) = self.try_lock_job(&job) else {
                deferred = true;
                continue;
            };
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
            None => {
                let next = hub.database.read(|store| store.next_time()).await?;
                // A removal can be waiting on GitHub. Give other jobs their turn.
                Ok(next.map(|next| {
                    if deferred && next <= now {
                        Moment(now.0.saturating_add(100))
                    } else {
                        next
                    }
                }))
            }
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
        let _job = self.lock_job(&job.id).await;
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
        let request = PullRequest::new(&remote, "").ok_or(words::NO_HOST)?;
        let login = request.check_login().await;
        login.map_err(|error| error.to_string())
    }

    pub(crate) async fn jobs(&self) -> Reply {
        let jobs = self.hub.database.read(|store| store.jobs()).await;
        jobs.map_or_else(other, Reply::Jobs)
    }

    pub(crate) async fn pause_job(&self, job: Id, paused: bool) -> Reply {
        let _job = self.lock_job(&job).await;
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

    pub(crate) async fn remove_job(
        &self,
        job: Id,
        delete_here: bool,
        delete_pushed: bool,
        anyway: bool,
    ) -> Reply {
        let _job = self.lock_job(&job).await;
        let database = &self.hub.database;
        let mut removal = JobRemoval::default();
        let mut remaining = Vec::new();

        if (delete_here || delete_pushed) && !anyway {
            let id = job.clone();
            let found = database
                .read(move |store| Ok((store.job(&id)?, store.runs_to_remove(&id)?)))
                .await;
            let (info, runs) = match found {
                Ok((info, runs)) => (info, runs),
                Err(error) => return other(error),
            };
            if let Some(info) = info {
                let mut warnings = match self
                    .removal_warnings(&runs, delete_here, delete_pushed)
                    .await
                {
                    Ok(warnings) => warnings,
                    Err(error) => return other(error),
                };
                if let Some(run) = info.active_run {
                    warnings.push(format!("The active run {} will stop.", run.id.short()));
                }
                if !warnings.is_empty() {
                    return Reply::Problem(Problem::JobRemovalWarning { warnings });
                }
            }
        }

        let id = job.clone();
        let paused = database
            .change(move |store| store.pause_for_removal(&id))
            .await;
        let active = match paused {
            Ok(Some(info)) => info.active_run,
            Ok(None) => return self.finish_removal(job, removal).await,
            Err(error) => return other(error),
        };
        self.hub.jobs_changed.notify_one();
        point("job-removal-paused");

        if let Some(run) = active {
            let id = &run.id;
            let requested = Instant::now();
            let stopped = self
                .ask_session(id, |reply| Command::Cancel {
                    requested,
                    wait: true,
                    reply,
                })
                .await;
            let find = id.clone();
            let state = database.read(move |store| store.run(&find)).await;
            match state {
                Ok(found)
                    if found.as_ref().is_none_or(|run| run.info.state.is_over())
                        && matches!(
                            stopped,
                            Reply::Done | Reply::Problem(Problem::NotFound { .. })
                        ) =>
                {
                    removal.stopped = Some(id.clone());
                    removal.push_may_have_finished = run.state == RunState::Pushing
                        || found.is_some_and(|run| {
                            run.again == Some(RunState::Pushing) || run.info.pull_request.is_some()
                        });
                }
                Ok(_) => remaining.push(format!("The run {} could not be stopped.", id.short())),
                Err(error) => remaining.push(error.to_string()),
            }
        }
        if !remaining.is_empty() {
            return incomplete(removal, remaining);
        }
        point("job-removal-stopped");

        let id = job.clone();
        let runs = match database.read(move |store| store.runs_to_remove(&id)).await {
            Ok(runs) => runs,
            Err(error) => return incomplete(removal, vec![error.to_string()]),
        };
        removal.kept_here = runs.len();
        let mut keep_here = Vec::new();
        for run in &runs {
            // A marked session has already passed this step. An independent
            // session deletion also surrenders the saved address.
            if run.info.session.is_none() {
                continue;
            }
            let branch = run.info.branch.as_deref().unwrap_or_default();
            if !run.info.pushed {
                if delete_pushed && (run.pushed || run.info.pull_request.is_some()) {
                    removal.unverified_pushed.push(branch.into());
                }
                continue;
            }
            if !delete_pushed {
                removal.kept_pushed.push(branch.into());
                continue;
            }
            match self.remove_remote_branch(run).await {
                Ok(RemovedBranch::Gone) => {}
                Ok(RemovedBranch::Changed) => removal.kept_pushed.push(branch.into()),
                Ok(RemovedBranch::Deleted) => removal.deleted_pushed.push(branch.into()),
                Err(error) => {
                    remaining.push(format!(
                        "Could not confirm removal of {branch} on GitHub. {error}"
                    ));
                    keep_here.push(&run.info.id);
                }
            }
        }
        point("job-removal-remote");

        if delete_here {
            for run in &runs {
                let id = &run.info.id;
                if keep_here.contains(&id) {
                    remaining.push(format!(
                        "Session {} stays here for the next try.",
                        id.short()
                    ));
                    continue;
                }
                let deleted = self
                    .send_to_session(id, |reply| Command::DeleteWithJob { reply })
                    .await;
                let gone = match deleted {
                    Reply::Done => true,
                    Reply::DeletedExceptAgentCopy => {
                        remaining.push(format!(
                            "The agent's copy of session {} stays here.",
                            id.short()
                        ));
                        true
                    }
                    Reply::Problem(Problem::NotFound { .. }) => {
                        let find = id.clone();
                        matches!(
                            database.read(move |store| store.details(&find)).await,
                            Ok(None)
                        )
                    }
                    Reply::Problem(problem) => {
                        remaining.push(problem.to_string());
                        false
                    }
                    _ => false,
                };
                if gone {
                    removal.kept_here -= 1;
                    removal.deleted_here += 1;
                } else {
                    remaining.push(format!("Session {} could not be deleted.", id.short()));
                }
            }
        }
        point("job-removal-local");
        if !remaining.is_empty() {
            return incomplete(removal, remaining);
        }
        self.finish_removal(job, removal).await
    }

    async fn finish_removal(&self, job: Id, removal: JobRemoval) -> Reply {
        let id = job.clone();
        match self
            .hub
            .database
            .change(move |store| store.remove_job(&id))
            .await
        {
            Ok(true) => {
                point("job-removal-done");
                Reply::JobRemoved(removal)
            }
            Ok(false) => not_found("job", job.as_str()),
            Err(error) => incomplete(removal, vec![error.to_string()]),
        }
    }

    async fn removal_warnings(
        &self,
        runs: &[Run],
        delete_here: bool,
        delete_pushed: bool,
    ) -> essorun_store::Result<Vec<String>> {
        let mut local = 0;
        let mut names = Vec::new();
        let mut warnings = Vec::new();
        for run in runs.iter().filter(|run| run.info.session.is_some()) {
            let id = run.info.id.clone();
            if delete_here
                && let Some(details) = self
                    .hub
                    .database
                    .read(move |store| store.details(&id))
                    .await?
                && let Some(Problem::UnmergedWork { what }) =
                    deletion_warning(&self.hub, &details).await
            {
                local += 1;
                if names.len() < 3 {
                    names.push(format!("{} ({what})", details.info.id.short()));
                }
            }
            if delete_pushed && run.info.pushed {
                match self.remote_warnings(run).await {
                    Ok(found) => warnings.extend(found),
                    Err(error) => {
                        let branch = run.info.branch.as_deref().unwrap_or_default();
                        warnings.push(format!(
                            "Could not check the branch {branch} on GitHub. {error}"
                        ));
                    }
                }
            }
        }
        if local != 0 {
            let how_many = words::number_of(local, "session");
            warnings.insert(
                0,
                format!(
                    "{how_many} may have work that is not merged yet. {}.",
                    names.join(", ")
                ),
            );
        }
        Ok(warnings)
    }

    async fn remote_warnings(&self, run: &Run) -> Result<Vec<String>, String> {
        let (project, remote, branch, commit) = self.pushed_branch(run).await?;
        let look = project.look_at_pushed(&remote, branch, commit, self.hub.limits.push);
        let PushedBranch::AtCommit { main, on_main } = self
            .hub
            .watched(&Id::random(), look)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(Vec::new());
        };
        let request = PullRequest::new(&remote, branch).ok_or(words::NO_HOST)?;
        let (open, merged) = self
            .hub
            .watched(&Id::random(), request.before_removal(commit))
            .await
            .map_err(|error| error.to_string())?;
        let mut warnings: Vec<_> = open
            .into_iter()
            .map(|url| format!("Deleting {branch} on GitHub will close the pull request {url}."))
            .collect();
        if !merged {
            let on_main = match (on_main, main) {
                (Some(known), _) => known,
                (None, Some(main)) => match self
                    .hub
                    .watched(&Id::random(), request.is_on_main(&main, commit))
                    .await
                {
                    Ok(known) => known,
                    Err(error) => {
                        warnings.push(format!(
                            "Could not compare {branch} with the main branch. {error}"
                        ));
                        return Ok(warnings);
                    }
                },
                (None, None) => {
                    warnings.push(format!(
                        "Could not find the main branch of {branch} on GitHub."
                    ));
                    return Ok(warnings);
                }
            };
            if !on_main {
                warnings.push(format!("The commit on {branch} is not merged on GitHub."));
            }
        }
        Ok(warnings)
    }

    async fn remove_remote_branch(&self, run: &Run) -> Result<RemovedBranch, String> {
        let (project, remote, branch, commit) = self.pushed_branch(run).await?;
        let remove = project.remove_pushed(&remote, branch, commit, self.hub.limits.push);
        self.hub
            .watched(&Id::random(), remove)
            .await
            .map_err(|error| error.to_string())
    }

    async fn pushed_branch<'a>(
        &self,
        run: &'a Run,
    ) -> Result<(Project, Remote, &'a str, &'a str), String> {
        let (Some(settings), Some(target), Some(branch), Some(commit)) = (
            &run.settings,
            &run.target,
            run.info.branch.as_deref(),
            run.info.commit.as_deref(),
        ) else {
            return Err("The branch, commit or saved remote of this run is missing.".into());
        };
        let project = open_project(&self.hub, &settings.project, Needs::Nothing)
            .await
            .map_err(|error| error.to_string())?;
        Ok((project, saved_remote(target.clone()), branch, commit))
    }

    pub(crate) async fn run_job(&self, id: Id, job: Id) -> Reply {
        let _job = self.lock_job(&job).await;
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
        let _job = match self.lock_job_of_run(&run).await {
            Ok(lock) => lock,
            Err(error) => return other(error),
        };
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

fn incomplete(removal: JobRemoval, mut remaining: Vec<String>) -> Reply {
    remaining.push("The job stays paused. Repeat the same command to finish removing it.".into());
    Reply::Problem(Problem::JobRemovalIncomplete {
        remaining,
        removal: Box::new(removal),
    })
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
