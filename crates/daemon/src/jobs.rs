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

use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    pin::pin,
    sync::Arc,
    time::Duration,
};

use essorun_agent::AgentKind;
use essorun_core::{
    api::{
        JobInfo, JobRemoval, JobResult, JobSettings, Moment, PendingSessionDeletion, Problem,
        Reply, RunState, UnverifiedBranch,
    },
    id::Id,
    schedule::Skipped,
};
use essorun_store::daemon::{Added, Changed, Decided, Planned, Run, RunNow, Target};
use essorun_workspace::{
    Error, Project, PullRequest, PushedBranch, PushedBranches, Remote, RemovedBranch,
};
use tokio::time::{Instant, sleep, timeout_at};

use crate::{
    daemon::{Daemon, check_message, not_found, other},
    log, permission, point,
    session::{Command, Needs, deletion_warning, open_project, saved_remote, stopping},
    words,
};

const LONGEST_NAME: usize = 64;
const MOST_RUNS: u32 = 1000;
/// When the database does not work, the next try comes after this time.
const PAUSE: Duration = Duration::from_secs(1);

#[derive(Default)]
struct RemovalWarnings {
    messages: Vec<String>,
    local: HashSet<Id>,
    unnamed_remote: HashSet<Id>,
}

// A saved address can be relative to its project.
type RemoteLooks = HashMap<(String, Target), Result<RemoteLook, Error>>;

struct RemoteLook {
    project: Project,
    remote: Remote,
    refs: PushedBranches,
}

struct PushedRun<'a> {
    project: &'a str,
    target: &'a Target,
    branch: &'a str,
    commit: &'a str,
}

impl<'a> PushedRun<'a> {
    fn of(run: &'a Run) -> Option<Self> {
        if !run.info.pushed || run.info.session.is_none() {
            return None;
        }
        Some(Self {
            project: &run.settings.as_ref()?.project,
            target: run.target.as_ref()?,
            branch: run.info.branch.as_deref()?,
            commit: run.info.commit.as_deref()?,
        })
    }

    fn key(&self) -> (String, Target) {
        (self.project.into(), self.target.clone())
    }

    fn checked<'b>(
        &self,
        remotes: &'b RemoteLooks,
    ) -> Result<Option<(&'b RemoteLook, PushedBranch)>, String> {
        let look = match &remotes[&self.key()] {
            Ok(look) => look,
            Err(Error::DifferentRemote) => return Ok(None),
            Err(error) => return Err(removal_reason(error)),
        };
        let state = look
            .refs
            .branch(&look.project, &look.remote, self.branch, self.commit)
            .map_err(|error| removal_reason(&error))?;
        Ok(Some((look, state)))
    }
}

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
        let _ = hub
            .database
            .change(|store| store.clear_deleted_text())
            .await;
        let _ = hub.uploads.expire(hub, Some(hub.clock.now())).await;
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
            // The store knows who chose the mode of the job.
            by_phone: false,
        }
    }

    async fn wake(&self, run: &Id) {
        self.hub.news.tell(run);
        // An error means that the daemon ends. The next one goes on.
        let _ = self.session(run).send(Command::Go).await;
    }

    pub(crate) async fn add_job(&self, job: JobSettings, by_phone: bool) -> Reply {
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
            .change(move |store| store.add_job(&job, by_phone, now))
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

    pub(crate) async fn change_job(&self, mut job: JobSettings, by_phone: bool) -> Reply {
        let _job = self.lock_job(&job.id).await;
        let id = job.id.clone();
        let old = match self.hub.database.read(move |store| store.job(&id)).await {
            Ok(Some(old)) => old,
            Ok(None) => return not_found("job", job.id.as_str()),
            Err(error) => return other(error),
        };
        // Somebody who does not name the mode did not choose it again.
        let chose = by_phone || job.permission.is_some() || job.agent != old.job.agent;
        if job.permission.is_none() && job.agent == old.job.agent {
            job.permission = old.job.permission;
        }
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
            .change(move |store| store.change_job(&job, chose.then_some(by_phone), now))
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
        if let Some(refused) = check_message(&job.message, false) {
            return Some(refused);
        }
        if AgentKind::from_id(&job.agent).is_none() {
            return Some(not_found("agent", &job.agent));
        }
        if let Err(problem) = permission::check(&job.agent, job.mode()) {
            return Some(Reply::Problem(problem));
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
        agreed: &[String],
    ) -> Reply {
        let _job = self.lock_job(&job).await;
        let database = &self.hub.database;
        let mut removal = JobRemoval::default();
        let mut remaining = Vec::new();
        let mut checked = RemovalWarnings::default();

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
                let active = info.active_run.as_ref().map(|run| &run.id);
                checked = match self
                    .removal_warnings(&runs, active, delete_here, delete_pushed)
                    .await
                {
                    Ok(warnings) => warnings,
                    Err(error) => return other(error),
                };
                if checked
                    .messages
                    .iter()
                    .any(|warning| !agreed.contains(warning))
                {
                    let warnings = checked.messages;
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
        let local = runs
            .iter()
            .filter(|run| run.info.session.is_some() || run.deleting);
        removal.kept_here = local.clone().count();
        let mut keep_here = HashSet::new();
        let remotes = if delete_pushed {
            let deadline = Instant::now() + self.hub.limits.removal_look;
            let look = self.look_at_remotes(&runs, deadline);
            self.hub.watched(&Id::random(), look).await
        } else {
            RemoteLooks::new()
        };
        let mut remote_timed_out = false;
        for run in &runs {
            if run.branch_gone {
                continue;
            }
            let Some(pushed) = PushedRun::of(run) else {
                if run.pushed
                    || run.again == Some(RunState::Pushing)
                    || run.info.pull_request.is_some()
                {
                    removal.unverified_pushed.push(unverified_branch(run));
                }
                continue;
            };
            let branch = pushed.branch;
            if !delete_pushed {
                removal.kept_pushed.push(branch.into());
                continue;
            }
            let removed = match pushed.checked(&remotes) {
                Ok(Some((_, PushedBranch::Gone))) => Ok(RemovedBranch::Gone),
                Ok(Some((_, PushedBranch::Changed))) => Ok(RemovedBranch::Changed),
                Ok(Some((look, PushedBranch::AtCommit))) => {
                    if remote_timed_out || checked.unnamed_remote.contains(&run.info.id) {
                        remaining.push(format!(
                            "The branch {branch} on GitHub stays for the next try."
                        ));
                        keep_here.insert(&run.info.id);
                        continue;
                    }
                    let remove = async {
                        let project = self.removal_project(pushed.project).await?;
                        project
                            .remove_pushed(
                                &look.remote,
                                branch,
                                pushed.commit,
                                self.hub.limits.push,
                            )
                            .await
                    };
                    self.hub.watched(&Id::random(), remove).await
                }
                Ok(None) => {
                    removal.unverified_pushed.push(unverified_branch(run));
                    continue;
                }
                Err(reason) => {
                    remaining.push(format!(
                        "Could not confirm removal of {branch} on GitHub. {reason}"
                    ));
                    keep_here.insert(&run.info.id);
                    continue;
                }
            };
            match removed {
                Ok(state @ (RemovedBranch::Gone | RemovedBranch::Deleted)) => {
                    if matches!(state, RemovedBranch::Deleted) {
                        removal.deleted_pushed.push(branch.into());
                    }
                    let id = run.info.id.clone();
                    if let Err(error) = database
                        .change(move |store| store.set_branch_gone(&id))
                        .await
                    {
                        remaining.push(format!(
                            "Could not save that {branch} is gone from GitHub. {error}"
                        ));
                        keep_here.insert(&run.info.id);
                    }
                }
                Ok(RemovedBranch::Changed) => removal.kept_pushed.push(branch.into()),
                Err(Error::DifferentRemote) => {
                    removal.unverified_pushed.push(unverified_branch(run))
                }
                Err(error) => {
                    remote_timed_out = matches!(error, Error::RemoteTimeout(_));
                    remaining.push(format!(
                        "Could not confirm removal of {branch} on GitHub. {}",
                        removal_reason(&error),
                    ));
                    keep_here.insert(&run.info.id);
                }
            }
        }
        point("job-removal-remote");

        for run in local.filter(|run| delete_here || run.deleting) {
            let id = &run.info.id;
            if delete_here && keep_here.contains(id) {
                remaining.push(format!(
                    "Session {} stays here for the next try.",
                    id.short()
                ));
                continue;
            }
            let anyway = anyway || checked.local.contains(id);
            let deleted = self
                .send_to_session(id, |reply| Command::DeleteWithJob { anyway, reply })
                .await;
            let failure = match deleted {
                Reply::Done => None,
                Reply::DeletedExceptAgentCopy => {
                    removal.kept_agent_copy.push(id.clone());
                    None
                }
                Reply::Problem(Problem::NotFound { .. }) => {
                    let find = id.clone();
                    (!matches!(
                        database.read(move |store| store.details(&find)).await,
                        Ok(None)
                    ))
                    .then(|| format!("Session {} could not be deleted.", id.short()))
                }
                Reply::Problem(problem) => Some(format!(
                    "Could not finish deleting session {}. {problem}",
                    id.short()
                )),
                _ => Some(format!("Session {} could not be deleted.", id.short())),
            };
            if let Some(reason) = failure {
                if delete_here {
                    remaining.push(reason);
                    continue;
                }
                let find = id.clone();
                let folder = match database.read(move |store| store.details(&find)).await {
                    Ok(Some(details)) => details.info.workspace,
                    Ok(None) => {
                        removal.kept_here -= 1;
                        removal.deleted_here += 1;
                        continue;
                    }
                    Err(_) => self.hub.folders.workspace(id),
                };
                removal.pending_here.push(PendingSessionDeletion {
                    session: id.clone(),
                    folder,
                    reason,
                });
            } else {
                removal.deleted_here += 1;
            }
            removal.kept_here -= 1;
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
        active: Option<&Id>,
        delete_here: bool,
        delete_pushed: bool,
    ) -> essorun_store::Result<RemovalWarnings> {
        let mut warnings = RemovalWarnings::default();
        if let Some(id) = active {
            let mut warning = format!("The active run {id} will stop.");
            if delete_here {
                warning.push_str(" Its work here will be deleted.");
                warnings.local.insert(id.clone());
            }
            if delete_pushed {
                warning.push_str(
                    " Its branch on GitHub can be deleted, even if it is pushed just before the run stops. \
                     Deleting the branch will close any pull request from it.",
                );
            }
            warnings.messages.push(warning);
        }
        for run in runs.iter().filter(|run| run.info.session.is_some()) {
            let id = run.info.id.clone();
            if delete_here
                && Some(&id) != active
                && let Some(details) = self
                    .hub
                    .database
                    .read(move |store| store.details(&id))
                    .await?
                && let Some(Problem::UnmergedWork { what }) =
                    deletion_warning(&self.hub, &details).await
            {
                warnings.local.insert(details.info.id.clone());
                warnings.messages.push(format!(
                    "Session {} may have work that is not merged yet ({what}).",
                    details.info.id
                ));
            }
        }
        if !delete_pushed {
            return Ok(warnings);
        }
        let mut unchecked = Vec::new();
        let deadline = Instant::now() + self.hub.limits.removal_look;
        let look = async {
            let remotes = self.look_at_remotes(runs, deadline).await;
            for run in runs {
                let Some(pushed) = PushedRun::of(run) else {
                    continue;
                };
                match pushed.checked(&remotes) {
                    Ok(Some((look, PushedBranch::AtCommit))) => {
                        let check = self.remote_warnings(&pushed, look, &mut warnings.messages);
                        if let Err(error) = self.before_removal_deadline(deadline, check).await {
                            unchecked.push((run, removal_reason(&error)));
                        }
                    }
                    Ok(_) => {}
                    Err(reason) => unchecked.push((run, reason)),
                }
            }
        };
        self.hub.watched(&Id::random(), look).await;
        if let Some((_, reason)) = unchecked.first() {
            let count = unchecked.len();
            let branches = if count == 1 { "branch" } else { "branches" };
            let names: Vec<_> = unchecked
                .iter()
                .take(3)
                .filter_map(|(run, _)| run.info.branch.as_deref())
                .collect();
            warnings.messages.push(format!(
                "Could not check {count} {branches} on GitHub. {}. {reason}",
                names.join(", ")
            ));
            // Agreement can only cover the branches named in the warning.
            warnings
                .unnamed_remote
                .extend(unchecked.iter().skip(3).map(|(run, _)| run.info.id.clone()));
        }
        Ok(warnings)
    }

    async fn look_at_remotes(&self, runs: &[Run], deadline: Instant) -> RemoteLooks {
        let mut remotes = RemoteLooks::new();
        for pushed in runs.iter().filter_map(PushedRun::of) {
            let Entry::Vacant(slot) = remotes.entry(pushed.key()) else {
                continue;
            };
            let look = async {
                let project = self.removal_project(pushed.project).await?;
                let remote = saved_remote(pushed.target.clone());
                let refs = project
                    .pushed_branches(&remote, self.hub.limits.removal_look)
                    .await?;
                Ok(RemoteLook {
                    project,
                    remote,
                    refs,
                })
            };
            slot.insert(self.before_removal_deadline(deadline, look).await);
        }
        remotes
    }

    async fn removal_project(&self, name: &str) -> Result<Project, Error> {
        open_project(&self.hub, name, Needs::Nothing)
            .await
            .map_err(|_| Error::NotPublished("Could not open the run's project.".into()))
    }

    async fn before_removal_deadline<T>(
        &self,
        deadline: Instant,
        look: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let timed_out = || Error::RemoteTimeout(self.hub.limits.removal_look);
        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        timeout_at(deadline, look).await.map_err(|_| timed_out())?
    }

    async fn remote_warnings(
        &self,
        pushed: &PushedRun<'_>,
        look: &RemoteLook,
        warnings: &mut Vec<String>,
    ) -> Result<(), Error> {
        let (branch, commit) = (pushed.branch, pushed.commit);
        let request = PullRequest::new(&look.remote, branch)
            .ok_or_else(|| Error::NotPublished("The run has no saved GitHub repository.".into()))?;
        let (open, merged) = request.before_removal(commit).await?;
        warnings.extend(
            open.into_iter().map(|url| {
                format!("Deleting {branch} on GitHub will close the pull request {url}.")
            }),
        );
        if !merged {
            let on_main = look.refs.on_main(&look.project, commit).await?;
            let on_main = match (on_main, look.refs.main_commit()) {
                (Some(known), _) => known,
                (None, Some(main)) => request.is_on_main(main, commit).await?,
                (None, None) => {
                    return Err(Error::NotPublished(
                        "Could not find the main branch on GitHub.".into(),
                    ));
                }
            };
            if !on_main {
                warnings.push(format!("The commit on {branch} is not merged on GitHub."));
            }
        }
        Ok(())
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

    /// A run that is gone or has gone on needs no error: there is nothing to see.
    pub(crate) async fn see_run(&self, run: Id, ended: Moment) -> Reply {
        let seen = self
            .hub
            .database
            .change(move |store| store.see_run(&run, ended));
        match seen.await {
            Ok(_) => Reply::Done,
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

fn unverified_branch(run: &Run) -> UnverifiedBranch {
    UnverifiedBranch {
        run: run.info.id.clone(),
        branch: run.info.branch.clone(),
        pull_request: run.info.pull_request.clone(),
    }
}

fn removal_reason(error: &Error) -> String {
    match error {
        Error::NotPublished(_) | Error::RemoteTimeout(_) => error.to_string(),
        Error::Git { what, .. } => format!("Git could not {what}."),
        _ => "Could not check the branch on GitHub.".into(),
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
