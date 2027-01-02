//! One session: its workspace, its agent and the messages to it.
//!
//! A task of its own takes care of the work of each session. Requests about
//! its work come to it one after the other.
//!
//! # A message never reaches the agent twice, and finished work is never lost
//!
//! Three rules make this true:
//!
//! 1. **Only one send can be attempted.** A message is `waiting` in the
//!    database. `take_message` returns its text and file references only after
//!    it saves `sending` on disk. A message can go back to `waiting` only
//!    when we know it never left the daemon.
//! 2. **When we do not know, we do not send.** A new daemon turns every
//!    `sending` into `unknown`, and nothing leads back from there. The user sees
//!    "interrupted" and decides.
//! 3. **What belongs together is saved together.** The end of a message, the
//!    last pieces of the answer and the new state of the session are one
//!    transaction.
//!
//! The daemon can die at every point, because of `kill -9` or a power cut:
//!
//! | It dies ... | On the disk | The next start |
//! | --- | --- | --- |
//! | between pieces of an upload, or before the message is saved | no message, only any unclaimed uploads | removes those uploads. The device can upload them again from offset zero |
//! | after the message is saved, before the device gets the answer | `waiting` and its complete files | resumes ordinary messages and pauses the queue. A repeat with the same id does no new work |
//! | while the workspace is made or the setup runs | `waiting`, no start commit | ends what still runs. When ordinary work resumes, it removes the half workspace and makes a new one |
//! | while the agent starts, or before its conversation is saved | `waiting` | starts the agent again for ordinary work. An empty conversation may stay behind |
//! | after `sending` is saved, before the prompt is sent | `sending` and its files | `unknown`. The user is told that the message may have arrived |
//! | while the agent works | `sending`, and the answer up to 300 ms ago | `unknown`. The workspace and this part of the answer are kept |
//! | while a question waits, or after its answer is saved | `sending` | `unknown`, and the question is closed without an answer |
//! | after a turn finishes with an open question | `done` and an open question | keeps the question open without starting an agent |
//! | after the last late answer is saved | the answer and any retry message | sends the waiting message by the usual rules. Any automatic permission is forgotten |
//! | after the agent is done, before that is saved | `sending` | `unknown`. The work is in the workspace |
//! | after `done` is saved | `done` | the answer is kept and any queued follow-ups are paused |
//! | while the session is deleted | marked as "deleting", with file rows until the files are gone | goes on with deleting. Nothing is sent |
//!
//! With `kill -9` nothing that was saved is lost. A power cut can also lose the
//! last pieces of an answer, because these are not forced onto the disk one by
//! one. It cannot lose `sending`, `done` or a new message and its files.
//! A file that cannot be read leaves the message waiting and the user is told.
//!
//! Before anything is sent, a new daemon ends all programs of the old one, so
//! a recovered session does not get a second agent.
//!
//! An agent that ends or hangs while the daemon goes on is the same case: the
//! message becomes `unknown`.
//!
//! With a full disk, no message can become `sending`, so none is sent. The end
//! of a message that is already sent is kept in memory and saved later, see
//! `owed`. When the daemon dies before that, the message is `unknown`.
//!
//! # What still waits is sent only when the user wants it
//!
//! Sometimes a message waits behind another one, because the first one could not
//! be sent. `Say` and `Continue` send ordinary waiting messages in order. But
//! after an interruption, a cancel, a refusal, a limit or an error, nothing is
//! sent by itself any more: the user wrote the next message before knowing this.
//! The history then names what waits.
//!
//! Opted-in queued messages enter the history when taken for sending. A good
//! turn or a successful job can release them. After a stop or restart, only
//! Continue unpauses them.
//!
//! # A talk is no order
//!
//! A run that was stopped or interrupted waits for the user. A message to its agent
//! is only a talk then: the run still waits, and also its task, if the agent did not
//! get it yet. Only `Continue` goes on with the run, and so with everything that is
//! published at its end. When a message of the user still waits, `Continue` sends
//! this one and nothing else. And while the run works, such a message waits until the
//! run is over.

mod collector;
mod delete;
mod open;
mod owed;
mod prepare;
mod run;
mod turn;

pub(crate) use open::checkout;

use std::{
    collections::HashMap,
    io::{self, Read},
    path::Path,
    pin::pin,
    sync::Arc,
};

use essorun_agent::{AgentEvent, PromptFile, TurnEnd};
use essorun_core::{
    api::{DeleteReview, Item, Moment, Problem, Reply, RunState, SessionState},
    id::Id,
    permission::Permission,
};
use essorun_store::{
    Result,
    daemon::{
        Attached, Change, DaemonStore, Details, LatePermission, Retried, Run, RunChange, Said,
    },
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Duration, Instant, sleep, sleep_until},
};

use self::{
    collector::Collector,
    open::Live,
    owed::{Debts, Owed},
    prepare::Git,
};
use crate::{
    hub::{Hub, notice},
    log, permission,
    places::{Rest, Seat},
    point, words,
};

pub use self::{
    delete::reason_against as deletion_warning,
    open::{Needs, open_project},
    run::saved_remote,
};

pub type Answer = oneshot::Sender<Reply>;

/// What the task of a session can be asked.
#[derive(Debug)]
pub enum Command {
    /// There is a waiting message.
    Go,
    Say {
        id: Id,
        text: String,
        files: Vec<Id>,
        queue: bool,
        reply: Answer,
    },
    TakeBack {
        id: Id,
        message: Id,
        reply: Answer,
    },
    Answer {
        question: u64,
        choice: String,
        reply: Answer,
    },
    Set {
        setting: String,
        value: String,
        reply: Answer,
    },
    ChangePermission {
        permission: Permission,
        by_phone: bool,
        reply: Answer,
    },
    Cancel {
        requested: Instant,
        wait: bool,
        reply: Answer,
    },
    /// Send what still waits, or go on with an interrupted run.
    Continue {
        reply: Answer,
    },
    /// Do the failed last step of a run again.
    Retry {
        reply: Answer,
    },
    Archive {
        archived: bool,
        reply: Answer,
    },
    Delete {
        anyway: bool,
        reply: Answer,
    },
    DeleteWithJob {
        anyway: bool,
        reply: Answer,
    },
    DeleteReviewed {
        review: DeleteReview,
        reply: Answer,
    },
}

/// Why the work on a message does not go on.
#[derive(Debug)]
enum Break {
    /// The message was not sent. The text is for the user.
    Failed(String),
    /// The user stopped it before the message was sent.
    Cancelled {
        wait: bool,
        reply: Answer,
    },
    Delete(Answer),
    /// The daemon ends.
    Stopping,
    /// The database does not work, so nothing may go on.
    Broken,
}

/// What a session does next.
enum Next {
    Rest,
    Work,
    Delete { anyway: bool, reply: Answer },
    DeleteReviewed { review: DeleteReview, reply: Answer },
    End,
}

pub struct Session {
    id: Id,
    hub: Arc<Hub>,
    inbox: mpsc::Receiver<Command>,
    cancel_finished: Option<Instant>,
    queue_cancel_until: Option<Instant>,
    /// The stop still has to be saved. Its grace begins when its debt is paid.
    stop_pending: bool,
    stop_answers: Vec<Answer>,
    git: Git,
    /// What the agent said and what is not in `debts` yet.
    collector: Collector,
    /// What has to be saved.
    debts: Debts,
    /// Permissions by retry message. They live only in this daemon.
    late_permissions: HashMap<Id, Vec<LatePermission>>,
    /// The agent is done, and the user wants the next message to be sent. That
    /// happens as soon as everything is saved.
    goes_on: bool,
    /// The run to which this session belongs, while the session works on it.
    /// `None` when there is none or when it is over.
    run: Option<Run>,
    /// There is a run, and it waits until the user goes on with it. What the user
    /// and the agent say now is only a talk.
    run_waits: bool,
    // The order counts: the agent is dropped before its seat.
    live: Option<Live>,
    seat: Option<Arc<Seat>>,
}

fn tell(reply: Answer, what: Reply) {
    // The device may be gone. The work is done anyway.
    let _ = reply.send(what);
}

const QUEUE_CANCEL_GRACE: Duration = Duration::from_secs(2);

fn cancel_keeps_queue(until: Option<Instant>, requested: Instant) -> bool {
    until.is_some_and(|until| requested <= until)
}

async fn next_command(
    inbox: &mut mpsc::Receiver<Command>,
    cancel_finished: Option<Instant>,
) -> Option<Command> {
    loop {
        match inbox.recv().await? {
            // A second cancel during reopening belongs to the same stop.
            Command::Cancel {
                requested, reply, ..
            } if cancel_finished.is_some_and(|finished| requested <= finished) => {
                tell(reply, Reply::Done);
            }
            command => return Some(command),
        }
    }
}

fn problem(problem: Problem) -> Reply {
    Reply::Problem(problem)
}

impl Session {
    pub fn new(id: Id, hub: Arc<Hub>, inbox: mpsc::Receiver<Command>) -> Self {
        Self {
            id,
            hub,
            inbox,
            cancel_finished: None,
            queue_cancel_until: None,
            stop_pending: false,
            stop_answers: Vec::new(),
            git: Git::default(),
            collector: Collector::default(),
            debts: Debts::default(),
            late_permissions: HashMap::new(),
            goes_on: false,
            run: None,
            run_waits: false,
            live: None,
            seat: None,
        }
    }

    /// Runs until the session is deleted or the daemon ends.
    pub async fn run(mut self, reopen_work: bool) {
        let mut next = if reopen_work {
            self.finish_recovering_work().await
        } else {
            Next::Rest
        };
        loop {
            next = match next {
                Next::Rest => self.rest().await,
                Next::Work => self.work().await,
                Next::Delete { anyway, reply } => {
                    let gone = self.delete(anyway, reply).await;
                    self.answer_stops().await;
                    if gone {
                        return;
                    }
                    Next::Rest
                }
                Next::DeleteReviewed { review, reply } => {
                    if self.delete_reviewed(review, reply).await {
                        return;
                    }
                    Next::Rest
                }
                Next::End => break,
            };
        }
        self.close_agent().await;
        // The last words of an idle agent. After a delete there are none.
        let _ = self.flush().await;
        // A normal end of the daemon does not stop Git in the middle either. It
        // does not wait for ever, see `Daemon::finish`.
        let _git_is_done = self.git.lock().await;
    }

    async fn finish_recovering_work(&mut self) -> Next {
        point("before-reopening-recovered-work");
        self.put_back_recovered_work().await;
        self.reopen_stopped_work().await;
        point("recovered-work-opened");
        self.owe(|items| Owed::Recovered { items });
        let mut stop = pin!(self.hub.stopped());
        loop {
            match self.settle().await {
                Ok(true) => return Next::Rest,
                Err(_) => return Next::End,
                Ok(false) => tokio::select! {
                    () = &mut stop => return Next::End,
                    () = sleep(owed::PAUSE) => {}
                },
            }
        }
    }

    /// Puts a step into the list of what has to be saved, behind everything that
    /// the agent said before it.
    fn owe(&mut self, step: impl FnOnce(Vec<Item>) -> Owed) {
        let bytes = self.collector.bytes();
        self.debts.add(step(self.collector.take()), bytes);
    }

    /// Saves as much of the list as possible, and tells the devices. `false`
    /// means that the disk does not take it now.
    async fn settle(&mut self) -> Result<bool, Break> {
        while let Some(first) = self.debts.first() {
            let id = self.id.clone();
            let saves_stop = first.saves_stop();
            let saved = self
                .hub
                .database
                .change(move |store| first.save(store, &id));
            match saved.await {
                Ok(()) => {
                    self.debts.first_is_saved();
                    if saves_stop {
                        self.stop_pending = false;
                        self.queue_cancel_until = Some(Instant::now() + QUEUE_CANCEL_GRACE);
                    }
                    self.hub.news.tell(&self.id);
                }
                Err(error) if error.is_temporary() => {
                    if self.debts.failed() {
                        log::store("something could not be saved, so it is tried again", &error);
                    }
                    return Ok(false);
                }
                Err(error) => return Err(broken(&error)),
            }
        }
        self.debts.all_is_saved();
        Ok(true)
    }

    /// Waits until everything is saved, and answers the devices meanwhile.
    async fn settle_patiently(&mut self) -> Result<(), Break> {
        while !self.settle().await? {
            self.patiently(sleep(owed::PAUSE)).await?;
        }
        Ok(())
    }

    /// Saves the pieces that were collected. When that does not work now, they
    /// are kept.
    async fn flush(&mut self) -> Result<(), Break> {
        if self.collector.since().is_some() {
            self.owe(|items| Owed::Pieces { items });
        }
        self.settle().await?;
        Ok(())
    }

    /// The next step needs this state on the disk.
    async fn set_state(&mut self, next: Change) -> Result<(), Break> {
        self.owe(|items| Owed::State { items, next });
        self.settle_patiently().await
    }

    /// Saves something that the next step needs. Nothing is sent before that.
    async fn save<T: Send + 'static>(
        &mut self,
        work: impl Fn(&mut DaemonStore) -> Result<T> + Send + Sync + 'static,
    ) -> Result<T, Break> {
        let work = Arc::new(work);
        loop {
            let again = work.clone();
            match self.hub.database.change(move |store| again(store)).await {
                Ok(result) => {
                    self.hub.news.tell(&self.id);
                    return Ok(result);
                }
                Err(error) if error.is_temporary() => {
                    self.patiently(sleep(owed::PAUSE)).await?;
                }
                Err(error) => return Err(broken(&error)),
            }
        }
    }

    /// Asks the thread that also makes the changes, so nothing is missed.
    async fn look_up<T: Send + 'static>(
        &self,
        look: impl FnOnce(&mut DaemonStore, &Id) -> Result<T> + Send + 'static,
    ) -> Result<T, Break> {
        let id = self.id.clone();
        let found = self.hub.database.change(move |store| look(store, &id));
        found.await.map_err(|error| broken(&error))
    }

    async fn details(&self) -> Result<Details, Break> {
        let details = self.look_up(|store, id| store.details(id)).await?;
        details.ok_or(Break::Broken)
    }

    /// The beginnings of the messages that go to the agent now. While the run waits
    /// for the user, its task is not one of them.
    async fn ready_messages(&self) -> Result<Vec<String>, Break> {
        self.look_up(|store, id| store.ready_messages(id)).await
    }

    /// The same for what the user wrote. The task of a run and the messages of
    /// Essorun itself are not there.
    async fn waiting_from_user(&self) -> Result<Vec<String>, Break> {
        self.look_up(|store, id| store.waiting_from_user(id)).await
    }

    /// The agent did not get the task of the run yet.
    async fn task_waits(&self) -> Result<bool, Break> {
        self.look_up(|store, id| store.task_waits(id)).await
    }

    /// What the user can do when the work stops here. It is the end of a text.
    async fn what_now(&self) -> Result<String, Break> {
        let waits = self.run.is_some() || self.run_waits;
        let waiting = self.waiting_from_user().await?;
        Ok(words::what_now(&waiting, waits.then_some(&self.id)))
    }

    /// Nothing is to do. The agent may still be open, for the next message.
    async fn rest(&mut self) -> Next {
        let mut stopped = pin!(self.hub.stopped());
        let idle_until = Instant::now() + self.hub.limits.idle;
        loop {
            if self.debts.is_empty() {
                if std::mem::take(&mut self.goes_on) {
                    return Next::Work;
                }
                // A request can fill the queue while Ready waits for disk space.
                match self.look_up(|store, id| store.queue_is_ready(id)).await {
                    Ok(true) => return Next::Work,
                    Ok(false) => {}
                    Err(_) => return Next::End,
                }
            }
            let flush_at = self
                .collector
                .since()
                .map(|since| since + self.hub.limits.collect);
            let again_at = self.debts.again_at();
            let is_open = self.live.is_some();
            tokio::select! {
                () = &mut stopped => return Next::End,
                command = next_command(&mut self.inbox, self.cancel_finished) => {
                    let Some(command) = command else { return Next::End };
                    if let Some(next) = self.answer_at_rest(command).await {
                        return next;
                    }
                }
                event = next_event(&mut self.live) => match event {
                    AgentEvent::Gone => {
                        log::session(&self.id, "the idle agent is gone");
                        self.collector.push(notice(
                            "The agent ended while it had nothing to do. It starts again with your \
                             next message.",
                        ));
                        self.note_last_words().await;
                        self.close_agent().await;
                        if self.pause_queue(false).await.is_err() {
                            return Next::End;
                        }
                    }
                    // Nobody is there who could answer, so it is refused.
                    AgentEvent::Permission(ask) => ask.refuse(),
                    other => self.note(other),
                },
                () = must_leave(self.seat.as_deref()), if is_open => {
                    self.close_agent().await;
                }
                () = sleep_until(idle_until), if is_open => {
                    self.close_agent().await;
                }
                () = at(flush_at) => {
                    if self.flush().await.is_err() {
                        return Next::End;
                    }
                }
                () = at(again_at) => match self.settle().await {
                    Ok(_) => {}
                    Err(_) => return Next::End,
                }
            }
        }
    }

    /// Keeps what the agent said, until it is saved.
    fn note(&mut self, event: AgentEvent) {
        match (event, &mut self.live) {
            (AgentEvent::Settings(settings), Some(live)) => live.settings = settings,
            (event, _) => self.collector.add(event),
        }
    }

    /// The agent ended by itself. What it wrote as errors is the best hint why.
    async fn note_last_words(&mut self) {
        let Some(live) = &self.live else { return };
        let words = live.agent.stderr().await;
        if !words.trim().is_empty() {
            let text = format!("The last words of the agent:\n{}", words.trim_end());
            self.collector.push(notice(text));
        }
    }

    async fn answer_at_rest(&mut self, command: Command) -> Option<Next> {
        match command {
            Command::Go => return Some(Next::Work),
            Command::Say {
                id,
                text,
                files,
                queue,
                reply,
            } => {
                return self
                    .start_work(reply, Some(id.clone()), move |store, session, next, now| {
                        if queue {
                            store.enqueue(session, &id, &text, &files, Some(next), now)
                        } else {
                            store.say(session, &id, &text, &files, next, now)
                        }
                    })
                    .await;
            }
            Command::Continue { reply } => {
                match self.look_up(|store, id| store.has_late_questions(id)).await {
                    Ok(true) => {
                        tell(reply, reply_to_say(Ok(Said::NeedsAnswer), &self.id, None));
                        return None;
                    }
                    Ok(false) => {}
                    Err(_) => {
                        tell(reply, stopping());
                        return Some(Next::End);
                    }
                }
                if let Err(reason) = self.resume_work_on_request(RunState::Interrupted).await {
                    tell(reply, problem(Problem::other(reason)));
                    return None;
                }
                return self
                    .start_work(reply, None, |store, session, next, now| {
                        store.go_on(session, next, words::GO_ON, now)
                    })
                    .await;
            }
            Command::Retry { reply } => {
                if let Err(reason) = self.resume_work_on_request(RunState::Failed).await {
                    tell(reply, problem(Problem::other(reason)));
                    return None;
                }
                if self.retry(reply).await {
                    return Some(Next::Work);
                }
            }
            Command::Delete { anyway, reply } | Command::DeleteWithJob { anyway, reply } => {
                return Some(Next::Delete { anyway, reply });
            }
            Command::DeleteReviewed { review, reply } => {
                return Some(Next::DeleteReviewed { review, reply });
            }
            Command::TakeBack { id, message, reply } => {
                self.take_back(id, message, reply).await;
            }
            Command::Answer {
                question,
                choice,
                reply,
            } => {
                return self.answer_at_rest_question(question, choice, reply).await;
            }
            Command::Cancel {
                wait,
                reply,
                requested,
            } => match self.cancel_at_rest(wait, requested).await {
                Ok(answer) => tell(reply, answer),
                Err(_) => return Some(Next::End),
            },
            Command::Set {
                setting,
                value,
                reply,
            } => {
                let set = match &mut self.live {
                    Some(live) => live.set(&setting, &value).await,
                    // It is checked when the agent is open again.
                    None => Ok(()),
                };
                match set {
                    Ok(()) => tell(reply, self.choose(setting, value).await),
                    Err(error) => tell(reply, problem(Problem::other(error))),
                }
            }
            Command::ChangePermission {
                permission,
                by_phone,
                reply,
            } => {
                let answer = self.change_permission(permission, by_phone).await;
                // An agent that had more freedom does not stay open.
                if matches!(answer, Reply::Session(_)) && self.has_other_mode(permission) {
                    self.close_agent().await;
                }
                tell(reply, answer);
            }
            Command::Archive { archived, reply } => {
                if archived {
                    self.close_agent().await;
                }
                tell(reply, self.archive(archived).await);
            }
        }
        None
    }

    /// Nothing is done now, so this drops the messages that wait. When only the task
    /// of a run waits, the run is over with it.
    async fn cancel_at_rest(&mut self, wait: bool, requested: Instant) -> Result<Reply, Break> {
        let keep_queue =
            !wait && (self.stop_pending || cancel_keeps_queue(self.queue_cancel_until, requested));
        let waiting = move |store: &mut DaemonStore, id: &Id| {
            if keep_queue {
                store.ordinary_waiting(id)
            } else {
                store.waiting(id)
            }
        };
        if self
            .look_up(|store, id| store.has_late_questions(id))
            .await?
        {
            let waiting = self.look_up(waiting).await?;
            let mut text = "You closed the unanswered questions.".to_string();
            if !waiting.is_empty() {
                text.push(' ');
                text.push_str(&words::dropped(&waiting));
            }
            let mut next = Change::because(SessionState::Ready, text).with_paused_queue();
            if self
                .look_up(|store, id| store.run(id))
                .await?
                .is_some_and(|run| run.info.state == RunState::NeedsYou)
            {
                next = next.with_run(RunChange::because(
                    RunState::Interrupted,
                    words::YOU_STOPPED_IT,
                ));
            }
            let id = self.id.clone();
            return Ok(self
                .short_change(move |store| {
                    store
                        .drop_waiting(&id, &next, Moment::now(), keep_queue)
                        .map(|_| ())
                })
                .await);
        }
        if wait {
            self.run = self
                .look_up(|store, id| store.run(id))
                .await?
                .filter(|run| !run.info.state.is_over());
            let stopped = if self.run.is_some() {
                self.goes_on = false;
                let stopped = self.stopped_before_sending(None).await?;
                if stopped {
                    self.reopen_after_cancel().await;
                }
                stopped
            } else {
                true
            };
            self.run = None;
            self.close_agent().await;
            let _git_is_done = self.git.lock().await;
            return Ok(stop_reply(stopped));
        }
        let waiting = self.look_up(waiting).await?;
        if waiting.is_empty() {
            return Ok(Reply::Done);
        }
        let run = self.look_up(|store, id| store.run(id)).await?;
        if std::mem::take(&mut self.goes_on) {
            // The agent was done, but the disk was full, so the next message
            // was not sent yet. This is still the time before sending.
            self.run = run.filter(|run| !run.info.state.is_over());
            let stopped = self.stopped_before_sending(None).await;
            if matches!(stopped, Ok(true)) {
                self.reopen_after_cancel().await;
            }
            self.run = None;
            return stopped.map(stop_reply);
        }
        let run_waits = run.is_some_and(|run| run.info.state == RunState::Interrupted);
        let from_user = if keep_queue {
            self.waiting_from_user().await?
        } else {
            self.look_up(|store, id| store.droppable_from_user(id))
                .await?
        };
        let next = if run_waits
            && self.task_waits().await?
            && self.waiting_from_user().await?.is_empty()
        {
            let text = "You stopped it before the agent got its task.";
            Change::because(SessionState::Ready, words::dropped(&waiting))
                .with_run(RunChange::because(RunState::Failed, text))
        } else {
            Change::because(SessionState::Ready, words::dropped(&from_user))
        };
        let id = self.id.clone();
        Ok(self
            .short_change(move |store| {
                store
                    .drop_waiting(&id, &next, Moment::now(), keep_queue)
                    .map(|_| ())
            })
            .await)
    }

    async fn stopped_before_sending(&mut self, files: Option<String>) -> Result<bool, Break> {
        let state = self.run.as_ref().map(|run| run.info.state);
        if state.is_some_and(RunState::is_over) {
            // Save the real end of the run and stop before sending its queue.
            return self.pause_queue(true).await;
        }
        let what = match state {
            Some(RunState::Checking) => "You stopped the check.",
            Some(RunState::Committing | RunState::Pushing) => "You stopped the run.",
            _ => "You stopped it before the message was sent.",
        };
        let committed = self.commit_before_stop().await;
        if let (Some(run), Some(commit)) = (&mut self.run, &committed) {
            run.info.commit = Some(commit.clone());
        }
        let next = self
            .stop_here(what, words::YOU_STOPPED_IT)
            .await?
            .with_retry_files(files);
        self.stop_pending = true;
        self.owe(|items| Owed::Stop { items, next });
        self.settle().await
    }

    async fn save_cancel(
        &mut self,
        wait: bool,
        reply: Answer,
        finish_check: impl Future<Output = ()> + Send,
    ) -> Result<(), Break> {
        self.save_cancel_with_files(wait, reply, None, finish_check)
            .await
    }

    async fn save_cancel_with_files(
        &mut self,
        wait: bool,
        reply: Answer,
        files: Option<String>,
        finish_check: impl Future<Output = ()> + Send,
    ) -> Result<(), Break> {
        match self.stopped_before_sending(files).await {
            Ok(true) => {
                finish_check.await;
                self.reopen_after_cancel().await;
                if wait {
                    let _git_is_done = self.git.lock().await;
                }
                tell(reply, Reply::Done);
                Ok(())
            }
            saved => {
                tell(
                    reply,
                    saved
                        .as_ref()
                        .map_or_else(|_| stopping(), |saved| stop_reply(*saved)),
                );
                finish_check.await;
                saved.map(|_| ())
            }
        }
    }

    async fn reopen_after_cancel(&mut self) {
        if self.run.as_ref().is_some_and(|run| {
            run.info.commit.is_none()
                && matches!(run.info.state, RunState::Checking | RunState::Committing)
        }) {
            self.reopen_stopped_work().await;
            let _ = self.flush().await;
        }
        self.cancel_finished = Some(Instant::now());
    }

    async fn pause_queue(&mut self, stopped: bool) -> Result<bool, Break> {
        self.stop_pending |= stopped;
        self.owe(|items| Owed::PauseQueue { items, stopped });
        self.settle().await
    }

    /// The end of the present step, when it does not come to its own end. `what` is
    /// for the history, and `short` for the list of runs.
    async fn stop_here(&mut self, what: &str, short: &str) -> Result<Change, Break> {
        let (step, retry) = self.stopped_step(short).unzip();
        let how = match retry.flatten() {
            Some(retry) => {
                let waiting = self.waiting_from_user().await?;
                format!(" {retry}{}", words::still_waiting(&waiting))
            }
            None => self.what_now().await?,
        };
        let committed = if self
            .run
            .as_ref()
            .is_some_and(|run| run.info.commit.is_some())
        {
            " The work was already committed, and later changes are not in that commit."
        } else {
            ""
        };
        let mut next = Change::because(SessionState::Ready, format!("{what}{committed}{how}"))
            .with_paused_queue();
        next.run = step.map(Box::new);
        Ok(next)
    }

    /// `true` when there is something to do now.
    async fn retry(&mut self, reply: Answer) -> bool {
        let id = self.id.clone();
        let retried = self
            .hub
            .database
            .change(move |store| store.retry_run(&id, words::AGAIN, Moment::now()));
        let (is_new, answer) = match retried.await {
            Ok(Retried::Yes(run)) => (true, Reply::Run(*run)),
            Ok(Retried::Busy) => (false, problem(Problem::Busy)),
            Ok(Retried::Nothing | Retried::NoRun) => (false, problem(Problem::NothingToRetry)),
            Err(error) => (false, problem(Problem::other(error))),
        };
        self.hub.news.tell(&self.id);
        tell(reply, answer);
        is_new
    }

    /// Lets the store decide whether there is something to send, and tells it
    /// the state that the session has then.
    async fn start_work(
        &mut self,
        reply: Answer,
        message: Option<Id>,
        ask: impl FnOnce(&mut DaemonStore, &Id, &Change, Moment) -> Result<Said> + Send + 'static,
    ) -> Option<Next> {
        // What the agent said on its own comes before the new message.
        let is_saved = match self.flush().await {
            Ok(()) => self.debts.is_empty(),
            Err(_) => {
                tell(reply, stopping());
                return Some(Next::End);
            }
        };
        if !is_saved {
            tell(reply, problem(Problem::other(essorun_store::Error::Full)));
            return None;
        }
        let Ok(details) = self.details().await else {
            tell(reply, stopping());
            return Some(Next::End);
        };
        let state = if details.start_commit.is_none() {
            SessionState::Preparing
        } else if self.take_seat() {
            SessionState::Working
        } else {
            SessionState::Waiting
        };
        let (id, next) = (self.id.clone(), Change::to(state));
        let said = self
            .hub
            .database
            .change(move |store| ask(store, &id, &next, Moment::now()));
        let said = said.await;
        let is_new = matches!(said, Ok(Said::New));
        self.hub.news.tell(&self.id);
        tell(reply, reply_to_say(said, &self.id, message));
        if is_new || std::mem::take(&mut self.goes_on) {
            return Some(Next::Work);
        }
        self.leave_seat();
        None
    }

    /// Answers a request while the agent works or is being prepared. Some
    /// requests end the work.
    async fn answer_while_busy(&mut self, command: Command) -> Option<Break> {
        match command {
            Command::Go => {}
            Command::Continue { reply } => {
                let id = self.id.clone();
                let answer = self
                    .short_change(move |store| store.unpause_queue(&id))
                    .await;
                tell(reply, answer);
            }
            Command::Retry { reply } => {
                // The store refuses it, because the session is busy.
                self.retry(reply).await;
            }
            Command::Say {
                id,
                text,
                files,
                queue,
                reply,
            } => {
                let session = self.id.clone();
                let message = id.clone();
                let said = self
                    .hub
                    .database
                    .change(move |store| {
                        if queue {
                            store.enqueue(&session, &id, &text, &files, None, Moment::now())
                        } else {
                            let next = Change::to(SessionState::Working);
                            store.say(&session, &id, &text, &files, &next, Moment::now())
                        }
                    })
                    .await;
                if matches!(said, Ok(Said::Queued { .. })) {
                    self.hub.news.tell(&self.id);
                }
                tell(reply, reply_to_say(said, &self.id, Some(message)));
            }
            Command::TakeBack { id, message, reply } => {
                self.take_back(id, message, reply).await;
            }
            Command::Answer { reply, .. } => tell(reply, problem(Problem::QuestionGone)),
            Command::Set {
                setting,
                value,
                reply,
            } => {
                let known = self.live.as_ref().map(|live| live.offers(&setting, &value));
                match known {
                    Some(Err(error)) => tell(reply, problem(Problem::other(error))),
                    _ => tell(reply, self.choose(setting, value).await),
                }
            }
            Command::ChangePermission {
                permission,
                by_phone,
                reply,
            } => tell(reply, self.change_permission(permission, by_phone).await),
            Command::Cancel { wait, reply, .. } => return Some(Break::Cancelled { wait, reply }),
            Command::DeleteReviewed { review, reply } => {
                let answer = match self.look_up(|store, id| store.session(id)).await {
                    Ok(Some(info)) if review.matches(&info) => problem(Problem::Busy),
                    Ok(_) => problem(review_changed()),
                    Err(_) => stopping(),
                };
                tell(reply, answer);
            }
            Command::Archive {
                archived: true,
                reply,
            }
            | Command::DeleteWithJob { reply, .. }
            | Command::Delete {
                anyway: false,
                reply,
            } => tell(reply, problem(Problem::Busy)),
            // It is not archived while it works.
            Command::Archive {
                archived: false,
                reply,
            } => tell(reply, Reply::Done),
            Command::Delete {
                anyway: true,
                reply,
            } => return Some(Break::Delete(reply)),
        }
        None
    }

    async fn take_back(&self, id: Id, message: Id, reply: Answer) {
        use essorun_store::daemon::TakeBack;
        let session = self.id.clone();
        let at = self.hub.clock.now();
        let taken = self
            .hub
            .database
            .change(move |store| store.take_back(&session, &id, &message, at))
            .await;
        let answer = match taken {
            Ok(TakeBack::Taken(taken)) => {
                self.hub.news.tell(&self.id);
                Reply::TakenBack(taken)
            }
            Ok(TakeBack::Gone) => problem(Problem::MessageGone),
            Ok(TakeBack::Sending) => problem(Problem::MessageSending),
            Ok(TakeBack::IdInUse) => {
                problem(Problem::other("another take-back already used this id"))
            }
            Err(error) => problem(Problem::other(error)),
        };
        tell(reply, answer);
    }

    async fn choose(&self, setting: String, value: String) -> Reply {
        let id = self.id.clone();
        self.short_change(move |store| store.choose(&id, &setting, Some(&value), Moment::now()))
            .await
    }

    /// It counts from the next message on, because `send_waiting` opens the agent
    /// again when it has another mode.
    ///
    /// The note for the history is saved in the same step as the mode. So it is
    /// there when the device gets its answer, and it is there only once.
    async fn change_permission(&mut self, permission: Permission, by_phone: bool) -> Reply {
        let before = match self.look_up(|store, id| store.session(id)).await {
            Ok(Some(info)) => info,
            Ok(None) => return no_session(&self.id),
            Err(_) => return stopping(),
        };
        if let Err(refused) = permission::check(&before.agent, permission) {
            return problem(refused);
        }
        // What the agent said before, and then the note.
        let (mut said, mut note) = (Vec::new(), None);
        if before.permission != Some(permission) {
            // The last try to save these failed a moment ago, and the note has its
            // place behind them.
            if !self.debts.is_empty() {
                return problem(Problem::other(essorun_store::Error::Full));
            }
            said = self.collector.take();
            note = Some(notice(words::new_mode(permission)));
        }
        let id = self.id.clone();
        let items: Vec<_> = said.iter().cloned().chain(note).collect();
        let saved = self.hub.database.change(move |store| {
            #[cfg(debug_assertions)]
            crate::testing::full_at("permission")?;
            store.set_permission(&id, permission, by_phone, &items, Moment::now())
        });
        match saved.await {
            Ok(info) => {
                self.hub.news.tell(&self.id);
                Reply::Session(info)
            }
            Err(error) => {
                // What the agent said is still to be saved.
                said.into_iter().for_each(|item| self.collector.push(item));
                problem(Problem::other(error))
            }
        }
    }

    fn has_other_mode(&self, permission: Permission) -> bool {
        self.live
            .as_ref()
            .is_some_and(|live| live.permission != permission)
    }

    /// True when the open agent does not have the mode that is saved now, or may
    /// not have it any more. Opening it again says why.
    async fn has_old_mode(&self) -> Result<bool, Break> {
        if self.live.is_none() {
            return Ok(false);
        }
        let details = self.details().await?;
        let saved = details.info.permission;
        Ok(saved.is_none_or(|saved| self.has_other_mode(saved))
            || permission::is_choice_of_a_phone(&self.hub.folders, &details))
    }

    async fn archive(&self, archived: bool) -> Reply {
        let id = self.id.clone();
        self.short_change(move |store| store.archive(&id, archived, Moment::now()))
            .await
    }

    /// A change that the device can ask for again when it fails.
    async fn short_change(
        &self,
        work: impl FnOnce(&mut DaemonStore) -> Result<()> + Send + 'static,
    ) -> Reply {
        match self.hub.database.change(work).await {
            Ok(()) => {
                self.hub.news.tell(&self.id);
                Reply::Done
            }
            Err(error) => problem(Problem::other(error)),
        }
    }

    /// Does a long step and answers the devices while it runs. When this ends
    /// early, the step is dropped, and that ends everything it started.
    async fn patiently<T>(&mut self, step: impl Future<Output = T> + Send) -> Result<T, Break> {
        let mut step = pin!(step);
        let mut stopped = pin!(self.hub.stopped());
        loop {
            let command = tokio::select! {
                done = &mut step => return Ok(done),
                () = &mut stopped => return Err(Break::Stopping),
                command = next_command(&mut self.inbox, self.cancel_finished) => {
                    command.ok_or(Break::Stopping)?
                }
            };
            if let Some(end) = self.answer_while_busy(command).await {
                return Err(end);
            }
        }
    }

    /// Sends the waiting messages, one after the other, and takes the later
    /// steps of a run.
    async fn work(&mut self) -> Next {
        // A new piece of work can be stopped even if its Cancel arrived while
        // the previous stop was still being saved.
        self.cancel_finished = None;
        let ended = self.carry_out().await;
        // A permission change during the turn can let the turn finish. Close
        // the old agent even if there is no next message to open another one.
        if !matches!(self.has_old_mode().await, Ok(false)) {
            self.close_agent().await;
        }
        self.leave_seat();
        let done = match ended {
            Ok(()) => Ok(()),
            Err(Break::Failed(reason)) => {
                log::session(&self.id, "a message could not be sent");
                self.not_sent(&reason).await
            }
            Err(Break::Cancelled { wait, reply }) => self.save_cancel(wait, reply, async {}).await,
            Err(Break::Delete(reply)) => {
                return Next::Delete {
                    anyway: true,
                    reply,
                };
            }
            // The state on the disk is right for the next start.
            Err(end) => Err(end),
        };
        self.run = None;
        self.answer_stops().await;
        match done {
            Ok(()) => Next::Rest,
            Err(_) => Next::End,
        }
    }

    /// A removal can go on only after the end of the run is on disk.
    async fn answer_stops(&mut self) {
        if self.stop_answers.is_empty() {
            return;
        }
        self.close_agent().await;
        let _git_is_done = self.git.lock().await;
        let id = self.id.clone();
        let state = self.hub.database.read(move |store| store.run(&id)).await;
        let answer = match state {
            Ok(run) if run.as_ref().is_none_or(|run| run.info.state.is_over()) => Reply::Done,
            Ok(_) => problem(Problem::other("The run's stop could not be saved.")),
            Err(error) => problem(Problem::other(error)),
        };
        for reply in self.stop_answers.drain(..) {
            tell(reply, answer.clone());
        }
    }

    async fn not_sent(&mut self, reason: &str) -> Result<(), Break> {
        let short = words::sentence(reason);
        let next = match &self.run {
            Some(_) if self.task_waits().await? => words::task_waits(&self.id),
            _ => self.what_now().await?,
        };
        let mut next = Change::because(SessionState::Failed, format!("{short}{next}"));
        if self.run.is_some() {
            // Whatever it was, the user can go on with the run.
            next = next.with_run(RunChange::because(RunState::Interrupted, short));
        }
        self.owe(|items| Owed::State { items, next });
        self.settle().await?;
        Ok(())
    }

    async fn send_waiting(&mut self, reopens_work: bool) -> Result<(), Break> {
        let mut is_second_try = false;
        loop {
            self.settle_patiently().await?;
            if self.ready_messages().await?.is_empty() {
                // The state could still say that something waits.
                return self.set_state(Change::to(SessionState::Ready)).await;
            }
            let details = self.details().await?;
            if details.start_commit.is_none() {
                self.prepare(details).await?;
                continue;
            }
            // The user may have stopped a run in the middle of its commit. Git goes on
            // then, and the agent must not change what it still reads.
            let git_is_done = self.git.clone().lock_owned();
            drop(self.patiently(git_is_done).await?);
            if self.has_old_mode().await? {
                self.close_agent().await;
            }
            self.wait_for_place().await?;
            self.make_agent_ready(details, reopens_work).await?;
            // The user can choose another mode while a place or the agent was not
            // ready yet. No message goes to an agent with the old one.
            if self.has_old_mode().await? {
                continue;
            }
            point("before-sending");
            let id = self.id.clone();
            let taken = self.save(move |store| store.take_message(&id, Moment::now()));
            let Some(message) = taken.await? else {
                continue;
            };
            point("sending-saved");
            let beginning = if message.text.trim().is_empty() {
                message
                    .files
                    .iter()
                    .map(|one| one.info.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                words::title(&message.text)
            };
            let live = self.live.as_ref().ok_or(Break::Broken)?;
            let mut files = Vec::new();
            if !message.files.is_empty() {
                let root = self.hub.folders.attachments();
                let images = live.agent.features().accepts_images;
                let made =
                    tokio::task::spawn_blocking(move || prompt_files(&root, message.files, images))
                        .await;
                let Ok(Ok(prompt)) = made else {
                    self.debts.add(
                        Owed::GiveBack {
                            message: message.receipt,
                        },
                        0,
                    );
                    self.settle_patiently().await?;
                    return Err(Break::Failed(
                        "An attached file could not be read. The message was not sent.".into(),
                    ));
                };
                files = prompt;
            }
            #[cfg(debug_assertions)]
            let agent_stopped = message.receipt.queued && crate::testing::stop_before_queued_send();
            #[cfg(not(debug_assertions))]
            let agent_stopped = false;
            let sent = if agent_stopped {
                Err(essorun_agent::Error::Stopped {
                    stderr: String::new(),
                })
            } else {
                live.agent.send_turn(&message.text, files).await
            };
            let prompt = match sent {
                Ok(prompt) => prompt,
                Err(error) => {
                    // An error means that the text never left us.
                    let message = message.receipt;
                    self.debts.add(Owed::GiveBack { message }, 0);
                    self.close_agent().await;
                    point("before-give-back");
                    self.settle_patiently().await?;
                    point("give-back-saved");
                    // The agent may have ended while it was idle.
                    if is_second_try || !matches!(error, essorun_agent::Error::Stopped { .. }) {
                        return Err(Break::Failed(error.to_string()));
                    }
                    is_second_try = true;
                    continue;
                }
            };
            point("sent");
            is_second_try = false;
            let permissions = self
                .late_permissions
                .remove(&message.receipt.id)
                .unwrap_or_default();
            if !self
                .turn(message.receipt, &beginning, permissions, prompt)
                .await?
            {
                return Ok(());
            }
        }
    }

    async fn prepare(&mut self, details: Details) -> Result<(), Break> {
        self.set_state(Change::to(SessionState::Preparing)).await?;
        let id = self.id.clone();
        let is_new_try = self.save(move |store| store.start_preparing(&id)).await?;
        point("preparing");
        if is_new_try {
            let step = prepare::remove_old_try(self.hub.clone(), self.git.clone(), details.clone());
            self.patiently(step).await?.map_err(Break::Failed)?;
        }
        // Also a talk in a run that waits needs the workspace of the run.
        let run = match self.run.is_some() || self.run_waits {
            true => self.look_up(|store, id| store.run(id)).await?,
            false => None,
        };
        let (details, remote) = match &run {
            Some(run) => self.plan_run(details, run).await?,
            None => (details, None),
        };
        let step = prepare::workspace(
            self.hub.clone(),
            self.git.clone(),
            details,
            remote,
            run.is_some(),
        );
        let prepared = self.patiently(step).await?;
        prepared
            .notices
            .into_iter()
            .for_each(|item| self.collector.push(item));
        let start = prepared.start_commit.map_err(Break::Failed)?;
        self.flush().await?;
        let id = self.id.clone();
        self.save(move |store| store.prepared(&id, &start)).await?;
        point("prepared");
        Ok(())
    }

    /// Gets in line for a place, unless this session has one.
    fn take_seat(&mut self) -> bool {
        let places = &self.hub.places;
        let seat = self.seat.get_or_insert_with(|| Arc::new(places.queue()));
        seat.work_again();
        seat.is_working()
    }

    /// Gives the place for working back. An open agent keeps its seat.
    fn leave_seat(&mut self) {
        match &self.seat {
            Some(seat) if self.live.is_some() => seat.rest(Rest::Idle),
            _ => self.seat = None,
        }
    }

    async fn wait_for_place(&mut self) -> Result<(), Break> {
        if !self.take_seat()
            && let Some(seat) = self.seat.clone()
        {
            self.set_state(Change::to(SessionState::Waiting)).await?;
            self.patiently(async move { seat.working().await }).await?;
        }
        self.set_state(Change::to(SessionState::Working)).await
    }

    /// Opens the agent if needed, and sets what the user chose since then.
    async fn make_agent_ready(
        &mut self,
        details: Details,
        reopens_work: bool,
    ) -> Result<(), Break> {
        if self.live.is_none() {
            if reopens_work {
                let step = self.resume_work(&details, true);
                let reused = self.patiently(step).await?.map_err(Break::Failed)?;
                self.note_last_picture(reused);
            }
            let step = open::agent(self.hub.clone(), self.git.clone(), details.clone());
            let live = self.patiently(step).await?.map_err(Break::Failed)?;
            if live.began_again {
                self.collector.push(notice(
                    "The agent does not know anything about what you wrote before, so this is a \
                     new conversation.",
                ));
            }
            self.live = Some(live);
        }
        // Set can arrive while a place or a new agent is being opened.
        let settings = self.details().await?.info.settings;
        let live = self.live.as_mut().ok_or(Break::Broken)?;
        let Err(refused) = live.set_all(&settings).await else {
            return Ok(());
        };
        // Otherwise the session could never go on.
        let (id, setting) = (self.id.clone(), refused.setting);
        self.save(move |store| store.choose(&id, &setting, None, Moment::now()))
            .await?;
        Err(Break::Failed(format!(
            "{}. This choice is taken back.",
            refused.reason
        )))
    }

    /// Stops the agent and everything it started, and gives the seat back. It may
    /// have finished its answer just before that.
    async fn close_agent(&mut self) -> Option<TurnEnd> {
        let mut ended = None;
        if let Some(live) = self.live.take() {
            let mut events = live.events;
            let report = live.agent.stop().await;
            // It may have said something while it ended.
            while let Ok(event) = events.try_recv() {
                match event {
                    AgentEvent::TurnEnded(end) => ended = Some(end),
                    event => self.collector.add(event),
                }
            }
            open::note_the_end(&self.hub, &self.id, &report).await;
        }
        self.seat = None;
        ended
    }

    async fn delete_reviewed(&mut self, review: DeleteReview, reply: Answer) -> bool {
        let Ok(_git_is_done) = self.git.clone().try_lock_owned() else {
            tell(reply, problem(Problem::Busy));
            return false;
        };
        match self.mark_reviewed_delete(&review).await {
            Ok(details) => {
                point("deleting-saved");
                self.hub.news.tell(&self.id);
                tell(reply, delete::go_on(&self.hub, &details).await);
                true
            }
            Err(refusal) => {
                tell(reply, problem(refusal));
                false
            }
        }
    }

    async fn reviewed_details(&self, review: &DeleteReview) -> Result<Details, Problem> {
        match self.look_up(|store, id| store.details(id)).await {
            Ok(Some(details)) if !details.deleting && review.matches(&details.info) => Ok(details),
            Ok(_) => Err(review_changed()),
            Err(_) => Err(Problem::other(STOPPING_TEXT)),
        }
    }

    async fn mark_reviewed_delete(&mut self, review: &DeleteReview) -> Result<Details, Problem> {
        let before = self.reviewed_details(review).await?;
        let warning = delete::reason_against(&self.hub, &before).await;
        if !reviewed_work(review, warning.as_ref()) {
            return Err(match (review.unmerged.as_ref(), warning) {
                (None, Some(warning)) => warning,
                _ => review_changed(),
            });
        }
        // Rename can finish while Git checks the work. Look again before
        // closing the agent, so a stale review leaves it open.
        self.reviewed_details(review).await?;
        if !self.debts.is_empty() {
            return Err(Problem::Busy);
        }

        self.close_agent().await;
        // The store remembers any programs that close_agent could not end.
        let boot = self.hub.boot.clone();
        match self
            .look_up(move |store, id| store.has_session_programs(id, &boot))
            .await
        {
            Ok(false) => {}
            Ok(true) => return Err(Problem::Busy),
            Err(_) => return Err(Problem::other(STOPPING_TEXT)),
        }
        let details = self.reviewed_details(review).await?;
        // A program belonging to the agent could write while it was closing.
        let warning = delete::reason_against(&self.hub, &details).await;
        if !reviewed_work(review, warning.as_ref()) {
            return Err(review_changed());
        }
        let checked = details.info.clone();
        let anyway = review.unmerged.is_some();
        let marked = self
            .hub
            .database
            .change(move |store| store.start_reviewed_delete(&checked, anyway, Moment::now()))
            .await;
        match marked {
            Ok(true) => Ok(Details {
                delete_anyway: anyway,
                deleting: true,
                ..details
            }),
            Ok(false) => Err(review_changed()),
            Err(error) => Err(Problem::other(error)),
        }
    }

    /// Asks before it deletes. True when the session is gone.
    async fn delete(&mut self, anyway: bool, reply: Answer) -> bool {
        // A program that the agent left running could still write something. So
        // look for work only when everything has ended.
        self.close_agent().await;
        let details = match self.look_up(|store, id| store.details(id)).await {
            Ok(Some(details)) => details,
            Ok(None) => {
                tell(reply, no_session(&self.id));
                return true;
            }
            Err(_) => {
                tell(reply, stopping());
                return false;
            }
        };
        if details.deleting {
            let _git_is_done = self.git.clone().lock_owned().await;
            tell(reply, delete::go_on(&self.hub, &details).await);
            return true;
        }
        if !anyway && let Some(why_not) = delete::reason_against(&self.hub, &details).await {
            tell(reply, problem(why_not));
            return false;
        }
        let id = self.id.clone();
        let marked = self.hub.database.change(move |store| {
            store.start_deleting(&id, anyway, Moment::now())?;
            store.details(&id)
        });
        let details = match marked.await {
            Ok(Some(details)) => details,
            Ok(None) => {
                tell(reply, no_session(&self.id));
                return true;
            }
            Err(error) => {
                log::store("a session could not be deleted", &error);
                // What ran has ended, so the run must not wait for it.
                if self
                    .run
                    .as_ref()
                    .is_some_and(|run| !run.info.state.is_over())
                {
                    let what = "You wanted to delete the session, and that could not be saved.";
                    if let Ok(next) = self.stop_here(what, what).await {
                        self.owe(|items| Owed::State { items, next });
                        let _ = self.settle().await;
                    }
                }
                self.run = None;
                tell(reply, problem(Problem::other(error)));
                return false;
            }
        };
        point("deleting-saved");
        let _git_is_done = self.git.clone().lock_owned().await;
        tell(reply, delete::go_on(&self.hub, &details).await);
        true
    }
}

fn reviewed_work(review: &DeleteReview, warning: Option<&Problem>) -> bool {
    match (review.unmerged.as_deref(), warning) {
        (None, None) => true,
        (Some(reviewed), Some(Problem::UnmergedWork { what })) => reviewed == what,
        _ => false,
    }
}

fn review_changed() -> Problem {
    Problem::other("The session changed. Open Delete again to review it.")
}

fn broken(error: &essorun_store::Error) -> Break {
    log::store("something could not be saved", error);
    Break::Broken
}

fn stop_reply(saved: bool) -> Reply {
    if saved {
        Reply::Done
    } else {
        problem(Problem::other(essorun_store::Error::Full))
    }
}

fn reply_to_say(said: Result<Said>, session: &Id, message: Option<Id>) -> Reply {
    match said {
        Ok(Said::New | Said::Again) => Reply::Done,
        Ok(Said::Busy) => problem(Problem::Busy),
        Ok(Said::QueueFull) => problem(Problem::QueueFull),
        Ok(Said::Queued { paused }) => Reply::Queued {
            id: message.expect("only Say saves a message in the queue"),
            paused,
        },
        Ok(Said::IdInUse) => problem(Problem::other(
            "another message was already sent with this id",
        )),
        Ok(Said::NoSession) => no_session(session),
        Ok(Said::NothingWaits) => problem(Problem::other("no message waits in this session")),
        Ok(Said::NeedsAnswer) => problem(Problem::other("Answer the open questions to go on.")),
        Err(essorun_store::Error::Attachment(reason)) => problem(Problem::other(reason)),
        Err(error) => {
            log::store("a message could not be saved", &error);
            problem(Problem::other(error))
        }
    }
}

fn prompt_files(root: &Path, files: Vec<Attached>, images: bool) -> io::Result<Vec<PromptFile>> {
    files
        .into_iter()
        .map(|attached| {
            let file = attached.open(root)?;
            let size = attached.info.size;
            if let Some(mime_type) = attached.info.kind.mime_type().filter(|_| images) {
                let mut bytes = Vec::new();
                file.take(size + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 != size {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                return Ok(PromptFile::Image { bytes, mime_type });
            }
            let path = attached.path(root);
            Ok(PromptFile::Link {
                name: attached.info.name,
                path,
            })
        })
        .collect()
}

pub fn no_session(session: &Id) -> Reply {
    problem(Problem::NotFound {
        what: "session".into(),
        name: session.to_string(),
    })
}

const STOPPING_TEXT: &str = "Essorun is just stopping. Try again when it runs again";

pub fn stopping() -> Reply {
    problem(Problem::other(STOPPING_TEXT))
}

/// Waits for ever when there is no agent.
async fn next_event(live: &mut Option<Live>) -> AgentEvent {
    match live {
        // The sender is gone only when the agent is.
        Some(live) => live.events.recv().await.unwrap_or(AgentEvent::Gone),
        None => std::future::pending().await,
    }
}

async fn must_leave(seat: Option<&Seat>) {
    match seat {
        Some(seat) => seat.must_leave().await,
        None => std::future::pending().await,
    }
}

async fn at(moment: Option<Instant>) {
    match moment {
        Some(moment) => sleep_until(moment).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {

    #[cfg(target_os = "linux")]
    #[test]
    fn attachments_as_links_are_opened_without_reading_their_bytes() {
        use std::{fs, os::unix::fs::PermissionsExt};

        use essorun_core::api::{FileInfo, FileKind};

        use super::{Attached, Id, PromptFile, prompt_files};

        let root = tempfile::tempdir().unwrap();
        let size = 6 * 1024 * 1024;
        let attached = Attached {
            id: Id::random(),
            info: FileInfo {
                name: "notes.bin".into(),
                size,
                kind: FileKind::File,
            },
        };
        let path = attached.path(root.path());
        fs::File::create(&path).unwrap().set_len(size).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();

        let read = || {
            let stats = fs::read_to_string("/proc/thread-self/io").unwrap();
            stats
                .lines()
                .find_map(|line| line.strip_prefix("rchar: "))
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        let before = read();
        let files = prompt_files(root.path(), vec![attached], true).unwrap();
        let bytes = read() - before;
        assert!(bytes < size, "read {bytes} bytes for a {size}-byte link");
        assert!(matches!(&files[..], [PromptFile::Link { path: file, .. }] if *file == path));
    }

    use super::*;

    #[test]
    fn cancel_queue_grace_period_uses_the_request_time() {
        let finished = Instant::now();
        let deadline = Some(finished + QUEUE_CANCEL_GRACE);
        assert!(cancel_keeps_queue(
            deadline,
            finished - Duration::from_millis(1)
        ));
        assert!(cancel_keeps_queue(
            deadline,
            finished + Duration::from_millis(300)
        ));
        assert!(cancel_keeps_queue(
            deadline,
            finished + Duration::from_secs(2)
        ));
        assert!(!cancel_keeps_queue(
            deadline,
            finished + Duration::from_millis(2001)
        ));
    }

    #[tokio::test]
    async fn another_cancel_during_reopening_stops_nothing_else() {
        let finished = Instant::now();
        let (send, mut inbox) = mpsc::channel(2);
        let (reply, duplicate) = oneshot::channel();
        send.send(Command::Cancel {
            requested: finished,
            wait: false,
            reply,
        })
        .await
        .unwrap();
        let (reply, later) = oneshot::channel();
        let requested = finished + Duration::from_secs(1);
        send.send(Command::Cancel {
            requested,
            wait: false,
            reply,
        })
        .await
        .unwrap();

        let command = next_command(&mut inbox, Some(finished)).await;
        assert_eq!(duplicate.await.unwrap(), Reply::Done);
        let Some(Command::Cancel { reply, .. }) = command else {
            panic!("the later cancel must still be carried out");
        };
        tell(reply, Reply::Done);
        assert_eq!(later.await.unwrap(), Reply::Done);
    }
}
