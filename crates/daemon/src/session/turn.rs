//! One message and its answer.

use std::collections::{BTreeMap, VecDeque};

use essorun_agent::{AgentEvent, PermissionAsk, PermissionKind, TurnEnd};
use essorun_core::api::{Item, Moment, Problem, Reply, RunState, SessionState};
use essorun_store::daemon::{Change, LateAnswer, LatePermission, MessageEnd, Receipt, RunChange};
use tokio::time::{Duration, Instant, MissedTickBehavior, interval};

use super::{
    Answer, Break, Command, Next, Session, at, broken, next_command, next_event, owed::Owed,
    problem, tell,
};
use crate::{log, places::Rest, point, words};

/// Why the answer is over.
enum Over {
    Ended(TurnEnd),
    /// The agent ended before it was done.
    Gone,
    /// It did not stop when the user wanted it.
    Hangs,
    /// The disk is full for so long that the text of the agent fills the memory.
    TooMuch,
    Deleted(Answer),
    /// The daemon ends.
    Stopping,
    Broken,
}

impl From<Break> for Over {
    fn from(end: Break) -> Self {
        match end {
            Break::Stopping => Over::Stopping,
            Break::Delete(reply) => Over::Deleted(reply),
            Break::Failed(_) | Break::Cancelled { .. } | Break::Broken => Over::Broken,
        }
    }
}

/// The most text that is kept in memory while the disk is full, in bytes.
const TOO_MUCH: usize = 16 * 1024 * 1024;

/// So often the time of a run is saved.
const SAVE_WORKED: Duration = Duration::from_secs(60);

/// What happens while the agent works on one message.
#[derive(Default)]
struct Turn {
    permissions: Vec<LatePermission>,
    prompt: u64,
    /// Questions that could not be saved yet, so nobody has seen them.
    unsaved: VecDeque<PermissionAsk>,
    /// Questions that nobody answered yet, by the number of their entry.
    questions: BTreeMap<u64, PermissionAsk>,
    /// Answers that wait until the agent has a place to work again.
    answered: Vec<(PermissionAsk, String)>,
    /// The user stopped it, or the time of the run is over. The agent has to
    /// react before this moment.
    cancelled_until: Option<Instant>,
    /// It was not the user, but the longest time for a run.
    too_long: bool,
    worked: Stopwatch,
}

/// How long the agent has worked on this message. Waiting for the user or for a
/// place does not count (decision 0027).
#[derive(Default)]
struct Stopwatch {
    before: Duration,
    since: Option<Instant>,
}

impl Stopwatch {
    fn run(&mut self, works: bool) {
        match (works, self.since) {
            (true, None) => self.since = Some(Instant::now()),
            (false, Some(since)) => {
                self.before += since.elapsed();
                self.since = None;
            }
            _ => {}
        }
    }

    fn total(&self) -> Duration {
        self.before + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }

    /// When this much is reached. `None` while it stands still.
    fn reaches(&self, time: Duration) -> Option<Instant> {
        Some(self.since? + time.saturating_sub(self.before))
    }
}

impl Session {
    /// Waits for the whole answer and saves it. `beginning` is that of the
    /// message, to name it. Returns `true` when the next message may be sent.
    pub(super) async fn turn(
        &mut self,
        message: Receipt,
        beginning: &str,
        permissions: Vec<LatePermission>,
        prompt: u64,
    ) -> Result<bool, Break> {
        let mut turn = Turn {
            permissions,
            prompt,
            ..Turn::default()
        };
        let before = self.worked();
        let over = self.listen(&mut turn, before).await;
        let was_cancelled = turn.cancelled_until.is_some();
        let too_long = turn.too_long;
        self.save_worked(before + turn.worked.total()).await;
        let waits = !was_cancelled && !too_long && !turn.questions.is_empty();
        let unsaved_question = !turn.unsaved.is_empty();
        drop(turn);
        self.look().await;
        if too_long && !matches!(over, Over::Deleted(_) | Over::Stopping | Over::Broken) {
            return self.took_too_long(message, over, unsaved_question).await;
        }
        let why = match over {
            Over::Ended(end) => {
                point("turn-ended");
                if end == TurnEnd::Done && waits {
                    self.close_agent().await;
                    let next = Change::because(
                        SessionState::NeedsYou,
                        "The agent finished its turn. You can still answer.",
                    );
                    let next = if unsaved_question {
                        next.with_paused_queue()
                    } else {
                        next
                    };
                    self.finish(message, MessageEnd::Done, next, false).await?;
                    return Ok(false);
                }
                return self
                    .ended(message, end, was_cancelled, unsaved_question)
                    .await;
            }
            Over::Gone => {
                log::session(&self.id, "the agent stopped unexpectedly");
                self.note_last_words().await;
                self.close_agent().await;
                "The agent stopped unexpectedly."
            }
            Over::Hangs => {
                log::session(&self.id, "the agent did not react and is ended");
                if let Some(end) = self.close_agent().await {
                    return self
                        .ended(message, end, was_cancelled, unsaved_question)
                        .await;
                }
                "The agent did not stop, so Essorun ended it."
            }
            Over::TooMuch => {
                log::session(&self.id, "the disk is full, and the agent is ended");
                self.close_agent().await;
                "The disk is full, and the agent wrote more than Essorun can keep, so it was ended."
            }
            Over::Deleted(reply) => {
                let why = "The agent was ended, because you wanted to delete the session.";
                self.give_up(message, why, beginning, was_cancelled).await?;
                // This was the end of the run, also when the delete fails.
                self.run = None;
                return Err(Break::Delete(reply));
            }
            Over::Stopping if self.run.is_some() && (too_long || !was_cancelled) => {
                // The message stays `sending`, as after a crash. So the next
                // daemon asks the agent to finish the work.
                self.flush().await?;
                return Err(Break::Stopping);
            }
            Over::Stopping => {
                // First save, because there may not be much time.
                self.give_up(message, words::STOPPED, beginning, was_cancelled)
                    .await?;
                return Err(Break::Stopping);
            }
            Over::Broken => return Err(Break::Broken),
        };
        self.give_up(message, why, beginning, was_cancelled).await?;
        if was_cancelled {
            self.cancel_finished = Some(Instant::now());
        }
        Ok(false)
    }

    /// The time of the run is over, and the agent was stopped. What it did is
    /// kept and committed.
    async fn took_too_long(
        &mut self,
        message: Receipt,
        over: Over,
        unsaved_question: bool,
    ) -> Result<bool, Break> {
        let end = match over {
            Over::Ended(end) => Some(end),
            _ => self.close_agent().await,
        };
        if end == Some(TurnEnd::Done) {
            // It was done just before that.
            return self
                .ended(message, TurnEnd::Done, false, unsaved_question)
                .await;
        }
        log::session(&self.id, "the agent worked too long and is stopped");
        let time = words::time(self.hub.limits.work);
        let reason = format!("The agent worked for {time}, which is the longest time for a run.");
        let text = format!("{reason} What it did is committed now.");
        let next = Self::commit_and_end(RunState::Failed, Some(reason), text);
        let how = match end {
            Some(_) => MessageEnd::Done,
            None => MessageEnd::Unknown,
        };
        self.finish(message, how, next, false).await?;
        Ok(false)
    }

    /// The agent answered. This is the only place where a message is `done`.
    async fn ended(
        &mut self,
        message: Receipt,
        end: TurnEnd,
        was_cancelled: bool,
        unsaved_question: bool,
    ) -> Result<bool, Break> {
        let waiting = self
            .look_up(|store, id| store.ready_normal_messages(id))
            .await?;
        // Only after a good end is the next message still what the user wants.
        let is_good = end == TurnEnd::Done && !was_cancelled;
        let goes_on = is_good
            && (!waiting.is_empty()
                || !unsaved_question && self.look_up(|store, id| store.queue_is_ready(id)).await?);
        let what = match end {
            TurnEnd::Done => "The agent was done before you stopped it.",
            TurnEnd::Cancelled if was_cancelled => "You stopped the agent.",
            TurnEnd::Cancelled => "The agent stopped before it was done.",
            TurnEnd::LimitReached => "The agent reached one of its own limits.",
            TurnEnd::Refused => "The model refused to go on.",
            TurnEnd::Failed => "The agent answered with an error.",
        };
        let state = match end {
            TurnEnd::Failed => SessionState::Failed,
            _ => SessionState::Ready,
        };
        let how = self.what_now().await?;
        let next = match &self.run {
            // Without this line, the two answers would run together.
            _ if goes_on && !waiting.is_empty() => {
                Change::because(SessionState::Working, words::is_next(&waiting[0]))
            }
            _ if goes_on => Change::to(SessionState::Working),
            Some(run) if is_good => Self::after_work(run),
            Some(_) => {
                let why = match end {
                    TurnEnd::Done => words::YOU_STOPPED_IT,
                    TurnEnd::Cancelled if was_cancelled => words::YOU_STOPPED_IT,
                    _ => what,
                };
                Change::because(state, format!("{what}{how}"))
                    .with_run(RunChange::because(RunState::Interrupted, why))
            }
            None if is_good && self.run_waits => Change::because(state, how.trim_start()),
            None if end == TurnEnd::Done && how.is_empty() => Change::to(state),
            None => Change::because(state, format!("{what}{how}")),
        };
        let next = if is_good && !unsaved_question {
            next
        } else {
            next.with_paused_queue()
        };
        self.finish(message, MessageEnd::Done, next, was_cancelled)
            .await?;
        if was_cancelled {
            self.cancel_finished = Some(Instant::now());
        }
        if !self.debts.is_empty() {
            // `rest` goes on when the disk has space again.
            self.goes_on = goes_on;
            return Ok(false);
        }
        point("done-saved");
        Ok(goes_on)
    }

    /// Nobody knows how much of the message was carried out.
    async fn give_up(
        &mut self,
        message: Receipt,
        why: &str,
        beginning: &str,
        was_cancelled: bool,
    ) -> Result<(), Break> {
        let waits = self.run.is_some() || self.run_waits;
        let waiting = self.waiting_from_user().await?;
        let reason = words::interrupted(why, beginning, &waiting, waits.then_some(&self.id));
        let mut next = Change::because(SessionState::Interrupted, reason);
        if self.run.is_some() {
            next = next.with_run(RunChange::because(RunState::Interrupted, why));
        }
        self.finish(message, MessageEnd::Unknown, next, was_cancelled)
            .await
    }

    async fn finish(
        &mut self,
        message: Receipt,
        end: MessageEnd,
        next: Change,
        was_cancelled: bool,
    ) -> Result<(), Break> {
        self.stop_pending |= was_cancelled;
        self.owe(|items| Owed::End {
            message,
            end,
            items,
            next,
            stopped: was_cancelled,
        });
        self.settle().await?;
        Ok(())
    }

    /// How long the agent has worked in this run before this message.
    fn worked(&self) -> Duration {
        let worked = self.run.as_ref().map(|run| run.worked);
        Duration::from_millis(worked.unwrap_or(0))
    }

    /// Reads what the agent says and answers the devices, until it is over. For
    /// a run, `worked` is the time from before.
    async fn listen(&mut self, turn: &mut Turn, worked: Duration) -> Over {
        let mut stopped = std::pin::pin!(self.hub.stopped());
        let mut save_worked_at = Instant::now() + SAVE_WORKED;
        let mut look = interval(self.hub.limits.look);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let flush_at = self
                .collector
                .since()
                .map(|since| since + self.hub.limits.collect);
            let again_at = self.debts.again_at();
            // Everything in these lists waits for something else.
            let works =
                turn.unsaved.is_empty() && turn.questions.is_empty() && turn.answered.is_empty();
            turn.worked.run(works);
            let too_long_at = match &self.run {
                Some(_) if turn.cancelled_until.is_none() => {
                    let left = self.hub.limits.work.saturating_sub(worked);
                    turn.worked.reaches(left)
                }
                _ => None,
            };
            let seat = self.seat.clone();
            let has_place = async move {
                match seat {
                    Some(seat) => seat.working().await,
                    None => std::future::pending().await,
                }
            };
            let result = tokio::select! {
                () = &mut stopped => return Over::Stopping,
                event = next_event(&mut self.live) => match event {
                    AgentEvent::TurnEnded(end) => return Over::Ended(end),
                    AgentEvent::Gone => return Over::Gone,
                    AgentEvent::Permission(ask) => self.ask(turn, ask).await,
                    event => {
                        self.note(event);
                        point("first-piece");
                        if self.debts.bytes() + self.collector.bytes() > TOO_MUCH {
                            return Over::TooMuch;
                        }
                        if self.collector.is_large() {
                            self.flush().await
                        } else {
                            Ok(())
                        }
                    }
                },
                command = next_command(&mut self.inbox, self.cancel_finished) => match command {
                    Some(command) => self.answer_during_turn(turn, command).await,
                    None => return Over::Stopping,
                },
                () = at(flush_at) => self.flush().await,
                () = at(again_at) => self.save_questions(turn).await,
                () = has_place, if !turn.answered.is_empty() => self.pass_on(turn).await,
                () = at(turn.cancelled_until) => return Over::Hangs,
                () = at(too_long_at) => {
                    turn.too_long = true;
                    self.cancel(turn);
                    Ok(())
                }
                _ = look.tick() => {
                    self.look().await;
                    if save_worked_at <= Instant::now() {
                        save_worked_at = Instant::now() + SAVE_WORKED;
                        self.save_worked(worked + turn.worked.total()).await;
                    }
                    Ok(())
                }
            };
            if let Err(end) = result {
                return end.into();
            }
        }
    }

    /// Remembers what the agent has started, so that it can always be ended.
    async fn look(&mut self) {
        // The scan needs the live agent. Let another worker run while it reads.
        let programs =
            tokio::task::block_in_place(|| self.live.as_mut().and_then(|live| live.look()));
        if let Some(programs) = programs {
            self.hub.remember_programs(&self.id, programs).await;
        }
    }

    /// The agent needs a decision and waits.
    async fn ask(&mut self, turn: &mut Turn, ask: PermissionAsk) -> Result<(), Break> {
        if turn.cancelled_until.is_some() || ask.choices.is_empty() {
            ask.refuse();
            return Ok(());
        }
        turn.unsaved.push_back(ask);
        self.flush().await?;
        self.save_questions(turn).await
    }

    /// Saves everything that waits for the disk, and then the questions. Only a
    /// question that is saved can be seen and answered.
    async fn save_questions(&mut self, turn: &mut Turn) -> Result<(), Break> {
        while self.settle().await?
            && let Some(ask) = turn.unsaved.front()
        {
            let (id, step) = (self.id.clone(), words::permission_step(ask.step.clone()));
            let choices = words::choices(ask);
            let matches = if ask.turn == Some(turn.prompt) {
                turn.permissions
                    .iter()
                    .position(|permission| matches_ask(permission, ask))
            } else {
                None
            };
            let automatic = matches.map(|index| {
                let permission = &turn.permissions[index];
                (permission.question, permission.choice.id.clone())
            });
            if automatic.is_some() {
                point("before-automatic-answer");
            }
            let asked = self.hub.database.change(move |store| {
                #[cfg(debug_assertions)]
                crate::testing::full_at("question")?;
                let at = Moment::now();
                if let Some((previous, choice)) = automatic {
                    let item = Item::Question { step, choices };
                    store.answer_automatically(&id, item, previous, &choice, at)?;
                    Ok(None)
                } else {
                    store.ask(&id, step, choices, at).map(Some)
                }
            });
            match asked.await {
                Ok(Some(number)) => {
                    self.hub.news.tell(&self.id);
                    turn.questions
                        .extend(turn.unsaved.pop_front().map(|ask| (number, ask)));
                    point("question-saved");
                    // It gives its place to others, except when an earlier
                    // answer still waits for a place.
                    if turn.answered.is_empty() {
                        self.rest_while_asking();
                    }
                }
                Ok(None) => {
                    self.hub.news.tell(&self.id);
                    point("automatic-answer-saved");
                    if let (Some(index), Some(ask)) = (matches, turn.unsaved.pop_front()) {
                        let choice = turn.permissions.remove(index).choice.id;
                        if turn.questions.is_empty() {
                            turn.answered.push((ask, choice));
                        } else {
                            ask.choose(&choice);
                        }
                    }
                }
                Err(error) if error.is_temporary() => {
                    self.debts.failed();
                    return Ok(());
                }
                Err(error) => return Err(broken(&error)),
            }
        }
        Ok(())
    }

    pub(super) async fn answer_at_rest_question(
        &mut self,
        question: u64,
        choice: String,
        reply: Answer,
    ) -> Option<Next> {
        if self.flush().await.is_err() {
            tell(reply, problem(Problem::QuestionGone));
            return Some(Next::End);
        }
        if !self.debts.is_empty() {
            tell(reply, problem(Problem::other(essorun_store::Error::Full)));
            return None;
        }
        point("before-late-answer");
        let (id, chosen) = (self.id.clone(), choice.clone());
        let saved = self.hub.database.change(move |store| {
            let next = store
                .run(&id)?
                .filter(|run| run.info.state == RunState::NeedsYou)
                .map(|run| Self::after_work(&run));
            store.answer_late(&id, question, &chosen, next.as_ref(), Moment::now())
        });
        match saved.await {
            Ok(LateAnswer::Saved { go_on, retry }) => {
                self.hub.news.tell(&self.id);
                point("late-answer-saved");
                if let Some(retry) = retry {
                    self.late_permissions
                        .insert(retry.message, retry.permissions);
                }
                tell(reply, Reply::Done);
                go_on.then_some(Next::Work)
            }
            Ok(LateAnswer::Gone) => {
                tell(reply, problem(Problem::QuestionGone));
                None
            }
            Ok(LateAnswer::UnknownChoice) => {
                tell(
                    reply,
                    problem(Problem::NotFound {
                        what: "choice".into(),
                        name: choice,
                    }),
                );
                None
            }
            Err(error) => {
                tell(reply, problem(Problem::other(error)));
                None
            }
        }
    }

    fn rest_while_asking(&self) {
        if let Some(seat) = &self.seat {
            seat.rest(Rest::Asking);
        }
    }

    async fn answer_during_turn(&mut self, turn: &mut Turn, command: Command) -> Result<(), Break> {
        match command {
            Command::Answer {
                question,
                choice,
                reply,
            } => self.decide(turn, question, choice, reply).await,
            Command::Cancel { wait, reply, .. } => {
                if self.run.is_some() {
                    self.save_stop().await;
                }
                self.cancel(turn);
                // The end of the turn saves the pause, even if the disk is
                // full when the user asks the agent to stop.
                if wait {
                    self.stop_answers.push(reply);
                } else {
                    tell(reply, Reply::Done);
                }
                Ok(())
            }
            other => match self.answer_while_busy(other).await {
                Some(end) => Err(end),
                None => Ok(()),
            },
        }
    }

    fn cancel(&mut self, turn: &mut Turn) {
        if turn.cancelled_until.is_some() {
            return;
        }
        turn.cancelled_until = Some(Instant::now() + self.hub.limits.cancel);
        if let Some(live) = &self.live {
            // An error means that the agent is gone, and it tells us that itself.
            let _ = live.agent.cancel();
        }
        // The agent hears "stop" first and then "no".
        turn.unsaved.clear();
        turn.questions.clear();
        turn.answered.clear();
    }

    /// The first answer counts. It is saved before the agent gets it.
    async fn decide(
        &mut self,
        turn: &mut Turn,
        question: u64,
        choice: String,
        reply: Answer,
    ) -> Result<(), Break> {
        let Some(ask) = turn.questions.get(&question) else {
            tell(reply, problem(Problem::QuestionGone));
            return Ok(());
        };
        if !ask.choices.iter().any(|one| one.id == choice) {
            let what = "choice".into();
            tell(reply, problem(Problem::NotFound { what, name: choice }));
            return Ok(());
        }
        // The agent can ask several things at once. It goes on, and needs a
        // place, only after the last answer.
        let is_last = turn.questions.len() == 1;
        let next = is_last.then(|| {
            Change::to(if self.take_seat() {
                SessionState::Working
            } else {
                SessionState::Waiting
            })
        });
        let (id, chosen) = (self.id.clone(), choice.clone());
        let saved = self.hub.database.change(move |store| {
            store.answer(&id, question, &chosen, next.as_ref(), Moment::now())
        });
        let saved = match saved.await {
            Ok(saved) => saved,
            Err(error) if error.is_temporary() => {
                // The question stays open, and the device can try again.
                if is_last {
                    self.rest_while_asking();
                }
                tell(reply, problem(Problem::other(error)));
                return Ok(());
            }
            Err(error) => return Err(broken(&error)),
        };
        self.hub.news.tell(&self.id);
        point("answer-saved");
        let ask = turn.questions.remove(&question);
        let (true, Some(ask)) = (saved, ask) else {
            tell(reply, problem(Problem::QuestionGone));
            return Ok(());
        };
        tell(reply, Reply::Done);
        if is_last {
            // `listen` passes it on as soon as there is a place.
            turn.answered.push((ask, choice));
        } else {
            ask.choose(&choice);
        }
        Ok(())
    }

    /// The agent has a place again and gets the answer.
    async fn pass_on(&mut self, turn: &mut Turn) -> Result<(), Break> {
        if turn.questions.is_empty() {
            let next = Change::to(SessionState::Working);
            self.owe(|items| Owed::State { items, next });
            self.settle().await?;
        } else {
            // It asked something else in the meantime.
            self.rest_while_asking();
        }
        for (ask, choice) in turn.answered.drain(..) {
            ask.choose(&choice);
        }
        Ok(())
    }
}

fn matches_ask(permission: &LatePermission, ask: &PermissionAsk) -> bool {
    let step = &permission.step;
    if step.name.is_none()
        || step.input.is_none()
        || step.name != ask.step.name
        || step.kind != ask.step.kind
        || step.input != ask.step.input
    {
        return false;
    }
    let mut matching = ask
        .choices
        .iter()
        .filter(|choice| choice.id == permission.choice.id);
    matching
        .next()
        .is_some_and(|choice| choice.kind == PermissionKind::AllowOnce)
        && matching.next().is_none()
}
