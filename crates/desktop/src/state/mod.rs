//! One app entity. Pages read its projections and subscribe to their changes.

mod catalogue;
mod jobs;
mod queue;
mod requests;
mod start_problem;

pub use catalogue::{MODEL, Machine, Need, Project, ProjectSessions, REASONING, SessionRow};
pub use jobs::{JobRow, JobRuns, RUNS_PAGE, Removal};
pub use queue::QueueRow;
pub use requests::{Delivery, Denial, Operation, ReasonAction};
pub use start_problem::StartProblem;

use crate::{
    clock::Clock,
    conversation::{Changed, History},
    daemon::{Daemon, Failure, Job, Key, MachineId, News, Session},
    job_words,
    memory::{Draft, DraftKey, JobDraftKey, Look, Memory, SavedSession, WindowPlace, Writer},
    tabs::{PartId, Place, Tab, Tabs},
};
use essorun_blocks::look;
use essorun_core::{
    api::{Entry, Item, Moment, Setting},
    id::Id,
};
use futures::{SinkExt, StreamExt, channel::mpsc};
use gpui_kit::{Context, EventEmitter, Task};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    task::Poll,
    time::Duration,
};

const SAVE_EVERY: Duration = Duration::from_secs(1);
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// A change a view can use to invalidate just the data it shows.
#[derive(Debug)]
pub enum Change {
    Layout,
    FocusPage,
    Catalogue,
    Session(Key),
    History(Key, Changed),
    Draft(DraftKey),
    /// The chosen job or run, the list of runs, or the question before a removal.
    Jobs,
    JobDraft(JobDraftKey),
    Operation(Operation),
    Settings(MachineId, String),
    Saving,
    Time,
}

pub type Connection = (MachineId, String, Arc<dyn Daemon>);

#[derive(Default)]
pub struct Conversation {
    pub history: History,
    pub failure: Option<Failure>,
    has_files: bool,
}

struct Saving {
    writer: Writer,
    changed: mpsc::UnboundedSender<()>,
    _task: Task<()>,
}

struct Watching {
    pause: Duration,
    _task: Task<()>,
}

pub struct AppState {
    clock: Clock,
    machines: Vec<Machine>,
    daemons: BTreeMap<MachineId, Arc<dyn Daemon>>,
    histories: BTreeMap<Key, Conversation>,
    follows: BTreeMap<Key, Task<()>>,
    queues: BTreeMap<Key, queue::Queue>,
    watches: BTreeMap<MachineId, Watching>,
    settings: BTreeMap<(MachineId, String), crate::daemon::Result<Vec<Setting>>>,
    loading_settings: BTreeSet<(MachineId, String)>,
    deliveries: Vec<(DraftKey, Delivery)>,
    operations: BTreeMap<Operation, Delivery>,
    stops: BTreeMap<Key, requests::Stop>,
    list_waits: BTreeMap<Operation, Option<Task<()>>>,
    setting_changes: BTreeMap<Operation, requests::SettingChange>,
    /// Denials with a reason. A timer is there while the agent stops.
    denials: BTreeMap<(Key, u64), Option<Task<()>>>,
    answers: BTreeMap<(Key, u64), String>,
    other_starts: BTreeMap<Key, u64>,
    memory: Memory,
    saving: Option<Saving>,
    unsaved: Option<String>,
    settings_opened: bool,
    timer: Option<(Moment, Task<()>)>,
    deleting: Option<Key>,
    jobs: jobs::Jobs,
}

impl EventEmitter<Change> for AppState {}

impl AppState {
    pub fn new(
        clock: Clock,
        memory: Memory,
        writer: Option<Writer>,
        connections: Vec<Connection>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut state = Self {
            clock,
            machines: Vec::new(),
            daemons: BTreeMap::new(),
            histories: BTreeMap::new(),
            follows: BTreeMap::new(),
            queues: BTreeMap::new(),
            watches: BTreeMap::new(),
            settings: BTreeMap::new(),
            loading_settings: BTreeSet::new(),
            deliveries: Vec::new(),
            operations: BTreeMap::new(),
            stops: BTreeMap::new(),
            list_waits: BTreeMap::new(),
            setting_changes: BTreeMap::new(),
            denials: BTreeMap::new(),
            answers: BTreeMap::new(),
            other_starts: BTreeMap::new(),
            memory,
            saving: writer.map(|writer| keep_saving(writer, cx)),
            unsaved: None,
            settings_opened: false,
            timer: None,
            deleting: None,
            jobs: jobs::Jobs::default(),
        };
        state.sync_job_forms(cx);
        for (id, name, daemon) in connections {
            state.machines.push(Machine::new(id.clone(), name));
            state.daemons.insert(id.clone(), daemon);
            state.start_watch(&id, cx);
        }
        state
    }

    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    pub fn machines(&self) -> &[Machine] {
        &self.machines
    }

    pub fn machine(&self, id: &MachineId) -> Option<&Machine> {
        self.machines.iter().find(|machine| &machine.id == id)
    }

    /// Describes a failure in terms of the machine that received the request.
    pub fn failure_words(&self, id: &MachineId, failure: &Failure) -> String {
        if let Failure::Refused(problem) = failure
            && let Some(words) = job_words::problem(problem)
        {
            return words;
        }
        if self.machine(id).is_some_and(|machine| {
            machine.is_this_mac()
                && (*failure == Failure::Offline
                    || *failure == Failure::NoAnswer && machine.not_running())
        }) {
            crate::daemon::MAC_NOT_RUNNING.into()
        } else {
            failure.to_string()
        }
    }

    pub fn default_machine(&self) -> Option<&Machine> {
        self.machines.first()
    }

    pub fn session(&self, key: &Key) -> Option<&SessionRow> {
        self.machine(&key.machine)?.sessions.get(&key.id)
    }

    pub fn projects(&self) -> Vec<Project<'_>> {
        catalogue::projects(&self.machines, &self.memory, self.clock.now())
    }

    pub fn project_sessions(&self, name: &str) -> ProjectSessions<'_> {
        catalogue::project_sessions(&self.machines, name)
    }

    pub fn needs_you(&self) -> Vec<Need<'_>> {
        catalogue::needs_you(&self.machines)
    }

    pub fn next_job(&self) -> Option<Moment> {
        catalogue::next_job(&self.machines, self.clock.now())
    }

    pub fn conversation(&self, key: &Key) -> Option<&Conversation> {
        self.histories.get(key)
    }

    /// Starts reading when a page opens, and resumes from the last entry after a failure.
    pub fn read_history(&mut self, key: Key, cx: &mut Context<Self>) {
        if self.follows.contains_key(&key) {
            return;
        }
        let history = self.histories.entry(key.clone()).or_default();
        let Some(daemon) = self.daemons.get(&key.machine).cloned() else {
            history.failure = Some(Failure::Offline);
            cx.emit(Change::Session(key));
            return;
        };
        history.failure = None;
        let after = history.history.newest();
        let session = key.id.clone();
        let (mut send, mut receive) = mpsc::channel(2);
        let source = cx.background_executor().spawn(async move {
            let mut stream = daemon.follow(session, after);
            while let Some(entry) = stream.next().await {
                let failed = entry.is_err();
                if send.send(entry).await.is_err() || failed {
                    return;
                }
            }
        });
        let task_key = key.clone();
        let task = cx.spawn(async move |entity, cx| {
            let _source = source;
            while let Some(entry) = receive.next().await {
                let Ok(keep) =
                    entity.update(cx, |state, cx| state.history_batch(&task_key, entry, cx))
                else {
                    return;
                };
                if !keep {
                    break;
                }
                next_batch().await;
            }
            let _ = entity.update(cx, |state, cx| {
                state.follows.remove(&task_key);
                if let Some(history) = state.histories.get_mut(&task_key) {
                    history.failure.get_or_insert(Failure::NoAnswer);
                    cx.emit(Change::Session(task_key));
                }
            });
        });
        self.follows.insert(key.clone(), task);
        self.sync_queue(&key, cx);
    }

    fn history_batch(
        &mut self,
        key: &Key,
        entries: crate::daemon::Result<Vec<Entry>>,
        cx: &mut Context<Self>,
    ) -> bool {
        for entry in entries.iter().flatten() {
            self.note_resumed(key, &entry.item);
        }
        let Some(conversation) = self.histories.get_mut(key) else {
            return false;
        };
        let mut turns = BTreeSet::new();
        let mut questions = false;
        let mut answers = Vec::new();
        let result = entries.and_then(|entries| {
            for entry in entries {
                if entry.number > conversation.history.newest() {
                    match &entry.item {
                        Item::User { files, .. } => conversation.has_files |= !files.is_empty(),
                        Item::Answered { question, choice } => {
                            answers.push((*question, choice.clone()));
                        }
                        _ => {}
                    }
                }
                let changed = conversation
                    .history
                    .push(entry)
                    .map_err(|_| Failure::UnexpectedReply)?;
                turns.extend(changed.turns);
                questions |= changed.questions;
            }
            Ok(())
        });
        let keep = result.is_ok();
        if let Err(failure) = result {
            conversation.failure = Some(failure);
        }
        if !turns.is_empty() || questions {
            cx.emit(Change::History(
                key.clone(),
                Changed {
                    turns: turns.into_iter().collect(),
                    questions,
                },
            ));
        }
        if keep {
            let newest = conversation.history.newest();
            self.operations.retain(|operation, _| {
                !matches!(operation, Operation::RetryStart(one, entry) if one == key && *entry < newest)
            });
            for (question, choice) in answers {
                self.confirm_answer(key, question, choice.as_deref(), cx);
            }
            self.confirm_stop(key, cx);
            self.send_reasons_after_work(key, cx);
        }
        keep
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    pub fn tabs(&self) -> &Tabs {
        &self.memory.tabs
    }

    /// Updates the tab tree and keeps following open tabs and denials in progress.
    pub fn update_tabs(&mut self, change: impl FnOnce(&mut Tabs), cx: &mut Context<Self>) {
        let before = self.memory.tabs.clone();
        change(&mut self.memory.tabs);
        if before != self.memory.tabs {
            self.settings_opened &= self.tabs().active_part().active() == &Tab::Look;
            self.sync_job_forms(cx);
            self.sync_runs(cx);
            self.save();
            cx.emit(Change::Layout);
        }
    }

    /// Forgets the histories that no page and no denial needs.
    fn keep_histories(&mut self) {
        let shown = self.shown_run();
        let open: BTreeSet<_> = self
            .memory
            .tabs
            .sessions()
            .chain(self.denials.keys().map(|(key, _)| key))
            .chain(&shown)
            .collect();
        self.follows.retain(|key, _| open.contains(key));
        self.histories.retain(|key, _| open.contains(key));
        self.queues.retain(|key, _| open.contains(key));
    }

    fn release_denial(&mut self, key: &Key, question: u64) -> bool {
        let removed = self.denials.remove(&(key.clone(), question)).is_some();
        if removed
            && !self.denials.keys().any(|(session, _)| session == key)
            && !self.tabs().sessions().any(|session| session == key)
            && self.shown_run().as_ref() != Some(key)
        {
            self.histories.remove(key);
            self.follows.remove(key);
        }
        removed
    }

    /// Opens from anywhere, selecting an existing tab if there is one.
    pub fn open_tab(&mut self, tab: Tab, place: Place, cx: &mut Context<Self>) {
        let already_open = self.tabs().active_part().active() == &tab;
        self.see_run_of(&tab, cx);
        self.update_tabs(|tabs| tabs.open(tab, place), cx);
        if already_open {
            cx.emit(Change::FocusPage);
        }
    }

    /// Opens settings in response to the user, including over a startup problem.
    pub fn open_settings(&mut self, place: Place, cx: &mut Context<Self>) {
        self.settings_opened = true;
        self.open_tab(Tab::Look, place, cx);
    }

    pub fn settings_opened(&self) -> bool {
        self.settings_opened
    }

    pub fn new_tab(&mut self, place: Place, cx: &mut Context<Self>) -> Id {
        let id = self.recover_draft(None).unwrap_or_else(Id::random);
        self.open_tab(Tab::NewSession(id.clone()), place, cx);
        id
    }

    /// Opens a draft with this project already chosen.
    pub fn new_tab_for(&mut self, project: String, place: Place, cx: &mut Context<Self>) -> Id {
        let id = self
            .recover_draft(Some(&project))
            .unwrap_or_else(Id::random);
        self.memory.new_projects.insert(id.clone(), project);
        self.open_tab(Tab::NewSession(id.clone()), place, cx);
        id
    }

    fn recover_draft(&self, project: Option<&str>) -> Option<Id> {
        self.memory.drafts.iter().rev().find_map(|draft| {
            let DraftKey::NewSession(id) = &draft.key else {
                return None;
            };
            if draft.attempt.is_some()
                || project.is_some()
                    && self.memory.new_projects.get(id).map(String::as_str) != project
            {
                return None;
            }
            let tab = Tab::NewSession(id.clone());
            let open = self
                .tabs()
                .tree
                .parts()
                .any(|part| part.tabs.contains(&tab));
            (!open && self.delivery(&draft.key) != Some(&Delivery::Sending)).then(|| id.clone())
        })
    }

    pub fn select_tab(&mut self, part: PartId, index: usize, cx: &mut Context<Self>) {
        let active = self.tabs().active_part();
        let already_selected = active.id == part && active.selected == index;
        let tab = self.tabs().part(part).and_then(|part| part.tabs.get(index));
        if let Some(tab) = tab.cloned() {
            self.see_run_of(&tab, cx);
        }
        self.update_tabs(|tabs| tabs.select(part, index), cx);
        if already_selected {
            cx.emit(Change::FocusPage);
        }
    }

    pub fn close_tab(&mut self, part: PartId, index: usize, cx: &mut Context<Self>) {
        let closing = self
            .tabs()
            .tree
            .parts()
            .find(|row| row.id == part)
            .and_then(|row| row.tabs.get(index))
            .cloned();
        if let Some(tab) = &closing {
            self.close_job_form(tab);
        }
        if let Some(Tab::NewSession(id)) = closing {
            if self.draft(&DraftKey::NewSession(id.clone())).is_empty() {
                self.memory.new_projects.remove(&id);
            } else if self.tabs().tree.parts().flat_map(|part| &part.tabs).count() == 1 {
                return;
            }
        }
        self.update_tabs(|tabs| tabs.close(part, index), cx);
    }

    pub fn set_list_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.memory.show_list = visible;
        self.save();
        cx.emit(Change::Layout);
    }

    pub fn set_folded(&mut self, project: String, folded: bool, cx: &mut Context<Self>) {
        if folded {
            self.memory.folded.insert(project);
        } else {
            self.memory.folded.remove(&project);
        }
        self.save();
        cx.emit(Change::Catalogue);
    }

    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.memory.look = look;
        look::set_theme(look, cx);
        self.save();
        cx.emit(Change::Layout);
    }

    pub fn set_window_place(&mut self, place: WindowPlace) {
        self.memory.window = Some(place);
        self.save();
    }

    pub fn draft(&self, key: &DraftKey) -> &str {
        self.memory
            .draft(key)
            .map_or("", |draft| draft.text.as_str())
    }

    pub fn set_draft(&mut self, key: DraftKey, text: String, cx: &mut Context<Self>) {
        if self.unconfirmed(&key).is_none()
            && self.delivery(&key) != Some(&Delivery::Sending)
            && text != self.draft(&key)
        {
            let not_sent = self.draft_not_sent(&key);
            let files = self.draft_files(&key).to_vec();
            let queue = self.draft_for_queue(&key);
            self.memory.put_draft(Draft {
                key: key.clone(),
                text,
                attempt: None,
                not_sent,
                files,
                queue,
            });
            if self.memory.draft(&key).is_none() {
                self.deliveries.retain(|(old, _)| *old != key);
            }
            self.save();
            cx.emit(Change::Draft(key));
        }
    }

    pub fn draft_not_sent(&self, key: &DraftKey) -> bool {
        self.memory.draft(key).is_some_and(|draft| draft.not_sent)
    }

    /// Keeps the choices of an open tab or a draft that can be reopened.
    pub fn remember_new_session_choices(
        &mut self,
        id: &Id,
        project: Option<String>,
        choices: crate::memory::NewSessionChoices,
    ) {
        let open: BTreeSet<_> = self
            .memory
            .tabs
            .tree
            .parts()
            .flat_map(|part| &part.tabs)
            .filter_map(|tab| match tab {
                Tab::NewSession(id) => Some(id),
                _ => None,
            })
            .chain(
                self.memory
                    .drafts
                    .iter()
                    .filter_map(|draft| match &draft.key {
                        DraftKey::NewSession(id) => Some(id),
                        _ => None,
                    }),
            )
            .collect();
        self.memory
            .new_session_choices
            .retain(|id, _| open.contains(id));
        if let Some(project) = project {
            self.memory.new_projects.insert(id.clone(), project);
        }
        self.memory.new_session_choices.insert(id.clone(), choices);
        self.save();
    }

    pub fn remember_agent(&mut self, agent: String, settings: BTreeMap<String, String>) {
        self.memory.agent_settings.insert(agent.clone(), settings);
        self.memory.last_agent = agent;
        self.save();
    }

    pub fn save_on_quit(&self) -> impl Future<Output = ()> + use<> {
        let write = self.write_memory();
        async move {
            if let Some(write) = write {
                let _ = write.await;
            }
        }
    }

    fn write_memory(&self) -> Option<impl Future<Output = std::io::Result<()>> + use<>> {
        self.saving
            .as_ref()
            .map(|saving| saving.writer.write(self.remembered()))
    }

    fn save(&self) {
        if let Some(saving) = &self.saving {
            let _ = saving.changed.unbounded_send(());
        }
    }

    /// Whether texts and tabs would be lost now if the app closed.
    pub fn unsaved(&self) -> Option<&str> {
        self.unsaved.as_deref()
    }

    pub fn set_unsaved(&mut self, unsaved: Option<String>, cx: &mut Context<Self>) {
        if self.unsaved != unsaved {
            self.unsaved = unsaved;
            cx.emit(Change::Saving);
        }
    }

    /// The memory with the names of the sessions that it mentions.
    fn remembered(&self) -> Memory {
        let mut memory = self.memory.clone();
        let mentioned: BTreeSet<_> = self
            .memory
            .tabs
            .sessions()
            .chain(
                self.memory
                    .drafts
                    .iter()
                    .filter_map(|draft| draft.key.session()),
            )
            .collect();
        memory.sessions = mentioned
            .into_iter()
            .filter_map(|key| {
                let (title, project) = self.names(key)?;
                Some(SavedSession {
                    key: key.clone(),
                    title: title.into(),
                    project: project.into(),
                })
            })
            .collect();
        memory
    }

    /// The title and project of a session, from last time while its machine has not answered.
    fn names(&self, key: &Key) -> Option<(&str, &str)> {
        if let Some(row) = self.session(key) {
            return Some((&row.session.info.title, &row.session.info.project));
        }
        let saved = self
            .memory
            .sessions
            .iter()
            .find(|saved| saved.key == *key)?;
        Some((&saved.title, &saved.project))
    }

    pub fn session_title(&self, key: &Key) -> &str {
        self.names(key).map_or("Session", |(title, _)| title)
    }

    /// Whether the machine has answered and no longer has the session of this tab.
    pub fn is_gone(&self, tab: &Tab) -> bool {
        matches!(tab, Tab::Session(key) | Tab::ChangedFiles(key) if self.session(key).is_none()
            && self.machine(&key.machine).is_some_and(|machine| machine.status.is_some()))
            || matches!(tab, Tab::EditJob(key) if self.job(key).is_none()
                && self.machine(&key.machine).is_some_and(|machine| machine.status.is_some()))
    }

    /// The closed tabs with a failed or unconfirmed send.
    pub fn unsent(&self) -> Vec<Tab> {
        let mut tabs = Vec::new();
        for draft in &self.memory.drafts {
            let tab = match &draft.key {
                DraftKey::Session(key) | DraftKey::Denial(key, _) => Tab::Session(key.clone()),
                DraftKey::Comment(key, _) => Tab::ChangedFiles(key.clone()),
                DraftKey::NewSession(id) => Tab::NewSession(id.clone()),
            };
            let delivery = self.delivery(&draft.key);
            if (draft.not_sent
                || draft.attempt.is_some()
                || matches!(delivery, Some(Delivery::NotSent(_))))
                && delivery != Some(&Delivery::Sending)
                && self.tabs().location(&tab).is_none()
                && !tabs.contains(&tab)
            {
                tabs.push(tab);
            }
        }
        for draft in &self.memory.job_drafts {
            let delivery = self.job_delivery(&draft.key);
            if (draft.not_sent || draft.attempt.is_some())
                && delivery != Some(&Delivery::Sending)
                && self.tabs().location(&draft.key.tab()).is_none()
            {
                tabs.push(draft.key.tab());
            }
        }
        for key in self.unconfirmed_edits() {
            let tab = Tab::Session(key.clone());
            if self.tabs().location(&tab).is_none() && !tabs.contains(&tab) {
                tabs.push(tab);
            }
        }
        tabs
    }

    pub fn has_unconfirmed_draft(&self, tab: &Tab) -> bool {
        if let Some(key) = JobDraftKey::of(tab) {
            return self.job_draft_held(&key)
                && self.job_delivery(&key) != Some(&Delivery::Sending);
        }
        self.memory.drafts.iter().any(|draft| {
            draft.attempt.is_some()
                && self.delivery(&draft.key) != Some(&Delivery::Sending)
                && match tab {
                    Tab::Session(key) => matches!(&draft.key, DraftKey::Session(other) | DraftKey::Denial(other,_) if other==key),
                    Tab::ChangedFiles(key) => matches!(&draft.key, DraftKey::Comment(other,_) if other==key),
                    Tab::NewSession(id) => {
                        matches!(&draft.key, DraftKey::NewSession(other) if other == id)
                    }
                    _ => false,
                }
        }) || matches!(tab, Tab::Session(key) if self.unconfirmed_edits().any(|one| one == key))
    }

    /// Closes the tabs of sessions that are gone. Their unsent texts wait in a new session.
    fn forget_sessions(&mut self, gone: impl Fn(&Key) -> bool, cx: &mut Context<Self>) {
        self.confirm_deletions(&gone, cx);
        self.other_starts.retain(|key, _| !gone(key));
        self.answers.retain(|(key, _), _| !gone(key));
        self.stops.retain(|key, _| !gone(key));
        self.setting_changes
            .retain(|operation, _| !matches!(operation, Operation::Set(key, _) if gone(key)));
        self.operations.retain(|operation, _| {
            !matches!(operation, Operation::Set(key, _) | Operation::RetryStart(key, _) | Operation::Stop(key) if gone(key))
        });
        self.forget_queues(&gone);
        let lost: Vec<_> = self
            .memory
            .drafts
            .iter()
            .enumerate()
            .filter_map(|(index, draft)| {
                let key = draft.key.session().filter(|key| gone(key))?;
                Some((
                    index,
                    self.names(key).map(|(_, project)| project.to_owned()),
                ))
            })
            .collect();
        for (index, project) in lost {
            let id = Id::random();
            if let Some(project) = project {
                self.memory.new_projects.insert(id.clone(), project);
            }
            let draft = &mut self.memory.drafts[index];
            draft.key = DraftKey::NewSession(id);
            draft.attempt = None;
            draft.not_sent = true;
            // The machine removes the files together with the session.
            draft.files.clear();
            self.save();
        }
        self.memory
            .drafts
            .retain(|draft| !draft.text.is_empty() || !draft.files.is_empty());
        self.update_tabs(
            |tabs| {
                tabs.retain(
                    |tab| !matches!(tab, Tab::Session(key) | Tab::ChangedFiles(key) if gone(key)),
                )
            },
            cx,
        );
    }

    /// Advances a fixed clock in a test and refreshes the time labels.
    pub fn advance(&mut self, by: Duration, cx: &mut Context<Self>) {
        self.clock.advance(by);
        cx.emit(Change::Time);
    }

    /// Refreshes the time labels and retries paused connections after sleep.
    pub fn wake(&mut self, cx: &mut Context<Self>) {
        self.clock.follow_zone();
        cx.emit(Change::Time);
        self.timer(cx);
        let paused: Vec<_> = self
            .machines
            .iter()
            .filter(|machine| !machine.connected && !machine.asking)
            .map(|machine| machine.id.clone())
            .collect();
        for id in paused {
            self.try_again(&id, cx);
        }
    }

    /// Ends the current pause so the machine can be tried now.
    pub fn try_again(&mut self, id: &MachineId, cx: &mut Context<Self>) {
        if self
            .machine(id)
            .is_some_and(|machine| !machine.connected && !machine.asking)
        {
            self.start_watch(id, cx);
        }
    }

    fn start_watch(&mut self, id: &MachineId, cx: &mut Context<Self>) {
        let Some(daemon) = self.daemons.get(id).cloned() else {
            return;
        };
        let Some(machine) = self.machines.iter_mut().find(|machine| &machine.id == id) else {
            return;
        };
        machine.asking = true;
        let pause = self
            .watches
            .get(id)
            .map_or(FIRST_PAUSE, |watching| watching.pause);
        self.watches.insert(
            id.clone(),
            Watching {
                pause,
                _task: watch(id.clone(), daemon, cx),
            },
        );
        cx.emit(Change::Catalogue);
    }

    fn pause_watch(&mut self, id: &MachineId, cx: &mut Context<Self>) {
        let Some(watching) = self.watches.get_mut(id) else {
            return;
        };
        let timer = cx.background_executor().timer(watching.pause);
        let id = id.clone();
        watching.pause = longer(watching.pause);
        watching._task = cx.spawn(async move |entity, cx| {
            timer.await;
            let _ = entity.update(cx, |state, cx| state.try_again(&id, cx));
        });
    }

    fn timer(&mut self, cx: &mut Context<Self>) {
        if self.clock.is_manual() {
            return;
        }
        let at = catalogue::next_change(&self.machines, &self.clock);
        let at = at.into_iter().chain(self.next_length()).min();
        if self.timer.as_ref().map(|(when, _)| *when) == at {
            return;
        }
        self.timer.take();
        if let Some(at) = at {
            let delay = at.0.saturating_sub(self.clock.now().0).max(1);
            let timer = cx
                .background_executor()
                .timer(Duration::from_millis(delay as u64));
            let task = cx.spawn(async move |entity, cx| {
                timer.await;
                let _ = entity.update(cx, |state, cx| {
                    state.timer.take();
                    cx.emit(Change::Time);
                    state.timer(cx);
                });
            });
            self.timer = Some((at, task));
        }
    }

    fn news(&mut self, id: &MachineId, news: crate::daemon::Result<News>, cx: &mut Context<Self>) {
        match &news {
            Ok(News::Snapshot(snapshot)) => {
                let there: BTreeSet<_> = snapshot.sessions.iter().map(|one| &one.info.id).collect();
                self.forget_sessions(|key| key.machine == *id && !there.contains(&key.id), cx);
            }
            Ok(News::SessionDeleted(session)) => {
                self.forget_sessions(|key| key.machine == *id && key.id == *session, cx);
            }
            _ => {}
        }
        let Some(machine) = self.machines.iter_mut().find(|machine| &machine.id == id) else {
            return;
        };
        match news {
            Ok(News::Snapshot(snapshot)) => {
                machine.connected = true;
                machine.asking = false;
                machine.failure = None;
                if let Some(watching) = self.watches.get_mut(id) {
                    watching.pause = FIRST_PAUSE;
                }
                machine.status = Some(snapshot.status);
                machine.modes = snapshot.modes;
                machine.replace_projects(snapshot.projects);
                let jobs = (snapshot.jobs.into_iter())
                    .map(|job| (job.info.job.id.clone(), job))
                    .collect();
                let old_jobs = std::mem::replace(&mut machine.jobs, jobs);
                let before = std::mem::take(&mut machine.sessions);
                machine.sessions = snapshot
                    .sessions
                    .into_iter()
                    .map(|session| {
                        let key = Key {
                            machine: id.clone(),
                            id: session.info.id.clone(),
                        };
                        let since = since(before.get(&key.id), &session);
                        (
                            key.id.clone(),
                            SessionRow {
                                key,
                                since,
                                session,
                            },
                        )
                    })
                    .collect();
                self.settings
                    .retain(|(machine, _), result| machine != id || result.is_ok());
                self.forget_work(true, |key| &key.machine == id);
                self.clear_busy_messages(|key| &key.machine == id, cx);
                self.setting_news(id, None, cx);
                let stopped: Vec<_> = self
                    .histories
                    .keys()
                    .filter(|key| key.machine == *id && !self.follows.contains_key(*key))
                    .cloned()
                    .collect();
                for key in stopped {
                    self.read_history(key, cx);
                }
                self.sync_queues(id, cx);
                self.repeat_edits(|key| &key.machine == id, cx);
                self.jobs_replaced(id, &old_jobs, cx);
                cx.emit(Change::Catalogue);
            }
            Ok(News::Status(status)) => {
                machine.status = Some(status);
                cx.emit(Change::Catalogue);
            }
            Ok(News::Project(project)) => {
                if let Some(old) = machine
                    .projects
                    .iter_mut()
                    .find(|old| old.name == project.name)
                {
                    *old = project;
                } else {
                    machine.projects.push(project);
                }
                cx.emit(Change::Catalogue);
            }
            Ok(News::ProjectDeleted(name)) => {
                machine.projects.retain(|project| project.name != name);
                cx.emit(Change::Catalogue);
            }
            Ok(News::Session(session)) => {
                let key = Key {
                    machine: id.clone(),
                    id: session.info.id.clone(),
                };
                let since = since(machine.sessions.get(&key.id), &session);
                let list_changed = match machine.sessions.get(&key.id) {
                    Some(old) if session.info.state == old.session.info.state => {
                        let same = &old.session.info;
                        let info = &session.info;
                        info.title != same.title
                            || info.archived != same.archived
                            || info.project != same.project
                            || info.run != same.run
                            || old.session.changed_files != session.changed_files
                            || !catalogue::is_open(info.state) && info.changed != same.changed
                    }
                    _ => true,
                };
                let queue_changed = (machine.sessions.get(&key.id))
                    .is_none_or(|old| old.session.info.queue != session.info.queue);
                let over = !catalogue::works(session.info.state);
                let state_changed = machine
                    .sessions
                    .get(&key.id)
                    .is_some_and(|old| old.session.info.state != session.info.state);
                let metadata_changed = machine.sessions.get(&key.id).is_none_or(|old| {
                    let a = &old.session.info;
                    let b = &session.info;
                    list_changed
                        || queue_changed
                        || a.settings != b.settings
                        || old.session.mode != session.mode
                        || a.branch != b.branch
                        || a.agent != b.agent
                        || a.new_worktree != b.new_worktree
                });
                machine.sessions.insert(
                    key.id.clone(),
                    SessionRow {
                        key: key.clone(),
                        since,
                        session,
                    },
                );
                if state_changed {
                    self.forget_work(over, |one| *one == key);
                }
                if queue_changed {
                    self.forget_continue(&key);
                    self.sync_queue(&key, cx);
                }
                if over {
                    self.clear_busy_messages(|one| *one == key, cx);
                }
                self.setting_news(id, Some(&key), cx);
                if list_changed {
                    cx.emit(Change::Catalogue);
                }
                if metadata_changed {
                    cx.emit(Change::Session(key));
                }
                if !list_changed {
                    return;
                }
            }
            Ok(News::SessionDeleted(session)) => {
                machine.sessions.remove(&session);
                cx.emit(Change::Catalogue);
                cx.emit(Change::Session(Key {
                    machine: id.clone(),
                    id: session,
                }));
            }
            Ok(News::Job(job)) => {
                let key = Key {
                    machine: id.clone(),
                    id: job.info.job.id.clone(),
                };
                let old = machine.jobs.insert(key.id.clone(), job);
                self.job_changed(&key, old.as_ref(), cx);
                self.sync_job_forms(cx);
                self.sync_runs(cx);
                cx.emit(Change::Catalogue);
            }
            Ok(News::JobDeleted(job)) => {
                machine.jobs.remove(&job);
                self.forget_jobs(|key| key.machine == *id && key.id == job, cx);
                self.sync_runs(cx);
                cx.emit(Change::Catalogue);
            }
            Err(failure) => {
                machine.connected = false;
                machine.asking = false;
                machine.failure = Some(failure);
                self.pause_watch(id, cx);
                cx.emit(Change::Catalogue);
            }
        }
        self.confirm_starts(id, cx);
        self.timer(cx);
    }

    /// Everything that waits for a job looks at the new list of its machine.
    fn jobs_replaced(&mut self, id: &MachineId, old: &BTreeMap<Id, Job>, cx: &mut Context<Self>) {
        let now = self.machine(id).into_iter().flat_map(|one| one.jobs.keys());
        let now: BTreeSet<_> = now.cloned().collect();
        self.forget_jobs(|key| key.machine == *id && !now.contains(&key.id), cx);
        for job in now {
            let old = old.get(&job);
            let machine = id.clone();
            self.job_changed(&Key { machine, id: job }, old, cx);
        }
        self.forget_runs_of(id);
        self.sync_job_forms(cx);
        self.sync_runs(cx);
    }
}

/// When a session came into its state. The daemon only says when it last changed.
fn since(old: Option<&SessionRow>, session: &Session) -> Moment {
    old.filter(|old| old.session.info.state == session.info.state)
        .map_or(session.info.changed, |old| old.since)
}

fn keep_saving(writer: Writer, cx: &mut Context<AppState>) -> Saving {
    let (changed, mut changes) = mpsc::unbounded();
    let writes = writer.clone();
    let task = cx.spawn(async move |entity, cx| {
        while changes.next().await.is_some() {
            let mut pause = SAVE_EVERY;
            loop {
                cx.background_executor().timer(pause).await;
                while changes.try_recv().is_ok() {}
                let Ok(write) = entity.update(cx, |state, _| writes.write(state.remembered()))
                else {
                    return;
                };
                let problem = write.await.err().map(|error| error.to_string());
                let failed = problem.is_some();
                let _ = entity.update(cx, |state, cx| state.set_unsaved(problem, cx));
                if !failed {
                    break;
                }
                pause = longer(pause);
            }
        }
    });
    Saving {
        writer,
        changed,
        _task: task,
    }
}

fn longer(pause: Duration) -> Duration {
    (pause * 2).min(LONGEST_PAUSE)
}

/// Gives the window a chance to handle input between batches.
async fn next_batch() {
    let mut rescheduled = false;
    std::future::poll_fn(|cx| {
        if std::mem::replace(&mut rescheduled, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// Reads the snapshot and news for one connection.
fn watch(id: MachineId, daemon: Arc<dyn Daemon>, cx: &mut Context<AppState>) -> Task<()> {
    let (mut send, mut receive) = mpsc::channel(8);
    let source = cx.background_executor().spawn(async move {
        let mut stream = daemon.watch();
        loop {
            let news = stream.next().await.unwrap_or(Err(Failure::NoAnswer));
            let failed = news.is_err();
            if send.send(news).await.is_err() || failed {
                return;
            }
        }
    });
    cx.spawn(async move |entity, cx| {
        let _source = source;
        while let Some(news) = receive.next().await {
            if entity
                .update(cx, |state, cx| state.news(&id, news, cx))
                .is_err()
            {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "example"))]
pub(crate) use catalogue::{
    needs_you as drawing_needs, next_job as drawing_next_job, project_sessions as drawing_sessions,
    projects as drawing_projects,
};
