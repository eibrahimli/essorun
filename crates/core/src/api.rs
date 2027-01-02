//! The questions that a device asks a daemon, and the answers.
//!
//! The same words are used on both ways to a daemon: directly on the same
//! machine, and locked through the server. Text for people is made by the
//! command-line tool and the apps, not here.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    id::Id,
    name::Name,
    permission::{self, Permission},
    schedule::Schedule,
};

/// A moment, in milliseconds since 1970 (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Moment(pub i64);

impl Moment {
    pub fn now() -> Self {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        Self(since.map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        }))
    }
}

/// What a device can ask. A part that this version does not know is an error:
/// a request is never carried out only in part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", rename_all_fields = "kebab-case")]
#[serde(deny_unknown_fields)]
pub enum Request {
    /// Is everything all right on this machine?
    Status,
    /// A snapshot of this machine, then its news until the device hangs up.
    Watch,
    /// The models and other settings that an agent offers on this machine.
    AgentSettings {
        agent: String,
    },

    AddProject(ProjectSettings),
    ChangeProject(ChangeProject),
    Projects,
    /// Forgets a project. Its folder stays. Refused while it has sessions or jobs.
    RemoveProject {
        project: String,
    },

    /// Starts the agent in the chosen workspace and sends the message.
    Start(NewSession),
    Sessions {
        archived: bool,
    },
    /// The current workspace compared with the start of the session.
    ChangedFiles {
        session: Id,
    },
    /// The history of a session after the entry with this number (0 is the start).
    Read {
        session: Id,
        after: u64,
        most: u32,
    },
    /// Like `Read`, and then every new entry until the device hangs up.
    Follow {
        session: Id,
        after: u64,
    },
    /// Uploads a piece of a file. The device makes the id. Offsets and sizes
    /// count bytes before base64 encoding.
    AddFile {
        id: Id,
        name: String,
        size: u64,
        offset: u64,
        bytes: String,
    },
    /// Sends another message. An archived session is opened again first. The
    /// device makes `id`: when the same request comes twice, because an answer
    /// got lost, the agent still gets the message only once.
    Say {
        id: Id,
        session: Id,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<Id>,
        #[serde(default, skip_serializing_if = "is_false")]
        queue: bool,
    },
    /// Lists messages still waiting in this session's queue.
    Queue {
        session: Id,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Id>,
    },
    /// Takes a message out for editing. The device makes the request id.
    TakeBack {
        id: Id,
        session: Id,
        message: Id,
    },
    /// Answers a question of the agent. `choice` is one of its choices.
    Answer {
        session: Id,
        question: u64,
        choice: String,
    },
    /// An answer that the sending computer saves under its own request ID.
    /// A retry can confirm the same recorded choice for this question.
    AnswerSaved {
        id: Id,
        session: Id,
        question: u64,
        choice: String,
    },
    /// Stops what the agent is doing now. The session stays open. Messages that
    /// were not sent yet still wait after that. When nothing is done now, they
    /// are dropped.
    Cancel {
        session: Id,
    },
    /// Sends the messages that still wait after a failure, a cancel or an
    /// interruption. They were never sent, and nothing else sends them, except
    /// that they go to the agent before the next `Say`.
    Continue {
        session: Id,
    },
    /// Changes the model or another setting, from the next message on.
    Set {
        session: Id,
        setting: String,
        value: String,
    },
    /// Changes what the agent may do without asking, from the next message on.
    /// On one of the user's computers, only a computer can choose
    /// [`Permission::FullAccess`] (decision 0074).
    ChangePermission {
        session: Id,
        permission: Permission,
    },
    /// Changes the title shown in Essorun.
    Rename {
        session: Id,
        title: String,
    },
    Archive {
        session: Id,
    },
    Unarchive {
        session: Id,
    },
    /// Removes the conversation. A separate workspace is also removed. Work
    /// that is not merged yet is refused with [`Problem::UnmergedWork`], unless
    /// `anyway`.
    Delete {
        session: Id,
        anyway: bool,
    },
    /// Removes a session only after checking what the device reviewed.
    /// A working session returns [`Problem::Busy`]. The device can offer Cancel.
    DeleteReviewed(DeleteReview),

    /// Adds a job. The device makes its id, so the same request counts once.
    AddJob(JobSettings),
    /// All jobs, each one with its next time and its last runs.
    Jobs,
    /// Replaces the settings of the job with this id. A run that is already
    /// working goes on with the old ones. Without a permission mode, the job
    /// keeps its own, unless it gets another agent.
    ChangeJob(JobSettings),
    /// A paused job keeps its settings and starts no new runs.
    PauseJob {
        job: Id,
        paused: bool,
    },
    /// Stops the active run and removes the job. Work stays unless requested.
    RemoveJob {
        job: Id,
        #[serde(default)]
        delete_here: bool,
        #[serde(default)]
        delete_pushed: bool,
        #[serde(default)]
        anyway: bool,
        /// Warnings the user saw and agreed to.
        #[serde(default)]
        agreed: Vec<String>,
    },
    /// Starts the job now, whatever its schedule says. The device makes the id
    /// of the run, so the same request starts only one.
    RunJob {
        id: Id,
        job: Id,
    },
    /// The runs of a job, the newest one first. `before` is the last run that
    /// the device already has.
    Runs {
        job: Id,
        before: Option<Id>,
        most: u32,
    },
    /// Repeats the last step of a failed run: the commit, the push or the pull
    /// request. A run with a check begins with the check again when the commit
    /// failed. The agent works only when that check fails.
    RetryRun {
        run: Id,
    },
    /// The user has seen how this run ended. `ended` is the moment that the
    /// device showed. When the run has another one by now, nothing changes, and
    /// the answer is still [`Reply::Done`].
    SeeRun {
        run: Id,
        ended: Moment,
    },
}

/// Requests on the private socket of the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "kebab-case",
    rename_all_fields = "kebab-case",
    deny_unknown_fields
)]
pub enum LocalRequest {
    PairStart {
        server: crate::address::ServerAddress,
        /// How the devices show this machine. Without it, the daemon takes the
        /// name that the machine has in its network.
        #[serde(default)]
        name: Option<Name>,
    },
    PairWait {
        ticket: Id,
    },
    /// When it does not work, it can be asked again until the pairing ends.
    PairAgree {
        ticket: Id,
    },
    Unpair,
    PairingReview,
    PairAgreeReviewed {
        ticket: Id,
        deletions: u64,
    },
    UnpairReviewed {
        deletions: u64,
    },
    MoveSource,
    Move {
        source: MoveSource,
        server: crate::address::ServerAddress,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveSource {
    pub endpoint: crate::address::ServerAddress,
    pub pin: Option<[u8; 16]>,
    pub machine: Id,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", rename_all_fields = "kebab-case")]
pub enum Reply {
    Done,
    MoveSource {
        source: Option<MoveSource>,
    },
    Queued {
        id: Id,
        paused: bool,
    },
    Queue(QueueInfo),
    TakenBack(TakenBack),
    PairOffer {
        ticket: Id,
        code: String,
        words: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replacing: Option<crate::address::ServerAddress>,
    },
    PairWords {
        words: String,
    },
    PairingReview {
        deletions: u64,
    },
    Status(Status),
    Settings(Vec<Setting>),
    Project(ProjectSettings),
    Projects(Vec<ProjectSettings>),
    Session(SessionInfo),
    Sessions(Vec<SessionInfo>),
    ChangedFiles(Vec<FileDiff>),
    /// The newest state of the session, and a part of its history.
    History {
        session: SessionInfo,
        entries: Vec<Entry>,
    },
    Job(JobInfo),
    Jobs(Vec<JobInfo>),
    JobRemoved(JobRemoval),
    Run(RunInfo),
    Runs(Vec<RunInfo>),
    /// The session is deleted, but the agent could not delete its own copy.
    DeletedExceptAgentCopy,
    Problem(Problem),
    News(News),
}

/// A relative name and its unified diff, without the Git file headers.
/// A binary file has no text. An empty patch can be a mode-only change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    pub patch: Option<String>,
}

/// What the device showed the user before asking to delete a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteReview {
    pub session: Id,
    pub title: String,
    pub state: SessionState,
    pub archived: bool,
    pub unmerged: Option<String>,
}

impl DeleteReview {
    pub fn matches(&self, info: &SessionInfo) -> bool {
        self.session == info.id
            && self.title == info.title
            && self.state == info.state
            && self.archived == info.archived
    }
}

/// One line on a Watch connection. The first status, followed by project,
/// session and job rows through SnapshotDone, makes up the initial snapshot.
/// Later rows replace earlier rows with the same name or id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum News {
    Snapshot(Status),
    SnapshotDone,
    Status(Status),
    Project(ProjectSettings),
    ProjectDeleted(String),
    Session(WatchedSession),
    SessionDeleted(Id),
    Job(JobInfo),
    JobDeleted(Id),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedSession {
    pub info: SessionInfo,
    pub changed_files: Option<u32>,
}

/// Why something did not work. The text for the user is made from this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "kebab-case", rename_all_fields = "kebab-case")]
pub enum Problem {
    #[error("there is no {what} with the name \"{name}\"")]
    NotFound { what: String, name: String },
    #[error("there is already a {what} with the name \"{name}\"")]
    Exists { what: String, name: String },
    #[error("this folder is not a Git project. Run \"git init\" in it and make a first commit")]
    NotAGitProject,
    #[error("the agent is still working on the last message")]
    Busy,
    #[error("this question was already answered or is gone")]
    QuestionGone,
    #[error("the queue already has 50 messages")]
    QueueFull,
    #[error("this message is gone from the queue")]
    MessageGone,
    #[error("this message is already with the agent or on its way")]
    MessageSending,
    #[error("the workspace has work that is not merged yet: {what}")]
    UnmergedWork { what: String },
    #[error("{}", warnings.join("\n"))]
    JobRemovalWarning { warnings: Vec<String> },
    #[error("{}", remaining.join("\n"))]
    JobRemovalIncomplete {
        remaining: Vec<String>,
        removal: Box<JobRemoval>,
    },
    #[error("the project still has sessions or jobs")]
    ProjectInUse,
    #[error("the last run of this job is still busy")]
    JobBusy,
    #[error("only the last step of a failed run can be repeated")]
    NothingToRetry,
    /// The machine refused the command before applying any of its work.
    #[error("{text}")]
    NotApplied { text: String },
    /// The disk is almost full, the sandbox does not work, and so on.
    #[error("{text}")]
    Other { text: String },
    /// The reply cannot establish whether the requested work was applied.
    #[error("{text}")]
    UncertainOutcome {
        text: String,
        outcome: CommandOutcome,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CommandOutcome {
    Repeated,
    AnswerTooLarge,
    #[serde(other)]
    Unknown,
}

impl Problem {
    pub fn other(text: impl ToString) -> Self {
        Self::Other {
            text: text.to_string(),
        }
    }

    pub fn with_outcome(outcome: CommandOutcome, text: impl ToString) -> Self {
        Self::UncertainOutcome {
            text: text.to_string(),
            outcome,
        }
    }
}

#[cfg(test)]
mod problem_tests {
    use super::*;

    #[test]
    fn older_readers_reject_the_new_problem_instead_of_reading_it_as_a_refusal() {
        #[derive(Debug, Deserialize)]
        #[serde(rename_all = "kebab-case")]
        enum OldProblem {
            Other { text: String },
        }
        for outcome in [CommandOutcome::Repeated, CommandOutcome::AnswerTooLarge] {
            let problem = Problem::with_outcome(outcome, "check what happened");
            let bytes = serde_json::to_vec(&problem).unwrap();
            assert!(
                serde_json::from_slice::<OldProblem>(&bytes)
                    .unwrap_err()
                    .is_data()
            );
            assert_eq!(serde_json::from_slice::<Problem>(&bytes).unwrap(), problem);
        }
        let OldProblem::Other { text } =
            serde_json::from_str(r#"{"other":{"text":"a known problem"}}"#).unwrap();
        assert_eq!(text, "a known problem");
    }
}

/// A project on one machine. The commands come only from the user, never from
/// a file in the project, because an agent could change such a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSettings {
    pub name: String,
    pub folder: PathBuf,
    /// Found by the daemon when it is left out.
    pub main_branch: Option<String>,
    /// Ignored files that every workspace needs, such as `.env`.
    #[serde(default)]
    pub copy: Vec<PathBuf>,
    /// Prepares a new workspace, such as `npm install`.
    pub setup: Option<String>,
    /// Checks the result of a job, such as `npm test`.
    pub check: Option<String>,
}

/// Changes only the named settings of a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeProject {
    pub project: String,
    /// Removing this setting asks the daemon to find the main branch again.
    #[serde(default, skip_serializing_if = "Edit::is_keep")]
    pub main_branch: Edit<String>,
    /// A new list replaces the whole list.
    #[serde(default, skip_serializing_if = "Edit::is_keep")]
    pub copy: Edit<Vec<PathBuf>>,
    #[serde(default, skip_serializing_if = "Edit::is_keep")]
    pub setup: Edit<String>,
    #[serde(default, skip_serializing_if = "Edit::is_keep")]
    pub check: Edit<String>,
}

impl ChangeProject {
    pub fn is_empty(&self) -> bool {
        self.main_branch.is_keep()
            && self.copy.is_keep()
            && self.setup.is_keep()
            && self.check.is_keep()
    }
}

/// In a change request, omit a field to keep it, send null to remove it,
/// or send a value to set it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Edit<T> {
    #[default]
    #[serde(skip)]
    Keep,
    Remove,
    Set(T),
}

impl<T> Edit<T> {
    fn is_keep(&self) -> bool {
        matches!(self, Self::Keep)
    }

    pub fn apply(self, setting: &mut Option<T>) {
        match self {
            Self::Keep => {}
            Self::Remove => *setting = None,
            Self::Set(value) => *setting = Some(value),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSession {
    /// Made by the device. When the same request comes twice, because an
    /// answer got lost, there is still only one session.
    pub id: Id,
    pub project: String,
    /// `codex` or `claude-code`.
    pub agent: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Id>,
    /// Use a separate Git worktree. Otherwise work in the project's checkout.
    #[serde(default = "yes")]
    pub new_worktree: bool,
    /// What the user chose, such as `model` and its value.
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    /// Without it, the agent gets its [usual](permission::usual) mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<Permission>,
}

impl NewSession {
    pub fn mode(&self) -> Permission {
        self.permission
            .unwrap_or_else(|| permission::usual(&self.agent))
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    /// Agents that can work now, and agents that cannot, with the reason.
    pub agents: Vec<AgentStatus>,
    pub sessions_working: u32,
    pub sessions_open: u32,
    /// Things that the user should know, such as an almost full disk.
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatus {
    #[serde(
        serialize_with = "crate::address::ServerAddress::serialize_endpoint",
        deserialize_with = "crate::address::ServerAddress::deserialize_endpoint"
    )]
    pub address: crate::address::ServerAddress,
    pub connected: bool,
    /// Entries, session states and deletions still to copy. Unknown until compared.
    pub pending: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStatus {
    pub id: String,
    pub name: String,
    pub problem: Option<String>,
    /// The permission modes that the user can choose, from careful to free.
    /// Empty when an older daemon does not say it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<Permission>,
}

/// Something that the user can choose. It comes from the installed agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    pub id: String,
    pub name: String,
    pub category: Option<String>,
    pub current: String,
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: Id,
    pub project: String,
    pub agent: String,
    /// The first line of the first message, until the user renames it.
    pub title: String,
    pub state: SessionState,
    pub archived: bool,
    pub created: Moment,
    pub changed: Moment,
    /// Empty when the session started in a checkout with a detached HEAD.
    pub branch: String,
    pub workspace: PathBuf,
    #[serde(default = "yes")]
    pub new_worktree: bool,
    /// The run of a job to which this session belongs.
    #[serde(default)]
    pub run: Option<Id>,
    /// The number of the newest entry in the history.
    pub newest: u64,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "QueueSummary::is_empty")]
    pub queue: QueueSummary,
    /// What the agent may do without asking. `None` only from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<Permission>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueSummary {
    pub waiting: u32,
    pub paused: bool,
    pub version: u64,
}

impl QueueSummary {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueInfo {
    pub session: Id,
    pub paused: bool,
    pub version: u64,
    pub messages: Vec<QueuedMessage>,
    /// Continue after this id when the whole reply would exceed a line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedMessage {
    pub id: Id,
    pub text: String,
    pub files: Vec<QueuedFile>,
    pub added: Moment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedFile {
    pub id: Id,
    pub info: FileInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakenBack {
    pub id: Id,
    pub session: Id,
    pub message: Id,
    pub text: String,
    pub files: Vec<QueuedFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionState {
    /// The workspace is being made.
    Preparing,
    /// Other agents use all places. It starts by itself.
    Waiting,
    Working,
    /// The agent asked a question and waits.
    NeedsYou,
    /// The agent is done. You can send another message.
    Ready,
    /// The daemon or the machine stopped in the middle of an answer. The
    /// message is never sent again by itself.
    Interrupted,
    Failed,
}

/// Work that starts by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobSettings {
    pub id: Id,
    /// Also a part of the names of its branches.
    pub name: String,
    pub project: String,
    pub agent: String,
    pub message: String,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    pub schedule: Schedule,
    pub result: JobResult,
    /// Run the check command of the project when the agent is done.
    pub check: bool,
    /// Without it, the agent gets its [usual](permission::usual) mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<Permission>,
}

impl JobSettings {
    pub fn mode(&self) -> Permission {
        self.permission
            .unwrap_or_else(|| permission::usual(&self.agent))
    }
}

/// What happens with the changes of a run. In both cases they are committed on
/// a branch of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobResult {
    Commit,
    PullRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobInfo {
    pub job: JobSettings,
    pub paused: bool,
    /// `None` when it is paused, or when its only time is over.
    pub next: Option<Moment>,
    /// The newest one first, at most five.
    pub last_runs: Vec<RunInfo>,
    /// The run that is not over. It may be older than all of these, because the
    /// newer ones were skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_run: Option<Box<RunInfo>>,
    /// The ended runs that the user should look at. First all interrupted ones,
    /// seen or not, because they wait for the user. Then at most 20 that failed or
    /// finished and are not seen. In both parts, the newest one comes first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unseen: Vec<RunInfo>,
    /// How many there are without the limit.
    #[serde(default)]
    pub unseen_count: u32,
}

/// What happened to the work of a removed job, or of a removal that can be retried.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct JobRemoval {
    pub stopped: Option<Id>,
    pub deleted_here: usize,
    pub kept_here: usize,
    #[serde(default)]
    pub pending_here: Vec<PendingSessionDeletion>,
    #[serde(default)]
    pub kept_agent_copy: Vec<Id>,
    pub deleted_pushed: Vec<String>,
    pub kept_pushed: Vec<String>,
    pub unverified_pushed: Vec<UnverifiedBranch>,
}

/// A session whose earlier deletion will be retried when the daemon starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSessionDeletion {
    pub session: Id,
    pub folder: PathBuf,
    pub reason: String,
}

/// A branch that a run may have left on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct UnverifiedBranch {
    pub run: Id,
    /// The branch name is gone when the session was deleted.
    pub branch: Option<String>,
    pub pull_request: Option<String>,
}

/// One time that a job was carried out, or should have been.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInfo {
    pub id: Id,
    pub job: Id,
    /// `None` when the user started it by hand.
    pub planned: Option<Moment>,
    /// When its row was made.
    pub created: Moment,
    pub ended: Option<Moment>,
    pub state: RunState,
    /// Why it was skipped or failed, for the user.
    pub reason: Option<String>,
    /// Its conversation, once it has one.
    pub session: Option<Id>,
    pub branch: Option<String>,
    pub commit: Option<String>,
    /// Essorun recorded that it created the branch on the remote.
    #[serde(default)]
    pub pushed: bool,
    /// The web address of the pull request.
    pub pull_request: Option<String>,
    /// The user has seen how it ended, on any device. A new end is unseen again.
    #[serde(default)]
    pub seen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    /// Saved, and nothing is done yet. It may wait for a free place.
    Planned,
    Preparing,
    Working,
    /// The agent asked a question. There is no time limit.
    NeedsYou,
    Checking,
    Committing,
    /// The branch goes to the Git host, and the pull request is made.
    Pushing,
    /// The work is committed, and the check passed.
    Finished,
    /// The work is committed. The job has no check.
    FinishedNotChecked,
    /// The agent changed nothing, so there is no commit.
    NothingChanged,
    Failed,
    /// It never started. `reason` says why.
    Skipped,
    /// It could not begin or go on, and waits for the user. Only [`Request::Continue`]
    /// goes on with it. A message is just a talk.
    Interrupted,
}

impl RunState {
    /// Nothing more happens by itself.
    pub fn is_over(self) -> bool {
        use RunState::*;
        matches!(
            self,
            Finished | FinishedNotChecked | NothingChanged | Failed | Skipped | Interrupted
        )
    }
}

/// One line of the history. Entries are only added and never changed, so a
/// device that knows entry 41 asks for everything after 41.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Starts with 1 in each session and has no gaps.
    pub number: u64,
    pub at: Moment,
    pub item: Item,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", rename_all_fields = "kebab-case")]
pub enum Item {
    /// A message of the user.
    User {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<FileInfo>,
    },
    /// A piece of the answer. When the entry before it is also a `Text`, both
    /// belong together, without a line break.
    Text { text: String },
    /// A piece of the agent's thinking. Pieces belong together like `Text`.
    Thought { text: String },
    /// A step of the agent. A later one with the same id has the newer state,
    /// and only the fields that changed.
    Tool(ToolStep),
    /// The agent's plan. A later one replaces it.
    Plan { steps: Vec<PlanStep> },
    /// A message from Essorun or the agent that is not part of the answer.
    Notice { text: String },
    /// The agent needs a decision. The number of this entry names the question.
    Question {
        step: ToolStep,
        choices: Vec<AnswerChoice>,
    },
    /// `choice` is empty when the question ended without an answer.
    Answered {
        question: u64,
        choice: Option<String>,
    },
    /// The state of the session changed.
    State {
        state: SessionState,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    pub name: String,
    pub kind: FileKind,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    File,
    Png,
    Jpeg,
    Webp,
    Gif,
}

impl FileKind {
    pub fn mime_type(self) -> Option<&'static str> {
        match self {
            Self::File => None,
            Self::Png => Some("image/png"),
            Self::Jpeg => Some("image/jpeg"),
            Self::Webp => Some("image/webp"),
            Self::Gif => Some("image/gif"),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Webp => "WebP",
            Self::Gif => "GIF",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ToolStep {
    pub id: String,
    /// The programmatic name when the agent supplies it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub title: Option<String>,
    /// `read`, `edit`, `execute` and so on.
    pub kind: Option<String>,
    pub state: Option<ToolState>,
    #[serde(default)]
    pub files: Vec<PathBuf>,
    pub input: Option<String>,
    /// The output or the changed text. It replaces what came before.
    pub output: Option<String>,
    /// A new piece of output. It comes after what is already there.
    pub more_output: Option<String>,
    /// How a command ended. 0 means that it worked.
    pub exit: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolState {
    Waiting,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub text: String,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerChoice {
    pub id: String,
    pub name: String,
    pub allows: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Old devices and daemons must understand each other, so these texts may
    /// only change on purpose.
    #[test]
    fn the_words_on_the_line_stay_the_same() {
        let id = Id::try_from("0123456789abcdef".to_owned()).unwrap();
        let line = |request: &Request| serde_json::to_string(request).unwrap();
        assert_eq!(line(&Request::Status), r#""status""#);
        let read = Request::Read {
            session: id,
            after: 41,
            most: 100,
        };
        let expected = r#"{"read":{"session":"0123456789abcdef","after":41,"most":100}}"#;
        assert_eq!(line(&read), expected);
        assert_eq!(serde_json::from_str::<Request>(expected).unwrap(), read);
        let go_on = Request::Continue {
            session: Id::try_from("0123456789abcdef".to_owned()).unwrap(),
        };
        let expected = r#"{"continue":{"session":"0123456789abcdef"}}"#;
        assert_eq!(line(&go_on), expected);
        let change = Request::ChangePermission {
            session: Id::try_from("0123456789abcdef".to_owned()).unwrap(),
            permission: Permission::FullAccess,
        };
        let expected =
            r#"{"change-permission":{"session":"0123456789abcdef","permission":"full-access"}}"#;
        assert_eq!(line(&change), expected);
        let see = Request::SeeRun {
            run: Id::try_from("0123456789abcdef".to_owned()).unwrap(),
            ended: Moment(41),
        };
        let expected = r#"{"see-run":{"run":"0123456789abcdef","ended":41}}"#;
        assert_eq!(line(&see), expected);
        assert_eq!(serde_json::from_str::<Request>(expected).unwrap(), see);
        let item = Item::State {
            state: SessionState::NeedsYou,
            reason: None,
        };
        let text = serde_json::to_string(&item).unwrap();
        assert_eq!(text, r#"{"state":{"state":"needs-you","reason":null}}"#);
    }

    /// What a daemon sent before it knew which runs the user has seen.
    #[test]
    fn a_job_of_an_older_daemon_can_be_read() {
        let run = r#"{"id":"0123456789abcdef","job":"0123456789abcdef","planned":null,
            "created":1,"ended":2,"state":"failed","reason":null,"session":null,
            "branch":null,"commit":null,"pushed":false,"pull_request":null}"#;
        let job = format!(
            r#"{{"job":{{"id":"0123456789abcdef","name":"nightly","project":"my-app",
            "agent":"codex","message":"work",
            "schedule":{{"repeat":{{"daily":{{"time":"07:15"}}}},"zone":"Europe/Berlin"}},
            "result":"commit","check":false}},"paused":false,"next":null,"last_runs":[{run}]}}"#
        );
        let info: JobInfo = serde_json::from_str(&job).unwrap();
        assert!(!info.last_runs[0].seen);
        assert_eq!((info.unseen, info.unseen_count), (Vec::new(), 0));
    }
}
