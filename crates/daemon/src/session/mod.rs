//! One session: its workspace, its agent and the messages to it.
//!
//! A task of its own takes care of each session, and only this task changes it.
//! Requests come to it one after the other, so two devices never disturb each
//! other.
//!
//! # A message never reaches the agent twice, and finished work is never lost
//!
//! Three rules make this true:
//!
//! 1. **The text can be taken only once.** A message is `waiting` in the
//!    database. `take_message` is the only way to get its text, and before it
//!    returns the text, `sending` is written on the disk. From then on the
//!    message can never be taken again.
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
//! | before the new session or message is saved | nothing | nothing. The device got no answer and asks again with the same id |
//! | after that, before the device gets the answer | `waiting` | sends the message. When the device asks again, the id is known, so nothing happens twice |
//! | while the workspace is made or the setup runs | `waiting`, no start commit | ends what still runs, removes the half workspace and makes a new one. No agent was in it yet |
//! | while the agent starts, or before its conversation is saved | `waiting` | starts the agent again. An empty conversation may stay behind |
//! | after `sending` is saved, before the text is sent | `sending` | `unknown`. The agent never got it, but nobody can know that. The user is told |
//! | while the agent works | `sending`, and the answer up to 300 ms ago | `unknown`. The workspace and this part of the answer are kept |
//! | while a question waits, or after its answer is saved | `sending` | `unknown`, and the question is closed without an answer |
//! | after the agent is done, before that is saved | `sending` | `unknown`. The work is in the workspace |
//! | after `done` is saved | `done` | nothing to do |
//! | while the session is deleted | marked as "deleting" | goes on with deleting. Nothing is sent |
//!
//! With `kill -9` nothing that was saved is lost. A power cut can also lose the
//! last pieces of an answer, because these are not forced onto the disk one by
//! one. It cannot lose `sending`, `done` or a new message.
//!
//! Before anything is sent, a new daemon ends all programs of the old one, so
//! two agents never work in the same workspace.
//!
//! An agent that ends or hangs while the daemon goes on is the same case: the
//! message becomes `unknown`.

mod collector;
mod delete;
mod open;
mod prepare;
mod turn;

use std::{pin::pin, sync::Arc};

use essorun_agent::AgentEvent;
use essorun_core::{
    api::{Moment, Problem, Reply, SessionState},
    id::Id,
};
use essorun_store::{
    Result,
    daemon::{Change, DaemonStore, Details, Said},
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Duration, Instant, sleep, sleep_until},
};

use self::{collector::Collector, open::Live, prepare::Git};
use crate::{
    hub::Hub,
    log,
    places::{Rest, Seat},
    point, words,
};

pub use self::{delete::go_on as go_on_deleting, open::note_the_end};

pub type Answer = oneshot::Sender<Reply>;

/// What the task of a session can be asked.
#[derive(Debug)]
pub enum Command {
    /// There is a waiting message.
    Go,
    Say {
        id: Id,
        text: String,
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
    Cancel {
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
}

/// Why the work on a message does not go on.
#[derive(Debug)]
enum Break {
    /// The message was not sent. The text is for the user.
    Failed(String),
    /// The user stopped it before the message was sent.
    Cancelled(Answer),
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
    End,
}

pub struct Session {
    id: Id,
    hub: Arc<Hub>,
    inbox: mpsc::Receiver<Command>,
    git: Git,
    /// What the agent said and what is not saved yet.
    collector: Collector,
    // The order counts: the agent is dropped before its seat.
    live: Option<Live>,
    seat: Option<Arc<Seat>>,
}

fn tell(reply: Answer, what: Reply) {
    // The device may be gone. The work is done anyway.
    let _ = reply.send(what);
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
            git: Git::default(),
            collector: Collector::default(),
            live: None,
            seat: None,
        }
    }

    /// Runs until the session is deleted or the daemon ends.
    pub async fn run(mut self) {
        let mut next = Next::Rest;
        loop {
            next = match next {
                Next::Rest => self.rest().await,
                Next::Work => self.work().await,
                Next::Delete { anyway, reply } => {
                    if self.delete(anyway, reply).await {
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
    }

    /// Saves something and tells the devices. When the disk is full, it tries
    /// again until it works, because nothing may go on without it.
    async fn save<T: Send + 'static>(
        &self,
        work: impl Fn(&mut DaemonStore) -> Result<T> + Send + Sync + 'static,
    ) -> Result<T, Break> {
        let work = Arc::new(work);
        let mut stopped = pin!(self.hub.stopped());
        let mut told = false;
        loop {
            let again = work.clone();
            match self.hub.database.change(move |store| again(store)).await {
                Ok(result) => {
                    self.hub.news.tell(&self.id);
                    return Ok(result);
                }
                Err(error) if error.is_temporary() => {
                    if !told {
                        log::store("something could not be saved, so it is tried again", &error);
                        told = true;
                    }
                    tokio::select! {
                        () = sleep(Duration::from_secs(1)) => {}
                        () = &mut stopped => return Err(Break::Stopping),
                    }
                }
                Err(error) => {
                    log::store("something could not be saved", &error);
                    return Err(Break::Broken);
                }
            }
        }
    }

    async fn details(&self) -> Result<Details, Break> {
        let id = self.id.clone();
        let details = self.save(move |store| store.details(&id)).await?;
        details.ok_or(Break::Broken)
    }

    async fn set_state(&mut self, next: Change) -> Result<(), Break> {
        let (id, items) = (self.id.clone(), self.collector.take());
        self.save(move |store| store.set_state(&id, &next, &items, Moment::now()))
            .await
    }

    /// Saves the pieces that were collected.
    async fn flush(&mut self) -> Result<(), Break> {
        let (id, items) = (self.id.clone(), self.collector.take());
        if items.is_empty() {
            return Ok(());
        }
        self.save(move |store| store.add(&id, &items, Moment::now()))
            .await?;
        Ok(())
    }

    /// Nothing is to do. The agent may still be open, for the next message.
    async fn rest(&mut self) -> Next {
        let mut stopped = pin!(self.hub.stopped());
        let idle_until = Instant::now() + self.hub.limits.idle;
        loop {
            let flush_at = self
                .collector
                .since()
                .map(|since| since + self.hub.limits.collect);
            let is_open = self.live.is_some();
            tokio::select! {
                () = &mut stopped => return Next::End,
                command = self.inbox.recv() => {
                    let Some(command) = command else { return Next::End };
                    if let Some(next) = self.answer_at_rest(command).await {
                        return next;
                    }
                }
                event = next_event(&mut self.live) => match event {
                    AgentEvent::Gone => {
                        log::session(&self.id, "the idle agent is gone");
                        self.close_agent().await;
                    }
                    // Nobody is there who could answer, so it is refused.
                    AgentEvent::Permission(ask) => ask.refuse(),
                    other => self.note(other),
                },
                () = must_leave(self.seat.as_deref()), if is_open => self.close_agent().await,
                () = sleep_until(idle_until), if is_open => self.close_agent().await,
                () = at(flush_at) => {
                    if self.flush().await.is_err() {
                        return Next::End;
                    }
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

    async fn answer_at_rest(&mut self, command: Command) -> Option<Next> {
        match command {
            Command::Go => return Some(Next::Work),
            Command::Say { id, text, reply } => return self.hear(id, text, reply).await,
            Command::Delete { anyway, reply } => return Some(Next::Delete { anyway, reply }),
            Command::Answer { reply, .. } => tell(reply, problem(Problem::QuestionGone)),
            Command::Cancel { reply } => {
                // A message can still wait here after a failure.
                match self.drop_waiting().await {
                    Ok(()) => tell(reply, Reply::Done),
                    Err(_) => return Some(Next::End),
                }
            }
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
            Command::Archive { archived, reply } => {
                if archived {
                    self.close_agent().await;
                }
                tell(reply, self.archive(archived).await);
            }
        }
        None
    }

    /// Takes a new message.
    async fn hear(&mut self, message: Id, text: String, reply: Answer) -> Option<Next> {
        // What the agent said on its own comes before the new message.
        let ready = match self.flush().await {
            Ok(()) => self.details().await,
            Err(end) => Err(end),
        };
        let Ok(details) = ready else {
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
            .change(move |store| store.say(&id, &message, &text, &next, Moment::now()));
        let said = said.await;
        let is_new = matches!(said, Ok(Said::New));
        self.hub.news.tell(&self.id);
        tell(reply, reply_to_say(said, &self.id));
        if is_new {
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
            Command::Say { id, text, reply } => {
                let session = self.id.clone();
                let next = Change::to(SessionState::Working);
                // The store knows whether it is an old request. A new one is
                // refused there, because the session is busy.
                let said = self
                    .hub
                    .database
                    .change(move |store| store.say(&session, &id, &text, &next, Moment::now()));
                tell(reply, reply_to_say(said.await, &self.id));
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
            Command::Cancel { reply } => return Some(Break::Cancelled(reply)),
            Command::Archive {
                archived: true,
                reply,
            }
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

    async fn choose(&self, setting: String, value: String) -> Reply {
        let id = self.id.clone();
        self.short_change(move |store| store.choose(&id, &setting, Some(&value), Moment::now()))
            .await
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
                command = self.inbox.recv() => command.ok_or(Break::Stopping)?,
            };
            if let Some(end) = self.answer_while_busy(command).await {
                return Err(end);
            }
        }
    }

    /// Sends all waiting messages, one after the other.
    async fn work(&mut self) -> Next {
        let ended = match self.send_waiting().await {
            Err(Break::Failed(reason)) => {
                let reason = format!(
                    "{}\nYour message was not sent. It goes to the agent before your next one.",
                    words::sentence(&reason)
                );
                log::session(&self.id, "a message could not be sent");
                self.set_state(Change::because(SessionState::Failed, reason))
                    .await
            }
            Err(Break::Cancelled(reply)) => {
                let dropped = self.drop_waiting().await;
                tell(reply, Reply::Done);
                dropped
            }
            ended => ended,
        };
        self.leave_seat();
        match ended {
            Ok(()) => Next::Rest,
            Err(Break::Delete(reply)) => Next::Delete {
                anyway: true,
                reply,
            },
            // The state on the disk is right for the next start.
            Err(_) => Next::End,
        }
    }

    /// The user does not want the messages any more that were not sent.
    async fn drop_waiting(&mut self) -> Result<(), Break> {
        let id = self.id.clone();
        let next = Change::because(
            SessionState::Ready,
            "You stopped it before the message was sent.",
        );
        self.save(move |store| {
            if store.has_waiting(&id)? {
                store.drop_waiting(&id, &next, Moment::now())?;
            }
            Ok(())
        })
        .await
    }

    async fn send_waiting(&mut self) -> Result<(), Break> {
        let mut is_second_try = false;
        loop {
            let id = self.id.clone();
            if !self.save(move |store| store.has_waiting(&id)).await? {
                // The state could still say that something waits.
                return self.set_state(Change::to(SessionState::Ready)).await;
            }
            let details = self.details().await?;
            if details.start_commit.is_none() {
                self.prepare(details).await?;
                continue;
            }
            self.wait_for_place().await?;
            self.make_agent_ready(details).await?;
            point("before-sending");
            let id = self.id.clone();
            let taken = self.save(move |store| store.take_message(&id, Moment::now()));
            let Some(message) = taken.await? else {
                continue;
            };
            point("sending-saved");
            let live = self.live.as_ref().ok_or(Break::Broken)?;
            if let Err(error) = live.agent.send(&message.text).await {
                // An error means that the text never left us.
                let receipt = message.receipt;
                self.save(move |store| store.give_back(&receipt)).await?;
                self.close_agent().await;
                // The agent may have ended while it was idle.
                if is_second_try || !matches!(error, essorun_agent::Error::Stopped { .. }) {
                    return Err(Break::Failed(error.to_string()));
                }
                is_second_try = true;
                continue;
            }
            point("sent");
            is_second_try = false;
            if !self.turn(message.receipt).await? {
                return Ok(());
            }
        }
    }

    async fn prepare(&mut self, details: Details) -> Result<(), Break> {
        self.set_state(Change::to(SessionState::Preparing)).await?;
        let id = self.id.clone();
        let is_new_try = self.save(move |store| store.start_preparing(&id)).await?;
        point("preparing");
        let step = prepare::workspace(self.hub.clone(), self.git.clone(), details, is_new_try);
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
    async fn make_agent_ready(&mut self, details: Details) -> Result<(), Break> {
        if self.live.is_none() {
            let step = open::agent(self.hub.clone(), details.clone());
            let live = self.patiently(step).await?;
            self.live = Some(live.map_err(Break::Failed)?);
        }
        let live = self.live.as_mut().ok_or(Break::Broken)?;
        let Err(refused) = live.set_all(&details.info.settings).await else {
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

    /// Stops the agent and everything it started, and gives the seat back.
    async fn close_agent(&mut self) {
        if let Some(live) = self.live.take() {
            let mut events = live.events;
            let report = live.agent.stop().await;
            // It may have said something while it ended.
            while let Ok(event) = events.try_recv() {
                self.collector.add(event);
            }
            open::note_the_end(&self.hub, &self.id, &report).await;
        }
        self.seat = None;
    }

    /// Asks before it deletes. True when the session is gone.
    async fn delete(&mut self, anyway: bool, reply: Answer) -> bool {
        let Ok(details) = self.details().await else {
            tell(reply, stopping());
            return false;
        };
        if !anyway && let Some(why_not) = delete::reason_against(&self.hub, &details).await {
            tell(reply, problem(why_not));
            return false;
        }
        self.close_agent().await;
        let id = self.id.clone();
        let marked = self.save(move |store| {
            store.start_deleting(&id, anyway)?;
            store.details(&id)
        });
        let Ok(Some(details)) = marked.await else {
            tell(reply, stopping());
            return false;
        };
        point("deleting-saved");
        let _git_is_done = self.git.clone().lock_owned().await;
        tell(reply, delete::go_on(&self.hub, &details).await);
        true
    }
}

fn reply_to_say(said: Result<Said>, session: &Id) -> Reply {
    match said {
        Ok(Said::New | Said::Again) => Reply::Done,
        Ok(Said::Busy) => problem(Problem::Busy),
        Ok(Said::IdInUse) => problem(Problem::other(
            "another message was already sent with this id",
        )),
        Ok(Said::NoSession) => no_session(session),
        Err(error) => {
            log::store("a message could not be saved", &error);
            problem(Problem::other(error))
        }
    }
}

pub fn no_session(session: &Id) -> Reply {
    problem(Problem::NotFound {
        what: "session".into(),
        name: session.to_string(),
    })
}

pub fn stopping() -> Reply {
    problem(Problem::other(
        "Essorun is just stopping. Try again when it runs again",
    ))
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
