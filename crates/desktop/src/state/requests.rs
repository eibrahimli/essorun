//! Commands from pages and their visible results.

use super::{
    AppState, Change, Context, Draft, DraftKey, Key, MachineId, Setting, catalogue::works,
    start_problem::sign_in_for,
};
use crate::{
    conversation::{Ending, Question, Rest, Turn},
    daemon::{Daemon, Failure, Result},
    memory::{Attempt, CommentLine},
    tabs::Tab,
};
use essorun_core::{
    api::{
        AgentStatus, DeleteReview, Moment, NewSession, Problem, Reply, Request, SessionInfo,
        SessionState,
    },
    id::Id,
};
use futures::{FutureExt, future::BoxFuture, select_biased};
use gpui_kit::{AsyncApp, BackgroundExecutor, Task, WeakEntity};
use std::{sync::Arc, time::Duration};

/// How long a message, a start or an answer is tried before it is "Not sent".
const TRY_FOR: Duration = Duration::from_secs(6);
const SEND_FOR: Duration = Duration::from_secs(30);
const LIST_WAIT: Duration = Duration::from_secs(1);
const PAUSE: Duration = Duration::from_millis(500);
/// The daemon ends an agent that has not stopped after ten seconds.
const STOP_FOR: Duration = Duration::from_secs(30);

/// What the app knows about a request from the user.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Delivery {
    Sending,
    Sent,
    /// The session is deleted, but the agent's own copy stays on the machine.
    DeletedExceptAgentCopy,
    /// The session is gone, with a warning about what could not be removed.
    DeletedWithWarning(Failure),
    NotSent(Failure),
}

/// The way of a denial with a reason. The reason stays a draft until it is `Sent`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Denial {
    Denying,
    Stopping,
    Sending,
    Sent,
    NotSent(Failure),
}

/// What can be done with a saved reason once its question is known.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReasonAction {
    Wait,
    Send { stops: bool },
    PutAway,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Operation {
    Answer(Key, u64),
    Stop(Key),
    Drop(Key),
    Continue(Key),
    RetryStart(Key, u64),
    TakeBack(Key, Id),
    Set(Key, String),
    Rename(Key),
    Archive(Key),
    Restore(Key),
    Delete(Key),
    /// The run, and the end of it that the user saw.
    SeeRun(Key, Moment),
    RunJob(Key),
    RetryRun(Key),
    /// Pauses a job or lets it go on.
    PauseJob(Key),
    RemoveJob(Key),
}

impl Operation {
    /// The session, run or job that received the command.
    pub fn key(&self) -> &Key {
        match self {
            Self::Answer(key, _)
            | Self::Stop(key)
            | Self::Drop(key)
            | Self::Continue(key)
            | Self::RetryStart(key, _)
            | Self::TakeBack(key, _)
            | Self::Set(key, _)
            | Self::Rename(key)
            | Self::Archive(key)
            | Self::Restore(key)
            | Self::Delete(key)
            | Self::SeeRun(key, _)
            | Self::RunJob(key)
            | Self::RetryRun(key)
            | Self::PauseJob(key)
            | Self::RemoveJob(key) => key,
        }
    }
}

pub(super) struct SettingChange {
    value: String,
    waiting: Option<Task<()>>,
}

/// A stop request and the newest history entry known when it began.
pub(super) struct Stop {
    request: Id,
    after: u64,
}

pub(super) enum Call {
    Core(Request),
    SeeRun(Id, Moment),
}

impl Call {
    fn send(&self, daemon: &dyn Daemon) -> BoxFuture<'static, Result<Reply>> {
        match self {
            Self::Core(request) => daemon.request(request.clone()),
            Self::SeeRun(run, ended) => daemon.see_run(run.clone(), *ended),
        }
    }

    /// A stable request id identifies the same start or message on a second try. A
    /// pause and a seen run only say how something should be.
    fn can_repeat(&self) -> bool {
        matches!(
            self,
            Self::Core(
                Request::Start(_)
                    | Request::Say { .. }
                    | Request::TakeBack { .. }
                    | Request::AddJob(_)
                    | Request::RunJob { .. }
                    | Request::PauseJob { .. }
            ) | Self::SeeRun(..)
        )
    }

    fn patience(&self, daemon: &dyn Daemon) -> Option<Duration> {
        match self {
            Self::Core(
                request @ (Request::Start(_)
                | Request::Say { .. }
                | Request::Answer { .. }
                | Request::Queue { .. }
                | Request::TakeBack { .. }
                | Request::AddJob(_)
                | Request::ChangeJob(_)
                | Request::PauseJob { .. }
                | Request::RunJob { .. }
                | Request::RetryRun { .. }),
            ) => Some(
                daemon
                    .request_timeout(request)
                    .map_or(SEND_FOR, |time| time.min(SEND_FOR)),
            ),
            Self::Core(request) => daemon.request_timeout(request),
            Self::SeeRun(..) => Some(Duration::from_secs(10)),
        }
    }
}

impl AppState {
    pub fn delivery(&self, key: &DraftKey) -> Option<&Delivery> {
        self.deliveries
            .iter()
            .find(|(draft, _)| draft == key)
            .map(|(_, delivery)| delivery)
    }

    /// The last try of a draft that may have arrived. It goes again with the same id.
    pub fn unconfirmed(&self, key: &DraftKey) -> Option<&Attempt> {
        self.memory.draft(key)?.attempt.as_ref()
    }

    pub fn operation(&self, operation: &Operation) -> Option<&Delivery> {
        self.operations.get(operation)
    }

    /// A session action that is still waiting for the machine in the list.
    pub fn pending_list_action(&self) -> Option<&Operation> {
        self.list_waits.iter().find_map(|(operation, timer)| {
            (timer.is_none()
                && !matches!(operation, Operation::Delete(key) if self.deleting() == Some(key)))
            .then_some(operation)
        })
    }

    pub fn agent_settings(
        &self,
        machine: &MachineId,
        agent: &str,
    ) -> Option<&Result<Vec<Setting>>> {
        self.settings.get(&(machine.clone(), agent.to_owned()))
    }

    /// Whether a machine is still answering a question about an agent.
    pub fn agent_settings_loading(&self, machine: &MachineId, agent: &str) -> bool {
        self.loading_settings
            .contains(&(machine.clone(), agent.to_owned()))
    }

    /// Keeps the sign-in command available until a new settings reply arrives.
    pub fn agent_settings_sign_in(
        &self,
        machine: &MachineId,
        agent: &AgentStatus,
    ) -> Option<&'static str> {
        let Err(Failure::Refused(Problem::Other { text })) =
            self.agent_settings(machine, &agent.id)?
        else {
            return None;
        };
        sign_in_for(text, agent)
    }

    pub fn ask_agent_settings(
        &mut self,
        machine: MachineId,
        agent: String,
        cx: &mut Context<Self>,
    ) {
        let key = (machine.clone(), agent.clone());
        if self.settings.get(&key).is_some_and(Result::is_ok)
            || !self.loading_settings.insert(key.clone())
        {
            return;
        }
        let task = self.settings_reply(&machine, agent, cx);
        cx.spawn(async move |entity, cx| {
            let result = task.await.and_then(|reply| match reply {
                Reply::Settings(settings) => Ok(settings),
                _ => Err(Failure::UnexpectedReply),
            });
            let _ = entity.update(cx, |state, cx| {
                state.loading_settings.remove(&key);
                state.settings.insert(key.clone(), result);
                cx.emit(Change::Settings(key.0, key.1));
            });
        })
        .detach();
    }

    pub(super) fn settings_reply(
        &self,
        machine: &MachineId,
        agent: String,
        cx: &Context<Self>,
    ) -> Task<Result<Reply>> {
        self.call(machine, Call::Core(Request::AgentSettings { agent }), cx)
    }

    pub fn changed_files(&self, key: &Key, cx: &Context<Self>) -> Task<Result<Reply>> {
        self.call(
            &key.machine,
            Call::Core(Request::ChangedFiles {
                session: key.id.clone(),
            }),
            cx,
        )
    }

    /// Move an editable draft and its delivery status together. A retry must
    /// keep the exact path and line sent with its original request id.
    pub fn move_comment(
        &mut self,
        session: &Key,
        line: &mut CommentLine,
        number: u32,
        cx: &mut Context<Self>,
    ) {
        let old = DraftKey::Comment(session.clone(), line.clone());
        if self.unconfirmed(&old).is_some() {
            return;
        }
        line.number = number;
        let new = DraftKey::Comment(session.clone(), line.clone());
        // A previous send at the new location may have left a receipt.
        self.deliveries.retain(|(key, _)| *key != new);
        if let Some((key, _)) = self.deliveries.iter_mut().find(|(key, _)| *key == old) {
            *key = new.clone();
        }
        if let Some(draft) = self.memory.drafts.iter_mut().find(|draft| draft.key == old) {
            draft.key = new.clone();
            self.save();
            cx.emit(Change::Draft(new));
        }
    }

    pub fn comment(
        &mut self,
        session: Key,
        line: CommentLine,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let draft = DraftKey::Comment(session.clone(), line);
        self.send_message(draft, session, text, false, cx);
    }

    pub fn say(&mut self, session: Key, text: String, cx: &mut Context<Self>) {
        self.send_from_box(session, text, false, cx);
    }

    /// The message may wait until the agent is done.
    pub fn queue(&mut self, session: Key, text: String, cx: &mut Context<Self>) {
        self.send_from_box(session, text, true, cx);
    }

    /// Nothing leaves the box while a waiting message is on its way into it.
    fn send_from_box(&mut self, session: Key, text: String, queue: bool, cx: &mut Context<Self>) {
        if !self.edits_waiting(&session) {
            self.forget_take_back_failures(&session);
            self.send_message(DraftKey::Session(session.clone()), session, text, queue, cx);
        }
    }

    /// Whether the last try of this draft was for the queue.
    pub fn draft_for_queue(&self, key: &DraftKey) -> bool {
        self.memory.draft(key).is_some_and(|draft| draft.queue)
    }

    /// Whether the agent works, or waits for the user in the middle of its work.
    pub fn works(&self, key: &Key) -> bool {
        self.session(key)
            .is_some_and(|row| works(row.session.info.state))
    }

    fn send_message(
        &mut self,
        draft: DraftKey,
        session: Key,
        text: String,
        queue: bool,
        cx: &mut Context<Self>,
    ) {
        let (id, files, queue) = match self.unconfirmed(&draft) {
            Some(Attempt::Message {
                id,
                text: old,
                files,
                queue,
            }) if *old == text => (id.clone(), files.clone(), *queue),
            Some(_) => return,
            None => {
                let files = self.draft_files(&draft).iter().map(|file| file.id.clone());
                (Id::random(), files.collect(), queue)
            }
        };
        let request = Request::Say {
            queue,
            files: files.clone(),
            id: id.clone(),
            session: session.id,
            text: match &draft {
                DraftKey::Comment(_, line) => {
                    let side = if line.removed { " (removed line)" } else { "" };
                    let path = line.path.escape_debug();
                    format!("{path}:{}{side}\n{text}", line.number)
                }
                _ => text.clone(),
            },
        };
        let attempt = Attempt::Message {
            id,
            text: text.clone(),
            files,
            queue,
        };
        self.send_draft(draft, session.machine, text, attempt, request, cx);
    }

    pub fn start(
        &mut self,
        draft: Id,
        machine: MachineId,
        mut request: NewSession,
        cx: &mut Context<Self>,
    ) {
        let key = DraftKey::NewSession(draft);
        request.id = match self.unconfirmed(&key) {
            Some(Attempt::Start {
                machine: before,
                request: old,
            }) if *before == machine
                && old.project == request.project
                && old.agent == request.agent
                && old.message == request.message
                && old.settings == request.settings =>
            {
                old.id.clone()
            }
            Some(_) => return,
            None => Id::random(),
        };
        let attempt = Attempt::Start {
            machine: machine.clone(),
            request: request.clone(),
        };
        let text = request.message.clone();
        self.send_draft(key, machine, text, attempt, Request::Start(request), cx);
    }

    fn send_draft(
        &mut self,
        key: DraftKey,
        machine: MachineId,
        text: String,
        attempt: Attempt,
        request: Request,
        cx: &mut Context<Self>,
    ) {
        let files = self.draft_files(&key).to_vec();
        if text.trim().is_empty() && files.is_empty()
            || self.delivery(&key) == Some(&Delivery::Sending)
        {
            return;
        }
        let before = self.message_position(&key);
        let again = self.unconfirmed(&key) == Some(&attempt);
        self.memory.put_draft(Draft {
            key: key.clone(),
            text,
            attempt: Some(attempt.clone()),
            not_sent: false,
            files,
            queue: matches!(attempt, Attempt::Message { queue: true, .. }),
        });
        let write = self.write_memory();
        self.set_delivery(&key, Delivery::Sending, cx);
        cx.spawn(async move |entity, cx| {
            save_first(&entity, write, cx).await;
            let Ok(Some(task)) = entity.update(cx, |state, cx| {
                (state.unconfirmed(&key) == Some(&attempt))
                    .then(|| state.call(&machine, Call::Core(request), cx))
            }) else {
                return;
            };
            let result = task.await.and_then(|reply| match (&attempt, reply) {
                (Attempt::Start { request, .. }, Reply::Session(info)) if request.id == info.id => {
                    Ok(Some(info))
                }
                (Attempt::Message { .. }, Reply::Done) => Ok(None),
                (Attempt::Message { id, queue, .. }, Reply::Queued { id: queued, .. })
                    if *queue && *id == queued =>
                {
                    Ok(None)
                }
                _ => Err(Failure::UnexpectedReply),
            });
            let _ = entity.update(cx, |state, cx| match result {
                Ok(info) => state.delivered(&key, &attempt, info, cx),
                Err(error) => {
                    let busy = error == Failure::Refused(Problem::Busy);
                    state.not_delivered(&key, &attempt, again, error, cx);
                    if busy
                        && let Some(session) = message_session(&key)
                        && state.message_position(&key) != before
                    {
                        state.clear_busy_messages(|key| key == session, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Marks the session news that was known when a message was sent.
    fn message_position(&self, draft: &DraftKey) -> Option<(SessionState, u64, Moment)> {
        let info = &self.session(message_session(draft)?)?.session.info;
        Some((info.state, info.newest, info.changed))
    }

    /// The machine has the draft. A new session takes the place of its draft.
    fn delivered(
        &mut self,
        key: &DraftKey,
        attempt: &Attempt,
        info: Option<SessionInfo>,
        cx: &mut Context<Self>,
    ) {
        if self.unconfirmed(key) != Some(attempt) {
            return;
        }
        let (Attempt::Message { text, .. }
        | Attempt::Start {
            request: NewSession { message: text, .. },
            ..
        }) = attempt;
        self.memory.clear_draft(key, text);
        self.forget_attempt(key);
        if let (DraftKey::NewSession(draft), Attempt::Start { machine, request }) = (key, attempt) {
            self.remember_agent(request.agent.clone(), request.settings.clone());
            self.memory.new_projects.remove(draft);
            let session = Key {
                machine: machine.clone(),
                id: request.id.clone(),
            };
            if let Some(info) = info
                && let Some(machine) = self.machines.iter_mut().find(|one| one.id == *machine)
            {
                machine
                    .sessions
                    .entry(session.id.clone())
                    .or_insert_with(|| super::SessionRow {
                        key: session.clone(),
                        since: info.changed,
                        session: crate::daemon::Session {
                            info,
                            changed_files: None,
                            mode: None,
                        },
                    });
                cx.emit(Change::Catalogue);
            }
            let old = Tab::NewSession(draft.clone());
            self.update_tabs(|tabs| tabs.replace(&old, Tab::Session(session)), cx);
        }
        self.save();
        self.set_delivery(key, Delivery::Sent, cx);
    }

    /// Only a draft that surely did not arrive is free to change.
    fn not_delivered(
        &mut self,
        key: &DraftKey,
        attempt: &Attempt,
        again: bool,
        error: Failure,
        cx: &mut Context<Self>,
    ) {
        if self.unconfirmed(key) != Some(attempt) {
            return;
        }
        if matches!(&error, Failure::Refused(problem) if !again || settles_attempt(problem))
            || error == Failure::Offline && !again
        {
            self.forget_attempt(key);
        }
        self.set_delivery(key, Delivery::NotSent(error), cx);
    }

    fn forget_attempt(&mut self, key: &DraftKey) {
        if let Some(draft) = self
            .memory
            .drafts
            .iter_mut()
            .find(|draft| draft.key == *key)
        {
            draft.attempt = None;
        }
    }

    /// A session in the news is as good as the answer to its start.
    pub(super) fn confirm_starts(&mut self, machine: &MachineId, cx: &mut Context<Self>) {
        let Some(sessions) = self.machine(machine).map(|machine| &machine.sessions) else {
            return;
        };
        let arrived: Vec<_> = self
            .memory
            .drafts
            .iter()
            .filter_map(|draft| match &draft.attempt {
                Some(
                    attempt @ Attempt::Start {
                        machine: before,
                        request,
                    },
                ) if before == machine && sessions.contains_key(&request.id) => {
                    Some((draft.key.clone(), attempt.clone()))
                }
                _ => None,
            })
            .collect();
        for (key, attempt) in arrived {
            self.delivered(&key, &attempt, None, cx);
        }
    }

    pub(super) fn set_delivery(
        &mut self,
        key: &DraftKey,
        delivery: Delivery,
        cx: &mut Context<Self>,
    ) {
        if matches!(delivery, Delivery::NotSent(_))
            && let Some(draft) = self
                .memory
                .drafts
                .iter_mut()
                .find(|draft| draft.key == *key)
            && draft.attempt.is_none()
        {
            draft.not_sent = busy_message(key, &delivery).is_none();
            self.save();
        }
        self.deliveries.retain(|(old, _)| old != key);
        let answered = delivery != Delivery::Sending;
        self.deliveries.push((key.clone(), delivery));
        cx.emit(Change::Draft(key.clone()));
        if let DraftKey::Session(session) = key
            && answered
        {
            self.repeat_edits(|one| one == session, cx);
        }
    }

    /// Clears a busy refusal once the machine reports that the work is over.
    pub(super) fn clear_busy_messages(
        &mut self,
        changed: impl Fn(&Key) -> bool,
        cx: &mut Context<Self>,
    ) {
        let ready: Vec<_> = self
            .deliveries
            .iter()
            .filter_map(|(draft, delivery)| {
                let key = busy_message(draft, delivery)?;
                (changed(key)
                    && self
                        .session(key)
                        .is_some_and(|row| !works(row.session.info.state)))
                .then(|| draft.clone())
            })
            .collect();
        self.deliveries.retain(|(draft, _)| !ready.contains(draft));
        for draft in ready {
            cx.emit(Change::Draft(draft));
        }
    }

    /// Sends precisely one of the choices on the named open question.
    pub fn answer(&mut self, key: Key, question: u64, choice: String, cx: &mut Context<Self>) {
        let operation = Operation::Answer(key.clone(), question);
        if self.operation(&operation) == Some(&Delivery::Sending) {
            return;
        }
        let problem = match self.question(&key, question) {
            Some(ask) if ask.answer.is_none() => {
                if ask.choices.iter().any(|option| option.id == choice) {
                    None
                } else {
                    Some(Problem::other("This choice is gone."))
                }
            }
            _ => Some(Problem::QuestionGone),
        };
        if let Some(problem) = problem {
            let failure = Delivery::NotSent(Failure::Refused(problem));
            self.set_operation(operation, failure, cx);
            return;
        }
        self.send_answer(key, question, choice, cx).detach();
    }

    /// Finds an open or an answered question.
    fn question(&self, key: &Key, number: u64) -> Option<&Question> {
        let turns = &self.conversation(key)?.history.turns;
        turns.iter().rev().find_map(|turn| match turn {
            Turn::Agent(turn) => turn.questions.iter().find(|ask| ask.number == number),
            Turn::User { .. } => None,
        })
    }

    pub fn reason_action(&self, key: &Key, number: u64) -> ReasonAction {
        match self.question(key, number) {
            Some(ask) if ask.answer.is_none() => ReasonAction::Send { stops: true },
            Some(ask) if denied(ask) => ReasonAction::Send {
                stops: !self.is_over(key, number),
            },
            _ if self
                .conversation(key)
                .is_some_and(|view| view.history.newest() >= number) =>
            {
                ReasonAction::PutAway
            }
            _ => ReasonAction::Wait,
        }
    }

    /// Moves a closed question's reason to an empty message box, or discards it.
    pub fn put_away_reason(
        &mut self,
        key: Key,
        number: u64,
        move_to_box: bool,
        cx: &mut Context<Self>,
    ) {
        let reason = DraftKey::Denial(key.clone(), number);
        if !self.can_put_away_reason(&key, number) {
            return;
        }
        let message = DraftKey::Session(key);
        if move_to_box {
            if !self.draft(&message).is_empty() {
                return;
            }
            let text = self.draft(&reason).to_owned();
            self.set_draft(message, text, cx);
        }
        self.set_draft(reason, String::new(), cx);
    }

    pub fn can_put_away_reason(&self, key: &Key, number: u64) -> bool {
        let draft = DraftKey::Denial(key.clone(), number);
        self.reason_action(key, number) == ReasonAction::PutAway
            && self.unconfirmed(&draft).is_none()
            && self.delivery(&draft) != Some(&Delivery::Sending)
    }

    /// When a reply got lost, the history knows whether the answer counted.
    fn send_answer(
        &mut self,
        key: Key,
        question: u64,
        choice: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let operation = Operation::Answer(key.clone(), question);
        self.answers.insert((key.clone(), question), choice.clone());
        self.set_operation(operation.clone(), Delivery::Sending, cx);
        let request = Request::Answer {
            session: key.id.clone(),
            question,
            choice: choice.clone(),
        };
        let task = self.call(&key.machine, Call::Core(request), cx);
        cx.spawn(async move |entity, cx| {
            let result = done(task.await);
            entity
                .update(cx, |state, cx| {
                    let answer = state.question(&key, question).map(|ask| &ask.answer);
                    let result = if answer == Some(&Some(Some(choice))) {
                        Ok(())
                    } else {
                        result
                    };
                    state.set_operation(operation, delivery(&result), cx);
                    if !matches!(result, Err(Failure::NoAnswer)) {
                        state.answers.remove(&(key, question));
                    }
                    result
                })
                .unwrap_or(Err(Failure::NoAnswer))
        })
    }

    pub(super) fn confirm_answer(
        &mut self,
        key: &Key,
        question: u64,
        choice: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self
            .answers
            .remove(&(key.clone(), question))
            .as_deref()
            .is_some_and(|sent| Some(sent) == choice)
        {
            self.set_operation(Operation::Answer(key.clone(), question), Delivery::Sent, cx);
        }
    }

    /// Where the denial of a question and its reason are.
    pub fn denial(&self, key: &Key, question: u64) -> Option<Denial> {
        Some(match self.denials.get(&(key.clone(), question)) {
            Some(None) => Denial::Denying,
            Some(Some(_)) => Denial::Stopping,
            None => match self.delivery(&DraftKey::Denial(key.clone(), question))? {
                Delivery::Sending => Denial::Sending,
                Delivery::Sent
                | Delivery::DeletedExceptAgentCopy
                | Delivery::DeletedWithWarning(_) => Denial::Sent,
                Delivery::NotSent(error) => Denial::NotSent(error.clone()),
            },
        })
    }

    /// Denies this question, stops the agent and sends the saved reason as a message.
    /// The second try goes on where the first one ended.
    pub fn deny_with_reason(&mut self, key: Key, question: u64, cx: &mut Context<Self>) {
        let draft = DraftKey::Denial(key.clone(), question);
        if self.draft(&draft).trim().is_empty()
            || self.delivery(&draft) == Some(&Delivery::Sending)
            || self.operation(&Operation::Answer(key.clone(), question)) == Some(&Delivery::Sending)
        {
            return;
        }
        if let Some(Attempt::Message { text, .. }) = self.unconfirmed(&draft) {
            self.send_message(draft, key, text.clone(), false, cx);
            return;
        }
        let ask = self.question(&key, question);
        let mut denials = ask
            .into_iter()
            .flat_map(|ask| &ask.choices)
            .filter(|choice| !choice.allows)
            .map(|choice| &choice.id);
        match ask.and_then(|ask| ask.answer.as_ref()) {
            Some(Some(answer)) if denials.any(|choice| choice == answer) => {
                if self.is_over(&key, question) {
                    let rest = self
                        .conversation(&key)
                        .and_then(|view| view.history.last_rest());
                    if rest.is_some_and(message_waits) {
                        self.set_delivery(&draft, Delivery::NotSent(waiting_message()), cx);
                    } else {
                        self.send_reason(key, question, cx);
                    }
                } else {
                    self.set_delivery(&draft, Delivery::Sending, cx);
                    self.stop_for_reason(key, question, cx);
                }
            }
            None if let Some(choice) = denials.next().cloned() => {
                self.denials.insert((key.clone(), question), None);
                self.set_delivery(&draft, Delivery::Sending, cx);
                let denied = self.send_answer(key.clone(), question, choice, cx);
                cx.spawn(async move |entity, cx| {
                    let result = denied.await;
                    let _ = entity.update(cx, |state, cx| match result {
                        Ok(()) => state.stop_for_reason(key, question, cx),
                        Err(error) => state.keep_reason(key, question, error, cx),
                    });
                })
                .detach();
            }
            _ => {
                let gone = Failure::Refused(Problem::QuestionGone);
                self.set_delivery(&draft, Delivery::NotSent(gone), cx);
            }
        }
    }

    /// Whether the history shows an end to work after this entry.
    fn is_over(&self, key: &Key, entry: u64) -> bool {
        self.conversation(key)
            .and_then(|view| view.history.last_rest())
            .is_some_and(|rest| rest.number > entry)
    }

    /// The history says when the agent has stopped, also when the reply gets lost.
    /// At rest, a stop would drop the messages that still wait.
    fn stop_for_reason(&mut self, key: Key, question: u64, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(STOP_FOR);
        let session = key.clone();
        let late = cx.spawn(async move |entity, cx| {
            timer.await;
            let _ = entity.update(cx, |state, cx| {
                let error = Failure::Refused(Problem::other("the agent has not stopped yet"));
                state.keep_reason(session, question, error, cx);
            });
        });
        self.denials.insert((key.clone(), question), Some(late));
        cx.emit(Change::Draft(DraftKey::Denial(key.clone(), question)));
        let works = self
            .session(&key)
            .is_some_and(|row| works(row.session.info.state));
        if works && !self.is_over(&key, question) {
            self.stop(key.clone(), cx);
        }
        self.send_reasons_after_work(&key, cx);
    }

    /// Goes on with the reasons that waited for the end of the denied work.
    pub(super) fn send_reasons_after_work(&mut self, key: &Key, cx: &mut Context<Self>) {
        for question in self.stopping(key) {
            if !self.is_over(key, question) {
                continue;
            }
            let rest = self
                .conversation(key)
                .and_then(|view| view.history.last_rest());
            if rest.is_some_and(goes_first) {
                self.send_reason(key.clone(), question, cx);
            } else {
                let error = if rest.is_some_and(message_waits) {
                    waiting_message()
                } else {
                    Failure::Refused(Problem::other(
                        "the work ended with a problem. Read the last lines",
                    ))
                };
                self.keep_reason(key.clone(), question, error, cx);
            }
        }
    }

    /// The questions whose reasons wait until the agent has stopped.
    fn stopping(&self, session: &Key) -> Vec<u64> {
        self.denials
            .iter()
            .filter(|((key, _), timer)| key == session && timer.is_some())
            .map(|((_, question), _)| *question)
            .collect()
    }

    fn send_reason(&mut self, key: Key, question: u64, cx: &mut Context<Self>) {
        self.release_denial(&key, question);
        let draft = DraftKey::Denial(key.clone(), question);
        self.deliveries.retain(|(old, _)| *old != draft);
        let text = self.draft(&draft).to_owned();
        self.send_message(draft, key, text, false, cx);
    }

    /// The reason stays as a text that was not sent.
    fn keep_reason(&mut self, key: Key, question: u64, error: Failure, cx: &mut Context<Self>) {
        if self.release_denial(&key, question) {
            let draft = DraftKey::Denial(key, question);
            self.set_delivery(&draft, Delivery::NotSent(error), cx);
        }
    }

    pub fn stop(&mut self, key: Key, cx: &mut Context<Self>) {
        let operation = Operation::Stop(key.clone());
        if self.operation(&operation) == Some(&Delivery::Sending) {
            return;
        }
        let news = self.session(&key).map_or(0, |row| row.session.info.newest);
        let history = self
            .conversation(&key)
            .map_or(0, |view| view.history.newest());
        let request = Id::random();
        self.stops.insert(
            key.clone(),
            Stop {
                request: request.clone(),
                after: news.max(history),
            },
        );
        self.set_operation(operation.clone(), Delivery::Sending, cx);
        let task = self.call(
            &key.machine,
            Call::Core(Request::Cancel {
                session: key.id.clone(),
            }),
            cx,
        );
        cx.spawn(async move |entity, cx| {
            let result = done(task.await);
            let _ = entity.update(cx, |state, cx| {
                if state
                    .stops
                    .get(&key)
                    .is_none_or(|stop| stop.request != request)
                {
                    return;
                }
                state.set_operation(operation, delivery(&result), cx);
                if let Err(error) = result
                    && error != Failure::NoAnswer
                {
                    for question in state.stopping(&key) {
                        state.keep_reason(key.clone(), question, error.clone(), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Clears a stop when the ordered history shows that its work ended.
    pub(super) fn confirm_stop(&mut self, key: &Key, cx: &mut Context<Self>) {
        if self
            .stops
            .get(key)
            .is_some_and(|stop| self.is_over(key, stop.after))
        {
            self.stops.remove(key);
            let operation = Operation::Stop(key.clone());
            self.operations.remove(&operation);
            cx.emit(Change::Operation(operation));
        }
    }

    /// Drops waiting messages when the session is at rest. The daemon would also
    /// remove the whole queue for good, so this needs an empty one.
    pub fn drop_waiting(&mut self, key: Key, cx: &mut Context<Self>) {
        if self.session(&key).is_some_and(|row| {
            matches!(
                row.session.info.state,
                SessionState::Ready | SessionState::Interrupted | SessionState::Failed
            ) && row.session.info.queue.waiting == 0
        }) {
            self.operate(
                &key.machine,
                Operation::Drop(key.clone()),
                Call::Core(Request::Cancel { session: key.id }),
                cx,
            );
        }
    }

    pub fn continue_session(&mut self, key: Key, cx: &mut Context<Self>) {
        self.operate(
            &key.machine,
            Operation::Continue(key.clone()),
            Call::Core(Request::Continue { session: key.id }),
            cx,
        );
    }

    pub(super) fn retry_failed_start(&mut self, key: Key, entry: u64, cx: &mut Context<Self>) {
        self.operate(
            &key.machine,
            Operation::RetryStart(key.clone(), entry),
            Call::Core(Request::Continue { session: key.id }),
            cx,
        );
    }

    /// Reads the current title and state for a new delete review.
    pub fn read_delete_review(&self, key: &Key, cx: &Context<Self>) -> Task<Result<Reply>> {
        let request = Request::Read {
            session: key.id.clone(),
            after: 0,
            most: 1,
        };
        self.call(&key.machine, Call::Core(request), cx)
    }

    pub fn set(&mut self, key: Key, setting: &Setting, value: String, cx: &mut Context<Self>) {
        let operation = Operation::Set(key.clone(), setting.id.clone());
        if self.operation(&operation) == Some(&Delivery::Sending) {
            return;
        }
        if !matches!(
            setting.category.as_deref(),
            Some(super::MODEL | super::REASONING)
        ) || !setting.choices.iter().any(|choice| choice.id == value)
        {
            self.finish_setting(
                operation,
                Delivery::NotSent(Failure::Refused(Problem::other(
                    "This setting is unavailable.",
                ))),
                cx,
            );
            return;
        }
        let call = self.call(
            &key.machine,
            Call::Core(Request::Set {
                session: key.id,
                setting: setting.id.clone(),
                value: value.clone(),
            }),
            cx,
        );
        let pending = operation.clone();
        let waiting = cx.spawn(async move |entity, cx| {
            let result = done(call.await);
            let _ = entity.update(cx, |state, cx| {
                state.finish_setting(pending, delivery(&result), cx);
            });
        });
        self.setting_changes.insert(
            operation.clone(),
            SettingChange {
                value,
                waiting: Some(waiting),
            },
        );
        self.set_operation(operation, Delivery::Sending, cx);
    }

    fn finish_setting(&mut self, operation: Operation, delivery: Delivery, cx: &mut Context<Self>) {
        if matches!(
            delivery,
            Delivery::NotSent(Failure::NoAnswer | Failure::UnexpectedReply)
        ) {
            if let Some(change) = self.setting_changes.get_mut(&operation) {
                change.waiting.take();
            }
        } else {
            self.setting_changes.remove(&operation);
        }
        self.set_operation(operation, delivery, cx);
    }

    /// The new value confirms the change. A fresh snapshot ends any other wait.
    pub(super) fn setting_news(
        &mut self,
        machine: &MachineId,
        session: Option<&Key>,
        cx: &mut Context<Self>,
    ) {
        let changes: Vec<_> = self
            .setting_changes
            .iter()
            .filter_map(|(operation, change)| {
                let Operation::Set(key, setting) = operation else {
                    return None;
                };
                if &key.machine != machine || session.is_some_and(|session| session != key) {
                    return None;
                }
                let row = self.session(key);
                let confirmed = row.and_then(|row| row.session.info.settings.get(setting))
                    == Some(&change.value);
                let result = if confirmed {
                    Some(Delivery::Sent)
                } else if session.is_none() && change.waiting.is_some() {
                    Some(Delivery::NotSent(Failure::NoAnswer))
                } else {
                    None
                };
                Some((operation.clone(), row.is_some(), result))
            })
            .collect();
        for (operation, exists, result) in changes {
            if !exists {
                self.setting_changes.remove(&operation);
                self.operations.remove(&operation);
            } else if let Some(result) = result {
                self.finish_setting(operation, result, cx);
            }
        }
    }

    pub fn rename(&mut self, key: Key, title: String, cx: &mut Context<Self>) {
        self.operate(
            &key.machine,
            Operation::Rename(key.clone()),
            Call::Core(Request::Rename {
                session: key.id,
                title,
            }),
            cx,
        );
    }

    pub fn archive(&mut self, key: Key, cx: &mut Context<Self>) {
        self.operate(
            &key.machine,
            Operation::Archive(key.clone()),
            Call::Core(Request::Archive { session: key.id }),
            cx,
        );
    }

    pub fn restore(&mut self, key: Key, cx: &mut Context<Self>) {
        self.operate(
            &key.machine,
            Operation::Restore(key.clone()),
            Call::Core(Request::Unarchive { session: key.id }),
            cx,
        );
    }

    /// Opens the window that asks before this session is deleted.
    pub fn ask_delete(&mut self, key: Key, cx: &mut Context<Self>) {
        if self.deleting.is_none() && self.session(&key).is_some() {
            self.deleting = Some(key);
            cx.emit(Change::Layout);
        }
    }

    /// The session in the open delete window.
    pub fn deleting(&self) -> Option<&Key> {
        self.deleting.as_ref()
    }

    pub fn close_delete(&mut self, cx: &mut Context<Self>) {
        self.deleting = None;
        cx.emit(Change::Layout);
    }

    /// Forgets the result of an action that the user has read.
    pub fn forget(&mut self, operation: Operation, cx: &mut Context<Self>) {
        if self.operation(&operation) != Some(&Delivery::Sending) {
            self.operations.remove(&operation);
            cx.emit(Change::Operation(operation));
        }
    }

    /// Asks the daemon to compare the displayed session and warning before deleting.
    pub fn delete_checked(
        &mut self,
        key: Key,
        reviewed: SessionInfo,
        unmerged: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if key.id != reviewed.id {
            return;
        }
        self.operate(
            &key.machine,
            Operation::Delete(key.clone()),
            Call::Core(Request::DeleteReviewed(DeleteReview {
                session: reviewed.id,
                title: reviewed.title,
                state: reviewed.state,
                archived: reviewed.archived,
                unmerged,
            })),
            cx,
        );
    }

    /// The news is enough to confirm the session has been deleted.
    pub(super) fn confirm_deletions(
        &mut self,
        gone: impl Fn(&Key) -> bool,
        cx: &mut Context<Self>,
    ) {
        let deleted: Vec<_> = self
            .operations
            .iter()
            .filter_map(|(operation, result)| {
                let Operation::Delete(key) = operation else {
                    return None;
                };
                (gone(key)
                    && matches!(
                        result,
                        Delivery::Sending
                            | Delivery::NotSent(Failure::NoAnswer | Failure::UnexpectedReply)
                    ))
                .then(|| operation.clone())
            })
            .collect();
        for operation in deleted {
            self.set_operation(operation, Delivery::Sent, cx);
        }
    }

    pub(super) fn operate(
        &mut self,
        machine: &MachineId,
        operation: Operation,
        call: Call,
        cx: &mut Context<Self>,
    ) {
        if self.operation(&operation) == Some(&Delivery::Sending) {
            return;
        }
        self.set_operation(operation.clone(), Delivery::Sending, cx);
        let task = self.call(machine, call, cx);
        cx.spawn(async move |entity, cx| {
            let reply = task.await;
            let copy_stays = matches!(reply, Ok(Reply::DeletedExceptAgentCopy));
            let result = done(reply);
            let _ = entity.update(cx, |state, cx| {
                let current = state.operation(&operation);
                let deleting = matches!(operation, Operation::Delete(_));
                let deleted = deleting && current == Some(&Delivery::Sent);
                let warning = match &result {
                    Err(failure @ Failure::Refused(problem))
                        if deleting && (deleted || problem.to_string().starts_with(
                            "the session is gone, but its files could not be removed completely:"
                        )) => Some(failure.clone()),
                    _ => None,
                };
                if current != Some(&Delivery::Sending)
                    && !(deleted && (copy_stays || warning.is_some()))
                {
                    return;
                }
                let shown = if let Some(warning) = warning {
                    Delivery::DeletedWithWarning(warning)
                } else if copy_stays {
                    Delivery::DeletedExceptAgentCopy
                } else if deleting && result.is_ok() {
                    return;
                } else {
                    delivery(&result)
                };
                if let (Operation::SeeRun(run, ended), Delivery::Sent) = (&operation, &shown) {
                    state.saw_run(run, *ended, cx);
                }
                state.set_operation(operation, shown, cx);
            });
        })
        .detach();
    }

    /// Forgets what was said before the state changed, and a stop when the work is `over`.
    pub(super) fn forget_work(&mut self, over: bool, changed: impl Fn(&Key) -> bool) {
        if over {
            self.stops.retain(|key, _| !changed(key));
        }
        self.operations
            .retain(|operation, delivery| match operation {
                Operation::Stop(key) => !changed(key) || !over,
                Operation::Drop(key) => !changed(key),
                Operation::Continue(key) => !changed(key),
                Operation::Answer(key, _) => {
                    !changed(key) || !matches!(delivery, Delivery::NotSent(_))
                }
                _ => true,
            });
    }

    /// The next pause of a queue can need another Continue while the agent works.
    pub(super) fn forget_continue(&mut self, key: &Key) {
        self.operations.remove(&Operation::Continue(key.clone()));
    }

    pub(super) fn set_operation(
        &mut self,
        operation: Operation,
        delivery: Delivery,
        cx: &mut Context<Self>,
    ) {
        if delivery == Delivery::Sending
            && matches!(
                operation,
                Operation::Rename(_)
                    | Operation::Archive(_)
                    | Operation::Restore(_)
                    | Operation::Delete(_)
                    | Operation::SeeRun(..)
            )
        {
            let timer = cx.background_executor().timer(LIST_WAIT);
            let pending = operation.clone();
            let task = cx.spawn(async move |entity, cx| {
                timer.await;
                let _ = entity.update(cx, |state, cx| {
                    if let Some(wait) = state.list_waits.get_mut(&pending) {
                        wait.take();
                        cx.emit(Change::Operation(pending));
                    }
                });
            });
            self.list_waits.insert(operation.clone(), Some(task));
        } else {
            self.list_waits.remove(&operation);
        }
        self.operations.insert(operation.clone(), delivery);
        cx.emit(Change::Operation(operation));
    }

    pub(super) fn call(
        &self,
        machine: &MachineId,
        call: Call,
        cx: &Context<Self>,
    ) -> Task<Result<Reply>> {
        let daemon = self.daemons.get(machine).cloned();
        let executor = cx.background_executor().clone();
        cx.background_executor().spawn(async move {
            let daemon = daemon.ok_or(Failure::Offline)?;
            request(daemon, call, executor).await
        })
    }
}

/// Waits until the memory with a new request id is on the disk.
pub(super) async fn save_first(
    entity: &WeakEntity<AppState>,
    write: Option<impl Future<Output = std::io::Result<()>>>,
    cx: &mut AsyncApp,
) {
    if let Some(write) = write {
        let problem = write.await.err().map(|error| error.to_string());
        let _ = entity.update(cx, |state, cx| {
            if problem.is_some() {
                state.save();
            }
            state.set_unsaved(problem, cx);
        });
    }
}

fn message_session(key: &DraftKey) -> Option<&Key> {
    match key {
        DraftKey::Session(session) | DraftKey::Comment(session, _) => Some(session),
        _ => None,
    }
}

fn busy_message<'a>(draft: &'a DraftKey, delivery: &Delivery) -> Option<&'a Key> {
    if *delivery == Delivery::NotSent(Failure::Refused(Problem::Busy)) {
        message_session(draft)
    } else {
        None
    }
}

fn denied(ask: &Question) -> bool {
    matches!(&ask.answer, Some(Some(answer))
        if ask.choices.iter().any(|choice| !choice.allows && choice.id == *answer))
}

fn message_waits(rest: &Rest) -> bool {
    let ending = Ending::new(rest.state, rest.reason.clone());
    ending.waits.is_some()
        && ending.text.is_some_and(|text| {
            text.ends_with("It goes to the agent before your next one.")
                || text.ends_with("They go to the agent before your next one.")
        })
}

fn waiting_message() -> Failure {
    Failure::Refused(Problem::other(
        "another message waits. Choose Continue or Drop, then try again",
    ))
}

/// Whether the next message goes to the agent at once. A message that still waits
/// would go before it, and the daemon says so at the end of the reason.
fn goes_first(rest: &Rest) -> bool {
    const ENDS: [&str; 3] = [
        "You stopped the agent.",
        "The agent was done before you stopped it.",
        "The agent stopped before it was done.",
    ];
    let more = rest.reason.as_deref().map_or(Some(""), |reason| {
        ENDS.iter().find_map(|end| reason.strip_prefix(end))
    });
    rest.state == SessionState::Ready
        && (more.is_some_and(|more| more.is_empty() || more.starts_with(" The job waits for you."))
            || rest
                .reason
                .as_deref()
                .is_some_and(|reason| reason.starts_with("You dropped what still waited: ")))
}

/// These refusals come after the daemon has checked for the original request.
pub(super) fn settles_attempt(problem: &Problem) -> bool {
    matches!(
        problem,
        Problem::Busy
            | Problem::NotFound { .. }
            | Problem::QueueFull
            | Problem::MessageGone
            | Problem::MessageSending
            | Problem::JobBusy
            | Problem::Exists { .. }
    )
}

fn done(reply: Result<Reply>) -> Result<()> {
    match reply? {
        Reply::Done
        | Reply::Session(_)
        | Reply::DeletedExceptAgentCopy
        | Reply::Job(_)
        | Reply::Run(_) => Ok(()),
        _ => Err(Failure::UnexpectedReply),
    }
}

fn delivery(result: &Result<()>) -> Delivery {
    match result {
        Ok(()) => Delivery::Sent,
        Err(error) => Delivery::NotSent(error.clone()),
    }
}

/// `Offline` means that no try reached the machine.
async fn request(
    daemon: Arc<dyn Daemon>,
    call: Call,
    executor: BackgroundExecutor,
) -> Result<Reply> {
    let end = executor.now() + TRY_FOR;
    let mut failure = Failure::Offline;
    loop {
        let answer = call.send(daemon.as_ref());
        let result = if let Some(patience) = call.patience(daemon.as_ref()) {
            let answer = answer.fuse();
            let timeout = executor.timer(patience).fuse();
            futures::pin_mut!(answer, timeout);
            select_biased! {
                reply = answer => reply,
                () = timeout => Err(Failure::NoAnswer),
            }
        } else {
            answer.await
        };
        let result = match result {
            Ok(Reply::Problem(problem)) => Err(Failure::Refused(problem)),
            other => other,
        };
        match result {
            Err(Failure::Offline)
                if call.can_repeat() || matches!(call, Call::Core(Request::Answer { .. })) => {}
            Err(Failure::NoAnswer) if call.can_repeat() => failure = Failure::NoAnswer,
            Err(Failure::Refused(problem))
                if failure == Failure::NoAnswer
                    && call.can_repeat()
                    && !settles_attempt(&problem) =>
            {
                return Err(failure);
            }
            other => return other,
        }
        if executor.now() + PAUSE >= end {
            return Err(failure);
        }
        executor.timer(PAUSE).await;
    }
}
