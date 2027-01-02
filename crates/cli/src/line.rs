//! The CLI's local and remote connections, with messages for the terminal.

use std::{
    cell::{Cell, RefCell},
    io::ErrorKind,
    path::PathBuf,
    time::Duration,
};

use essorun_client::{
    Error, Failure, History,
    computer::{
        CommandProgress, Computer, HistoryGap, RemoteEvent, RemoteFollow, RemoteMachine,
        RequestClass, request_class,
    },
};
use essorun_core::{
    api::{LocalRequest, Problem, Reply, Request, SessionInfo},
    id::Id,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    time::sleep,
};

/// What went wrong, in words for the user.
#[derive(Debug, thiserror::Error)]
pub enum Trouble {
    #[error(
        "Essorun is not running in the background on this machine. Start it with \
         \"essorun daemon start\". If you never set it up, run \"essorun daemon install\" first"
    )]
    NotRunning,
    #[error(
        "the line to Essorun ended before it answered. Look at \"essorun list\" before you try it \
         again"
    )]
    Ended,
    #[error(
        "the line to Essorun ended before it answered, so it may have been done. Look at \
         \"essorun jobs\" before you try it again"
    )]
    JobMayBeDone,
    /// `repeat` is the command that sends it again, with the same id.
    #[error(
        "the line to Essorun ended before it answered, so your message may have arrived. Look at \
         \"essorun list\" before you try it again. This repeats it, and it still arrives only once: \
         {repeat}"
    )]
    MayHaveArrived { repeat: String },
    #[error("{0}")]
    Problem(#[from] Problem),
    #[error(transparent)]
    Computer(#[from] essorun_client::computer::Error),
    #[error("{}", remote_message(.0))]
    Remote(Error),
    #[error("{}", read_message(.0))]
    Reading(Error),
    #[error("{} Check with essorun --machine {machine} {check}", crate::sentence(&remote_message(.error)))]
    RemoteOnce {
        error: Error,
        machine: Id,
        check: &'static str,
    },
    #[error(
        "{} Check with essorun --machine {machine} {check}. The saved ID is {id}. Use essorun --machine {machine} retry-saved {id} to send the same request", crate::sentence(&remote_message(.error))
    )]
    SavedRemote {
        error: Box<Error>,
        id: Id,
        machine: Id,
        check: &'static str,
    },
    #[error(
        "Attachment upload: {} The message is saved as {id}. Use essorun --machine {machine} retry-saved {id} to send it with its files", crate::sentence(&.error.to_string())
    )]
    SavedUpload {
        error: Box<Trouble>,
        id: Id,
        machine: Id,
    },
    #[error("{0}")]
    Text(String),
}

impl Trouble {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Problem(Problem::Busy))
            || matches!(self, Self::SavedRemote { error, .. } if matches!(**error, Error::Refused(Problem::Busy)))
    }

    pub fn text(text: impl ToString) -> Self {
        Self::Text(text.to_string())
    }
}

pub type Result<T, E = Trouble> = std::result::Result<T, E>;

/// Tries for a request that was cut off, for example by a restart.
const TRIES: u32 = 20;
const BETWEEN: Duration = Duration::from_millis(250);

/// Where the daemon keeps its files. It looks in the same place.
pub fn base_folder() -> Result<PathBuf> {
    essorun_client::base_folder().map_err(Trouble::text)
}

pub enum Line {
    Local(essorun_client::Line),
    Remote(RemoteMachine),
}

impl Line {
    pub fn find() -> Result<Self> {
        essorun_client::Line::find()
            .map(Self::Local)
            .map_err(Trouble::text)
    }

    pub async fn machine(name: &str) -> Result<Self> {
        Ok(Self::Remote(Computer::find()?.machine(name).await?))
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    pub fn invocation(&self) -> String {
        match self {
            Self::Local(_) => "essorun".into(),
            Self::Remote(machine) => format!("essorun --machine {}", machine.id()),
        }
    }

    pub fn busy_hint(&self, session: &Id) -> String {
        format!(
            "The agent is still working. Save a follow-up with: {} say {} --queue \"...\"",
            self.invocation(),
            session.short(),
        )
    }

    pub async fn session(&self, session: &Id) -> Result<SessionInfo> {
        let request = Request::Read {
            session: session.clone(),
            after: u64::MAX,
            most: 1,
        };
        match self.ask(&request).await? {
            Reply::History { session, .. } => Ok(session),
            _ => Err(Trouble::text("the daemon gave a strange answer")),
        }
    }

    pub async fn wait_for_copy(&self, session: &Id) -> Result<()> {
        let Self::Remote(machine) = self else {
            return Ok(());
        };
        machine.wait_for_copy(session).await.map_err(|error| Trouble::text(format!(
            "The machine confirmed the start. The session copy could not be opened yet. {}. Try {} open {session}",
            read_message(&error),
            self.invocation(),
        )))
    }

    pub fn prepare(&self, request: &Request) -> Result<()> {
        if let Self::Remote(machine) = self {
            machine
                .prepare(request)
                .map_err(|error| remote_trouble(machine, request, error))?;
        }
        Ok(())
    }

    pub async fn retry_saved(&self, id: &Id) -> Result<Reply> {
        let Self::Remote(machine) = self else {
            return Err(Trouble::text(
                "choose a machine with --machine to retry a saved request",
            ));
        };
        let progress = RemoteProgress::new(Some(id.clone()));
        let mut interrupt = signal(SignalKind::interrupt()).map_err(Trouble::text)?;
        tokio::select! {
            biased;
            result = machine.retry_with_progress(id, |event| progress.event(event)) => {
                result.map_err(|error| Trouble::text(format!("{}. The saved ID is {id}", remote_message(&error))))
            }
            _ = interrupt.recv() => Err(progress.interrupted()),
        }
    }

    pub fn upload_trouble(&self, message: &Request, error: Trouble) -> Trouble {
        if let (Self::Remote(machine), RequestClass::Saved { id, .. }) =
            (self, request_class(message))
        {
            let error = match error {
                Trouble::SavedRemote { error, .. } => Trouble::Remote(*error),
                error => error,
            };
            return Trouble::SavedUpload {
                error: Box::new(error),
                id: id.clone(),
                machine: machine.id().clone(),
            };
        }
        error
    }

    /// Asks the daemon. A [`Problem`] is an error.
    pub async fn ask(&self, request: &Request) -> Result<Reply> {
        let Self::Local(socket) = self else {
            let Self::Remote(machine) = self else {
                unreachable!()
            };
            let saved = match request {
                Request::Answer {
                    session,
                    question,
                    choice,
                } => Some(Request::AnswerSaved {
                    id: Id::random(),
                    session: session.clone(),
                    question: *question,
                    choice: choice.clone(),
                }),
                _ => None,
            };
            let request = saved.as_ref().unwrap_or(request);
            if request_class(request) == RequestClass::ReadOnly {
                return machine.ask(request).await.map_err(Trouble::Reading);
            }
            let progress = RemoteProgress::new(None);
            let mut interrupt = signal(SignalKind::interrupt()).map_err(Trouble::text)?;
            return tokio::select! {
                biased;
                result = machine.ask_with_progress(request, |event| progress.event(event)) => {
                    result.map_err(|error| remote_trouble(machine, request, error))
                }
                _ = interrupt.recv() => Err(progress.interrupted()),
            };
        };
        let invocation = self.invocation();
        let mut answer = Self::ask_once(socket, request, &invocation).await;
        // The CLI keeps its retry policy for requests it knows how to repeat.
        let Some(trouble) = when_cut_off(request, &invocation) else {
            return answer;
        };
        let mut tries = 0;
        while tries < TRIES && matches!(answer, Err(Trouble::Ended))
            || (1..TRIES).contains(&tries) && matches!(answer, Err(Trouble::NotRunning))
        {
            tries += 1;
            sleep(BETWEEN).await;
            answer = Self::ask_once(socket, request, &invocation).await;
        }
        match answer {
            // The first try may have done its work, although nobody answers now.
            Err(Trouble::Ended | Trouble::NotRunning) if tries > 0 => Err(trouble),
            answer => answer,
        }
    }

    pub async fn local(&self, request: &LocalRequest) -> Result<Reply> {
        match self {
            Self::Local(socket) => socket.local(request).await.map_err(trouble),
            Self::Remote(_) => Err(Trouble::text(
                "this command needs the daemon on this computer",
            )),
        }
    }

    async fn ask_once(
        socket: &essorun_client::Line,
        request: &Request,
        invocation: &str,
    ) -> Result<Reply> {
        match socket.ask(request).await {
            Err(Error::Uncertain(Failure::NoAnswer(error)))
                if error.kind() == ErrorKind::TimedOut =>
            {
                Err(when_cut_off(request, invocation).unwrap_or(Trouble::Ended))
            }
            answer => answer.map_err(trouble),
        }
    }

    /// The history after the entry `after`, and then everything new.
    pub async fn follow(&self, session: &Id, after: u64) -> Result<Follow> {
        let source = match self {
            Self::Local(socket) => {
                FollowSource::Local(socket.follow(session, after).await.map_err(trouble)?)
            }
            Self::Remote(machine) => FollowSource::Remote(
                machine
                    .follow(session, after)
                    .await
                    .map_err(Trouble::Reading)?,
            ),
        };
        Ok(Follow { source })
    }
}

struct RemoteProgress {
    parent: Option<Id>,
    saved: RefCell<Option<Id>>,
    may_have_arrived: Cell<bool>,
    reported: Cell<bool>,
}

impl RemoteProgress {
    fn new(parent: Option<Id>) -> Self {
        Self {
            parent,
            saved: RefCell::default(),
            may_have_arrived: Cell::new(false),
            reported: Cell::new(false),
        }
    }

    fn event(&self, event: CommandProgress) {
        match event {
            CommandProgress::Prepared {
                id,
                may_have_arrived,
            } => {
                self.saved.replace(id);
                self.may_have_arrived
                    .set(self.may_have_arrived.get() || may_have_arrived);
            }
            CommandProgress::Sending { .. } => self.may_have_arrived.set(true),
            CommandProgress::NoAnswerYet { .. } if !self.reported.replace(true) => {
                crate::screen::error(&format!("No answer yet.{}", self.saved_id()));
            }
            CommandProgress::NoAnswerYet { .. } => {}
        }
    }

    fn saved_id(&self) -> String {
        self.parent
            .as_ref()
            .or(self.saved.borrow().as_ref())
            .map(|id| format!(" The saved ID is {id}."))
            .unwrap_or_default()
    }

    fn interrupted(&self) -> Trouble {
        let text = if self.may_have_arrived.get() {
            "It is not known whether this arrived."
        } else {
            "Not sent."
        };
        Trouble::text(format!("{text}{}", self.saved_id()))
    }
}

enum FollowSource {
    Local(essorun_client::Follow),
    Remote(RemoteFollow),
}

pub struct Follow {
    source: FollowSource,
}

pub enum FollowItem {
    History(Box<FollowBatch>),
    Reconnecting(Option<String>),
    Reconnected,
}

pub struct FollowBatch {
    pub batch: History,
    pub gaps: Vec<HistoryGap>,
    pub through: Option<u64>,
    pub offline: bool,
}

impl Follow {
    /// `None` means that the daemon has ended the line.
    pub async fn next(&mut self) -> Result<Option<FollowItem>> {
        let event = match &mut self.source {
            FollowSource::Local(follow) => match follow.next().await {
                Some(Ok(batch)) => FollowItem::History(Box::new(FollowBatch {
                    batch,
                    gaps: Vec::new(),
                    through: None,
                    offline: false,
                })),
                Some(Err(Failure::NoAnswer(_))) | None => return Ok(None),
                Some(Err(failure)) => return Err(stream_trouble(failure)),
            },
            FollowSource::Remote(follow) => match follow.next_event().await {
                Some(Ok(RemoteEvent::Copy(copy))) => FollowItem::History(Box::new(FollowBatch {
                    batch: copy.history,
                    gaps: copy.gaps,
                    through: Some(copy.through),
                    offline: !copy.online,
                })),
                Some(Ok(RemoteEvent::Reconnecting(reason))) => FollowItem::Reconnecting(reason),
                Some(Ok(RemoteEvent::Reconnected)) => FollowItem::Reconnected,
                Some(Err(error)) => return Err(Trouble::Reading(error)),
                None => return Ok(None),
            },
        };
        Ok(Some(event))
    }
}

fn remote_trouble(machine: &RemoteMachine, request: &Request, error: Error) -> Trouble {
    if request_class(request) == RequestClass::ReadOnly {
        return Trouble::Reading(error);
    }
    let check = match request {
        Request::AddJob(_)
        | Request::ChangeJob(_)
        | Request::PauseJob { .. }
        | Request::RemoveJob { .. }
        | Request::RunJob { .. }
        | Request::RetryRun { .. }
        | Request::SeeRun { .. } => "jobs",
        Request::Archive { .. } => "list --archived",
        _ => "list",
    };
    if let RequestClass::Saved { id, .. } = request_class(request)
        && !matches!(error, Error::InvalidRequest(_))
    {
        return Trouble::SavedRemote {
            error: Box::new(error),
            id: id.clone(),
            machine: machine.id().clone(),
            check,
        };
    }
    match error {
        Error::Refused(problem) => problem.into(),
        error @ Error::Uncertain(_) if request_class(request) == RequestClass::Once => {
            Trouble::RemoteOnce {
                error,
                machine: machine.id().clone(),
                check,
            }
        }
        error => Trouble::Remote(error),
    }
}

pub fn read_message(error: &Error) -> String {
    match error {
        Error::NotSent(Failure::Offline(cause) | Failure::NoAnswer(cause)) => cause.to_string(),
        Error::NotSent(Failure::Lookup(cause)) => cause.to_string(),
        Error::NotSent(Failure::UnexpectedReply) => "the server sent an unexpected reply".into(),
        Error::NotSent(Failure::Refused(problem)) | Error::Refused(problem) => problem.to_string(),
        Error::InvalidRequest(reason) => reason.to_string(),
        Error::Uncertain(reason) => reason.to_string(),
    }
}

fn remote_message(error: &Error) -> String {
    match error {
        Error::NotSent(Failure::Offline(cause)) => format!("Not sent. {cause}"),
        Error::NotSent(Failure::UnexpectedReply) => {
            "Not sent. The server sent an unexpected reply".into()
        }
        Error::Uncertain(Failure::UnexpectedReply) => {
            "It is not known whether this arrived. The reply could not be verified".into()
        }
        Error::NotSent(failure) => format!("Not sent. {failure}"),
        Error::Uncertain(failure) => format!("It is not known whether this arrived. {failure}"),
        error => error.to_string(),
    }
}

/// What the user hears when nobody answers a request that can be repeated: the
/// daemon knows its id, so the work is done only once.
fn when_cut_off(request: &Request, invocation: &str) -> Option<Trouble> {
    let repeat = match request {
        Request::AddFile { .. } => {
            return Some(Trouble::text(
                "the upload was cut off. Try the message again with the same files",
            ));
        }
        Request::Say {
            id,
            session,
            files,
            queue,
            ..
        } => {
            let hint = attachment_hint(files);
            let queue = if *queue { " --queue" } else { "" };
            format!(
                "{invocation} say {}{queue} --repeat {id} \"...\"{hint}",
                session.short()
            )
        }
        Request::TakeBack {
            id,
            session,
            message,
        } => {
            format!("{invocation} queue {session} --take-back {message} --repeat {id}")
        }
        Request::Start(new) => {
            let hint = attachment_hint(&new.files);
            format!(
                "{invocation} start --project {} --agent {} --repeat {} \"...\"{hint}",
                new.project, new.agent, new.id
            )
        }
        Request::AddJob(_)
        | Request::RunJob { .. }
        | Request::PauseJob { .. }
        | Request::RemoveJob { .. } => return Some(Trouble::JobMayBeDone),
        _ => return None,
    };
    Some(Trouble::MayHaveArrived { repeat })
}

fn attachment_hint(files: &[Id]) -> &'static str {
    if files.is_empty() {
        ""
    } else {
        " (add the same --file arguments)"
    }
}

fn trouble(error: Error) -> Trouble {
    match error {
        Error::Refused(problem) => problem.into(),
        Error::InvalidRequest(error) => Trouble::text(error),
        Error::NotSent(failure) | Error::Uncertain(failure) => stream_trouble(failure),
    }
}

fn stream_trouble(failure: Failure) -> Trouble {
    match failure {
        Failure::Refused(problem) => problem.into(),
        Failure::Lookup(error) => Trouble::text(error),
        Failure::Offline(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            Trouble::NotRunning
        }
        Failure::Offline(error) => Trouble::text(format!(
            "Essorun cannot be reached on this machine: {error}"
        )),
        Failure::NoAnswer(_) => Trouble::Ended,
        Failure::UnexpectedReply => Trouble::text(
            "this version of \"essorun\" does not understand the daemon. Both must have the same \
             version",
        ),
    }
}
