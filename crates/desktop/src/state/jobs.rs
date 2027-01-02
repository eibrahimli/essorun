//! Jobs: what the pages show about them, and what the user does with them.

use super::{
    AppState, Change, Delivery, Key, MachineId, Operation, Place, Tab,
    catalogue::{Machine, next_minute, works},
    requests::{Call, save_first, settles_attempt},
};
use crate::{
    conversation::{Block, Turn},
    daemon::{Failure, Job, Result},
    job_words::{self, CheckOutput},
    memory::{JobAttempt, JobDraft, JobDraftKey, JobForm, RunAttempt},
};
use essorun_core::{
    api::{Item, JobRemoval, JobSettings, Moment, Problem, Reply, Request, RunInfo, RunState},
    id::Id,
    schedule::Repeat,
};
use gpui_kit::{AsyncApp, Context, Task, WeakEntity};
use std::collections::{BTreeMap, BTreeSet};

/// So many runs are shown first, and so many more each time.
pub const RUNS_PAGE: u32 = 50;
const CHANGED_ELSEWHERE: &str = "this job was changed on another device while you edited it";

/// How the daemon begins what it writes when a run is repeated or continued.
const WENT_ON: [&str; 2] = [
    "You let the run try it again.",
    "You were stopped while you worked.",
];

const ALREADY_RAN: &str =
    "the run of your last click is over already. Start the job again for a new run";

/// A job in the list of the Jobs page.
pub struct JobRow<'a> {
    pub key: Key,
    pub machine: &'a Machine,
    pub job: &'a Job,
}

/// The runs of the chosen job, the newest one first.
#[derive(Clone, Copy)]
pub struct JobRuns<'a> {
    pub rows: &'a [RunInfo],
    /// There are no older ones.
    pub all: bool,
    pub loading: bool,
    pub failure: Option<&'a Failure>,
}

/// The question before a job is removed.
pub struct Removal {
    pub key: Key,
    pub name: String,
    /// Also delete its sessions, workspaces and branches on its machine.
    pub delete_here: bool,
    /// Also delete the branches that Essorun pushed.
    pub delete_pushed: bool,
    /// What the daemon warns about. The next [`AppState::remove_job`] agrees to it.
    pub warnings: Vec<String>,
    /// What happened to the work, once the job is gone.
    pub report: Option<JobRemoval>,
    /// Its window opens because there is news, and not because of a click.
    pub unasked: bool,
    window: Window,
}

#[derive(Clone, Copy, PartialEq)]
enum Window {
    Open,
    /// The user closed it while the removal was on its way.
    Closed,
    /// It has something to say as soon as no other one is open.
    Waits,
}

impl Removal {
    /// Whether the machine could not do all that the user asked for.
    fn left_something(&self, report: &JobRemoval) -> bool {
        !report.pending_here.is_empty()
            || !report.kept_agent_copy.is_empty()
            || !report.unverified_pushed.is_empty()
            || self.delete_here && report.kept_here > 0
            || self.delete_pushed && !report.kept_pushed.is_empty()
    }
}

#[derive(Default)]
pub(super) struct Jobs {
    chosen: Option<Key>,
    run: Option<Id>,
    runs: Option<Runs>,
    /// The question that is open, and removals whose answer is not read yet.
    removals: Vec<Removal>,
    /// Runs that went on after an end. The time between counts as their length.
    resumed: BTreeSet<Key>,
    deliveries: BTreeMap<JobDraftKey, Delivery>,
}

struct Runs {
    job: Key,
    rows: Vec<RunInfo>,
    /// So many are wanted.
    want: usize,
    all: bool,
    failure: Option<Failure>,
    /// The rows can be old, because nobody looked or the machine was away.
    stale: bool,
    /// Dropping it ends the request, so a late answer never arrives.
    reading: Option<Task<()>>,
}

impl AppState {
    /// All jobs, the one that runs next first. A paused job keeps the place of the
    /// time that it would have.
    pub fn jobs(&self) -> Vec<JobRow<'_>> {
        let now = self.clock().now();
        let all = self.machines().iter().flat_map(|machine| {
            machine.jobs.iter().map(move |(id, job)| {
                let info = &job.info;
                let planned = || info.job.schedule.next_after(now);
                let next = machine.next_run(job, now);
                let next = next.or_else(|| info.paused.then(planned).flatten());
                let key = Key {
                    machine: machine.id.clone(),
                    id: id.clone(),
                };
                let order = (next.is_none(), next, &info.job.name, key.clone());
                (order, JobRow { key, machine, job })
            })
        });
        let mut rows: Vec<_> = all.collect();
        rows.sort_by(|(a, _), (b, _)| a.cmp(b));
        rows.into_iter().map(|(_, row)| row).collect()
    }

    pub fn job(&self, key: &Key) -> Option<&Job> {
        self.machine(&key.machine)?.jobs.get(&key.id)
    }

    /// The job and the run that the Jobs page shows.
    pub fn chosen_job(&self) -> Option<&Key> {
        self.jobs.chosen.as_ref()
    }

    pub fn chosen_run(&self) -> Option<&Id> {
        self.jobs.run.as_ref()
    }

    /// Chooses a job, and a run when its details open. Opening a run marks it as
    /// seen, so never call this with a run for a hover.
    pub fn choose_job(&mut self, job: Key, run: Option<Id>, cx: &mut Context<Self>) {
        if self.job(&job).is_none() {
            return;
        }
        let opened = run.clone().map(|id| Key {
            machine: job.machine.clone(),
            id,
        });
        self.jobs.chosen = Some(job);
        self.jobs.run = run;
        self.sync_runs(cx);
        if let Some(run) = opened {
            self.see_run(&run, cx);
        }
        cx.emit(Change::Jobs);
    }

    /// Opens the Jobs page with this job, from anywhere.
    pub fn open_job(&mut self, job: Key, run: Option<Id>, place: Place, cx: &mut Context<Self>) {
        self.choose_job(job, run, cx);
        self.open_tab(Tab::Jobs, place, cx);
    }

    /// The runs of the chosen job, while a Jobs page is visible.
    pub fn job_runs(&self) -> Option<JobRuns<'_>> {
        let runs = self.jobs.runs.as_ref()?;
        Some(JobRuns {
            rows: &runs.rows,
            all: runs.all,
            loading: runs.reading.is_some(),
            failure: runs.failure.as_ref(),
        })
    }

    /// Asks for older runs.
    pub fn more_runs(&mut self, cx: &mut Context<Self>) {
        if let Some(runs) = &mut self.jobs.runs
            && !runs.all
            && runs.reading.is_none()
            && !runs.rows.is_empty()
        {
            runs.want = runs.rows.len() + RUNS_PAGE as usize;
            self.read_runs(true, cx);
        }
    }

    /// Asks again after a failure.
    pub fn read_runs_again(&mut self, cx: &mut Context<Self>) {
        if let Some(runs) = &mut self.jobs.runs {
            runs.stale = true;
            self.sync_runs(cx);
        }
    }

    /// A run that the news or the list of runs tells about.
    pub fn find_run(&self, key: &Key) -> Option<&RunInfo> {
        let loaded = self.jobs.runs.as_ref();
        let loaded = loaded.filter(|runs| runs.job.machine == key.machine);
        self.machine(&key.machine)?
            .jobs
            .values()
            .find_map(|job| job.run(&key.id))
            .or_else(|| loaded?.rows.iter().find(|run| run.id == key.id))
    }

    /// The run of a conversation and its job. The news has only the newest runs,
    /// and the Jobs page has read older ones.
    pub fn run_of(&self, session: &Key) -> Option<(Key, &RunInfo)> {
        let info = &self.session(session)?.session.info;
        let machine = &session.machine;
        let key = |id: &Id| Key {
            machine: machine.clone(),
            id: id.clone(),
        };
        let run = self.find_run(&key(info.run.as_ref()?))?;
        Some((key(&run.job), run)).filter(|(job, _)| self.job(job).is_some())
    }

    /// The conversation of a run, unless it is deleted.
    pub fn run_session(&self, run: &Key) -> Option<Key> {
        let key = Key {
            machine: run.machine.clone(),
            id: self.find_run(run)?.session.clone()?,
        };
        self.session(&key).is_some().then_some(key)
    }

    /// How many files a run changed, when its machine has counted them.
    pub fn run_files(&self, run: &Key) -> Option<u32> {
        self.session(&self.run_session(run)?)?.session.changed_files
    }

    /// How long a run took, or how long it has been going on. `None` when nobody
    /// knows, because the time in which it waited for the user would be in it.
    pub fn run_length(&self, key: &Key, run: &RunInfo) -> Option<String> {
        if self.jobs.resumed.contains(key) {
            return None;
        }
        job_words::run_length(run, self.clock().now())
    }

    /// Looks whether a run went on after an end, in what its history says.
    pub(super) fn note_resumed(&mut self, session: &Key, item: &Item) {
        let text = match item {
            Item::State { reason, .. } => reason.as_deref(),
            Item::Notice { text } | Item::User { text, .. } => Some(text.as_str()),
            _ => None,
        };
        let goes_on = text.is_some_and(|text| WENT_ON.iter().any(|words| text.starts_with(words)));
        if goes_on
            && let Some(row) = self.session(session)
            && let Some(id) = row.session.info.run.clone()
        {
            let machine = session.machine.clone();
            self.jobs.resumed.insert(Key { machine, id });
        }
    }

    /// What the last failed check of a run said, from the conversation of the chosen run.
    pub fn run_check(&self, run: &Key) -> Option<CheckOutput<'_>> {
        let history = &self.conversation(&self.run_session(run)?)?.history;
        let turns = history.turns.iter().rev().filter_map(|turn| match turn {
            Turn::Agent(turn) => Some(turn),
            Turn::User { .. } => None,
        });
        let mut blocks = turns.flat_map(|turn| turn.blocks.iter().rev());
        blocks.find_map(|block| match block {
            Block::Notice(text) => job_words::check_output(text),
            _ => None,
        })
    }

    /// Keeps the runs of the chosen job up to date while somebody looks at them.
    pub(super) fn sync_runs(&mut self, cx: &mut Context<Self>) {
        if self.jobs_shown() {
            self.sync_shown_runs(cx);
        } else if let Some(runs) = &mut self.jobs.runs {
            runs.reading = None;
            runs.stale = true;
        }
        self.keep_histories();
        if let Some(session) = self.shown_run()
            && self.conversation(&session).is_none()
        {
            self.read_history(session, cx);
        }
        self.timer(cx);
    }

    /// When the length of the working run on a visible page gets longer.
    pub(super) fn next_length(&self) -> Option<Moment> {
        let job = self.job(self.jobs.chosen.as_ref()?)?;
        let run = job.info.active_run.as_ref()?;
        (self.jobs_shown()).then(|| next_minute(run.created, self.clock().now()))
    }

    fn jobs_shown(&self) -> bool {
        let mut parts = self.tabs().tree.parts();
        parts.any(|part| part.active() == &Tab::Jobs)
    }

    /// The conversation of the run that a visible Jobs page has open. Its history
    /// is read for the page, for example to show what the check said.
    pub(super) fn shown_run(&self) -> Option<Key> {
        let run = Key {
            machine: self.jobs.chosen.as_ref()?.machine.clone(),
            id: self.jobs.run.clone()?,
        };
        self.run_session(&run).filter(|_| self.jobs_shown())
    }

    fn sync_shown_runs(&mut self, cx: &mut Context<Self>) {
        let chosen = self.jobs.chosen.as_ref();
        if chosen.is_none_or(|key| self.job(key).is_none()) {
            let first = self.jobs().into_iter().next().map(|row| row.key);
            self.jobs.chosen = first;
            self.jobs.run = None;
            cx.emit(Change::Jobs);
        }
        let Some(job) = self.jobs.chosen.clone() else {
            self.jobs.runs = None;
            return;
        };
        if self.jobs.runs.as_ref().is_none_or(|runs| runs.job != job) {
            self.jobs.runs = Some(Runs {
                job,
                rows: Vec::new(),
                want: RUNS_PAGE as usize,
                all: false,
                failure: None,
                stale: true,
                reading: None,
            });
        }
        if self.jobs.runs.as_ref().is_some_and(|runs| runs.stale) {
            self.read_runs(false, cx);
        }
    }

    /// Reads the runs from the newest one on, or those after the last row.
    fn read_runs(&mut self, more: bool, cx: &mut Context<Self>) {
        let Some(runs) = &mut self.jobs.runs else {
            return;
        };
        let (job, want) = (runs.job.clone(), runs.want);
        let last = runs.rows.last().filter(|_| more).map(|run| run.id.clone());
        let have = if more { runs.rows.len() } else { 0 };
        runs.stale = false;
        runs.failure = None;
        runs.reading = Some(cx.spawn(async move |entity, cx| {
            let result = read(&entity, &job, last, want.saturating_sub(have), cx).await;
            let _ = entity.update(cx, |state, cx| state.runs_read(more, result, cx));
        }));
        cx.emit(Change::Jobs);
    }

    fn runs_read(
        &mut self,
        more: bool,
        result: Result<(Vec<RunInfo>, bool)>,
        cx: &mut Context<Self>,
    ) {
        let Some(runs) = &mut self.jobs.runs else {
            return;
        };
        runs.reading = None;
        match result {
            Ok((rows, all)) => {
                if !more {
                    runs.rows.clear();
                }
                runs.rows.extend(rows);
                runs.all = all;
            }
            Err(failure) => runs.failure = Some(failure),
        }
        cx.emit(Change::Jobs);
    }

    /// Whether the rows do not fit to what the machine says now.
    fn runs_changed(&self, key: &Key) -> bool {
        let (Some(runs), Some(job)) = (&self.jobs.runs, self.job(key)) else {
            return false;
        };
        if runs.job != *key {
            return false;
        }
        if runs.reading.is_some() || runs.failure.is_some() {
            return true;
        }
        let oldest = runs.rows.last().map(|run| run.created);
        let loaded = |run: &&RunInfo| runs.all || oldest.is_some_and(|at| run.created >= at);
        job.runs()
            .filter(loaded)
            .any(|run| !runs.rows.contains(run))
            || (runs.rows.iter()).any(|row| !row.state.is_over() && job.run(&row.id) != Some(row))
    }

    /// Starts a run. Until the machine has answered, a second click asks for the
    /// same run, also after a restart of the app.
    pub fn run_job(&mut self, job: Key, cx: &mut Context<Self>) {
        let operation = Operation::RunJob(job.clone());
        if self.operation(&operation) == Some(&Delivery::Sending) {
            return;
        }
        let attempts = &mut self.memory.run_attempts;
        let known = attempts.iter().find(|one| one.job == job);
        let again = known.is_some();
        let run = known.map_or_else(Id::random, |one| one.run.clone());
        if !again {
            attempts.push(RunAttempt {
                job: job.clone(),
                run: run.clone(),
            });
        }
        let write = self.write_memory();
        self.set_operation(operation, Delivery::Sending, cx);
        cx.spawn(async move |entity, cx| {
            save_first(&entity, write, cx).await;
            let call = Call::Core(Request::RunJob {
                id: run.clone(),
                job: job.id.clone(),
            });
            let Ok(task) = entity.update(cx, |state, cx| state.call(&job.machine, call, cx)) else {
                return;
            };
            let result = task.await.and_then(|reply| match reply {
                Reply::Run(info) if info.id == run && info.job == job.id => Ok(info),
                _ => Err(Failure::UnexpectedReply),
            });
            let _ = entity.update(cx, |state, cx| match result {
                // Nothing starts now, so the app must not look as if it did.
                Ok(info) if again && info.ended.is_some() => {
                    if state.forget_run_attempt(&job, &run) {
                        let over = Failure::Refused(Problem::other(ALREADY_RAN));
                        let operation = Operation::RunJob(job);
                        state.set_operation(operation, Delivery::NotSent(over), cx);
                    }
                }
                Ok(_) => state.run_started(&job, &run, cx),
                Err(failure) => state.run_not_started(&job, &run, again, failure, cx),
            });
        })
        .detach();
    }

    fn run_started(&mut self, job: &Key, run: &Id, cx: &mut Context<Self>) {
        if self.forget_run_attempt(job, run) {
            self.set_operation(Operation::RunJob(job.clone()), Delivery::Sent, cx);
        }
    }

    fn run_not_started(
        &mut self,
        job: &Key,
        run: &Id,
        again: bool,
        failure: Failure,
        cx: &mut Context<Self>,
    ) {
        let settled = match &failure {
            Failure::Refused(problem) => !again || settles_attempt(problem),
            Failure::Offline => !again,
            Failure::NoAnswer | Failure::UnexpectedReply => false,
        };
        let attempts = &self.memory.run_attempts;
        if !attempts
            .iter()
            .any(|one| one.job == *job && one.run == *run)
        {
            return;
        }
        if settled {
            self.forget_run_attempt(job, run);
        }
        let operation = Operation::RunJob(job.clone());
        self.set_operation(operation, Delivery::NotSent(failure), cx);
    }

    fn forget_run_attempt(&mut self, job: &Key, run: &Id) -> bool {
        let attempts = &mut self.memory.run_attempts;
        let before = attempts.len();
        attempts.retain(|one| one.job != *job || one.run != *run);
        let gone = before != attempts.len();
        if gone {
            self.save();
        }
        gone
    }

    /// Repeats the last step of a failed run. A lost answer is not asked for again,
    /// because the run can have failed once more in the meantime.
    pub fn retry_run(&mut self, run: Key, cx: &mut Context<Self>) {
        self.operate(
            &run.machine,
            Operation::RetryRun(run.clone()),
            Call::Core(Request::RetryRun { run: run.id }),
            cx,
        );
    }

    /// Lets an interrupted run go on. A message that still waits goes first, and
    /// then the run needs this once more. The result is in
    /// [`Operation::Continue`] with the key of the session.
    pub fn continue_run(&mut self, run: &Key, cx: &mut Context<Self>) {
        let waits = self
            .find_run(run)
            .is_some_and(|run| run.state == RunState::Interrupted);
        if let Some(session) = self.run_session(run).filter(|_| waits) {
            self.continue_session(session, cx);
        }
    }

    /// Stops a run that is not over. At rest, the same request would drop messages
    /// that wait. The result is in [`Operation::Stop`] with the key of the session.
    pub fn stop_run(&mut self, run: &Key, cx: &mut Context<Self>) {
        let goes_on = self.find_run(run).is_some_and(|run| !run.state.is_over());
        let session = self.run_session(run).filter(|_| goes_on);
        if let Some(session) = session
            && self
                .session(&session)
                .is_some_and(|row| works(row.session.info.state))
        {
            self.stop(session, cx);
        }
    }

    pub fn pause_job(&mut self, job: Key, paused: bool, cx: &mut Context<Self>) {
        self.operate(
            &job.machine,
            Operation::PauseJob(job.clone()),
            Call::Core(Request::PauseJob {
                job: job.id,
                paused,
            }),
            cx,
        );
    }

    /// Marks the end of a run as seen, when the daemon remembers that.
    pub fn see_run(&mut self, run: &Key, cx: &mut Context<Self>) {
        let Some(machine) = self.machine(&run.machine) else {
            return;
        };
        let unseen = || machine.jobs.values().filter_map(|job| job.unseen.as_ref());
        let listed = unseen()
            .flat_map(|unseen| &unseen.runs)
            .find(|one| one.id == run.id);
        // The daemon sends only the newest ones, but it counts all of them.
        let ended = listed.and_then(|one| one.ended).or_else(|| {
            let found = self.find_run(run)?;
            let unseen = machine.jobs.get(&found.job)?.unseen.as_ref()?;
            (unseen.count as usize > unseen.runs.len())
                .then_some(found.ended)
                .flatten()
        });
        // An interrupted run stays in the list, so its end can be seen already.
        if let Some(ended) = ended
            && let operation = Operation::SeeRun(run.clone(), ended)
            && self.operation(&operation) != Some(&Delivery::Sent)
        {
            self.operate(
                &run.machine,
                operation,
                Call::SeeRun(run.id.clone(), ended),
                cx,
            );
        }
    }

    /// The conversation of a run shows what happened in it.
    pub(super) fn see_run_of(&mut self, tab: &Tab, cx: &mut Context<Self>) {
        if let Tab::Session(key) = tab
            && let Some(id) = self
                .session(key)
                .and_then(|row| row.session.info.run.clone())
        {
            let machine = key.machine.clone();
            self.see_run(&Key { machine, id }, cx);
        }
    }

    pub(super) fn saw_run(&mut self, run: &Key, ended: Moment, cx: &mut Context<Self>) {
        let machines = &mut self.machines;
        if let Some(machine) = machines.iter_mut().find(|one| one.id == run.machine) {
            for job in machine.jobs.values_mut() {
                job.saw(&run.id, ended);
            }
            cx.emit(Change::Catalogue);
        }
    }

    /// Opens the question before a job is removed.
    pub fn ask_remove_job(&mut self, key: Key, cx: &mut Context<Self>) {
        let Some(job) = self.job(&key) else { return };
        let name = job.info.job.name.clone();
        self.put_away_removal();
        if let Some(removal) = self.jobs.removals.iter_mut().find(|one| one.key == key) {
            removal.window = Window::Open;
            removal.unasked = false;
        } else {
            self.operations.remove(&Operation::RemoveJob(key.clone()));
            self.jobs.removals.push(Removal {
                key,
                name,
                delete_here: false,
                delete_pushed: false,
                warnings: Vec::new(),
                report: None,
                unasked: false,
                window: Window::Open,
            });
        }
        cx.emit(Change::Jobs);
    }

    pub fn removal(&self) -> Option<&Removal> {
        (self.jobs.removals.iter()).find(|removal| removal.window == Window::Open)
    }

    fn open_removal(&mut self) -> Option<&mut Removal> {
        (self.jobs.removals.iter_mut()).find(|removal| removal.window == Window::Open)
    }

    /// Closes the window. A removal that has begun goes on.
    fn put_away_removal(&mut self) {
        let Some(key) = self.removal().map(|removal| removal.key.clone()) else {
            return;
        };
        let operation = Operation::RemoveJob(key.clone());
        let on_its_way = match self.operation(&operation) {
            Some(Delivery::Sending) => true,
            // The news came before the answer, which says what stayed.
            Some(Delivery::Sent) => self.removal().is_some_and(|one| one.report.is_none()),
            _ => false,
        };
        if on_its_way {
            if let Some(removal) = self.open_removal() {
                removal.window = Window::Closed;
            }
        } else {
            self.jobs.removals.retain(|removal| removal.key != key);
        }
    }

    /// Then the next one with something to say has its turn.
    pub fn close_removal(&mut self, cx: &mut Context<Self>) {
        self.put_away_removal();
        self.show_waiting_removal();
        cx.emit(Change::Jobs);
    }

    fn show_waiting_removal(&mut self) {
        if self.removal().is_none() {
            let mut all = self.jobs.removals.iter_mut();
            if let Some(next) = all.find(|removal| removal.window == Window::Waits) {
                next.window = Window::Open;
                next.unasked = true;
            }
        }
    }

    /// Other choices need other warnings, so what the user agreed to is forgotten.
    pub fn set_removal(&mut self, delete_here: bool, delete_pushed: bool, cx: &mut Context<Self>) {
        let Some(removal) = self.removal() else {
            return;
        };
        let operation = Operation::RemoveJob(removal.key.clone());
        if matches!(
            self.operation(&operation),
            Some(Delivery::Sending | Delivery::Sent)
        ) {
            return;
        }
        self.operations.remove(&operation);
        if let Some(removal) = self.open_removal() {
            removal.delete_here = delete_here;
            removal.delete_pushed = delete_pushed;
            removal.warnings.clear();
        }
        cx.emit(Change::Jobs);
    }

    /// Removes the job in the open question and agrees to the warnings that it
    /// shows. New warnings come back into the question, and nothing is removed.
    pub fn remove_job(&mut self, cx: &mut Context<Self>) {
        let Some(removal) = self.removal() else {
            return;
        };
        let key = removal.key.clone();
        let operation = Operation::RemoveJob(key.clone());
        if matches!(
            self.operation(&operation),
            Some(Delivery::Sending | Delivery::Sent)
        ) {
            return;
        }
        let call = Call::Core(Request::RemoveJob {
            job: key.id.clone(),
            delete_here: removal.delete_here,
            delete_pushed: removal.delete_pushed,
            anyway: false,
            agreed: removal.warnings.clone(),
        });
        self.set_operation(operation, Delivery::Sending, cx);
        let task = self.call(&key.machine, call, cx);
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |state, cx| state.job_removed(&key, result, cx));
        })
        .detach();
    }

    fn job_removed(&mut self, key: &Key, result: Result<Reply>, cx: &mut Context<Self>) {
        let operation = Operation::RemoveJob(key.clone());
        let at = self.jobs.removals.iter().position(|one| one.key == *key);
        let mut removal = at.map(|at| &mut self.jobs.removals[at]);
        let mut says_more = true;
        let delivery = match result {
            Ok(Reply::JobRemoved(report)) => {
                if let Some(removal) = &mut removal {
                    says_more = removal.left_something(&report);
                    removal.report = Some(report);
                }
                Some(Delivery::Sent)
            }
            Ok(_) => Some(Delivery::NotSent(Failure::UnexpectedReply)),
            Err(Failure::Refused(Problem::JobRemovalWarning { warnings })) => {
                if let Some(removal) = &mut removal {
                    removal.warnings = warnings;
                }
                None
            }
            // The news says that the job is gone, whatever happened to the answer.
            Err(Failure::NoAnswer | Failure::UnexpectedReply)
                if self.operations.get(&operation) == Some(&Delivery::Sent) =>
            {
                says_more = false;
                Some(Delivery::Sent)
            }
            Err(failure) => {
                // The next try asks about everything again.
                if let Some(removal) = &mut removal {
                    removal.warnings.clear();
                }
                Some(Delivery::NotSent(failure))
            }
        };
        if let Some(at) = at
            && self.jobs.removals[at].window == Window::Closed
        {
            if says_more {
                self.jobs.removals[at].window = Window::Waits;
            } else {
                self.jobs.removals.remove(at);
            }
        }
        self.show_waiting_removal();
        if let Some(delivery) = delivery {
            self.set_operation(operation, delivery, cx);
        } else {
            self.operations.remove(&operation);
            cx.emit(Change::Operation(operation));
        }
        cx.emit(Change::Jobs);
    }

    pub fn job_draft(&self, key: &JobDraftKey) -> Option<&JobDraft> {
        self.memory.job_draft(key)
    }

    pub fn job_delivery(&self, key: &JobDraftKey) -> Option<&Delivery> {
        self.jobs.deliveries.get(key)
    }

    /// Whether the form belongs to a request without an answer. It cannot change
    /// until the machine has answered. [`AppState::save_job`] asks again.
    pub fn job_draft_held(&self, key: &JobDraftKey) -> bool {
        self.job_delivery(key) == Some(&Delivery::Sending)
            || self
                .job_draft(key)
                .is_some_and(|draft| draft.attempt.is_some())
    }

    /// The user can have travelled since the app last looked at the time zone.
    pub fn follow_zone(&mut self, cx: &mut Context<Self>) {
        if self.clock.follow_zone() {
            cx.emit(Change::Time);
        }
    }

    /// Opens the form for a new job, with the text of a closed one if there is any.
    pub fn new_job(&mut self, project: Option<String>, place: Place, cx: &mut Context<Self>) -> Id {
        let closed = self.memory.job_drafts.iter().rev().find_map(|draft| {
            let JobDraftKey::New(id) = &draft.key else {
                return None;
            };
            let fits = project.is_none() || draft.form.project == project;
            let free = !self.job_draft_held(&draft.key);
            let open = self.tabs().location(&draft.key.tab()).is_some();
            (fits && free && !open).then(|| id.clone())
        });
        let id = closed.unwrap_or_else(|| {
            let id = Id::random();
            self.memory.job_drafts.push(JobDraft {
                key: JobDraftKey::New(id.clone()),
                form: JobForm {
                    project,
                    ..JobForm::default()
                },
                began: None,
                attempt: None,
                not_sent: false,
            });
            id
        });
        self.open_tab(Tab::NewJob(id.clone()), place, cx);
        id
    }

    /// Opens the form with the settings of a job, or with changes that were not saved.
    pub fn edit_job(&mut self, key: Key, place: Place, cx: &mut Context<Self>) {
        if self.job(&key).is_some() {
            self.open_tab(Tab::EditJob(key), place, cx);
        }
    }

    /// Keeps what the user changes in a form, unless it waits for an answer.
    pub fn set_job_form(&mut self, key: &JobDraftKey, form: JobForm, cx: &mut Context<Self>) {
        if self.job_draft_held(key) {
            return;
        }
        let mut drafts = self.memory.job_drafts.iter_mut();
        if let Some(draft) = drafts.find(|draft| draft.key == *key)
            && draft.form != form
        {
            draft.form = form;
            self.save();
            cx.emit(Change::JobDraft(key.clone()));
        }
    }

    /// Puts the form away for good and closes its tab.
    pub fn cancel_job_draft(&mut self, key: &JobDraftKey, cx: &mut Context<Self>) {
        if self.job_draft_held(key) {
            return;
        }
        self.forget_job_draft(key);
        if let Some((part, index)) = self.tabs().location(&key.tab()) {
            self.update_tabs(|tabs| tabs.close(part, index), cx);
        }
        cx.emit(Change::JobDraft(key.clone()));
    }

    fn forget_job_draft(&mut self, key: &JobDraftKey) {
        self.jobs.deliveries.remove(key);
        self.memory.job_drafts.retain(|draft| draft.key != *key);
        self.save();
    }

    /// The settings that the job got somewhere else since this edit began.
    pub fn job_conflict(&self, key: &JobDraftKey) -> Option<&JobSettings> {
        let JobDraftKey::Edit(job) = key else {
            return None;
        };
        let draft = self.job_draft(key)?;
        let now = &self.job(job)?.info.job;
        let sent = draft.attempt.as_ref().map(|attempt| &attempt.job);
        let same = |known: &JobSettings| ordered(known) == ordered(now);
        let known = [draft.began.as_ref(), sent];
        (!known.into_iter().flatten().any(same)).then_some(now)
    }

    /// The user has seen the other settings, and takes them or keeps the form.
    pub fn settle_job_conflict(&mut self, key: &JobDraftKey, take: bool, cx: &mut Context<Self>) {
        if self.job_draft_held(key) {
            return;
        }
        let (JobDraftKey::Edit(job), Some(now)) = (key, self.job_conflict(key).cloned()) else {
            return;
        };
        let mut drafts = self.memory.job_drafts.iter_mut();
        if let Some(draft) = drafts.find(|draft| draft.key == *key) {
            if take {
                draft.form = JobForm::of(&job.machine, &now);
                draft.not_sent = false;
            }
            draft.began = Some(now);
        }
        self.jobs.deliveries.remove(key);
        self.save();
        cx.emit(Change::JobDraft(key.clone()));
    }

    /// Adds the job of a form, or changes the one that is edited. The id of `job`
    /// is set here. When the last answer got lost, the same request goes again.
    pub fn save_job(
        &mut self,
        key: JobDraftKey,
        machine: MachineId,
        mut job: JobSettings,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.job_draft(&key) else {
            return;
        };
        if self.job_delivery(&key) == Some(&Delivery::Sending) {
            return;
        }
        let again = draft.attempt.is_some();
        let attempt = draft.attempt.clone().unwrap_or_else(|| {
            job.id = match &key {
                JobDraftKey::New(_) => Id::random(),
                JobDraftKey::Edit(job) => job.id.clone(),
            };
            let machine = match &key {
                JobDraftKey::New(_) => machine,
                JobDraftKey::Edit(job) => job.machine.clone(),
            };
            JobAttempt { machine, job }
        });
        let conflict = self
            .job_conflict(&key)
            .is_some_and(|now| *now != attempt.job);
        let mut drafts = self.memory.job_drafts.iter_mut();
        if let Some(draft) = drafts.find(|draft| draft.key == key) {
            draft.attempt = (!conflict).then(|| attempt.clone());
            draft.not_sent = conflict;
        }
        if conflict {
            self.save();
            let failure = Failure::Refused(Problem::other(CHANGED_ELSEWHERE));
            self.set_job_delivery(&key, Delivery::NotSent(failure), cx);
            return;
        }
        let write = self.write_memory();
        self.set_job_delivery(&key, Delivery::Sending, cx);
        cx.spawn(async move |entity, cx| {
            save_first(&entity, write, cx).await;
            let job = attempt.job.clone();
            let call = Call::Core(match &key {
                JobDraftKey::New(_) => Request::AddJob(job),
                JobDraftKey::Edit(_) => Request::ChangeJob(job),
            });
            let Ok(task) = entity.update(cx, |state, cx| state.call(&attempt.machine, call, cx))
            else {
                return;
            };
            let result = task.await.and_then(|reply| match reply {
                Reply::Job(info) if info.job.id == attempt.job.id => Ok(info),
                _ => Err(Failure::UnexpectedReply),
            });
            let _ = entity.update(cx, |state, cx| match result {
                Ok(info) => state.job_saved(&key, &attempt, Some(info.into()), cx),
                Err(failure) => state.job_not_saved(&key, &attempt, again, failure, cx),
            });
        })
        .detach();
    }

    fn set_job_delivery(&mut self, key: &JobDraftKey, delivery: Delivery, cx: &mut Context<Self>) {
        self.jobs.deliveries.insert(key.clone(), delivery);
        cx.emit(Change::JobDraft(key.clone()));
    }

    /// The machine has the job. The Jobs page takes the place of the form.
    fn job_saved(
        &mut self,
        key: &JobDraftKey,
        attempt: &JobAttempt,
        job: Option<Job>,
        cx: &mut Context<Self>,
    ) {
        if self.sent_job(key) != Some(attempt) {
            return;
        }
        let saved = Key {
            machine: attempt.machine.clone(),
            id: attempt.job.id.clone(),
        };
        let machines = &mut self.machines;
        if let Some(job) = job
            && let Some(machine) = machines.iter_mut().find(|one| one.id == saved.machine)
        {
            machine.jobs.entry(saved.id.clone()).or_insert(job);
            cx.emit(Change::Catalogue);
        }
        self.forget_job_draft(key);
        let form = key.tab();
        if self.tabs().active_part().active() == &form {
            self.choose_job(saved, None, cx);
            self.update_tabs(
                |tabs| {
                    tabs.replace(&form, Tab::Jobs);
                    tabs.open(Tab::Jobs, Place::Current);
                },
                cx,
            );
        } else {
            self.update_tabs(|tabs| tabs.replace(&form, Tab::Jobs), cx);
        }
        cx.emit(Change::JobDraft(key.clone()));
    }

    /// Only a form that surely changed nothing is free again.
    fn job_not_saved(
        &mut self,
        key: &JobDraftKey,
        attempt: &JobAttempt,
        again: bool,
        failure: Failure,
        cx: &mut Context<Self>,
    ) {
        if self.sent_job(key) != Some(attempt) {
            return;
        }
        let machine = self.machine(&attempt.machine);
        // The news would have the job by now if an earlier try had worked.
        let missing = machine.is_some_and(|machine| {
            machine.connected
                && machine
                    .jobs
                    .get(&attempt.job.id)
                    .is_none_or(|job| job.info.job != attempt.job)
        });
        let settled = match &failure {
            Failure::Refused(problem) => !again || missing || settles_attempt(problem),
            Failure::Offline => !again,
            Failure::NoAnswer | Failure::UnexpectedReply => false,
        };
        let mut drafts = self.memory.job_drafts.iter_mut();
        if let Some(draft) = drafts.find(|draft| draft.key == *key) {
            draft.not_sent = true;
            if settled {
                draft.attempt = None;
            }
        }
        self.save();
        self.set_job_delivery(key, Delivery::NotSent(failure), cx);
    }

    fn sent_job(&self, key: &JobDraftKey) -> Option<&JobAttempt> {
        self.job_draft(key)?.attempt.as_ref()
    }

    /// Gives each open form its draft. A form without changes follows the job.
    pub(super) fn sync_job_forms(&mut self, cx: &mut Context<Self>) {
        let open: Vec<_> = self
            .tabs()
            .tree
            .parts()
            .flat_map(|part| &part.tabs)
            .filter_map(JobDraftKey::of)
            .collect();
        for key in open {
            let old = self.job_draft(&key);
            let fresh = match &key {
                JobDraftKey::New(_) if old.is_none() => (JobForm::default(), None),
                JobDraftKey::New(_) => continue,
                JobDraftKey::Edit(job) => {
                    let Some(now) = self.job(job).map(|job| job.info.job.clone()) else {
                        continue;
                    };
                    let same = old.is_some_and(|draft| {
                        !draft.is_untouched()
                            || draft.attempt.is_some()
                            || draft.began.as_ref() == Some(&now)
                    });
                    if same {
                        continue;
                    }
                    (JobForm::of(&job.machine, &now), Some(now))
                }
            };
            self.memory.job_drafts.retain(|draft| draft.key != key);
            self.memory.job_drafts.push(JobDraft {
                key: key.clone(),
                form: fresh.0,
                began: fresh.1,
                attempt: None,
                not_sent: false,
            });
            self.save();
            cx.emit(Change::JobDraft(key));
        }
    }

    /// A form in which the user has changed nothing goes with its tab.
    pub(super) fn close_job_form(&mut self, tab: &Tab) {
        if let Some(key) = JobDraftKey::of(tab)
            && !self.job_draft_held(&key)
            && self.job_draft(&key).is_some_and(JobDraft::is_untouched)
        {
            self.forget_job_draft(&key);
        }
    }

    /// What the news about a job means for the things that wait for it.
    pub(super) fn job_changed(&mut self, key: &Key, old: Option<&Job>, cx: &mut Context<Self>) {
        let Some(job) = self.job(key).cloned() else {
            return;
        };
        self.runs_moved(key, old, &job);
        self.operations
            .retain(|operation, delivery| match operation {
                Operation::PauseJob(one) if one == key => {
                    old.is_some_and(|old| old.info.paused == job.info.paused)
                }
                Operation::RunJob(one) if one == key => {
                    *delivery != Delivery::NotSent(Failure::Refused(Problem::JobBusy))
                        || job.info.active_run.is_some()
                }
                Operation::RetryRun(run) if run.machine == key.machine => {
                    let before = old.and_then(|old| old.run(&run.id));
                    job.run(&run.id).is_none_or(|now| {
                        now.state == RunState::Failed
                            && before.is_none_or(|before| before.ended == now.ended)
                    })
                }
                _ => true,
            });
        let attempts = self.memory.run_attempts.iter();
        let started = attempts
            .filter(|one| one.job == *key && job.run(&one.run).is_some())
            .map(|one| one.run.clone())
            .next();
        if let Some(run) = started {
            self.run_started(key, &run, cx);
        }
        let drafts = self.memory.job_drafts.iter();
        let arrived: Vec<_> = drafts
            .filter_map(|draft| {
                let attempt = draft.attempt.as_ref()?;
                let here = attempt.machine == key.machine && attempt.job.id == key.id;
                let done = match draft.key {
                    JobDraftKey::New(_) => true,
                    JobDraftKey::Edit(_) => ordered(&attempt.job) == ordered(&job.info.job),
                };
                (here && done).then(|| (draft.key.clone(), attempt.clone()))
            })
            .collect();
        for (draft, attempt) in arrived {
            self.job_saved(&draft, &attempt, None, cx);
        }
        if self.runs_changed(key)
            && let Some(runs) = &mut self.jobs.runs
        {
            runs.stale = true;
        }
        // Until they are read again, the rows say nothing older than the news.
        if let Some(runs) = self.jobs.runs.as_mut().filter(|runs| runs.job == *key) {
            for row in &mut runs.rows {
                if let Some(now) = job.run(&row.id) {
                    *row = now.clone();
                }
            }
        }
    }

    /// A run that has another state or another end is not in the work any more that
    /// the last Stop or Continue was about, even when its session looks the same.
    fn runs_moved(&mut self, key: &Key, old: Option<&Job>, now: &Job) {
        let loaded = self.jobs.runs.as_ref().filter(|runs| runs.job == *key);
        let loaded = loaded.map_or(&[][..], |runs| &runs.rows);
        let before = |id: &Id| {
            let known = old.and_then(|old| old.run(id));
            known.or_else(|| loaded.iter().find(|run| run.id == *id))
        };
        let mut moved = Vec::new();
        let mut resumed = Vec::new();
        for run in now.runs() {
            let before = before(&run.id);
            if before.is_none_or(|old| (old.state, old.ended) != (run.state, run.ended)) {
                moved.extend(run.session.clone());
                if before.is_some_and(|old| old.state.is_over()) {
                    resumed.push(run.id.clone());
                }
            }
        }
        // A run that has left the news has ended.
        let gone = old.into_iter().flat_map(Job::runs);
        let gone = gone.filter(|run| !run.state.is_over() && now.run(&run.id).is_none());
        moved.extend(gone.filter_map(|run| run.session.clone()));
        let here = |one: &Key| one.machine == key.machine && moved.contains(&one.id);
        self.operations.retain(|operation, delivery| {
            !matches!(operation, Operation::Continue(one) if here(one))
                && !matches!(operation, Operation::Stop(one)
                    if here(one) && *delivery != Delivery::Sending)
        });
        let operations = &self.operations;
        self.stops
            .retain(|one, _| !here(one) || operations.contains_key(&Operation::Stop(one.clone())));
        let machine = &key.machine;
        (self.jobs.resumed).extend(resumed.into_iter().map(|id| Key {
            machine: machine.clone(),
            id,
        }));
    }

    /// The rows of a machine can be old after it was away.
    pub(super) fn forget_runs_of(&mut self, machine: &MachineId) {
        let runs = self.jobs.runs.as_mut();
        if let Some(runs) = runs.filter(|runs| runs.job.machine == *machine) {
            runs.stale = true;
        }
    }

    /// Jobs that were removed. Changes that the user wrote wait as a new job.
    pub(super) fn forget_jobs(&mut self, gone: impl Fn(&Key) -> bool, cx: &mut Context<Self>) {
        let removed: Vec<_> = (self.operations.keys())
            .filter(|operation| matches!(operation, Operation::RemoveJob(key) if gone(key)))
            .cloned()
            .collect();
        for operation in removed {
            self.set_operation(operation, Delivery::Sent, cx);
        }
        self.operations.retain(|operation, _| {
            !matches!(operation, Operation::PauseJob(key) | Operation::RunJob(key) if gone(key))
        });
        let attempts = self.memory.run_attempts.len();
        self.memory.run_attempts.retain(|one| !gone(&one.job));
        let mut changed = attempts != self.memory.run_attempts.len();
        for mut draft in std::mem::take(&mut self.memory.job_drafts) {
            if let JobDraftKey::Edit(key) = &draft.key
                && gone(key)
            {
                self.jobs.deliveries.remove(&draft.key);
                changed = true;
                if draft.is_untouched() {
                    continue;
                }
                draft.key = JobDraftKey::New(Id::random());
                draft.attempt = None;
                draft.began = None;
                draft.form.when.since = None;
                draft.not_sent = true;
            }
            self.memory.job_drafts.push(draft);
        }
        if changed {
            self.save();
        }
        self.update_tabs(
            |tabs| tabs.retain(|tab| !matches!(tab, Tab::EditJob(key) if gone(key))),
            cx,
        );
    }
}

/// The days of a job can come in any order, and the usual mode needs no name.
fn ordered(job: &JobSettings) -> JobSettings {
    let mut job = job.clone();
    if let Repeat::Days { days, .. } = &mut job.schedule.repeat {
        days.sort_by_key(|day| *day as u8);
        days.dedup();
    }
    job.permission = Some(job.mode());
    job
}

/// Reads so many runs, in pages that the daemon can answer.
async fn read(
    entity: &WeakEntity<AppState>,
    job: &Key,
    mut before: Option<Id>,
    want: usize,
    cx: &mut AsyncApp,
) -> Result<(Vec<RunInfo>, bool)> {
    let mut rows: Vec<RunInfo> = Vec::new();
    while rows.len() < want {
        let most = u32::try_from(want - rows.len()).unwrap_or(u32::MAX);
        let most = most.min(RUNS_PAGE);
        let call = Call::Core(Request::Runs {
            job: job.id.clone(),
            before: before.clone(),
            most,
        });
        let reply = entity
            .update(cx, |state, cx| state.call(&job.machine, call, cx))
            .map_err(|_| Failure::NoAnswer)?;
        let Reply::Runs(page) = reply.await? else {
            return Err(Failure::UnexpectedReply);
        };
        if page.iter().any(|run| run.job != job.id) {
            return Err(Failure::UnexpectedReply);
        }
        let all = page.len() < most as usize;
        rows.extend(page);
        if all {
            return Ok((rows, true));
        }
        before = rows.last().map(|run| run.id.clone());
    }
    Ok((rows, false))
}
