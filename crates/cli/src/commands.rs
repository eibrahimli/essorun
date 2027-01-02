//! What each command does.

use std::{
    collections::BTreeMap,
    io::{BufRead, IsTerminal},
    path::Path,
};

use essorun_client::{Error, Failure};
use essorun_core::{
    address::ServerAddress,
    api::{
        ChangeProject, Edit, LocalRequest, NewSession, Problem, ProjectSettings, QueueInfo, Reply,
        Request, SessionInfo, Setting, Status, TakenBack,
    },
    id::Id,
    name::Name,
    permission::{Permission, usual},
};

use crate::{
    arguments::{AddProject, Arguments, Command, ConnectorsCommand, ProjectCommand, Start},
    attachments, connectors,
    line::{Line, Result, Trouble},
    open::{self, Options},
    permission,
    question::Question,
    screen, service, story,
};

pub async fn run(arguments: Arguments) -> Result<()> {
    let line = match arguments.machine.as_deref() {
        Some(_)
            if matches!(
                arguments.command,
                Command::Pair { .. }
                    | Command::Move { .. }
                    | Command::Unpair
                    | Command::Setup(_)
                    | Command::Machines
                    | Command::Devices
                    | Command::Add(_)
                    | Command::Remove { .. }
                    | Command::ForgetCopies { .. }
                    | Command::NewWords
                    | Command::ForgetPending
                    | Command::Connectors(_)
                    | Command::Daemon(_)
            ) =>
        {
            return Err(Trouble::text(
                "this command needs to run on the computer itself",
            ));
        }
        Some(name)
            if matches!(
                arguments.command,
                Command::List { .. } | Command::Open { .. }
            ) =>
        {
            Line::Remote(
                essorun_client::computer::Computer::find()?
                    .history_machine(name)
                    .await?,
            )
        }
        Some(name) => Line::machine(name).await?,
        None => Line::find()?,
    };
    let tool = Tool {
        line,
        json: arguments.json,
    };
    match arguments.command {
        Command::Project(command) => tool.project(command).await,
        Command::Start(start) => tool.start(start).await,
        Command::RetrySaved { id, forget, old } => {
            tool.saved_requests(id.as_ref(), forget, old).await
        }
        Command::List { archived } => tool.list(archived).await,
        Command::Open { session, all, full } => {
            tool.show_former_machine();
            let session = tool.find(&session).await?.id;
            tool.open(&session, all, full).await
        }
        Command::Where { session } => tool.show_folder(&session).await,
        Command::Say {
            session,
            message,
            repeat,
            files,
            queue,
        } => {
            let (session, info) = match tool.find(&session).await {
                Ok(info) => (info.id.clone(), Some(info)),
                Err(
                    error @ Trouble::Reading(Error::NotSent(
                        Failure::Lookup(_) | Failure::Offline(_) | Failure::NoAnswer(_),
                    )),
                ) if files.is_empty() => {
                    // A full ID also identifies a text-only message when the inventory is down.
                    (Id::try_from(session).map_err(|_| error)?, None)
                }
                Err(error) => return Err(error),
            };
            let repeats = repeat.is_some();
            let id = repeat.unwrap_or_else(Id::random);
            let local_busy = !queue
                && !tool.line.is_remote()
                && info
                    .as_ref()
                    .is_some_and(|info| story::is_working(info.state));
            let upload = if !files.is_empty() && local_busy {
                if !repeats {
                    return Err(Trouble::text(tool.line.busy_hint(&session)));
                }
                // A repeat may already have reached the daemon. The file ids
                // are the same, so the daemon can acknowledge it without an upload.
                let mut upload = attachments::Upload::default();
                upload.ids = (0..files.len())
                    .map(|position| essorun_core::attachments::file_id(&id, position))
                    .collect();
                upload
            } else {
                if !files.is_empty() && info.is_some_and(|info| info.run.is_some()) {
                    return Err(Problem::other("a job cannot have attached files").into());
                }
                attachments::prepare(&id, files)?
            };
            let request = Request::Say {
                queue,
                id,
                session: session.clone(),
                text: message,
                files: upload.ids.clone(),
            };
            upload.send(&tool.line, &request).await?;
            match tool.line.ask(&request).await {
                Ok(reply) => tool.show_say(reply, &session),
                Err(error) if error.is_busy() => Err(Trouble::text(tool.line.busy_hint(&session))),
                Err(error) => Err(error),
            }
        }
        Command::Queue {
            session,
            take_back,
            repeat,
        } => {
            let session = tool.find(&session).await?.id;
            tool.queue(&session, take_back, repeat).await
        }
        Command::Continue { session } => {
            let session = tool.find(&session).await?.id;
            let done = format!(
                "It goes on. See it with: {} open {}",
                tool.line.invocation(),
                session.short()
            );
            tool.simply(Request::Continue { session }, &done).await
        }
        Command::Answer {
            session,
            question,
            choice,
        } => tool.answer(&session, question, &choice).await,
        Command::Set {
            session,
            setting: (setting, value),
        } => {
            let session = tool.find(&session).await?.id;
            let request = Request::Set {
                session,
                setting,
                value,
            };
            tool.simply(request, "It counts from the next message on.")
                .await
        }
        Command::Permission {
            session,
            permission,
        } => {
            let session = tool.find(&session).await?.id;
            permission::warn_for_session(permission);
            let request = Request::ChangePermission {
                session,
                permission,
            };
            let done = format!(
                "The permission mode is now {}. It counts from the next message on.",
                permission::shown(permission)
            );
            tool.simply(request, &done).await
        }
        Command::Cancel { session } => tool.cancel(&session).await,
        Command::Rename { session, name } => {
            let session = tool.find(&session).await?.id;
            let reply = tool
                .line
                .ask(&Request::Rename {
                    session,
                    title: name,
                })
                .await?;
            let Reply::Session(info) = &reply else {
                return Err(strange());
            };
            if tool.json {
                screen::json(&reply);
            } else {
                screen::line(&format!("The session is now named \"{}\".", info.title));
            }
            Ok(())
        }
        Command::Archive { session } => {
            let session = tool.find(&session).await?.id;
            tool.simply(Request::Archive { session }, "The session is archived.")
                .await
        }
        Command::Unarchive { session } => {
            let session = tool.find(&session).await?.id;
            tool.simply(
                Request::Unarchive { session },
                "The session is in the list again.",
            )
            .await
        }
        Command::Delete { session, anyway } => tool.delete(&session, anyway).await,
        Command::Schedule(new) => tool.schedule(new).await,
        Command::Jobs => tool.jobs().await,
        Command::Runs { job } => tool.runs(&job).await,
        Command::Job(command) => tool.job(command).await,
        Command::Agents => tool.agents().await,
        Command::Status => tool.status().await,
        Command::Setup(setup) => crate::computer::setup(setup).await,
        Command::Machines => crate::computer::members(true).await,
        Command::Devices => crate::computer::members(false).await,
        Command::Add(add) => crate::computer::add(add).await,
        Command::Remove { name } => crate::computer::remove(&name).await,
        Command::ForgetCopies { name } => crate::computer::forget_copies(&name).await,
        Command::NewWords => crate::computer::new_words().await,
        Command::ForgetPending => crate::computer::forget_pending(),
        Command::Pair { server, name } => tool.pair(server, name).await,
        Command::Move { server } => crate::computer::move_to(&tool.line, server).await,
        Command::Unpair => tool.unpair().await,
        Command::Connectors(ConnectorsCommand::Install) => connectors::install(&tool.line).await,
        Command::Daemon(command) => service::run(command, &tool.line).await,
    }
}

pub fn strange() -> Trouble {
    Trouble::text("the daemon gave a strange answer")
}

pub struct Tool {
    pub line: Line,
    pub json: bool,
}

impl Tool {
    fn show_former_machine(&self) {
        if let Line::Remote(machine) = &self.line
            && machine.is_former()
        {
            let adder = machine.added_by().map_or_else(
                || "Who added it is unknown.".into(),
                |name| format!("Added by {name}."),
            );
            let text = format!("{} is out of the signed list. {adder}", machine.name());
            if self.json {
                screen::error(&text);
            } else {
                screen::line(&text);
            }
        }
    }
    fn show_say(&self, reply: Reply, session: &Id) -> Result<()> {
        let text = match reply {
            Reply::Done => format!(
                "Sent. See the answer with: {} open {}",
                self.line.invocation(),
                session.short(),
            ),
            Reply::Queued { paused: true, .. } => format!(
                "Saved. The queue is paused. Send it with: {} continue {}",
                self.line.invocation(),
                session.short(),
            ),
            Reply::Queued { paused: false, .. } => {
                "Saved. It goes to the agent when the work is done.".into()
            }
            _ => return Err(strange()),
        };
        if self.json {
            screen::json(&reply);
        } else {
            screen::line(&text);
        }
        Ok(())
    }

    async fn read_queue(&self, session: &Id) -> Result<QueueInfo> {
        let page = |after| Request::Queue {
            session: session.clone(),
            after,
        };
        'snapshot: for _ in 0..3 {
            let Reply::Queue(mut queue) = self.line.ask(&page(None)).await? else {
                return Err(strange());
            };
            while let Some(after) = queue.next.take() {
                let Reply::Queue(next) = self.line.ask(&page(Some(after))).await? else {
                    return Err(strange());
                };
                if next.version != queue.version {
                    continue 'snapshot;
                }
                queue.messages.extend(next.messages);
                queue.next = next.next;
            }
            return Ok(queue);
        }
        Err(Trouble::text(
            "the queue changed while it was being read. Try again",
        ))
    }

    async fn queue(
        &self,
        session: &Id,
        take_back: Option<String>,
        repeat: Option<Id>,
    ) -> Result<()> {
        if let Some(prefix) = take_back {
            let message = match Id::try_from(prefix.clone()) {
                Ok(id) => id,
                Err(_) => {
                    let queue = self.read_queue(session).await?;
                    let mut matches = queue
                        .messages
                        .into_iter()
                        .filter(|one| one.id.as_str().starts_with(&prefix));
                    let Some(message) = matches.next() else {
                        return Err(Problem::MessageGone.into());
                    };
                    if matches.next().is_some() {
                        return Err(Trouble::text(
                            "more than one queued message has that prefix. Write more letters",
                        ));
                    }
                    message.id
                }
            };
            let request = Request::TakeBack {
                id: repeat.unwrap_or_else(Id::random),
                session: session.clone(),
                message,
            };
            let Reply::TakenBack(taken) = self.line.ask(&request).await? else {
                return Err(strange());
            };
            self.show_taken_back(taken);
            return Ok(());
        }
        let queue = self.read_queue(session).await?;
        if self.json {
            screen::json(&Reply::Queue(queue));
        } else {
            if queue.paused {
                screen::line(&format!(
                    "The queue is paused. Send it with: {} continue {}",
                    self.line.invocation(),
                    session.short(),
                ));
            }
            if queue.messages.is_empty() {
                screen::line("No messages wait in the queue.");
            }
            for message in queue.messages {
                screen::line(&format!("{}  {}", message.id.short(), message.text));
                for file in message.files {
                    screen::line(&format!("        {}", file.info.name));
                }
            }
        }
        Ok(())
    }

    fn show_taken_back(&self, taken: TakenBack) {
        if self.json {
            screen::json(&Reply::TakenBack(taken));
            return;
        }
        screen::line("The message is out of the queue.");
        screen::line(&taken.text);
        for file in &taken.files {
            screen::line(&file.info.name);
        }
        if !taken.files.is_empty() {
            screen::line(&format!(
                "Attach the files again with --file when you use {} say {} --queue.",
                self.line.invocation(),
                taken.session.short(),
            ));
        }
    }

    async fn saved_requests(&self, id: Option<&Id>, forget: bool, old: bool) -> Result<()> {
        use essorun_client::computer::{Computer, SavedSummary};
        if old && self.line.is_remote() {
            return Err(Trouble::text("use --old without --machine"));
        }
        let mut computer = if old { Some(Computer::find()?) } else { None };
        let mut reviews = if let Some(computer) = &mut computer {
            computer.retired_requests().map_err(Trouble::Reading)?
        } else if let Line::Remote(machine) = &self.line {
            if let Some(id) = id
                && !forget
            {
                let reply = self.line.retry_saved(id).await?;
                match reply {
                    Reply::TakenBack(taken) => self.show_taken_back(taken),
                    _ if self.json => screen::json(&reply),
                    _ => screen::line("The machine answered the saved request."),
                }
                return Ok(());
            }
            if forget && id.is_none() {
                return Err(Trouble::text("give the saved ID to forget"));
            }
            machine.saved_requests().map_err(Trouble::Reading)?
        } else {
            return Err(Trouble::text(
                "choose a machine with --machine, or use --old",
            ));
        };
        reviews.retain(|review| id.is_none_or(|id| review.summary.id == *id));
        if forget && id.is_some() && reviews.len() != 1 {
            return Err(Trouble::text(
                "the ID does not select exactly one saved request",
            ));
        }
        if reviews.is_empty() {
            if self.json {
                screen::json(&Vec::<SavedSummary>::new());
            } else {
                screen::line("There are no saved requests here.");
            }
            return Ok(());
        }
        if self.json && !forget {
            screen::json(&reviews.iter().map(|one| &one.summary).collect::<Vec<_>>());
        } else {
            for review in &reviews {
                let row = &review.summary;
                let since = jiff::Timestamp::from_millisecond(row.since.0)
                    .map_or_else(|_| "time unknown".into(), |one| one.to_string());
                let delivery = if row.may_have_arrived {
                    "may have arrived"
                } else {
                    "no uncertain attempt"
                };
                screen::line(&format!(
                    "{} · machine {} · {} · {since} · {delivery} · {}",
                    row.id, row.machine, row.kind, row.preview
                ));
            }
        }
        if !forget {
            return Ok(());
        }
        if !can_confirm() {
            return Err(Trouble::text("forgetting saved requests needs a terminal"));
        }
        screen::line(
            "Forgetting removes the saved text from this computer. A request that arrived may still run or already have run on the machine.",
        );
        if !confirm("Forget the saved requests shown here? Type yes to continue. ") {
            return Err(Trouble::text("cancelled"));
        }
        for review in reviews {
            if let Some(computer) = &mut computer {
                computer
                    .forget_retired_request(review)
                    .map_err(Trouble::Reading)?;
            } else if let Line::Remote(machine) = &self.line {
                machine
                    .forget_saved_request(review)
                    .map_err(Trouble::Reading)?;
            }
        }
        screen::line("Forgot the saved requests on this computer.");
        Ok(())
    }

    /// Asks something that needs no more than "done".
    pub async fn simply(&self, request: Request, done: &str) -> Result<()> {
        let reply = self.line.ask(&request).await?;
        if self.json {
            screen::json(&reply);
        } else {
            screen::line(done);
        }
        Ok(())
    }

    async fn cancel(&self, start: &str) -> Result<()> {
        const CONFIRMED: &str = "The machine confirmed the cancel request.";
        let before = self.find(start).await?;
        let session = before.id;
        let reply = self
            .line
            .ask(&Request::Cancel {
                session: session.clone(),
            })
            .await?;
        if self.json {
            screen::json(&reply);
        } else if self.line.is_remote() {
            // The server copy can lag behind the reply.
            screen::line(CONFIRMED);
        } else {
            match self.line.session(&session).await {
                Ok(after) if after.queue.waiting > 0 => {
                    if story::is_working(before.state) {
                        screen::line("The agent is told to stop.");
                    }
                    screen::line(&format!(
                        "The queue still waits. Run {} continue {} to send it.",
                        self.line.invocation(),
                        session.short(),
                    ));
                }
                Ok(_) if story::is_working(before.state) => screen::line(
                    "The agent is told to stop. Messages that were not sent yet still wait.",
                ),
                Ok(_) => {
                    screen::line("The agent did nothing. If a message still waited, it is dropped.")
                }
                Err(_) => screen::line(CONFIRMED),
            }
        }
        Ok(())
    }

    /// The archived sessions, or all others.
    async fn sessions(&self, archived: bool) -> Result<Vec<SessionInfo>> {
        match self.line.ask(&Request::Sessions { archived }).await? {
            Reply::Sessions(sessions) => Ok(sessions),
            _ => Err(strange()),
        }
    }

    /// All sessions whose id begins with these letters.
    pub async fn beginning_with(&self, start: &str) -> Result<Vec<SessionInfo>> {
        if let Line::Remote(machine) = &self.line {
            return machine
                .sessions_beginning_with(start)
                .await
                .map_err(Trouble::Reading);
        }
        let mut found = Vec::new();
        for archived in [false, true] {
            let sessions = self.sessions(archived).await?.into_iter();
            found.extend(sessions.filter(|session| session.id.as_str().starts_with(start)));
        }
        Ok(found)
    }

    /// Finds a session by the first letters of its id.
    async fn find(&self, start: &str) -> Result<SessionInfo> {
        let mut found = self.beginning_with(start).await?;
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(Trouble::text(format!(
                "there is no session that begins with \"{start}\". Look at \"{} list\"",
                self.line.invocation(),
            ))),
            many => Err(Trouble::text(format!(
                "there are {many} sessions that begin with \"{start}\". Write more letters"
            ))),
        }
    }

    async fn project(&self, command: ProjectCommand) -> Result<()> {
        if self.line.is_remote() && !matches!(command, ProjectCommand::List) {
            return Err(Trouble::text(
                "manage project folders on the machine that owns them",
            ));
        }
        match command {
            ProjectCommand::Add(add) => {
                let settings = project_settings(add)?;
                let name = settings.name.clone();
                let done = format!(
                    "The project \"{name}\" is added. Start a session with: essorun start \
                     --project {name} --agent codex \"...\""
                );
                self.simply(Request::AddProject(settings), &done).await
            }
            ProjectCommand::Change(change) => {
                let edit = ChangeProject {
                    project: change.name,
                    main_branch: project_edit(change.main_branch, change.no_main_branch),
                    copy: project_edit(
                        (!change.copy.is_empty()).then_some(change.copy),
                        change.no_copy,
                    ),
                    setup: project_edit(change.setup, change.no_setup),
                    check: project_edit(change.check, change.no_check),
                };
                if edit.is_empty() {
                    return Err(Trouble::text("name at least one project setting to change"));
                }
                let reply = self.line.ask(&Request::ChangeProject(edit)).await?;
                let Reply::Project(project) = &reply else {
                    return Err(strange());
                };
                if self.json {
                    screen::json(&reply);
                } else {
                    show_project(project);
                }
                Ok(())
            }
            ProjectCommand::Remove { name } => {
                let done = format!("The project \"{name}\" is forgotten. Its folder stays.");
                self.simply(Request::RemoveProject { project: name }, &done)
                    .await
            }
            ProjectCommand::List => {
                let reply = self.line.ask(&Request::Projects).await?;
                if self.json {
                    screen::json(&reply);
                    return Ok(());
                }
                let Reply::Projects(projects) = reply else {
                    return Err(strange());
                };
                if projects.is_empty() {
                    screen::line(
                        "There are no projects. Add one with: essorun project add <folder>",
                    );
                }
                projects.iter().for_each(show_project);
                Ok(())
            }
        }
    }

    async fn start(&self, start: Start) -> Result<()> {
        let id = start.repeat.unwrap_or_else(Id::random);
        let upload = attachments::prepare(&id, start.files)?;
        let request = Request::Start(NewSession {
            id: id.clone(),
            project: start.project,
            agent: start.agent,
            message: start.message,
            files: upload.ids.clone(),
            new_worktree: !start.no_new_worktree,
            settings: start.set.into_iter().collect::<BTreeMap<_, _>>(),
            permission: start.permission,
        });
        start
            .permission
            .into_iter()
            .for_each(permission::warn_for_session);
        upload.send(&self.line, &request).await?;
        let reply = self.line.ask(&request).await?;
        if !matches!(&reply, Reply::Session(info) if info.id == id) {
            return Err(strange());
        }
        if start.open {
            if self.line.is_remote() {
                self.line.wait_for_copy(&id).await?;
            }
            return self.open(&id, true, false).await;
        }
        if self.json {
            screen::json(&reply);
        } else {
            let short = id.short();
            screen::line(&format!(
                "The session {short} has started. See it with: {} open {short}",
                self.line.invocation(),
            ));
        }
        Ok(())
    }

    async fn open(&self, session: &Id, all: bool, full: bool) -> Result<()> {
        let options = Options {
            all,
            full,
            json: self.json,
        };
        open::open(&self.line, session, options).await
    }

    /// Prints nothing else, so that a shell can use it.
    async fn show_folder(&self, session: &str) -> Result<()> {
        let session = self.find(session).await?;
        if !self.line.is_remote() && !session.workspace.is_dir() {
            return Err(Trouble::text(format!(
                "the workspace of this session is not there. It should be in {}",
                session.workspace.display()
            )));
        }
        if self.json {
            screen::json(&Reply::Session(session));
        } else {
            screen::line(&session.workspace.display().to_string());
        }
        Ok(())
    }

    async fn list(&self, archived: bool) -> Result<()> {
        self.show_former_machine();
        let (sessions, offline, problems) = match &self.line {
            Line::Remote(machine) => {
                let listing = machine.sessions(archived).await.map_err(Trouble::Reading)?;
                (
                    listing
                        .sessions
                        .into_iter()
                        .map(|copy| copy.history.session)
                        .collect(),
                    !listing.online,
                    listing.problems,
                )
            }
            Line::Local(_) => (self.sessions(archived).await?, false, Vec::new()),
        };
        if offline && self.json {
            screen::error(
                "The server reports the machine is offline. These are the last known copies.",
            );
        }
        if self.json {
            screen::json(&Reply::Sessions(sessions));
        } else if sessions.is_empty() && problems.is_empty() {
            if offline {
                screen::line("The server reports the machine is offline.");
            }
            match (&self.line, archived) {
                (Line::Remote(_), true) => {
                    screen::line("There are no archived session copies on the server.");
                }
                (Line::Remote(machine), false) if offline || machine.is_former() => {
                    screen::line("There are no session copies on the server.");
                }
                (Line::Local(_), true) => screen::line("There are no archived sessions."),
                (_, false) => {
                    let empty = if self.line.is_remote() {
                        "There are no session copies on the server."
                    } else {
                        "There are no sessions."
                    };
                    screen::line(&format!(
                        "{empty} Start one with: {} start --project <name> --agent codex \"...\"",
                        self.line.invocation()
                    ));
                }
            }
        } else {
            for session in &sessions {
                let row = story::in_a_list(session);
                if offline {
                    screen::line(&format!("{row} · {}", story::last_known(session.changed)));
                } else {
                    screen::line(&row);
                }
            }
        }
        if !problems.is_empty() {
            for problem in problems {
                screen::error(&format!(
                    "Could not read session {}. {}",
                    problem.session,
                    crate::sentence(&crate::line::read_message(&problem.reason))
                ));
            }
            return Err(Trouble::text("some session copies could not be read"));
        }
        Ok(())
    }

    /// The user names the question, because an answer can allow something. If we
    /// chose the question, it could be one that the user never saw.
    async fn answer(&self, session: &str, number: u64, typed: &str) -> Result<()> {
        let session = self.find(session).await?.id;
        let missing = || Trouble::text(format!("there is no question {number} in this session"));
        let read = Request::Read {
            session: session.clone(),
            after: number.checked_sub(1).ok_or_else(missing)?,
            most: 1,
        };
        let Reply::History { entries, .. } = self.line.ask(&read).await? else {
            return Err(strange());
        };
        let entry = entries.first().filter(|entry| entry.number == number);
        let question = entry.and_then(Question::read).ok_or_else(missing)?;
        let Some(choice) = question.choose(typed) else {
            return Err(Trouble::text(format!(
                "\"{typed}\" is not a choice. The choices are {}",
                question.all_choices()
            )));
        };
        let request = Request::Answer {
            session,
            question: number,
            choice: choice.id.clone(),
        };
        self.simply(request, &question.you_answered(choice)).await
    }

    async fn delete(&self, session: &str, anyway: bool) -> Result<()> {
        let found = self.find(session).await?;
        if self.line.is_remote() {
            return self.delete_remote(found, anyway).await;
        }
        let (session, folder) = (found.id, found.workspace);
        let delete = |anyway| Request::Delete {
            session: session.clone(),
            anyway,
        };
        let reply = match self.line.ask(&delete(anyway)).await {
            Err(Trouble::Problem(Problem::UnmergedWork { what })) => {
                let problem = Problem::UnmergedWork { what };
                let problem = format!("{problem}. It is in {}", folder.display());
                if !confirm(&format!("{problem}. Delete it anyway? [y/N] ")) {
                    return Err(Trouble::text(format!(
                        "{problem}. Nothing is deleted. To delete it for good, add --anyway"
                    )));
                }
                self.line.ask(&delete(true)).await?
            }
            reply => reply?,
        };
        if self.json {
            screen::json(&reply);
            return Ok(());
        }
        screen::line(match reply {
            Reply::DeletedExceptAgentCopy => {
                "The session is deleted here, but the agent could not delete its own copy of the \
                 conversation. That copy stays on this machine."
            }
            _ => "The session is deleted.",
        });
        Ok(())
    }

    async fn delete_remote(&self, found: SessionInfo, anyway: bool) -> Result<()> {
        let mut review = essorun_core::api::DeleteReview {
            session: found.id,
            title: found.title,
            state: found.state,
            archived: found.archived,
            unmerged: None,
        };
        let reply = match self
            .line
            .ask(&Request::DeleteReviewed(review.clone()))
            .await
        {
            Err(Trouble::Problem(Problem::UnmergedWork { what })) => {
                let warning = format!(
                    "The workspace has work that is not merged yet: {what}. Delete it anyway? [y/N] "
                );
                if !anyway && !confirm(&warning) {
                    return Err(Trouble::text(
                        "The machine refused the deletion. Review the work before deleting it.",
                    ));
                }
                review.unmerged = Some(what);
                self.line.ask(&Request::DeleteReviewed(review)).await?
            }
            result => result?,
        };
        let message = match reply {
            Reply::Done => "The machine confirmed the deletion.",
            Reply::DeletedExceptAgentCopy => {
                "The session was deleted. The agent's copy stays on the machine."
            }
            _ => return Err(strange()),
        };
        if self.json {
            screen::json(&reply);
        } else {
            screen::line(message);
        }
        Ok(())
    }

    async fn agents(&self) -> Result<()> {
        let status = self.ask_status().await?;
        for agent in status.agents {
            let request = Request::AgentSettings {
                agent: agent.id.clone(),
            };
            let settings = match agent.problem {
                Some(problem) => Err(problem),
                None => match self.line.ask(&request).await {
                    Ok(reply) if self.json => {
                        screen::json(&reply);
                        continue;
                    }
                    Ok(Reply::Settings(settings)) => Ok(settings),
                    Ok(_) => return Err(strange()),
                    Err(Trouble::Problem(problem)) => Err(problem.to_string()),
                    Err(trouble) => return Err(trouble),
                },
            };
            if self.json {
                let text = settings.err().unwrap_or_default();
                screen::json(&Reply::Problem(Problem::other(text)));
                continue;
            }
            screen::line(&format!("{} (--agent {})", agent.name, agent.id));
            show_modes(&agent.id, &agent.permissions);
            match settings {
                Ok(settings) => settings.iter().for_each(show_setting),
                Err(problem) => screen::line(&format!("  It cannot work now: {problem}.")),
            }
        }
        Ok(())
    }

    async fn ask_status(&self) -> Result<Status> {
        match self.line.ask(&Request::Status).await? {
            Reply::Status(status) => Ok(status),
            _ => Err(strange()),
        }
    }

    async fn status(&self) -> Result<()> {
        let status = self.ask_status().await?;
        if self.json {
            screen::json(&Reply::Status(status));
        } else {
            show_status(&status);
        }
        Ok(())
    }

    async fn pair(&self, server: Option<ServerAddress>, name: Option<Name>) -> Result<()> {
        let server = crate::computer::server_line(server)?;
        if !can_confirm() {
            return Err(Trouble::text(
                "pairing needs a terminal so you can compare and confirm the words",
            ));
        }
        let Reply::PairOffer {
            ticket,
            code,
            words,
            replacing,
        } = self
            .line
            .local(&LocalRequest::PairStart { server, name })
            .await?
        else {
            return Err(strange());
        };
        if let Some(address) = replacing {
            screen::line(&format!("This machine is already paired with {address}."));
            screen::line("It stays in the old list until a computer removes it.");
            if !confirm("Replace this pairing? Type yes to continue. ") {
                return Err(Trouble::text("the pairing was cancelled"));
            }
        }
        screen::line("Enter this code on your connected device.");
        screen::line(&code);
        screen::line("Compare these words before adding the machine.");
        screen::line(&words);
        let Reply::PairWords { words } = self
            .line
            .local(&LocalRequest::PairWait {
                ticket: ticket.clone(),
            })
            .await?
        else {
            return Err(strange());
        };
        screen::line("Compare these words after adding the machine.");
        screen::line(&words);
        let mut question = "Do the six words match? Type yes to connect this machine. ";
        while confirm(question) {
            let ticket = ticket.clone();
            let Some(deletions) = self.review_copy_deletions().await? else {
                break;
            };
            match self
                .line
                .local(&LocalRequest::PairAgreeReviewed { ticket, deletions })
                .await
            {
                Ok(Reply::Done) => {
                    screen::line("This machine is paired.");
                    return Ok(());
                }
                Ok(_) => return Err(strange()),
                // Nothing is lost: the words stay the same.
                Err(Trouble::Problem(problem)) => {
                    let why = crate::sentence(&problem.to_string());
                    screen::line(&format!("It did not work. {why}"));
                    question = "Type yes to try it again. ";
                }
                Err(trouble) => return Err(trouble),
            }
        }
        Err(Trouble::text(
            "the new pairing was not saved on this machine. Your other device has added it \
             already, so remove it there with a computer",
        ))
    }

    async fn unpair(&self) -> Result<()> {
        let Some(deletions) = self.review_copy_deletions().await? else {
            return Err(Trouble::text("the pairing was left in place"));
        };
        let reply = self
            .line
            .local(&LocalRequest::UnpairReviewed { deletions })
            .await?;
        if reply != Reply::Done {
            return Err(strange());
        }
        if self.json {
            screen::json(&reply);
        } else {
            screen::line("This machine forgot its pairing and takes no more commands.");
            screen::line(
                "It is still in the list of your devices. Remove it there with a computer.",
            );
        }
        Ok(())
    }

    async fn review_copy_deletions(&self) -> Result<Option<u64>> {
        let Reply::PairingReview { deletions } =
            self.line.local(&LocalRequest::PairingReview).await?
        else {
            return Err(strange());
        };
        if deletions > 0 {
            let count = if deletions == 1 {
                "1 session copy deletion has".to_owned()
            } else {
                format!("{deletions} session copy deletions have")
            };
            screen::error(&format!(
                "{count} not reached the server. These copies may stay on the server."
            ));
            if !can_confirm() || !confirm("Forget these waiting deletions? Type yes to continue. ")
            {
                return Ok(None);
            }
        }
        Ok(Some(deletions))
    }
}

/// The daemon runs somewhere else, so it needs the full path.
fn project_settings(add: AddProject) -> Result<ProjectSettings> {
    let folder = add.folder.canonicalize().map_err(|error| {
        Trouble::text(format!(
            "the folder {} cannot be opened: {error}",
            add.folder.display()
        ))
    })?;
    let named = |folder: &Path| Some(folder.file_name()?.to_str()?.to_owned());
    let name = add.name.or_else(|| named(&folder));
    Ok(ProjectSettings {
        name: name.ok_or_else(|| Trouble::text("choose a name for the project with --name"))?,
        folder,
        main_branch: add.main_branch,
        copy: add.copy,
        setup: add.setup,
        check: add.check,
    })
}

fn project_edit<T>(value: Option<T>, remove: bool) -> Edit<T> {
    match (value, remove) {
        (Some(value), _) => Edit::Set(value),
        (None, true) => Edit::Remove,
        (None, false) => Edit::Keep,
    }
}

fn show_project(project: &ProjectSettings) {
    let branch = project.main_branch.as_deref().unwrap_or("?");
    screen::line(&format!(
        "{}  {} (main branch: {branch})",
        project.name,
        project.folder.display()
    ));
    for file in &project.copy {
        screen::line(&format!("  copies {}", file.display()));
    }
    for (what, command) in [("setup", &project.setup), ("check", &project.check)] {
        if let Some(command) = command {
            screen::line(&format!("  {what}: {command}"));
        }
    }
}

/// The first one counts when the user chooses none.
fn show_modes(agent: &str, offered: &[Permission]) {
    let usual = usual(agent);
    if offered.contains(&usual) {
        screen::line(&format!(
            "  --permission {}  ({}, without this option)",
            usual.word(),
            permission::shown(usual)
        ));
    }
    for one in offered.iter().filter(|one| **one != usual) {
        screen::line(&format!(
            "        {}  ({})",
            one.word(),
            permission::shown(*one)
        ));
    }
}

fn show_setting(setting: &Setting) {
    screen::line(&format!(
        "  --set {}={}  ({}, now)",
        setting.id, setting.current, setting.name
    ));
    let others = setting.choices.iter();
    for choice in others.filter(|choice| choice.id != setting.current) {
        screen::line(&format!("        {}  ({})", choice.id, choice.name));
    }
}

pub fn show_status(status: &Status) {
    screen::line(&format!("Essorun {} is running.", status.version));
    screen::line(&format!(
        "Agents at work: {}. Open agents: {}.",
        status.sessions_working, status.sessions_open
    ));
    for agent in &status.agents {
        match &agent.problem {
            Some(problem) => screen::line(&format!("{} cannot work: {problem}.", agent.name)),
            None => screen::line(&format!("{} is ready.", agent.name)),
        }
    }
    if let Some(server) = &status.server {
        let connection = if server.connected {
            "connected"
        } else {
            "disconnected"
        };
        screen::line(&format!("Server {} is {connection}.", server.address));
        if let Some(pending) = server.pending {
            screen::line(&format!("Changes still to copy: {pending}."));
        } else {
            screen::line("Waiting to compare session copies with the server.");
        }
    }
    for warning in &status.warnings {
        screen::line(&format!("! {warning}"));
    }
}

/// Asks only a person. A script has to say `--anyway`.
pub(crate) fn can_confirm() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

pub(crate) fn confirm(question: &str) -> bool {
    if !can_confirm() {
        return false;
    }
    screen::piece(question);
    let mut answer = String::new();
    let read = std::io::stdin().lock().read_line(&mut answer);
    read.is_ok() && matches!(answer.trim(), "y" | "Y" | "yes")
}
