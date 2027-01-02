//! Answers the requests of all devices.
//!
//! [`Daemon::handle`] and [`Daemon::follow`] know nothing about the line on
//! which a request came. They only learn which kind of device asks.

use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
};

use essorun_agent::AgentKind;
use essorun_core::{
    api::{
        AgentStatus, ChangeProject, Edit, Moment, NewSession, Problem, ProjectSettings, Reply,
        Request, SessionInfo, Status,
    },
    devices::Kind,
    id::Id,
    permission::offered,
};
use essorun_store::daemon::{Details, Planned, Recovery, Removed, Started};
use essorun_workspace::{Checkout, Project};
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedMutexGuard, mpsc, oneshot, watch},
    task::JoinSet,
    time::{Instant, timeout},
};

use crate::{
    hub::Hub,
    log,
    machine_news::Environment,
    permission, point,
    session::{self, Command, Session, no_session, stopping},
    short_visit, words,
};

/// Longer texts belong into a file of the project.
const LONGEST_MESSAGE: usize = 1024 * 1024;
const MOST_ENTRIES: u32 = 1000;
const LONGEST_NAME: usize = 64;

pub struct Daemon {
    pub(crate) hub: Arc<Hub>,
    pub(crate) remote: crate::remote::Remote,
    /// The tasks of the sessions that had something to do since the start.
    sessions: Mutex<HashMap<Id, mpsc::Sender<Command>>>,
    tasks: Mutex<JoinSet<()>>,
    job_locks: Mutex<HashMap<Id, Weak<AsyncMutex<()>>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn other(text: impl ToString) -> Reply {
    Reply::Problem(Problem::other(text))
}

pub(crate) fn not_found(what: &str, name: &str) -> Reply {
    Reply::Problem(Problem::NotFound {
        what: what.into(),
        name: name.into(),
    })
}

impl Daemon {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        Arc::new(Self {
            hub,
            remote: Default::default(),
            sessions: Mutex::default(),
            tasks: Mutex::default(),
            job_locks: Mutex::default(),
        })
    }

    /// Goes on with what the last daemon could not finish.
    pub async fn resume(&self, recovery: Recovery) {
        for id in recovery.reopen_work {
            self.session_task(&id, true);
        }
        for id in recovery.resume {
            let _ = self.session(&id).send(Command::Go).await;
        }
        for id in recovery.delete {
            let (reply, _) = oneshot::channel();
            let command = Command::Delete {
                anyway: true,
                reply,
            };
            let _ = self.session(&id).send(command).await;
        }
    }

    pub(crate) async fn lock_job(&self, id: &Id) -> OwnedMutexGuard<()> {
        self.job_lock(id).lock_owned().await
    }

    pub(crate) fn try_lock_job(&self, id: &Id) -> Option<OwnedMutexGuard<()>> {
        self.job_lock(id).try_lock_owned().ok()
    }

    fn job_lock(&self, id: &Id) -> Arc<AsyncMutex<()>> {
        let mut locks = locked(&self.job_locks);
        locks.retain(|_, lock| lock.strong_count() > 0);
        locks.get(id).and_then(Weak::upgrade).unwrap_or_else(|| {
            let lock = Arc::new(AsyncMutex::new(()));
            locks.insert(id.clone(), Arc::downgrade(&lock));
            lock
        })
    }

    pub(crate) async fn lock_job_of_run(
        &self,
        id: &Id,
    ) -> essorun_store::Result<Option<OwnedMutexGuard<()>>> {
        let run = id.clone();
        let found = self.hub.database.read(move |store| store.run(&run)).await?;
        Ok(match found {
            Some(run) => Some(self.lock_job(&run.info.job).await),
            None => None,
        })
    }

    /// Waits until all sessions are saved and all agents have ended, but not
    /// longer than the limit. What is left then is killed.
    pub async fn finish(&self) {
        let mut tasks = std::mem::take(&mut *locked(&self.tasks));
        let all = async { while tasks.join_next().await.is_some() {} };
        if timeout(self.hub.limits.stop, all).await.is_err() {
            log::line("some agents did not end in time and are killed");
        }
        // An agent whose task is dropped is killed at once.
        tasks.shutdown().await;
        // Everything that was sent to the database before this is saved now.
        let _ = self.hub.database.change(|_| Ok(())).await;
    }

    /// The task of a session. It is started when there is none.
    pub(crate) fn session(&self, id: &Id) -> mpsc::Sender<Command> {
        self.session_task(id, false)
    }

    fn session_task(&self, id: &Id, reopen_work: bool) -> mpsc::Sender<Command> {
        let mut sessions = locked(&self.sessions);
        if let Some(sender) = sessions.get(id)
            && !sender.is_closed()
        {
            return sender.clone();
        }
        let (sender, inbox) = mpsc::channel(16);
        let session = Session::new(id.clone(), self.hub.clone(), inbox);
        let mut tasks = locked(&self.tasks);
        // Forget the tasks that have ended.
        while tasks.try_join_next().is_some() {}
        tasks.spawn(essorun_workspace::with_temp(
            self.hub.folders.temp(id),
            session.run(reopen_work),
        ));
        sessions.retain(|_, sender| !sender.is_closed());
        sessions.insert(id.clone(), sender.clone());
        sender
    }

    /// Passes a request on to the task of the session.
    pub(crate) async fn ask_session(
        &self,
        id: &Id,
        command: impl FnOnce(session::Answer) -> Command,
    ) -> Reply {
        if *self.hub.stopping.borrow() {
            return stopping();
        }
        let find = id.clone();
        match self
            .hub
            .database
            .read(move |store| store.session(&find))
            .await
        {
            Ok(Some(_)) => {}
            Ok(None) => return no_session(id),
            Err(error) => return other(error),
        }
        self.send_to_session(id, command).await
    }

    /// Also used for a session whose deletion was already saved.
    pub(crate) async fn send_to_session(
        &self,
        id: &Id,
        command: impl FnOnce(session::Answer) -> Command,
    ) -> Reply {
        let (reply, answer) = oneshot::channel();
        // An error means that the task has ended in the meantime.
        let _ = self.session(id).send(command(reply)).await;
        match answer.await {
            Ok(reply) => reply,
            Err(_) if *self.hub.stopping.borrow() => stopping(),
            Err(_) => no_session(id),
        }
    }

    /// `from` is what the device is that asks.
    pub async fn handle(&self, from: Kind, request: Request) -> Reply {
        if let Some(refused) = self.refuse_full_access(from, &request).await {
            return refused;
        }
        let by_phone = from != Kind::Computer;
        match request {
            Request::Status => self.status().await,
            Request::AgentSettings { agent } => self.agent_settings(&agent).await,
            Request::AddProject(settings) => self.add_project(settings).await,
            Request::ChangeProject(edit) => self.change_project(edit).await,
            Request::Projects => {
                let projects = self.hub.database.read(|store| store.projects());
                projects.await.map_or_else(other, Reply::Projects)
            }
            Request::RemoveProject { project } => self.remove_project(project).await,
            Request::Start(new) => self.start(new, by_phone).await,
            Request::Sessions { archived } => {
                let sessions = self
                    .hub
                    .database
                    .read(move |store| store.sessions(archived));
                sessions.await.map_or_else(other, Reply::Sessions)
            }
            Request::ChangedFiles { session } => {
                crate::file_counts::review(&self.hub, session).await
            }
            Request::Read {
                session,
                after,
                most,
            } => self.read(&session, after, most).await,
            Request::Follow { .. } => other("this line cannot be used to follow a session"),
            Request::Watch => other("this line cannot be used to watch a machine"),
            Request::AddFile {
                id,
                name,
                size,
                offset,
                bytes,
            } => {
                use base64::{Engine as _, engine::general_purpose::STANDARD};
                use essorun_core::attachments::PIECE_BYTES;
                use essorun_store::daemon::Piece;

                if bytes.len() > PIECE_BYTES.div_ceil(3) * 4 {
                    return other("a piece can have at most 1 MB");
                }
                let Ok(bytes) = STANDARD.decode(bytes) else {
                    return other("the piece must be in base64");
                };
                let piece = Piece {
                    id,
                    name,
                    size,
                    offset,
                    bytes,
                };
                self.hub
                    .uploads
                    .add(&self.hub, piece)
                    .await
                    .map_or_else(other, |()| Reply::Done)
            }
            Request::Say {
                id,
                session,
                text,
                files,
                queue,
            } => {
                if let Some(refused) = check_message(&text, !files.is_empty()) {
                    return refused;
                }
                self.ask_session(&session, |reply| Command::Say {
                    id,
                    text,
                    files,
                    queue,
                    reply,
                })
                .await
            }
            Request::Queue { session, after } => {
                let id = session.clone();
                match self
                    .hub
                    .database
                    .read(move |store| {
                        store.read_together(|store| store.queue(&id, after.as_ref()))
                    })
                    .await
                {
                    Ok(Some(queue)) => Reply::Queue(queue),
                    Ok(None) => no_session(&session),
                    Err(error) => other(error),
                }
            }
            Request::TakeBack {
                id,
                session,
                message,
            } => {
                self.ask_session(&session, |reply| Command::TakeBack { id, message, reply })
                    .await
            }
            Request::Answer {
                session,
                question,
                choice,
            } => {
                let command = |reply| Command::Answer {
                    question,
                    choice,
                    reply,
                };
                self.ask_session(&session, command).await
            }
            Request::AnswerSaved {
                session,
                question,
                choice,
                ..
            } => {
                let selected = choice.clone();
                let reply = self
                    .ask_session(&session, |reply| Command::Answer {
                        question,
                        choice,
                        reply,
                    })
                    .await;
                if matches!(reply, Reply::Problem(Problem::QuestionGone)) {
                    match self
                        .hub
                        .database
                        .read(move |store| store.has_answer(&session, question, &selected))
                        .await
                    {
                        Ok(true) => Reply::Done,
                        Ok(false) => reply,
                        Err(error) => other(error),
                    }
                } else {
                    reply
                }
            }
            Request::Cancel { session } => {
                let requested = Instant::now();
                self.ask_session(&session, |reply| Command::Cancel {
                    requested,
                    wait: false,
                    reply,
                })
                .await
            }
            Request::Continue { session } => {
                let _job = match self.lock_job_of_run(&session).await {
                    Ok(lock) => lock,
                    Err(error) => return other(error),
                };
                self.ask_session(&session, |reply| Command::Continue { reply })
                    .await
            }
            Request::Set {
                session,
                setting,
                value,
            } => {
                if setting == "mode" {
                    return other(essorun_agent::Error::ModeIsFixed);
                }
                let command = |reply| Command::Set {
                    setting,
                    value,
                    reply,
                };
                self.ask_session(&session, command).await
            }
            Request::ChangePermission {
                session,
                permission,
            } => {
                self.ask_session(&session, |reply| Command::ChangePermission {
                    permission,
                    by_phone,
                    reply,
                })
                .await
            }
            Request::Rename { session, title } => self.rename(session, &title).await,
            Request::Archive { session } => self.archive(&session, true).await,
            Request::Unarchive { session } => self.archive(&session, false).await,
            Request::Delete { session, anyway } => {
                self.ask_session(&session, |reply| Command::Delete { anyway, reply })
                    .await
            }
            Request::DeleteReviewed(review) => {
                let id = review.session.clone();
                self.ask_session(&id, |reply| Command::DeleteReviewed { review, reply })
                    .await
            }
            Request::AddJob(job) => self.add_job(job, by_phone).await,
            Request::Jobs => self.jobs().await,
            Request::ChangeJob(job) => self.change_job(job, by_phone).await,
            Request::PauseJob { job, paused } => self.pause_job(job, paused).await,
            Request::RemoveJob {
                job,
                delete_here,
                delete_pushed,
                anyway,
                agreed,
            } => {
                self.remove_job(job, delete_here, delete_pushed, anyway, &agreed)
                    .await
            }
            Request::RunJob { id, job } => self.run_job(id, job).await,
            Request::Runs { job, before, most } => self.runs(job, before, most).await,
            Request::RetryRun { run } => self.retry_run(run).await,
            Request::SeeRun { run, ended } => self.see_run(run, ended).await,
        }
    }

    async fn rename(&self, session: Id, title: &str) -> Reply {
        let title = match words::renamed_title(title) {
            Ok(title) => title.to_owned(),
            Err(reason) => return other(reason),
        };
        let id = session.clone();
        let renamed = self
            .hub
            .database
            .change(move |store| store.rename(&id, &title))
            .await;
        match renamed {
            Ok(Some(info)) => {
                self.hub.news.tell(&session);
                Reply::Session(info)
            }
            Ok(None) => no_session(&session),
            Err(error) => other(error),
        }
    }

    async fn archive(&self, session: &Id, archived: bool) -> Reply {
        self.ask_session(session, |reply| Command::Archive { archived, reply })
            .await
    }

    async fn status(&self) -> Reply {
        Reply::Status(self.status_with(self.environment().await))
    }

    pub(crate) fn status_with(&self, environment: Environment) -> Status {
        let mut status = self.hub.status(environment);
        let (server, warning) = self.remote.status();
        status.server = server;
        status.warnings.extend(warning);
        status
    }

    pub(crate) async fn environment(&self) -> Environment {
        let checks = AgentKind::ALL.map(|kind| async move {
            AgentStatus {
                id: kind.id().into(),
                name: kind.name().into(),
                problem: self.hub.check_agent(kind).await.err(),
                permissions: offered(kind.id()).to_vec(),
            }
        });
        let agents = futures::future::join_all(checks).await;
        let mut warnings: Vec<_> = self.hub.agents.warning().into_iter().collect();
        warnings.extend(self.hub.disk_warning());
        warnings.extend(self.clock_warnings().await);
        Environment { agents, warnings }
    }

    async fn agent_settings(&self, agent: &str) -> Reply {
        let Some(kind) = AgentKind::from_id(agent) else {
            return not_found("agent", agent);
        };
        if *self.hub.stopping.borrow() {
            return stopping();
        }
        match short_visit::settings(&self.hub, kind).await {
            Ok(settings) => Reply::Settings(words::settings(settings)),
            Err(error) => other(error),
        }
    }

    async fn add_project(&self, mut settings: ProjectSettings) -> Reply {
        if let Err(reason) = check_project(&settings) {
            return other(reason);
        }
        let mut open = self.hub.open_workspaces.lock().await;
        match self
            .open_registration(&settings.folder, settings.main_branch.as_deref())
            .await
        {
            Ok(project) => {
                open.retain(|workspace| workspace.strong_count() > 0);
                if !open.is_empty() {
                    let git = match Checkout::git_folders(&project.folder).await {
                        Ok(paths) => paths,
                        Err(error) => return other(error),
                    };
                    if let Some(workspace) =
                        open.iter().filter_map(Weak::upgrade).find(|workspace| {
                            workspace.exposes_project_folder(&project.folder)
                                || git.iter().any(|path| workspace.exposes(path))
                        })
                    {
                        return other(format!(
                            "The project \"{}\" or its Git folder is inside an open session's workspace. \
                             Run \"essorun archive {}\" first.",
                            settings.name, workspace.session
                        ));
                    }
                }
                settings.folder = project.folder;
                settings.main_branch = Some(project.main_branch);
            }
            Err(problem) => return Reply::Problem(problem),
        }
        let added = self
            .hub
            .database
            .change(move |store| store.add_project(&settings));
        match added.await {
            Ok(None) => Reply::Done,
            Ok(Some(name)) => Reply::Problem(Problem::Exists {
                what: "project".into(),
                name,
            }),
            Err(error) => other(error),
        }
    }

    async fn change_project(&self, mut edit: ChangeProject) -> Reply {
        if edit.is_empty() {
            return other("name at least one project setting to change");
        }
        if let Edit::Set(copy) = &edit.copy
            && let Err(reason) = check_copy(copy)
        {
            return other(reason);
        }
        let _registration = if matches!(edit.main_branch, Edit::Keep) {
            None
        } else {
            // Until this edit is saved, add_project cannot register a new
            // project under this name if the old one is removed.
            let registration = self.hub.open_workspaces.lock().await;
            let settings = match self.hub.project(&edit.project).await {
                Ok(Some(settings)) => settings,
                Ok(None) => return not_found("project", &edit.project),
                Err(error) => return other(error),
            };
            let branch = match &edit.main_branch {
                Edit::Set(branch) => Some(branch.as_str()),
                _ => None,
            };
            let opened = match self.open_registration(&settings.folder, branch).await {
                Ok(opened) => opened,
                Err(problem) => return Reply::Problem(problem),
            };
            if opened.folder != settings.folder {
                return other("the project's folder has moved");
            }
            edit.main_branch = Edit::Set(opened.main_branch);
            Some(registration)
        };
        let name = edit.project.clone();
        match self
            .hub
            .database
            .change(move |store| store.change_project(edit))
            .await
        {
            Ok(Some(settings)) => Reply::Project(settings),
            Ok(None) => not_found("project", &name),
            Err(error) => other(error),
        }
    }

    async fn open_registration(
        &self,
        folder: &Path,
        branch: Option<&str>,
    ) -> Result<Project, Problem> {
        let hidden = [self.hub.folders.private()];
        Project::open(folder, branch, &hidden)
            .await
            .map_err(|error| match error {
                essorun_workspace::Error::NotAGitProject => Problem::NotAGitProject,
                error => Problem::other(error),
            })
    }

    async fn remove_project(&self, project: String) -> Reply {
        let name = project.clone();
        let removed = self
            .hub
            .database
            .change(move |store| store.remove_project(&name));
        match removed.await {
            Ok(Removed::Done) => {
                // Only packages that can be downloaded again. The name is a
                // name of a project, so it was checked before.
                let cache = self.hub.folders.cache(&project);
                let _ = tokio::task::spawn_blocking(move || essorun_workspace::remove_tree(&cache))
                    .await;
                Reply::Done
            }
            Ok(Removed::Missing) => not_found("project", &project),
            Ok(Removed::InUse) => Reply::Problem(Problem::ProjectInUse),
            Err(error) => other(error),
        }
    }

    async fn start(&self, new: NewSession, by_phone: bool) -> Reply {
        // The same request can come a second time, so look for that first.
        let id = new.id.clone();
        match self
            .hub
            .database
            .read(move |store| store.session(&id))
            .await
        {
            Ok(Some(session)) => return Reply::Session(session),
            Ok(None) => {}
            Err(error) => return other(error),
        }
        if *self.hub.stopping.borrow() {
            return stopping();
        }
        if let Some(refused) = check_message(&new.message, !new.files.is_empty()) {
            return refused;
        }
        if AgentKind::from_id(&new.agent).is_none() {
            return not_found("agent", &new.agent);
        }
        if let Err(problem) = permission::check(&new.agent, new.mode()) {
            return Reply::Problem(problem);
        }
        if new.settings.contains_key("mode") {
            return other(essorun_agent::Error::ModeIsFixed);
        }
        let settings = match self.hub.project(&new.project).await {
            Ok(Some(settings)) => settings,
            Ok(None) => return not_found("project", &new.project),
            Err(error) => return other(error),
        };
        let id = new.id.clone();
        let (workspace, branch) = if new.new_worktree {
            (
                self.hub.folders.workspace(&id),
                format!("essorun/session/{id}"),
            )
        } else {
            match session::checkout(&self.hub, &settings.folder).await {
                Ok(checkout) => (checkout.folder, checkout.branch),
                Err(error) => return other(error),
            }
        };
        let mut title = words::title(&new.message);
        if title.is_empty() && !new.files.is_empty() {
            title = "Attachments".into();
        }
        let planned = Planned {
            title,
            branch,
            workspace,
            by_phone,
        };
        let started = self
            .hub
            .database
            .change(move |store| store.start(&new, &planned, Moment::now()));
        match started.await {
            Ok(Started::New(session)) => {
                point("session-saved");
                log::session(&id, "started");
                self.hub.news.tell(&id);
                let _ = self.session(&id).send(Command::Go).await;
                Reply::Session(session)
            }
            Ok(Started::Exists(session)) => Reply::Session(session),
            Ok(Started::Deleted) => no_session(&id),
            Err(error) => other(error),
        }
    }

    async fn read(&self, session: &Id, after: u64, most: u32) -> Reply {
        let id = session.clone();
        let most = most.min(MOST_ENTRIES);
        let read = self
            .hub
            .database
            .read(move |store| store.read(&id, after, most));
        match read.await {
            Ok(Some((session, entries))) => Reply::History { session, entries },
            Ok(None) => no_session(session),
            Err(error) => other(error),
        }
    }

    /// The history after the entry `after`, and then everything new.
    pub fn follow(self: &Arc<Self>, session: Id, after: u64) -> Follower {
        Follower {
            news: self.hub.news.follow(&session),
            daemon: self.clone(),
            session,
            after,
            last: None,
            ended: false,
        }
    }
}

/// Follows one session for one device. It keeps only its place in the history,
/// so a slow device costs no memory.
pub struct Follower {
    daemon: Arc<Daemon>,
    session: Id,
    after: u64,
    news: watch::Receiver<()>,
    last: Option<SessionInfo>,
    ended: bool,
}

impl Follower {
    /// Waits for the next part. The first one comes at once, also when there is
    /// nothing new, so that the device knows the state. `None` is the end.
    pub async fn next(&mut self) -> Option<Reply> {
        while !self.ended {
            // Look at the news first: what comes while we read is seen later.
            self.news.borrow_and_update();
            let reply = self
                .daemon
                .read(&self.session, self.after, MOST_ENTRIES)
                .await;
            let Reply::History { session, entries } = &reply else {
                self.ended = true;
                return Some(reply);
            };
            if !entries.is_empty() || self.last.as_ref() != Some(session) {
                self.after = entries.last().map_or(self.after, |entry| entry.number);
                self.last = Some(session.clone());
                return Some(reply);
            }
            tokio::select! {
                changed = self.news.changed() => self.ended = changed.is_err(),
                () = self.daemon.hub.stopped() => self.ended = true,
            }
        }
        None
    }
}

pub(crate) fn check_message(text: &str, has_files: bool) -> Option<Reply> {
    if text.trim().is_empty() && !has_files {
        return Some(other("the message is empty"));
    }
    (text.len() > LONGEST_MESSAGE).then(|| {
        other("the message is too long. Put the text into a file of the project and name the file")
    })
}

/// The name is also used for a folder, so it must be simple.
fn check_project(settings: &ProjectSettings) -> Result<(), &'static str> {
    let name = &settings.name;
    let good = |letter: char| letter.is_ascii_alphanumeric() || "-_.".contains(letter);
    if name.is_empty() || name.len() > LONGEST_NAME || !name.chars().all(good) {
        return Err(
            "the name of a project can have letters, numbers, \"-\", \"_\" and \".\", and at most \
             64 of them",
        );
    }
    if name.starts_with(['.', '-']) {
        return Err("the name of a project cannot start with \".\" or \"-\"");
    }
    if !settings.folder.is_absolute() {
        return Err("the folder of the project must be a full path");
    }
    check_copy(&settings.copy)
}

fn check_copy(copy: &[PathBuf]) -> Result<(), &'static str> {
    let inside = |path: &Path| {
        let mut parts = path.components();
        path.components().next().is_some() && parts.all(|part| matches!(part, Component::Normal(_)))
    };
    if !copy.iter().all(|path| inside(path)) {
        return Err("files to copy must be inside the project, for example \".env\"");
    }
    Ok(())
}

/// Removes folders for temporary files that belong to no session, such as those
/// of a short visit that was cut off.
pub async fn clean_temp(hub: &Hub) {
    let state = hub.folders.agents();
    let sessions = hub.database.read(|store| store.session_ids()).await;
    let temps = sessions.map(|ids| {
        ids.iter()
            .map(|id| hub.folders.temp(id))
            .collect::<Vec<_>>()
    });
    let cleaned = tokio::task::spawn_blocking(move || {
        let covers = essorun_agent::clean_covers(&state);
        let sessions = temps
            .map_err(std::io::Error::other)
            .and_then(|temps| essorun_agent::clean_fenced_sessions(&state, &temps));
        covers.and(sessions)
    })
    .await;
    if !matches!(cleaned, Ok(Ok(()))) {
        hub.warn("Some folders left by earlier sessions could not be removed.".into());
    }
    let entries = std::fs::read_dir(hub.folders.all_temp());
    for entry in entries.into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(id) = Id::try_from(name) else { continue };
        let found: Result<Option<Details>, _> =
            hub.database.read(move |store| store.details(&id)).await;
        if matches!(found, Ok(None)) {
            let folder = entry.path();
            let _ =
                tokio::task::spawn_blocking(move || essorun_workspace::remove_tree(&folder)).await;
        }
    }
}
