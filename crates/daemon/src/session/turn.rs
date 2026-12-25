//! One message and its answer.

use std::collections::BTreeMap;

use essorun_agent::{AgentEvent, PermissionAsk, TurnEnd};
use essorun_core::api::{Moment, Problem, Reply, SessionState};
use essorun_store::daemon::{Change, MessageEnd, Receipt, STOPPED};
use tokio::time::{Instant, MissedTickBehavior, interval};

use super::{Answer, Break, Command, Session, at, next_event, problem, tell};
use crate::{log, places::Rest, point, words};

/// Why the answer is over.
enum Over {
    Ended(TurnEnd),
    /// The agent ended before it was done.
    Gone,
    /// It did not stop when the user wanted it.
    Hangs,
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
            Break::Failed(_) | Break::Cancelled(_) | Break::Broken => Over::Broken,
        }
    }
}

/// What happens while the agent works on one message.
#[derive(Default)]
struct Turn {
    /// Questions that nobody answered yet, by the number of their entry.
    questions: BTreeMap<u64, PermissionAsk>,
    /// Answers that wait until the agent has a place to work again.
    answered: Vec<(PermissionAsk, String)>,
    /// The user stopped it. The agent has to react before this moment.
    cancelled_until: Option<Instant>,
}

const LOOK_FIRST: &str = "It may have done a part of your message, so the message is not sent \
    again by itself. Look at what was done, and send a new message to go on.";

impl Session {
    /// Waits for the whole answer and saves it. Returns `true` when the next
    /// message may be sent.
    pub(super) async fn turn(&mut self, message: Receipt) -> Result<bool, Break> {
        let mut turn = Turn::default();
        let over = self.listen(&mut turn).await;
        let was_cancelled = turn.cancelled_until.is_some();
        // Nobody answers the open questions any more.
        drop(turn);
        self.look().await;
        match over {
            Over::Ended(end) => {
                point("turn-ended");
                self.ended(&message, end, was_cancelled).await
            }
            Over::Gone => {
                log::session(&self.id, "the agent stopped unexpectedly");
                self.close_agent().await;
                let reason = format!("The agent stopped unexpectedly. {LOOK_FIRST}");
                self.give_up(&message, reason).await?;
                Ok(false)
            }
            Over::Hangs => {
                log::session(&self.id, "the agent did not react and is ended");
                self.close_agent().await;
                let reason = format!("The agent did not stop, so Essorun ended it. {LOOK_FIRST}");
                self.give_up(&message, reason).await?;
                Ok(false)
            }
            Over::Deleted(reply) => {
                self.give_up(&message, "The session is deleted.".into())
                    .await?;
                Err(Break::Delete(reply))
            }
            Over::Stopping => {
                // First save, because there may not be much time.
                self.give_up(&message, STOPPED.into()).await?;
                Err(Break::Stopping)
            }
            Over::Broken => Err(Break::Broken),
        }
    }

    /// The agent answered. This is the only place where a message is `done`.
    async fn ended(
        &mut self,
        message: &Receipt,
        end: TurnEnd,
        was_cancelled: bool,
    ) -> Result<bool, Break> {
        let next = match end {
            TurnEnd::Done => Change::to(SessionState::Ready),
            TurnEnd::Cancelled if was_cancelled => {
                Change::because(SessionState::Ready, "You stopped the agent.")
            }
            TurnEnd::Cancelled => {
                Change::because(SessionState::Ready, "The agent stopped before it was done.")
            }
            TurnEnd::LimitReached => Change::because(
                SessionState::Ready,
                "The agent reached one of its own limits.",
            ),
            TurnEnd::Refused => Change::because(SessionState::Ready, "The model refused to go on."),
            TurnEnd::Failed => {
                Change::because(SessionState::Failed, "The agent answered with an error.")
            }
        };
        let goes_on = end != TurnEnd::Failed;
        self.finish(message, MessageEnd::Done, next).await?;
        point("done-saved");
        Ok(goes_on)
    }

    /// Nobody knows how much of the message was carried out.
    async fn give_up(&mut self, message: &Receipt, reason: String) -> Result<(), Break> {
        let next = Change::because(SessionState::Interrupted, reason);
        self.finish(message, MessageEnd::Unknown, next).await
    }

    async fn finish(
        &mut self,
        message: &Receipt,
        end: MessageEnd,
        next: Change,
    ) -> Result<(), Break> {
        let (message, items) = (message.clone(), self.collector.take());
        self.save(move |store| store.finish(&message, end, &items, &next, Moment::now()))
            .await
    }

    /// Reads what the agent says and answers the devices, until it is over.
    async fn listen(&mut self, turn: &mut Turn) -> Over {
        let mut stopped = std::pin::pin!(self.hub.stopped());
        let mut look = interval(self.hub.limits.look);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let flush_at = self
                .collector
                .since()
                .map(|since| since + self.hub.limits.collect);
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
                        if self.collector.is_large() {
                            self.flush().await
                        } else {
                            Ok(())
                        }
                    }
                },
                command = self.inbox.recv() => match command {
                    Some(command) => self.answer_during_turn(turn, command).await,
                    None => return Over::Stopping,
                },
                () = at(flush_at) => self.flush().await,
                () = has_place, if !turn.answered.is_empty() => self.pass_on(turn).await,
                () = at(turn.cancelled_until) => return Over::Hangs,
                _ = look.tick() => {
                    self.look().await;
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
        if let Some(programs) = self.live.as_mut().and_then(|live| live.look()) {
            self.hub.remember_programs(&self.id, programs).await;
        }
    }

    /// The agent needs a decision and waits. It gives its place to others.
    async fn ask(&mut self, turn: &mut Turn, ask: PermissionAsk) -> Result<(), Break> {
        let choices = words::choices(&ask);
        if turn.cancelled_until.is_some() || choices.is_empty() {
            ask.refuse();
            return Ok(());
        }
        self.flush().await?;
        let (id, step) = (self.id.clone(), words::step(ask.step.clone()));
        let asked =
            self.save(move |store| store.ask(&id, step.clone(), choices.clone(), Moment::now()));
        turn.questions.insert(asked.await?, ask);
        point("question-saved");
        // It stays in line when an earlier answer still waits for a place.
        if turn.answered.is_empty() {
            self.rest_while_asking();
        }
        Ok(())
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
            Command::Cancel { reply } => {
                self.cancel(turn);
                tell(reply, Reply::Done);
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
        let saved = self
            .save(move |store| store.answer(&id, question, &chosen, next.as_ref(), Moment::now()));
        let saved = saved.await?;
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
            self.set_state(Change::to(SessionState::Working)).await?;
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
