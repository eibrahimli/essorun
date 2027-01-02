//! Request IDs come from the caller. A retry explicitly reads the saved request
//! so its ID and content stay together, even across a process exit.

use std::{fs, fs::File};

use essorun_core::{
    api::{Moment, Problem, Reply, Request},
    id::Id,
};
use nix::{fcntl::Flock, unistd::fsync};
use serde::{Deserialize, Serialize};

use super::{Computer, Error, Failure, RemoteMachine, invalid, no_answer};

const MAX_SAVED: u64 = 16 * 1024 * 1024 + 4096;

/// Replay policy for requests sent as daemon commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestClass<'a> {
    ReadOnly,
    Saved { id: &'a Id, piece: u64 },
    Once,
}

pub fn request_class(request: &Request) -> RequestClass<'_> {
    use Request::*;
    let (id, piece) = match request {
        Status
        | AgentSettings { .. }
        | Projects
        | Jobs
        | Runs { .. }
        | Sessions { .. }
        | Read { .. }
        | Queue { .. }
        | ChangedFiles { .. }
        | Watch
        | Follow { .. } => return RequestClass::ReadOnly,
        Start(new) => (&new.id, 0),
        Say { id, .. } | TakeBack { id, .. } | AnswerSaved { id, .. } | RunJob { id, .. } => {
            (id, 0)
        }
        AddJob(job) => (&job.id, 0),
        AddFile { id, offset, .. } => (id, *offset),
        AddProject(_)
        | ChangeProject(_)
        | RemoveProject { .. }
        | Answer { .. }
        | Cancel { .. }
        | Continue { .. }
        | Set { .. }
        | ChangePermission { .. }
        | Rename { .. }
        | Archive { .. }
        | Unarchive { .. }
        | Delete { .. }
        | DeleteReviewed(_)
        | ChangeJob(_)
        | PauseJob { .. }
        | RemoveJob { .. }
        | RetryRun { .. }
        | SeeRun { .. } => return RequestClass::Once,
    };
    RequestClass::Saved { id, piece }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Record {
    request: Request,
    #[serde(default)]
    since: Option<Moment>,
}

struct SavedRequest {
    name: String,
    record: Record,
    attempted: bool,
    _guard: Flock<File>,
}

pub(super) struct Saved(Option<SavedRequest>);

/// What the user can see about a saved request without opening its full text.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SavedSummary {
    pub id: Id,
    pub machine: Id,
    pub kind: SavedKind,
    pub preview: String,
    pub since: Moment,
    pub may_have_arrived: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SavedKind {
    Start,
    Message,
    TakeBack,
    Answer,
    AddJob,
    RunJob,
    File,
}

impl std::fmt::Display for SavedKind {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::Start => "start",
            Self::Message => "message",
            Self::TakeBack => "take back",
            Self::Answer => "answer",
            Self::AddJob => "add job",
            Self::RunJob => "run job",
            Self::File => "file",
        })
    }
}

/// The exact saved text and delivery state the caller reviewed before forgetting.
pub struct SavedReview {
    pub summary: SavedSummary,
    scope: Journal,
    pieces: Vec<ReviewedPiece>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Journal {
    pairing: Id,
    machine: Id,
    id: Id,
}

#[derive(PartialEq, Eq)]
struct ReviewedPiece {
    name: String,
    record: Record,
    attempted: bool,
}

impl Journal {
    fn parse(name: &str) -> Option<(Self, u64)> {
        let mut words = name.strip_prefix("request.")?.split('.');
        let pairing = Id::try_from(words.next()?.to_owned()).ok()?;
        let machine = Id::try_from(words.next()?.to_owned()).ok()?;
        let id = Id::try_from(words.next()?.to_owned()).ok()?;
        let piece = words.next()?.parse().ok()?;
        words.next().is_none().then_some((
            Self {
                pairing,
                machine,
                id,
            },
            piece,
        ))
    }

    fn lock(&self, computer: &Computer) -> Result<Flock<File>, Error> {
        // Fixed lock names are never unlinked. All pieces of an ID use one lock.
        computer
            .vault
            .lock(&lock_name(&self.id))
            .map_err(|error| match error {
                super::ComputerError::InUse => {
                    no_answer("another process is using the saved request store")
                }
                error => invalid(error),
            })
    }

    fn belongs_to(&self, machine: &RemoteMachine) -> bool {
        self.pairing == machine.pairing && self.machine == machine.machine
    }

    fn retired(&self, computer: &Computer) -> Result<bool, Error> {
        let profile = computer
            .vault
            .state
            .active
            .as_ref()
            .ok_or_else(|| invalid("set up this computer first"))?;
        Ok(profile.id != self.pairing
            || profile
                .list()
                .map_err(invalid)?
                .removed_machine(&self.machine)
                .is_some())
    }
}

fn lock_name(id: &Id) -> String {
    format!("requests.{}.lock", &id.as_str()[..2])
}

pub(super) fn definite_refusal(problem: &Problem) -> bool {
    match problem {
        // A missing session can also mean its worker ended without sending
        // a receipt after dispatch. The other lookups fail before applying work.
        Problem::NotFound { what, .. } => what != "session",
        Problem::NotApplied { .. }
        | Problem::Exists { .. }
        | Problem::NotAGitProject
        | Problem::Busy
        | Problem::QuestionGone
        | Problem::QueueFull
        | Problem::MessageGone
        | Problem::MessageSending
        | Problem::UnmergedWork { .. }
        | Problem::JobRemovalWarning { .. }
        | Problem::ProjectInUse
        | Problem::JobBusy
        | Problem::NothingToRetry => true,
        Problem::JobRemovalIncomplete { .. }
        | Problem::Other { .. }
        | Problem::UncertainOutcome { .. } => false,
    }
}

impl Computer {
    /// Saved text for previous pairings and machines explicitly removed from this list.
    pub fn retired_requests(&mut self) -> Result<Vec<SavedReview>, Error> {
        self.vault.reload().map_err(invalid)?;
        let profile = self
            .vault
            .state
            .active
            .as_ref()
            .ok_or_else(|| invalid("set up this computer first"))?;
        let list = profile.list().map_err(invalid)?;
        self.saved_reviews(|scope| {
            scope.pairing != profile.id || list.removed_machine(&scope.machine).is_some()
        })
    }

    /// Forget the previously reviewed text. A confirmed machine action is unaffected.
    pub fn forget_retired_request(&mut self, review: SavedReview) -> Result<(), Error> {
        let _lock = review.scope.lock(self)?;
        self.vault.reload().map_err(invalid)?;
        if !review.scope.retired(self)? {
            return Err(invalid("review the saved request again"));
        }
        self.forget_review(review)
    }

    fn saved_reviews(&self, matches: impl Fn(&Journal) -> bool) -> Result<Vec<SavedReview>, Error> {
        let mut grouped = std::collections::BTreeMap::<Journal, Vec<String>>::new();
        for entry in fs::read_dir(&self.vault.folder).map_err(invalid)? {
            let name = entry.map_err(invalid)?.file_name();
            if let Some(name) = name.to_str()
                && let Some((scope, _)) = Journal::parse(name)
                && matches(&scope)
            {
                grouped.entry(scope).or_default().push(name.into());
            }
        }
        let mut reviews = Vec::new();
        let mut attachments = std::collections::BTreeSet::new();
        for (scope, mut names) in grouped {
            names.sort_unstable();
            let mut pieces = Vec::new();
            for name in names {
                if let Some(piece) = self.review_piece(name)? {
                    pieces.push(piece);
                }
            }
            let Some(first) = pieces.first() else {
                continue;
            };
            let (kind, text) = preview(&first.record.request);
            let since = first
                .record
                .since
                .unwrap_or_else(|| file_time(self, &first.name));
            for file in files(&first.record.request) {
                attachments.insert(Journal {
                    pairing: scope.pairing.clone(),
                    machine: scope.machine.clone(),
                    id: file.clone(),
                });
            }
            let summary = SavedSummary {
                id: scope.id.clone(),
                machine: scope.machine.clone(),
                kind,
                since,
                preview: text
                    .split_whitespace()
                    .take(8)
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(100)
                    .collect(),
                may_have_arrived: pieces.iter().any(|piece| piece.attempted),
            };
            reviews.push(SavedReview {
                scope,
                summary,
                pieces,
            });
        }
        reviews
            .retain(|row| row.summary.kind != SavedKind::File || !attachments.contains(&row.scope));
        reviews.sort_by_key(|row| row.summary.since);
        Ok(reviews)
    }

    fn review_piece(&self, name: String) -> Result<Option<ReviewedPiece>, Error> {
        let Some(record) = self.vault.read_record(&name, MAX_SAVED).map_err(invalid)? else {
            return Ok(None);
        };
        let attempted = self
            .vault
            .read_record(&attempt(&name), 128)
            .map_err(invalid)?
            .unwrap_or(false);
        Ok(Some(ReviewedPiece {
            name,
            record,
            attempted,
        }))
    }

    fn forget_review(&self, review: SavedReview) -> Result<(), Error> {
        let mut current = Vec::new();
        for entry in fs::read_dir(&self.vault.folder).map_err(invalid)? {
            let name = entry.map_err(invalid)?.file_name();
            if let Some(name) = name.to_str()
                && Journal::parse(name).is_some_and(|(scope, _)| scope == review.scope)
                && let Some(piece) = self.review_piece(name.into())?
            {
                current.push(piece);
            }
        }
        current.sort_by(|a, b| a.name.cmp(&b.name));
        if current != review.pieces {
            return Err(invalid("the saved request changed. Review it again"));
        }
        for piece in &current {
            if !forget(self, &piece.name) {
                return Err(invalid("could not forget the saved request"));
            }
        }
        // Disk records for the file pieces belong to the same saved message.
        // The parent lock is already held, including when a piece shares its bucket.
        let parent_bucket = lock_name(&review.scope.id);
        for file in current
            .iter()
            .flat_map(|piece| files(&piece.record.request))
        {
            let scope = Journal {
                id: file.clone(),
                ..review.scope.clone()
            };
            let _file = if lock_name(file) == parent_bucket {
                None
            } else {
                Some(scope.lock(self)?)
            };
            for entry in fs::read_dir(&self.vault.folder).map_err(invalid)? {
                let name = entry.map_err(invalid)?.file_name();
                if let Some(name) = name.to_str()
                    && Journal::parse(name).is_some_and(|(old, _)| old == scope)
                    && !forget(self, name)
                {
                    return Err(invalid(
                        "the saved request was removed, but a saved attachment could not be removed",
                    ));
                }
            }
        }
        Ok(())
    }
}

fn preview(request: &Request) -> (SavedKind, &str) {
    match request {
        Request::Start(start) => (SavedKind::Start, &start.message),
        Request::Say { text, .. } => (SavedKind::Message, text),
        Request::TakeBack { message, .. } => (SavedKind::TakeBack, message.as_str()),
        Request::AnswerSaved { choice, .. } => (SavedKind::Answer, choice),
        Request::AddJob(job) => (SavedKind::AddJob, &job.name),
        Request::RunJob { job, .. } => (SavedKind::RunJob, job.as_str()),
        Request::AddFile { name, .. } => (SavedKind::File, name),
        _ => unreachable!("only saved requests have a journal"),
    }
}

fn file_time(computer: &Computer, name: &str) -> Moment {
    fs::metadata(computer.vault.folder.join(name))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|time| i64::try_from(time.as_millis()).ok())
        .map_or(Moment(0), Moment)
}

impl RemoteMachine {
    pub fn saved_requests(&self) -> Result<Vec<SavedReview>, Error> {
        self.computer()?
            .saved_reviews(|scope| scope.belongs_to(self))
    }

    pub fn forget_saved_request(&self, review: SavedReview) -> Result<(), Error> {
        if !review.scope.belongs_to(self) {
            return Err(invalid("review the saved request again"));
        }
        let computer = self.computer()?;
        let _lock = review.scope.lock(&computer)?;
        computer.forget_review(review)
    }

    fn request_prefix(&self, id: &Id) -> String {
        format!("request.{}.{}.{id}.", self.pairing, self.machine)
    }

    /// Keep a retryable request before any of its bytes are sent.
    pub fn prepare(&self, request: &Request) -> Result<(), Error> {
        let computer = self.computer()?;
        self.save_request(&computer, request, false)?;
        Ok(())
    }

    /// Read the outstanding requests with this ID. File pieces are in order.
    /// Call [Self::ask] explicitly for each request the user wants to retry.
    pub fn pending(&self, id: &Id) -> Result<Vec<Request>, Error> {
        let computer = self.computer()?;
        self.saved_names(&computer, id)?
            .into_iter()
            .filter_map(|name| {
                computer
                    .vault
                    .read_record::<Record>(&name, MAX_SAVED)
                    .transpose()
            })
            .map(|record| record.map(|record| record.request).map_err(invalid))
            .collect()
    }

    fn saved_names(&self, computer: &Computer, id: &Id) -> Result<Vec<String>, Error> {
        let prefix = self.request_prefix(id);
        let mut names = Vec::new();
        for entry in fs::read_dir(&computer.vault.folder).map_err(invalid)? {
            let name = entry.map_err(invalid)?.file_name();
            if let Some(name) = name.to_str()
                && name
                    .strip_prefix(&prefix)
                    .is_some_and(|part| part.parse::<u64>().is_ok())
            {
                names.push(name.to_owned());
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    /// Retry an outstanding request explicitly, including its original file pieces.
    pub async fn retry(&self, id: &Id) -> Result<Reply, Error> {
        self.retry_with_progress(id, |_| {}).await
    }

    pub async fn retry_with_progress(
        &self,
        id: &Id,
        mut progress: impl FnMut(super::CommandProgress),
    ) -> Result<Reply, Error> {
        let requests = self.pending(id)?;
        if requests.is_empty() {
            return Err(invalid(
                "there is no pending request with that ID on this machine. Check its sessions or jobs for an earlier result",
            ));
        }
        let computer = self.computer()?;
        let mut earlier = false;
        for name in self.saved_names(&computer, id)? {
            earlier |= computer
                .vault
                .read_record(&attempt(&name), 128)
                .map_err(invalid)?
                .unwrap_or(false);
        }
        progress(super::CommandProgress::Prepared {
            id: Some(id.clone()),
            may_have_arrived: earlier,
        });
        let mut reply = Reply::Done;
        for request in &requests {
            for file in files(request) {
                for piece in self.pending(file)? {
                    if self
                        .command(&piece, true, &mut progress)
                        .await
                        .map_err(|error| earlier_outcome(earlier, error))?
                        != Reply::Done
                    {
                        return Err(Error::Uncertain(Failure::UnexpectedReply));
                    }
                }
            }
            reply = self.command(request, true, &mut progress).await?;
        }
        Ok(reply)
    }

    pub(super) fn clean_files(&self, computer: &Computer, request: &Request, parent: &Id) {
        for file in files(request) {
            if let Ok(names) = self.saved_names(computer, file) {
                for name in names {
                    let name_of_lock = lock_name(file);
                    if name_of_lock == lock_name(parent) {
                        forget(computer, &name);
                    } else if let Ok(_lock) = computer.vault.lock(&name_of_lock) {
                        forget(computer, &name);
                    }
                }
            }
        }
    }

    pub(super) fn save_request(
        &self,
        computer: &Computer,
        request: &Request,
        saved_only: bool,
    ) -> Result<Saved, Error> {
        let RequestClass::Saved { id, piece } = request_class(request) else {
            return Ok(Saved(None));
        };
        let name = format!("{}{:020}", self.request_prefix(id), piece);
        let scope = Journal {
            pairing: self.pairing.clone(),
            machine: self.machine.clone(),
            id: id.clone(),
        };
        let guard = scope.lock(computer)?;
        let record = match computer
            .vault
            .read_record::<Record>(&name, MAX_SAVED)
            .map_err(invalid)?
        {
            Some(record) if same_request(&record.request, request) => record,
            Some(_) => return Err(invalid("this ID already has a different saved request")),
            None if saved_only => {
                return Err(invalid(
                    "the saved request was forgotten or already answered",
                ));
            }
            None => {
                let record = Record {
                    request: request.clone(),
                    since: Some(Moment::now()),
                };
                computer
                    .vault
                    .write_record(&name, &record, MAX_SAVED)
                    .map_err(invalid)?;
                record
            }
        };
        let attempted = computer
            .vault
            .read_record(&attempt(&name), 128)
            .map_err(invalid)?
            .unwrap_or(false);
        Ok(Saved(Some(SavedRequest {
            name,
            record,
            attempted,
            _guard: guard,
        })))
    }
}

fn same_request(saved: &Request, request: &Request) -> bool {
    if let (
        Request::Say {
            id,
            session,
            text,
            files,
            ..
        },
        Request::Say {
            id: other_id,
            session: other_session,
            text: other_text,
            files: other_files,
            ..
        },
    ) = (saved, request)
    {
        (id, session, text, files) == (other_id, other_session, other_text, other_files)
    } else {
        saved == request
    }
}

impl Saved {
    pub fn request<'a>(&'a self, original: &'a Request) -> &'a Request {
        self.0
            .as_ref()
            .map_or(original, |saved| &saved.record.request)
    }

    pub fn attempted(&self) -> bool {
        self.0.as_ref().is_some_and(|request| request.attempted)
    }
    pub fn previous_outcome(&self, error: Error) -> Error {
        earlier_outcome(self.attempted(), error)
    }

    pub fn sending(&self, computer: &Computer) -> Result<(), Error> {
        if let Some(request) = &self.0
            && !request.attempted
        {
            computer
                .vault
                .write_record(&attempt(&request.name), &true, 128)
                .map_err(invalid)?;
        }
        Ok(())
    }

    pub fn refused(&self, computer: &Computer) {
        if let Some(request) = &self.0
            && !request.attempted
        {
            // Keep the text, and keep any uncertainty from an earlier attempt.
            remove(computer, &attempt(&request.name));
        }
    }

    pub fn matches_reply(&self, reply: &Reply) -> bool {
        let Some(saved) = &self.0 else {
            return true;
        };
        match (&saved.record.request, reply) {
            (
                Request::Say {
                    id, queue: true, ..
                },
                Reply::Queued { id: saved, .. },
            ) => id == saved,
            (
                Request::TakeBack {
                    id,
                    session,
                    message,
                },
                Reply::TakenBack(taken),
            ) => *id == taken.id && *session == taken.session && *message == taken.message,
            (Request::Start(start), Reply::Session(info)) => info.id == start.id,
            (Request::AddJob(job), Reply::Job(info)) => info.job.id == job.id,
            (Request::RunJob { id, job }, Reply::Run(info)) => info.id == *id && info.job == *job,
            (
                Request::Say { .. } | Request::AddFile { .. } | Request::AnswerSaved { .. },
                Reply::Done,
            ) => true,
            _ => false,
        }
    }

    pub fn answered(&self, computer: &Computer, machine: &RemoteMachine) {
        if let Some(saved) = &self.0
            && !matches!(saved.record.request, Request::AddFile { .. })
            && forget(computer, &saved.name)
        {
            // A crash before this cleanup leaves the exact original ID saved.
            if let RequestClass::Saved { id, .. } = request_class(&saved.record.request) {
                machine.clean_files(computer, &saved.record.request, id);
            }
        }
    }
}

fn earlier_outcome(earlier: bool, error: Error) -> Error {
    if !earlier {
        return error;
    }
    match error {
        Error::NotSent(Failure::Offline(cause)) => no_answer(format!(
            "an earlier attempt may have arrived. Repeating it now could not reach the machine: {cause}"
        )),
        error @ (Error::NotSent(_) | Error::InvalidRequest(_)) => no_answer(format!(
            "an earlier attempt may have arrived. The new attempt failed: {error}"
        )),
        Error::Refused(problem) => no_answer(format!(
            "an earlier attempt may have arrived. The machine refused the new attempt: {problem}"
        )),
        error => error,
    }
}

fn files(request: &Request) -> &[Id] {
    match request {
        Request::Start(start) => &start.files,
        Request::Say { files, .. } => files,
        _ => &[],
    }
}

fn attempt(name: &str) -> String {
    format!("{name}.sent")
}

fn forget(computer: &Computer, name: &str) -> bool {
    if remove(computer, name) {
        remove(computer, &attempt(name));
        return true;
    }
    false
}

fn remove(computer: &Computer, name: &str) -> bool {
    if fs::remove_file(computer.vault.folder.join(name)).is_ok()
        && let Ok(directory) = File::open(&computer.vault.folder)
    {
        return fsync(directory).is_ok();
    }
    false
}
