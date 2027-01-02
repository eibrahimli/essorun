//! Two small daemons for building and checking the Mac app.

mod fixtures;
mod jobs;

use crate::{
    clock::Clock,
    daemon::{Daemon, Failure, Key, MachineId, News, Result, Session, Snapshot},
    state::Connection,
};
use essorun_core::{
    api::{
        AgentStatus, Entry, FileDiff, FileInfo, FileKind, Item, JobSettings, Moment, NewSession,
        Problem, ProjectSettings, QueueInfo, QueuedFile, QueuedMessage, Reply, Request, RunInfo,
        RunState, SessionInfo, SessionState, Status, TakenBack, ToolState, ToolStep,
    },
    id::Id,
    permission::offered,
};
use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
    future::{BoxFuture, FutureExt, pending},
    stream::{self, BoxStream},
};
use gpui_kit::{BackgroundExecutor, Task};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

pub use fixtures::{AGENTS, DRAWN_DRAFT, at, now, settings};
pub use jobs::Ask;

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub entries: Option<usize>,
    pub writing: bool,
}

/// What the example Mac has when the window opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Start {
    #[default]
    Drawn,
    NoProjects,
    NotRunning,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    Refuse,
    NoAnswer,
    LostAnswer,
}

/// How the way to an example machine works.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Line {
    Up,
    Down,
    /// Requests arrive, but no answer and no news comes back.
    Silent,
}

/// How long an agent needs to name its models.
pub const VISIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug)]
pub enum Scene {
    Login,
    SignIn,
    Translate,
    Styles,
    Pdf,
    Faster,
}

pub fn key(scene: Scene) -> Key {
    let (machine, number) = match scene {
        Scene::Login => ("vps", 1),
        Scene::SignIn => ("vps", 90),
        Scene::Translate => ("vps", 2),
        Scene::Styles => ("mac", 3),
        Scene::Pdf => ("vps", 4),
        Scene::Faster => ("vps", 5),
    };
    Key {
        machine: MachineId(machine.into()),
        id: id(number),
    }
}

/// The jobs of the drawing, in the order of their next time.
#[derive(Clone, Copy, Debug)]
pub enum Planned {
    Links,
    Packages,
    Invoices,
    Summary,
    Tests,
}

pub fn job(planned: Planned) -> Key {
    let (machine, number) = match planned {
        Planned::Links => ("vps", 101),
        Planned::Packages => ("vps", 102),
        Planned::Invoices => ("vps", 103),
        Planned::Summary => ("mac", 104),
        Planned::Tests => ("vps", 105),
    };
    Key {
        machine: MachineId(machine.into()),
        id: id(number),
    }
}

/// A run of a drawn job. 0 is the newest one.
pub fn run(planned: Planned, back: u32) -> Key {
    let job = job(planned);
    let first = match planned {
        Planned::Links => 110,
        Planned::Packages => 120,
        Planned::Invoices => 130,
        Planned::Summary => 140,
        Planned::Tests => 150,
    };
    Key {
        machine: job.machine,
        id: id(first + back),
    }
}

fn id(number: u32) -> Id {
    Id::try_from(format!("{number:016}")).expect("a fixture id")
}

/// The example machines share the app's clock. Tests drive them explicitly.
pub struct Example {
    machines: [Arc<ExampleDaemon>; 2],
    start: Start,
}

impl Example {
    pub fn new(clock: Clock, options: Options) -> Self {
        Self::at_start(clock, options, Start::Drawn)
    }

    /// Starts with the full example or with only the Mac.
    pub fn at_start(clock: Clock, options: Options, start: Start) -> Self {
        let mac = ExampleDaemon::new(clock.clone(), true, options);
        {
            let mut state = mac.state.lock().expect("example state");
            match start {
                Start::Drawn => {}
                Start::NoProjects => {
                    state.projects.clear();
                    state.sessions.clear();
                    state.jobs.clear();
                }
                Start::NotRunning => state.line = Line::Down,
            }
        }
        Self {
            machines: [
                Arc::new(ExampleDaemon::new(clock, false, options)),
                Arc::new(mac),
            ],
            start,
        }
    }

    /// Lists the user messages on both machines for tests.
    pub fn user_messages(&self) -> BTreeMap<Key, Vec<String>> {
        self.connections()
            .into_iter()
            .flat_map(|(id, _, _)| {
                let machine = self.machine(&id).expect("example machine");
                let state = machine.state.lock().expect("example state");
                state
                    .sessions
                    .iter()
                    .map(|(session, story)| {
                        let key = Key {
                            machine: id.clone(),
                            id: session.clone(),
                        };
                        let texts = story
                            .entries
                            .iter()
                            .filter_map(|entry| match &entry.item {
                                Item::User { text, .. } => Some(text.clone()),
                                _ => None,
                            })
                            .collect();
                        (key, texts)
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    pub fn connections(&self) -> Vec<Connection> {
        self.machines
            .iter()
            .zip([("vps", "VPS"), ("mac", "Mac")])
            .skip(usize::from(self.start != Start::Drawn))
            .map(|(daemon, (id, name))| {
                (
                    MachineId(id.into()),
                    name.into(),
                    Arc::clone(daemon) as Arc<dyn Daemon>,
                )
            })
            .collect()
    }

    pub fn machine(&self, id: &MachineId) -> Option<&Arc<ExampleDaemon>> {
        match id.0.as_str() {
            "vps" if self.start == Start::Drawn => Some(&self.machines[0]),
            "mac" => Some(&self.machines[1]),
            _ => None,
        }
    }

    /// Lets work due at the current clock time proceed.
    pub fn advance(&self) {
        for machine in &self.machines {
            machine.advance();
        }
    }

    pub fn drive(&self, executor: &BackgroundExecutor) -> Vec<Task<()>> {
        self.machines
            .iter()
            .filter_map(|machine| machine.drive(executor))
            .collect()
    }
}

type Subscriber<T> = mpsc::UnboundedSender<Result<T>>;

pub struct ExampleDaemon {
    clock: Clock,
    state: Arc<Mutex<Machine>>,
}

struct Machine {
    projects: Vec<ProjectSettings>,
    sessions: BTreeMap<Id, Story>,
    jobs: Vec<jobs::ExampleJob>,
    removed_jobs: BTreeSet<Id>,
    plans: jobs::Plans,
    watchers: Vec<Subscriber<News>>,
    changed: Option<mpsc::UnboundedSender<()>>,
    messages: BTreeMap<Id, Said>,
    files: BTreeMap<Id, FileInfo>,
    taken: BTreeMap<Id, TakenBack>,
    next_say: Option<Fault>,
    next_take: Option<Fault>,
    next_queue: Option<Result<QueueInfo>>,
    queue_page: usize,
    queue_reads: usize,
    next_review: Option<Result<Vec<FileDiff>>>,
    next_start: Option<Fault>,
    next_rename: Option<Fault>,
    agent_copy_stays: bool,
    next_stop: Option<Fault>,
    line: Line,
    settings_delay: Duration,
    settings_problems: BTreeMap<String, Problem>,
    /// Agents that are asked for their models, and when they answer.
    visits: Vec<(Moment, String, oneshot::Sender<Reply>)>,
}

/// What the session got under a message id, for a request that comes twice.
#[derive(Clone, PartialEq, Eq)]
struct Said {
    session: Id,
    text: String,
    files: Vec<Id>,
}

struct Story {
    session: Session,
    entries: Vec<Entry>,
    watchers: Vec<Subscriber<Entry>>,
    /// A message that the agent did not get.
    waiting: Option<String>,
    queue: Vec<QueuedMessage>,
    /// When the agent was stopped. A second stop leaves the queue for a moment.
    stopped: Option<Moment>,
    questions: BTreeMap<u64, Vec<essorun_core::api::AnswerChoice>>,
    unmerged: bool,
    goes_on_after_a_denial: bool,
    /// How long the agent needs to stop, in milliseconds.
    stops_in: i64,
    progress: Option<Progress>,
    run: Option<jobs::RunStory>,
}

#[derive(Clone, Copy)]
struct Progress {
    due: Moment,
    stage: u8,
    writing: bool,
    tool: u64,
    permission: Option<bool>,
}

/// The stage in which an agent works on after a denial.
const ANOTHER_WAY: u8 = 10;
/// The stage in which an agent was told to stop.
const STOPPED: u8 = 11;
/// The stage in which the check of a run is done.
const CHECKED: u8 = 12;

const MOST_QUEUED: usize = 50;
const QUEUE_CANCEL_GRACE: i64 = 2_000;

/// The words of the daemon about a message that the agent did not get.
fn still_waits(message: &str) -> String {
    format!(
        " The message \"{message}\" was not sent and still waits. It goes to the agent before your \
         next one. Continue to send it now, or cancel to drop it."
    )
}

fn step_id(entry: u64) -> String {
    format!("step-{entry}")
}

impl Story {
    fn new(info: SessionInfo, changed_files: Option<u32>) -> Self {
        Self {
            session: Session {
                mode: fixtures::start_mode(&info.agent),
                info,
                changed_files,
            },
            entries: Vec::new(),
            watchers: Vec::new(),
            waiting: None,
            queue: Vec::new(),
            stopped: None,
            questions: BTreeMap::new(),
            unmerged: false,
            goes_on_after_a_denial: false,
            stops_in: 0,
            progress: None,
            run: None,
        }
    }

    fn emit(&mut self, at: Moment, item: Item) {
        let number = self.session.info.newest + 1;
        match &item {
            Item::Question { choices, .. } => {
                self.questions.insert(number, choices.clone());
            }
            Item::Answered { question, .. } => {
                self.questions.remove(question);
            }
            Item::State { state, .. } => {
                self.session.info.state = *state;
                self.session.info.changed = at;
            }
            _ => {}
        }
        let entry = Entry { number, at, item };
        self.session.info.newest = number;
        self.watchers
            .retain(|watcher| watcher.unbounded_send(Ok(entry.clone())).is_ok());
        self.entries.push(entry);
    }

    fn state(&mut self, at: Moment, state: SessionState, reason: Option<&str>) {
        self.emit(
            at,
            Item::State {
                state,
                reason: reason.map(str::to_owned),
            },
        );
    }

    fn stopped(&mut self, at: Moment) {
        for question in self.questions.keys().copied().collect::<Vec<_>>() {
            self.emit(
                at,
                Item::Answered {
                    question,
                    choice: None,
                },
            );
        }
        self.progress = None;
        self.stopped = Some(at);
        self.pause_queue(true);
        let waits = self.waiting.as_deref().map(still_waits);
        let run = self.stop_run(at);
        let waits = waits.or(run).unwrap_or_default();
        let reason = format!("You stopped the agent.{waits}");
        self.state(at, SessionState::Ready, Some(&reason));
    }

    fn schedule(&mut self, now: Moment, stage: u8) {
        self.progress = Some(Progress {
            due: Moment(now.0 + 500),
            stage,
            writing: false,
            tool: self.session.info.newest + 1,
            permission: None,
        });
    }

    /// Every change of the queue has a new version.
    fn queue_changed(&mut self) {
        let queue = &mut self.session.info.queue;
        queue.waiting = self.queue.len() as u32;
        queue.version += 1;
    }

    fn pause_queue(&mut self, paused: bool) {
        if self.session.info.queue.paused != paused {
            self.session.info.queue.paused = paused;
            self.queue_changed();
        }
    }

    fn busy(&self) -> bool {
        matches!(
            self.session.info.state,
            SessionState::Working
                | SessionState::Preparing
                | SessionState::NeedsYou
                | SessionState::Waiting
        )
    }

    /// Takes the oldest queued message for sending, unless the queue is paused.
    fn send_queued(&mut self, at: Moment) -> bool {
        if self.session.info.queue.paused || self.queue.is_empty() {
            return false;
        }
        let message = self.queue.remove(0);
        self.queue_changed();
        self.session.info.archived = false;
        self.emit(
            at,
            Item::User {
                text: message.text,
                files: message.files.into_iter().map(|file| file.info).collect(),
            },
        );
        self.state(at, SessionState::Working, None);
        self.schedule(at, 1);
        true
    }

    fn send_waiting(&mut self, at: Moment, message: &str) {
        self.emit(
            at,
            Item::Notice {
                text: format!("Now the message \"{message}\" is sent."),
            },
        );
        self.schedule(at, 1);
    }

    fn step(&mut self, progress: Progress) -> bool {
        let at = progress.due;
        let mut next = Progress {
            due: Moment(at.0 + 600),
            stage: progress.stage + 1,
            ..progress
        };
        let news = match progress.stage {
            _ if progress.writing => {
                self.emit(
                    at,
                    Item::Text {
                        text: "The agent is still working.\n\n".into(),
                    },
                );
                next = Progress {
                    due: Moment(at.0 + 33),
                    ..progress
                };
                false
            }
            0 => {
                self.state(at, SessionState::Working, None);
                true
            }
            1 => {
                self.emit(
                    at,
                    Item::Tool(ToolStep {
                        id: step_id(progress.tool),
                        title: Some("Read the project".into()),
                        kind: Some("read".into()),
                        files: vec!["README.md".into()],
                        state: Some(ToolState::Running),
                        ..ToolStep::default()
                    }),
                );
                false
            }
            2 => {
                self.emit(
                    at,
                    Item::Tool(ToolStep {
                        id: step_id(progress.tool),
                        state: Some(if progress.permission == Some(false) {
                            ToolState::Failed
                        } else {
                            ToolState::Done
                        }),
                        ..ToolStep::default()
                    }),
                );
                self.emit(
                    at,
                    Item::Text {
                        text: match progress.permission {
                            Some(true) => "I carried on with the approved step.",
                            Some(false) => "I left that step out.",
                            None => "I checked the project.",
                        }
                        .into(),
                    },
                );
                false
            }
            3 => {
                self.emit(
                    at,
                    Item::Text {
                        text: if progress.permission.is_some() {
                            " The rest of the work is ready."
                        } else {
                            " The tests passed."
                        }
                        .into(),
                    },
                );
                false
            }
            STOPPED => {
                self.stopped(at);
                return true;
            }
            ANOTHER_WAY => {
                self.emit(
                    at,
                    Item::Text {
                        text: "I look for a way without it.\n\n".into(),
                    },
                );
                next = Progress {
                    due: Moment(at.0 + 60_000),
                    stage: 2,
                    ..progress
                };
                false
            }
            _ => {
                if let Some(message) = self.waiting.take() {
                    self.send_waiting(at, &message);
                    return false;
                }
                if self.begin_check(at) {
                    self.progress = Some(Progress {
                        stage: CHECKED,
                        ..next
                    });
                    return true;
                }
                if self.send_queued(at) {
                    return true;
                }
                match self.run.as_ref().and_then(|run| run.end.as_ref()) {
                    Some((RunState::Failed, reason, when)) if *when == at => {
                        let reason = reason.clone().unwrap_or_default();
                        let again = self.session.info.id.short();
                        let text = format!("{reason} Try it again with: essorun job retry {again}");
                        self.state(at, SessionState::Failed, Some(&text));
                    }
                    _ => self.state(at, SessionState::Ready, None),
                }
                self.progress = None;
                return true;
            }
        };
        self.progress = Some(next);
        news
    }
}

impl ExampleDaemon {
    fn new(clock: Clock, mac: bool, options: Options) -> Self {
        let mut machine = fixtures::machine(mac, options);
        if let Some(shop) = machine.projects.iter_mut().find(|one| one.name == "shop") {
            shop.folder = if mac {
                "~/Code/shop"
            } else {
                "~/projects/shop"
            }
            .into();
            shop.copy = if mac {
                vec![".env".into(), ".env.test".into()]
            } else {
                vec![".env".into()]
            };
            shop.setup = Some("npm install".into());
        }
        Self {
            clock,
            state: Arc::new(Mutex::new(machine)),
        }
    }

    /// Override the next snapshot, for example when a file changes during review.
    pub fn next_review(&self, result: Result<Vec<FileDiff>>) {
        self.state.lock().expect("example state").next_review = Some(result);
    }

    pub fn fail_next_message(&self, fault: Fault) {
        self.state.lock().expect("example state").next_say = Some(fault);
    }

    pub fn fail_next_take_back(&self, fault: Fault) {
        self.state.lock().expect("example state").next_take = Some(fault);
    }

    /// Answers the next question about a queue with this.
    pub fn next_queue(&self, result: Result<QueueInfo>) {
        self.state.lock().expect("example state").next_queue = Some(result);
    }

    /// Lists only so many messages at once.
    pub fn set_queue_page(&self, size: usize) {
        self.state.lock().expect("example state").queue_page = size;
    }

    /// How often a queue was asked for.
    pub fn queue_reads(&self) -> usize {
        self.state.lock().expect("example state").queue_reads
    }

    /// What the machine has in a queue.
    pub fn queue(&self, session: &Id) -> Vec<QueuedMessage> {
        let machine = self.state.lock().expect("example state");
        machine
            .sessions
            .get(session)
            .expect("a session")
            .queue
            .clone()
    }

    /// Queues messages from another device, here with the names of their files.
    pub fn queue_messages(&self, session: &Id, messages: &[(&str, &[&str])]) {
        let now = self.clock.now();
        let mut machine = self.state.lock().expect("example state");
        for (text, names) in messages {
            let files: Vec<_> = names
                .iter()
                .map(|name| {
                    let id = Id::random();
                    let info = FileInfo {
                        name: (*name).into(),
                        kind: FileKind::File,
                        size: 240_000,
                    };
                    machine.files.insert(id.clone(), info);
                    id
                })
                .collect();
            let said = Said {
                session: session.clone(),
                text: (*text).into(),
                files,
            };
            let _ = machine.say(Id::random(), said, true, now);
        }
    }

    /// The answers to old requests are kept for only one day.
    pub fn forget_taken(&self) {
        let mut machine = self.state.lock().expect("example state");
        let gone = std::mem::take(&mut machine.taken);
        for taken in gone.into_values() {
            machine.messages.remove(&taken.message);
        }
    }

    /// Takes a message away, as another device or the agent does.
    pub fn take_queued(&self, session: &Id, sent: bool) {
        let now = self.clock.now();
        let mut machine = self.state.lock().expect("example state");
        let story = machine.sessions.get_mut(session).expect("a session");
        let message = story.queue.remove(0);
        story.queue_changed();
        if sent {
            let files = message.files.into_iter().map(|file| file.info).collect();
            let text = message.text;
            story.emit(now, Item::User { text, files });
        } else {
            machine.messages.remove(&message.id);
        }
    }

    /// Ends the work well. The next message of an open queue is sent.
    pub fn finish_work(&self, session: &Id) {
        let now = self.clock.now();
        let mut machine = self.state.lock().expect("example state");
        let story = machine.sessions.get_mut(session).expect("a session");
        story.step(Progress {
            due: now,
            stage: 4,
            writing: false,
            tool: 0,
            permission: None,
        });
        let row = story.session.clone();
        machine.news(News::Session(row));
        machine.follow_run(session);
        machine.wake();
    }

    /// Ends the work with an error, which pauses the queue.
    pub fn fail_work(&self, session: &Id) {
        let now = self.clock.now();
        let mut machine = self.state.lock().expect("example state");
        let story = machine.sessions.get_mut(session).expect("a session");
        story.progress = None;
        story.pause_queue(true);
        story.state(now, SessionState::Failed, Some("The agent ended."));
        if let Some(run) = story.run.as_mut().filter(|run| run.end.is_none()) {
            run.end = Some((RunState::Failed, Some("The agent ended.".into()), now));
        }
        let row = story.session.clone();
        machine.news(News::Session(row));
        machine.follow_run(session);
    }

    /// Lets the next request of this kind fail.
    pub fn fail_next_job(&self, ask: Ask, fault: Fault) {
        self.state
            .lock()
            .expect("example state")
            .plans
            .fail(ask, fault);
    }

    /// How often the app asked for this.
    pub fn asked(&self, ask: Ask) -> usize {
        self.state.lock().expect("example state").plans.asked(ask)
    }

    /// The check of the next run, or of the next retry, does not pass.
    pub fn fail_next_check(&self) {
        self.state.lock().expect("example state").plans.fail_check();
    }

    /// The next removal of a job stops in the middle, and the job stays paused.
    pub fn fail_next_removal(&self, why: &str) {
        self.state
            .lock()
            .expect("example state")
            .plans
            .fail_removal(why);
    }

    /// Changes a job as another device does. The app gets the news.
    pub fn change_job(&self, job: &Id, change: impl FnOnce(&mut JobSettings)) {
        let mut machine = self.state.lock().expect("example state");
        let known = machine.job_mut(job).expect("a job");
        let schedule = known.job.schedule.clone();
        change(&mut known.job);
        if known.job.schedule != schedule && !known.paused {
            known.next = known.job.schedule.next_after(self.clock.now());
        }
        machine.job_news(job);
    }

    /// Adds older runs that the user has seen. The app gets no news about them.
    pub fn add_old_runs(&self, job: &Id, count: u32) {
        let mut machine = self.state.lock().expect("example state");
        let job = machine.job_mut(job).expect("a job");
        let last = job.runs.last().expect("a run").clone();
        for number in 1..=count {
            let day = i64::from(number) * crate::clock::DAY;
            let ended = last.ended.map(|end| Moment(end.0 - day));
            let run = RunInfo {
                id: id(5000 + number),
                planned: last.planned.map(|at| Moment(at.0 - day)),
                created: Moment(last.created.0 - day),
                ended,
                session: None,
                ..last.clone()
            };
            job.seen.extend(ended.map(|ended| (run.id.clone(), ended)));
            job.runs.push(run);
        }
    }

    pub fn fail_next_start(&self, fault: Fault) {
        self.state.lock().expect("example state").next_start = Some(fault);
    }

    pub fn fail_next_stop(&self, fault: Fault) {
        self.state.lock().expect("example state").next_stop = Some(fault);
    }

    /// Lets an agent take its time to stop.
    pub fn stop_slowly(&self, session: &Id, time: Duration) {
        self.story(session, |story| story.stops_in = time.as_millis() as i64);
    }

    /// Leaves a message that the agent did not get.
    pub fn leave_waiting(&self, session: &Id, message: &str) {
        self.story(session, |story| story.waiting = Some(message.into()));
    }

    /// Adds the failed session from the sign-in drawing to this machine.
    pub fn show_sign_in_problem(&self) {
        let mut machine = self.state.lock().expect("example state");
        let story = fixtures::sign_in_problem();
        let row = story.session.clone();
        machine.sessions.insert(row.info.id.clone(), story);
        machine.news(News::Session(row));
    }

    fn story(&self, session: &Id, change: impl FnOnce(&mut Story)) {
        let mut machine = self.state.lock().expect("example state");
        change(machine.sessions.get_mut(session).expect("a session"));
    }

    /// Cuts the connection or brings it back. A new connection starts with a snapshot.
    pub fn set_line(&self, line: Line) {
        let mut machine = self.state.lock().expect("example state");
        machine.line = line;
        let news = match line {
            Line::Up => Ok(News::Snapshot(machine.snapshot())),
            Line::Down => Err(Failure::Offline),
            Line::Silent => return,
        };
        if line == Line::Down {
            machine.visits.clear();
            for story in machine.sessions.values_mut() {
                for watcher in story.watchers.drain(..) {
                    let _ = watcher.unbounded_send(Err(Failure::Offline));
                }
            }
        }
        machine
            .watchers
            .retain(|watcher| watcher.unbounded_send(news.clone()).is_ok());
    }

    /// Starts the agent for a moment, as the real daemon does.
    fn visit(&self, agent: String) -> BoxFuture<'static, Result<Reply>> {
        let (send, receive) = oneshot::channel();
        let mut machine = self.state.lock().expect("example state");
        let due = Moment(self.clock.now().0 + machine.settings_delay.as_millis() as i64);
        machine.visits.push((due, agent, send));
        machine.wake();
        async move { receive.await.map_err(|_| Failure::NoAnswer) }.boxed()
    }

    /// Makes settings take as long as they can on a real machine.
    pub fn delay_settings(&self) {
        self.state.lock().expect("example state").settings_delay = Duration::from_secs(60);
    }

    /// Changes what the agent reports when asked for its settings.
    pub fn set_settings_problem(&self, agent: &str, problem: Option<Problem>) {
        let mut machine = self.state.lock().expect("example state");
        if let Some(problem) = problem {
            machine.settings_problems.insert(agent.into(), problem);
        } else {
            machine.settings_problems.remove(agent);
        }
    }

    /// Simulates a failure of the next rename.
    pub fn fail_next_rename(&self, fault: Fault) {
        self.state.lock().expect("example state").next_rename = Some(fault);
    }

    /// Makes the agent keep its own copies of deleted conversations.
    pub fn keep_agent_copies(&self) {
        self.state.lock().expect("example state").agent_copy_stays = true;
    }

    /// Sends news to the app without changing the example.
    pub fn tell(&self, news: Result<News>) {
        self.state
            .lock()
            .expect("example state")
            .watchers
            .retain(|watcher| watcher.unbounded_send(news.clone()).is_ok());
    }

    /// Ends all streams, as a lost connection does.
    pub fn disconnect(&self) {
        let mut machine = self.state.lock().expect("example state");
        machine.watchers.clear();
        for story in machine.sessions.values_mut() {
            story.watchers.clear();
        }
    }

    /// Adds an entry that no story of the example has.
    pub fn add_entry(&self, session: &Id, item: Item) {
        let mut machine = self.state.lock().expect("example state");
        let Some(story) = machine.sessions.get_mut(session) else {
            return;
        };
        story.emit(self.clock.now(), item);
        let row = story.session.clone();
        machine.news(News::Session(row));
    }

    /// Adds recent sessions to check a long list without running agents.
    pub fn add_list_sessions(&self, count: u32) {
        let mut machine = self.state.lock().expect("example state");
        let Some(template) = machine.sessions.get(&id(6)) else {
            return;
        };
        let template = template.session.info.clone();
        for number in 0..count {
            let id = id(1000 + number);
            let info = SessionInfo {
                queue: Default::default(),
                id: id.clone(),
                title: format!("Example session {}", number + 1),
                newest: 0,
                ..template.clone()
            };
            machine.sessions.insert(id, Story::new(info, None));
        }
        let snapshot = machine.snapshot();
        machine.news(News::Snapshot(snapshot));
    }

    pub fn advance(&self) {
        self.state
            .lock()
            .expect("example state")
            .advance(self.clock.now());
    }

    fn drive(&self, executor: &BackgroundExecutor) -> Option<Task<()>> {
        if self.clock.is_manual() {
            return None;
        }
        let clock = self.clock.clone();
        let state = self.state.clone();
        let (send, mut receive) = mpsc::unbounded();
        state.lock().expect("example state").changed = Some(send);
        let timers = executor.clone();
        Some(executor.spawn(async move {
            loop {
                let next = state.lock().expect("example state").advance(clock.now());
                if let Some(next) = next {
                    let delay =
                        Duration::from_millis(next.0.saturating_sub(clock.now().0).max(1) as u64);
                    let timer = timers.timer(delay).fuse();
                    let changed = receive.next().fuse();
                    futures::pin_mut!(timer, changed);
                    futures::select! {
                        () = timer => {},
                        message = changed => if message.is_none() { break; },
                    }
                } else if receive.next().await.is_none() {
                    break;
                }
            }
        }))
    }
}

impl Daemon for ExampleDaemon {
    fn request(&self, request: Request) -> BoxFuture<'static, Result<Reply>> {
        let line = self.state.lock().expect("example state").line;
        if line == Line::Down {
            return async { Err(Failure::Offline) }.boxed();
        }
        let reply = match request {
            Request::AgentSettings { agent } => self.visit(agent),
            request => {
                let mut machine = self.state.lock().expect("example state");
                let reply = machine.request(request, self.clock.now());
                async move { reply }.boxed()
            }
        };
        if line == Line::Silent {
            return pending().boxed();
        }
        reply
    }

    fn watch(&self) -> BoxStream<'static, Result<News>> {
        let (send, receive) = mpsc::unbounded();
        let mut machine = self.state.lock().expect("example state");
        let _ = match machine.line {
            Line::Up => send.unbounded_send(Ok(News::Snapshot(machine.snapshot()))),
            Line::Down | Line::Silent => send.unbounded_send(Err(Failure::Offline)),
        };
        machine.watchers.push(send);
        receive.boxed()
    }

    fn request_timeout(&self, request: &Request) -> Option<Duration> {
        Some(Duration::from_secs(match request {
            Request::Start(_)
            | Request::Say { .. }
            | Request::Answer { .. }
            | Request::TakeBack { .. } => 2,
            Request::AgentSettings { .. }
            | Request::Cancel { .. }
            | Request::Continue { .. }
            | Request::Archive { .. }
            | Request::Delete { .. }
            | Request::DeleteReviewed(_) => 180,
            _ => 10,
        }))
    }

    fn follow(&self, session: Id, after: u64) -> BoxStream<'static, Result<Vec<Entry>>> {
        let mut machine = self.state.lock().expect("example state");
        if machine.line != Line::Up {
            return stream::iter([Err(Failure::Offline)]).boxed();
        }
        let Some(story) = machine.sessions.get_mut(&session) else {
            return stream::iter([Err(Failure::Refused(missing("session", session)))]).boxed();
        };
        let start = usize::try_from(after)
            .unwrap_or(usize::MAX)
            .min(story.entries.len());
        let initial: Vec<_> = story.entries[start..]
            .chunks(128)
            .map(<[Entry]>::to_vec)
            .collect();
        let (send, receive) = mpsc::unbounded();
        story.watchers.push(send);
        stream::iter(initial.into_iter().map(Ok))
            .chain(receive.map(|entry| entry.map(|entry| vec![entry])))
            .boxed()
    }

    fn see_run(&self, run: Id, ended: Moment) -> BoxFuture<'static, Result<Reply>> {
        let state = self.state.clone();
        connected(state, move |machine| machine.see_run(&run, ended))
    }
}

/// Runs an operation on the example machine through its current connection.
fn connected(
    state: Arc<Mutex<Machine>>,
    run: impl FnOnce(&mut Machine) -> Result<Reply> + Send + 'static,
) -> BoxFuture<'static, Result<Reply>> {
    async move {
        let (line, reply) = {
            let mut machine = state.lock().expect("example state");
            let line = machine.line;
            if line == Line::Down {
                return Err(Failure::Offline);
            }
            (line, run(&mut machine))
        };
        match line {
            Line::Silent => pending().await,
            _ => reply,
        }
    }
    .boxed()
}

const MODE: &str = "mode";
const MODE_IS_FIXED: &str = "the mode of an agent belongs to its limits and cannot be changed";
const UNMERGED_WORK: &str = "3 commits and 2 changed files";

fn missing(what: &str, name: impl ToString) -> Problem {
    Problem::NotFound {
        what: what.into(),
        name: name.to_string(),
    }
}

impl Machine {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            status: Status {
                version: "Example".into(),
                agents: AGENTS
                    .iter()
                    .map(|(id, name)| AgentStatus {
                        permissions: offered(id).to_vec(),
                        id: (*id).into(),
                        name: (*name).into(),
                        problem: None,
                    })
                    .collect(),
                sessions_working: self
                    .sessions
                    .values()
                    .filter(|story| story.session.info.state == SessionState::Working)
                    .count() as u32,
                sessions_open: self
                    .sessions
                    .values()
                    .filter(|story| !story.session.info.archived)
                    .count() as u32,
                warnings: Vec::new(),
                server: None,
            },
            modes: AGENTS
                .iter()
                .filter_map(|(id, _)| Some(((*id).into(), fixtures::start_mode(id)?)))
                .collect(),
            projects: self.projects.clone(),
            sessions: self
                .sessions
                .values()
                .map(|story| story.session.clone())
                .collect(),
            jobs: self.jobs.iter().map(jobs::ExampleJob::news).collect(),
        }
    }

    fn news(&mut self, event: News) {
        if self.line != Line::Up {
            return;
        }
        self.watchers
            .retain(|watcher| watcher.unbounded_send(Ok(event.clone())).is_ok());
    }

    fn wake(&self) {
        if let Some(changed) = &self.changed {
            let _ = changed.unbounded_send(());
        }
    }

    fn advance(&mut self, now: Moment) -> Option<Moment> {
        let mut changed = Vec::new();
        for story in self.sessions.values_mut() {
            while let Some(progress) = story.progress.filter(|progress| progress.due <= now) {
                if story.step(progress) {
                    changed.push(story.session.clone());
                }
            }
        }
        for row in changed {
            let id = row.info.id.clone();
            self.news(News::Session(row));
            self.follow_run(&id);
        }
        for (_, agent, send) in self.visits.extract_if(.., |(due, ..)| *due <= now) {
            let known = AGENTS.iter().any(|(id, _)| *id == agent);
            let _ = send.send(if let Some(problem) = self.settings_problems.get(&agent) {
                Reply::Problem(problem.clone())
            } else if known {
                Reply::Settings(fixtures::start_settings(&agent))
            } else {
                Reply::Problem(missing("agent", agent))
            });
        }
        self.sessions
            .values()
            .filter_map(|story| story.progress.map(|progress| progress.due))
            .chain(self.visits.iter().map(|(due, ..)| *due))
            .min()
    }

    fn request(&mut self, request: Request, now: Moment) -> Result<Reply> {
        if let Some(ask) = Ask::of(&request) {
            return self.job_request(ask, request, now);
        }
        let reply = match request {
            Request::Status => Reply::Status(self.snapshot().status),
            Request::Projects => Reply::Projects(self.projects.clone()),
            Request::Sessions { archived } => Reply::Sessions(
                self.sessions
                    .values()
                    .filter(|story| story.session.info.archived == archived)
                    .map(|story| story.session.info.clone())
                    .collect(),
            ),
            Request::Jobs => Reply::Jobs(self.jobs.iter().map(|job| job.news().info).collect()),
            Request::ChangedFiles { session } => {
                if !self.sessions.contains_key(&session) {
                    return Ok(Reply::Problem(missing("session", session)));
                }
                if let Some(result) = self.next_review.take() {
                    return result.map(Reply::ChangedFiles);
                }
                Reply::ChangedFiles(if session == key(Scene::Login).id {
                    fixtures::changed_files()
                } else {
                    Vec::new()
                })
            }
            Request::Read {
                session,
                after,
                most,
            } => {
                let Some(story) = self.sessions.get(&session) else {
                    return Ok(Reply::Problem(missing("session", session)));
                };
                Reply::History {
                    session: story.session.info.clone(),
                    entries: story
                        .entries
                        .iter()
                        .skip(usize::try_from(after).unwrap_or(usize::MAX))
                        .take(most as usize)
                        .cloned()
                        .collect(),
                }
            }
            Request::Start(request) => return self.start(request, now),
            Request::Say {
                id,
                session,
                text,
                files,
                queue,
            } => {
                let said = Said {
                    session,
                    text,
                    files,
                };
                return self.say(id, said, queue, now);
            }
            Request::Queue { session, after } => return self.queue(session, after.as_ref()),
            Request::TakeBack {
                id,
                session,
                message,
            } => return self.take_back(id, session, message),
            Request::Answer {
                session,
                question,
                choice,
            } => self.change(session, |story| {
                let Some(choices) = story.questions.get(&question) else {
                    return Err(Problem::QuestionGone);
                };
                let Some(answer) = choices.iter().find(|option| option.id == choice) else {
                    return Err(missing("choice", choice));
                };
                let allowed = answer.allows;
                story.emit(
                    now,
                    Item::Answered {
                        question,
                        choice: Some(choice),
                    },
                );
                if story.questions.is_empty() {
                    story.state(now, SessionState::Working, None);
                    let another_way = !allowed && story.goes_on_after_a_denial;
                    story.schedule(now, if another_way { ANOTHER_WAY } else { 2 });
                    if let Some(progress) = &mut story.progress {
                        progress.permission = Some(allowed);
                        progress.tool = question - 1;
                    }
                }
                Ok(())
            }),
            Request::Cancel { session } => {
                let fault = self.next_stop.take();
                if let Some(result) = refuse(fault) {
                    return result;
                }
                let reply = self.cancel(session, now);
                if fault == Some(Fault::LostAnswer) {
                    return Err(Failure::NoAnswer);
                }
                reply
            }
            Request::Continue { session } => self.change(session, |story| {
                if story.busy() {
                    story.pause_queue(false);
                    return Ok(());
                }
                if story.waiting.is_none() && story.queue.is_empty() {
                    if story.continue_run(now) {
                        return Ok(());
                    }
                    return Err(Problem::other("no message waits in this session"));
                }
                story.pause_queue(false);
                let Some(message) = story.waiting.take() else {
                    story.send_queued(now);
                    return Ok(());
                };
                story.session.info.archived = false;
                story.state(now, SessionState::Working, None);
                story.send_waiting(now, &message);
                Ok(())
            }),
            Request::Set {
                session,
                setting,
                value,
            } => self.change(session, |story| {
                if setting == MODE {
                    return Err(Problem::other(MODE_IS_FIXED));
                }
                let offered = settings(&story.session.info.agent).into_iter().any(|one| {
                    one.id == setting && one.choices.iter().any(|choice| choice.id == value)
                });
                if !offered {
                    return Err(missing("setting", setting));
                }
                story.session.info.settings.insert(setting, value);
                Ok(())
            }),
            Request::Rename { session, title } => {
                if let Some(reply) = refuse(self.next_rename.take()) {
                    return reply;
                }
                let title_trimmed = title.trim();
                let invalid = if title
                    .chars()
                    .any(|letter| letter.is_control() || matches!(letter, '\u{2028}' | '\u{2029}'))
                {
                    Some("the name must be one line without control characters")
                } else if title_trimmed.is_empty() {
                    Some("the name is empty")
                } else if title_trimmed.chars().count() > 81 {
                    Some("the name is too long")
                } else {
                    None
                };
                if let Some(reason) = invalid {
                    return Ok(Reply::Problem(Problem::other(reason)));
                }
                let Some(story) = self.sessions.get_mut(&session) else {
                    return Ok(Reply::Problem(missing("session", session)));
                };
                story.session.info.title = title_trimmed.into();
                let row = story.session.clone();
                self.news(News::Session(row.clone()));
                Reply::Session(row.info)
            }
            Request::DeleteReviewed(review) => {
                let changed =
                    || Problem::other("The session changed. Open Delete again to review it.");
                let refusal = match self.sessions.get(&review.session) {
                    None => Some(missing("session", &review.session)),
                    Some(story) if !review.matches(&story.session.info) => Some(changed()),
                    Some(story)
                        if matches!(
                            story.session.info.state,
                            SessionState::Working
                                | SessionState::Preparing
                                | SessionState::NeedsYou
                        ) =>
                    {
                        Some(Problem::Busy)
                    }
                    Some(story) => match (story.unmerged, review.unmerged.as_deref()) {
                        (false, None) | (true, Some(UNMERGED_WORK)) => None,
                        (true, None) => Some(Problem::UnmergedWork {
                            what: UNMERGED_WORK.into(),
                        }),
                        _ => Some(changed()),
                    },
                };
                if let Some(problem) = refusal {
                    return Ok(Reply::Problem(problem));
                }
                return self.request(
                    Request::Delete {
                        session: review.session,
                        anyway: review.unmerged.is_some(),
                    },
                    now,
                );
            }
            Request::Archive { session } => self.change(session, |story| {
                if matches!(
                    story.session.info.state,
                    SessionState::Working | SessionState::Preparing | SessionState::NeedsYou
                ) {
                    return Err(Problem::Busy);
                }
                story.session.info.archived = true;
                Ok(())
            }),
            Request::Unarchive { session } => self.change(session, |story| {
                story.session.info.archived = false;
                Ok(())
            }),
            Request::Delete { session, anyway } => {
                if self
                    .sessions
                    .get(&session)
                    .is_some_and(|story| story.unmerged)
                    && !anyway
                {
                    Reply::Problem(Problem::UnmergedWork {
                        what: UNMERGED_WORK.into(),
                    })
                } else if self.sessions.remove(&session).is_some() {
                    self.messages.retain(|_, said| said.session != session);
                    for run in self.jobs.iter_mut().flat_map(|job| &mut job.runs) {
                        run.session.take_if(|id| *id == session);
                    }
                    self.news(News::SessionDeleted(session));
                    self.wake();
                    if self.agent_copy_stays {
                        Reply::DeletedExceptAgentCopy
                    } else {
                        Reply::Done
                    }
                } else {
                    Reply::Problem(missing("session", session))
                }
            }
            _ => Reply::Problem(Problem::other(
                "This request is unavailable in the example.",
            )),
        };
        Ok(reply)
    }

    fn cancel(&mut self, session: Id, now: Moment) -> Reply {
        self.change(session, |story| {
            if !story.busy() {
                let mut dropped: Vec<_> = story.waiting.take().into_iter().collect();
                let keeps =
                    (story.stopped).is_some_and(|stopped| now.0 - stopped.0 <= QUEUE_CANCEL_GRACE);
                if !keeps && !story.queue.is_empty() {
                    dropped.extend(story.queue.drain(..).map(|message| message.text));
                    story.queue_changed();
                }
                if !dropped.is_empty() {
                    let names: Vec<_> = dropped.iter().map(|one| format!("\"{one}\"")).collect();
                    let words = format!("You dropped what still waited: {}.", names.join(", "));
                    story.state(now, SessionState::Ready, Some(&words));
                }
                return Ok(());
            }
            if story.stops_in == 0 {
                story.stopped(now);
            } else if story.progress.is_none_or(|one| one.stage != STOPPED) {
                story.schedule(now, STOPPED);
                if let Some(progress) = &mut story.progress {
                    progress.due = Moment(now.0 + story.stops_in);
                }
            }
            Ok(())
        })
    }

    fn change(
        &mut self,
        session: Id,
        action: impl FnOnce(&mut Story) -> std::result::Result<(), Problem>,
    ) -> Reply {
        let Some(story) = self.sessions.get_mut(&session) else {
            return Reply::Problem(missing("session", session));
        };
        if let Err(problem) = action(story) {
            return Reply::Problem(problem);
        }
        let row = story.session.clone();
        let id = row.info.id.clone();
        self.news(News::Session(row));
        self.follow_run(&id);
        self.wake();
        Reply::Done
    }

    fn start(&mut self, request: NewSession, now: Moment) -> Result<Reply> {
        let fault = self.next_start.take();
        if let Some(result) = refuse(fault) {
            return result;
        }
        if let Some(story) = self.sessions.get(&request.id) {
            return Ok(Reply::Session(story.session.info.clone()));
        }
        if !self
            .projects
            .iter()
            .any(|project| project.name == request.project)
        {
            return Ok(Reply::Problem(missing("project", request.project)));
        }
        if request.settings.contains_key(MODE) {
            return Ok(Reply::Problem(Problem::other(MODE_IS_FIXED)));
        }
        if !AGENTS.iter().any(|(agent, _)| *agent == request.agent) {
            return Ok(Reply::Problem(missing("agent", request.agent)));
        }
        let title = request.message.lines().next().unwrap_or_default().trim();
        if title.is_empty() {
            return Ok(Reply::Problem(Problem::other("Write a message first.")));
        }
        let mut config: BTreeMap<_, _> = fixtures::start_settings(&request.agent)
            .into_iter()
            .map(|setting| (setting.id, setting.current))
            .collect();
        config.extend(request.settings);
        let mut story = Story::new(
            SessionInfo {
                permission: None,
                queue: Default::default(),
                new_worktree: true,
                id: request.id.clone(),
                project: request.project,
                agent: request.agent,
                title: title.chars().take(100).collect(),
                state: SessionState::Preparing,
                archived: false,
                created: now,
                changed: now,
                branch: format!("example/{}", request.id.short()),
                workspace: Default::default(),
                run: None,
                newest: 0,
                settings: config,
            },
            Some(0),
        );
        story.emit(
            now,
            Item::User {
                files: Vec::new(),
                text: request.message,
            },
        );
        story.state(now, SessionState::Preparing, None);
        story.schedule(now, 0);
        let row = story.session.clone();
        self.sessions.insert(request.id, story);
        self.news(News::Session(row.clone()));
        self.wake();
        if fault == Some(Fault::LostAnswer) {
            Err(Failure::NoAnswer)
        } else {
            Ok(Reply::Session(row.info))
        }
    }

    fn say(&mut self, id: Id, said: Said, queue: bool, now: Moment) -> Result<Reply> {
        let fault = self.next_say.take();
        if let Some(result) = refuse(fault) {
            return result;
        }
        let Some(story) = self.sessions.get_mut(&said.session) else {
            return Ok(Reply::Problem(missing("session", said.session)));
        };
        if let Some(old) = self.messages.get(&id) {
            return Ok(if *old != said {
                Reply::Problem(Problem::other("Another message already has this id."))
            } else if queue && story.queue.iter().any(|one| one.id == id) {
                Reply::Queued {
                    id,
                    paused: story.session.info.queue.paused,
                }
            } else {
                Reply::Done
            });
        }
        let files: Option<Vec<_>> = (said.files.iter())
            .map(|id| Some((id.clone(), self.files.get(id)?.clone())))
            .collect();
        let Some(files) = files else {
            return Ok(Reply::Problem(Problem::other(
                "an attached file is missing or is not complete",
            )));
        };
        if queue && story.queue.len() >= MOST_QUEUED {
            return Ok(Reply::Problem(Problem::QueueFull));
        }
        if !queue && story.busy() {
            return Ok(Reply::Problem(Problem::Busy));
        }
        self.messages.insert(id.clone(), said.clone());
        let mut reply = Reply::Done;
        if queue {
            let files = files.into_iter().map(|(id, info)| QueuedFile { id, info });
            story.queue.push(QueuedMessage {
                id: id.clone(),
                text: said.text,
                files: files.collect(),
                added: now,
            });
            story.queue_changed();
            if story.busy() || !story.send_queued(now) {
                let paused = story.session.info.queue.paused;
                reply = Reply::Queued { id, paused };
            }
        } else {
            let waiting = story.waiting.take();
            if waiting.is_some() {
                story.waiting = Some(said.text.clone());
            }
            if story.queue.is_empty() {
                story.pause_queue(false);
            }
            story.session.info.archived = false;
            story.emit(
                now,
                Item::User {
                    text: said.text,
                    files: files.into_iter().map(|(_, info)| info).collect(),
                },
            );
            story.state(now, SessionState::Working, None);
            if let Some(waiting) = waiting {
                story.send_waiting(now, &waiting);
            } else {
                story.schedule(now, 1);
            }
        }
        let row = story.session.clone();
        self.news(News::Session(row));
        self.wake();
        if fault == Some(Fault::LostAnswer) {
            Err(Failure::NoAnswer)
        } else {
            Ok(reply)
        }
    }

    fn queue(&mut self, session: Id, after: Option<&Id>) -> Result<Reply> {
        self.queue_reads += 1;
        if let Some(result) = self.next_queue.take() {
            return result.map(Reply::Queue);
        }
        let Some(story) = self.sessions.get(&session) else {
            return Ok(Reply::Problem(missing("session", session)));
        };
        let start = after
            .and_then(|after| story.queue.iter().position(|one| one.id == *after))
            .map_or(0, |index| index + 1);
        let end = story.queue.len().min(start + self.queue_page);
        let messages = story.queue[start..end].to_vec();
        Ok(Reply::Queue(QueueInfo {
            session,
            paused: story.session.info.queue.paused,
            version: story.session.info.queue.version,
            next: (end < story.queue.len())
                .then(|| messages.last().map(|one| one.id.clone()))
                .flatten(),
            messages,
        }))
    }

    /// The same request gets the same answer again.
    fn take_back(&mut self, id: Id, session: Id, message: Id) -> Result<Reply> {
        let fault = self.next_take.take();
        if let Some(result) = refuse(fault) {
            return result;
        }
        if let Some(taken) = self.taken.get(&id) {
            return Ok(if taken.message == message {
                Reply::TakenBack(taken.clone())
            } else {
                Reply::Problem(Problem::other("another take-back already used this id"))
            });
        }
        let Some(story) = self.sessions.get_mut(&session) else {
            return Ok(Reply::Problem(Problem::MessageGone));
        };
        let Some(index) = story.queue.iter().position(|one| one.id == message) else {
            let again = self.taken.values().any(|taken| taken.message == message);
            let sent = !again && self.messages.contains_key(&message);
            return Ok(Reply::Problem(if sent {
                Problem::MessageSending
            } else {
                Problem::MessageGone
            }));
        };
        let old = story.queue.remove(index);
        story.queue_changed();
        let row = story.session.clone();
        let taken = TakenBack {
            id: id.clone(),
            session,
            message,
            text: old.text,
            files: old.files,
        };
        self.taken.insert(id, taken.clone());
        self.news(News::Session(row));
        if fault == Some(Fault::LostAnswer) {
            Err(Failure::NoAnswer)
        } else {
            Ok(Reply::TakenBack(taken))
        }
    }
}

fn refuse(fault: Option<Fault>) -> Option<Result<Reply>> {
    match fault {
        Some(Fault::Refuse) => Some(Ok(Reply::Problem(Problem::other(
            "the example machine refused this request",
        )))),
        Some(Fault::NoAnswer) => Some(Err(Failure::NoAnswer)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{memory::Memory, state::Need};

    #[test]
    fn checked_delete_rename_and_seen_respect_a_cut_or_silent_line() {
        let clock = Clock::manual(now(), jiff::tz::TimeZone::UTC);
        let example = Example::new(clock, Options::default());
        let login = key(Scene::Login);
        let session = id(8);
        let daemon = example.machine(&login.machine).unwrap();
        let snapshot = || {
            let Some(Some(Ok(News::Snapshot(snapshot)))) = daemon.watch().next().now_or_never()
            else {
                panic!("a snapshot");
            };
            snapshot
        };
        let first = snapshot();
        let run = first
            .jobs
            .iter()
            .find_map(|job| job.info.last_runs.iter().find(|run| job.is_unseen(&run.id)))
            .unwrap()
            .clone();
        let renamed = key(Scene::Translate).id;
        let reviewed = first
            .sessions
            .iter()
            .find(|row| row.info.id == session)
            .unwrap()
            .info
            .clone();
        let send = |session: &Id| {
            [
                daemon
                    .request(Request::DeleteReviewed(essorun_core::api::DeleteReview {
                        session: reviewed.id.clone(),
                        title: reviewed.title.clone(),
                        state: reviewed.state,
                        archived: reviewed.archived,
                        unmerged: None,
                    }))
                    .now_or_never(),
                daemon
                    .request(Request::Rename {
                        session: session.clone(),
                        title: "A different name".into(),
                    })
                    .now_or_never(),
                daemon
                    .see_run(run.id.clone(), run.ended.unwrap())
                    .now_or_never(),
            ]
        };
        daemon.set_line(Line::Down);
        for reply in send(&renamed) {
            assert!(matches!(reply, Some(Err(Failure::Offline))));
        }
        daemon.set_line(Line::Up);
        let unchanged = snapshot();
        assert!(unchanged.sessions.iter().any(|row| row.info.id == session));
        assert!(
            unchanged
                .sessions
                .iter()
                .any(|row| row.info.id == renamed && row.info.title != "A different name")
        );
        assert!(unchanged.jobs.iter().any(|job| job.is_unseen(&run.id)));
        daemon.set_line(Line::Silent);
        assert!(send(&renamed).iter().all(Option::is_none));
        daemon.set_line(Line::Up);
        let changed = snapshot();
        assert!(!changed.sessions.iter().any(|row| row.info.id == session));
        assert!(
            changed
                .sessions
                .iter()
                .any(|row| row.info.id == renamed && row.info.title == "A different name")
        );
        assert!(!changed.jobs.iter().any(|job| job.is_unseen(&run.id)));
    }

    #[test]
    fn a_start_with_a_permission_mode_is_refused_like_on_a_real_machine() {
        let sample = Example::new(
            Clock::manual(now(), jiff::tz::TimeZone::UTC),
            Options::default(),
        );
        let start = |settings: &[(&str, &str)]| {
            let request = Request::Start(NewSession {
                permission: None,
                files: Vec::new(),
                new_worktree: true,
                id: Id::random(),
                project: "shop".into(),
                agent: "codex".into(),
                message: "Check the totals.".into(),
                settings: settings
                    .iter()
                    .map(|(id, value)| ((*id).into(), (*value).into()))
                    .collect(),
            });
            sample.machines[0].request(request).now_or_never().unwrap()
        };
        let refused = start(&[("mode", "YOLO")]);
        assert!(matches!(refused, Ok(Reply::Problem(Problem::Other { .. }))));
        assert!(matches!(
            start(&[("model", "gpt-6.2")]),
            Ok(Reply::Session(_))
        ));
    }

    #[test]
    fn keeps_the_drawing_times_and_counts_across_both_machines() {
        let clock = Clock::manual(now(), jiff::tz::TimeZone::UTC);
        let sample = Example::new(clock.clone(), Options::default());
        let mut machines = Vec::new();
        for (id, name, daemon) in sample.connections() {
            let mut watch = daemon.watch();
            let Some(Some(Ok(News::Snapshot(snapshot)))) = watch.next().now_or_never() else {
                panic!("first machine snapshot");
            };
            let mut machine = crate::state::Machine::new(id.clone(), name);
            machine.projects = snapshot.projects;
            machine.jobs = snapshot
                .jobs
                .into_iter()
                .map(|job| (job.info.job.id.clone(), job))
                .collect();
            for session in snapshot.sessions {
                let key = Key {
                    machine: id.clone(),
                    id: session.info.id.clone(),
                };
                machine.sessions.insert(
                    key.id.clone(),
                    crate::state::SessionRow {
                        key,
                        since: session.info.changed,
                        session,
                    },
                );
            }
            machines.push(machine);
        }
        let needs = crate::state::drawing_needs(&machines);
        assert!(matches!(needs[0], Need::Session(row) if row.key == key(Scene::Login)));
        assert_eq!(
            needs
                .iter()
                .map(|need| need.time(&clock))
                .collect::<Vec<_>>(),
            ["2 min", "9 min", "failed 04:12", "passed 07:21"]
        );
        assert_eq!(
            machines
                .iter()
                .map(crate::state::Machine::working)
                .collect::<Vec<_>>(),
            [2, 1]
        );
        let projects = crate::state::drawing_projects(&machines, &Memory::default(), now());
        assert_eq!(projects[0].sessions.len(), 4);
        let shop = crate::state::drawing_sessions(&machines, "shop");
        assert_eq!(
            (shop.open.len(), shop.earlier.len(), shop.archived.len()),
            (3, 12, 4)
        );
        assert_eq!(shop.open[1].time(&clock), "working, 12 min");
        assert_eq!(shop.open[2].files().as_deref(), Some("11 files changed"));
        assert_eq!(shop.earlier[1].time(&clock), "Yesterday");
        assert_eq!(
            crate::state::drawing_next_job(&machines, now())
                .map(|at| clock.time(at))
                .as_deref(),
            Some("17:00")
        );
    }
}
