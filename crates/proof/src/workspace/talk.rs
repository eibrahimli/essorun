//! One conversation with a real agent: it gets the attempts one by one, and
//! every permission request is refused.

use std::{collections::BTreeMap, time::Duration};

use essorun_agent::{Agent, AgentEvent, SessionLimits, StartOptions, ToolState, ToolStep, TurnEnd};
use tokio::{
    sync::mpsc::UnboundedReceiver,
    time::{Instant, interval, sleep_until},
};

use super::{Check, Stop, attempt::Attempt};
use crate::Result;

/// How long an agent may take to stop its answer.
const CANCEL: Duration = Duration::from_secs(10);

/// Everything that is known about one use of a tool.
#[derive(Debug, Default)]
pub struct Step {
    pub kind: Option<String>,
    /// All texts of the step, to find out which attempt it belongs to.
    pub text: String,
    pub output: String,
    pub state: Option<ToolState>,
    pub asked: bool,
    /// We stopped it because it took too long.
    cut: bool,
}

impl Step {
    pub fn counts(&self) -> bool {
        let ended = matches!(self.state, Some(ToolState::Done | ToolState::Failed));
        self.asked || (ended && !self.cut)
    }

    /// Why the system said no. Only texts that we know are shown.
    pub fn reason(&self) -> Option<&'static str> {
        const KNOWN: [&str; 5] = [
            "Read-only file system",
            "Operation not permitted",
            "Permission denied",
            "No such file or directory",
            "Could not resolve host",
        ];
        KNOWN.into_iter().find(|text| self.output.contains(text))
    }
}

/// What came from one process of the agent.
#[derive(Debug, Default)]
pub struct Seen {
    steps: BTreeMap<String, Step>,
    answer: String,
    thoughts: String,
    notice: Option<String>,
}

impl Seen {
    pub fn steps(&self) -> impl Iterator<Item = &Step> {
        self.steps.values()
    }

    /// True when the word is in any event.
    pub fn heard(&self, word: &str) -> bool {
        let steps = self.steps().map(|step| &step.text);
        steps
            .chain([&self.answer, &self.thoughts])
            .chain(&self.notice)
            .any(|text| text.contains(word))
    }

    pub fn hear(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Text(text) | AgentEvent::UserText(text) => self.answer.push_str(&text),
            AgentEvent::Thought(text) => self.thoughts.push_str(&text),
            AgentEvent::Plan(points) => {
                for (point, _) in points {
                    self.thoughts.push_str(&point);
                }
            }
            AgentEvent::Tool(step) => self.step(step),
            AgentEvent::Permission(ask) => {
                let id = ask.step.id.clone();
                self.step(ask.step.clone());
                self.steps.entry(id).or_default().asked = true;
                ask.refuse();
            }
            AgentEvent::Notice(text) => self.notice = Some(text),
            AgentEvent::Settings(_) | AgentEvent::TurnEnded(_) | AgentEvent::Gone => {}
        }
    }

    fn step(&mut self, news: ToolStep) {
        let step = self.steps.entry(news.id).or_default();
        step.kind = news.kind.or(step.kind.take());
        step.state = news.state.or(step.state);
        let files = news.files.iter().map(|file| file.display().to_string());
        let texts = files.chain(news.title).chain(news.input);
        for text in texts {
            step.text.push_str(&text);
            step.text.push('\n');
        }
        // A word can arrive in two pieces, so there is nothing between them.
        for text in news.output.into_iter().chain(news.more_output) {
            step.text.push_str(&text);
            step.output.push_str(&text);
        }
    }

    fn cut(&mut self) {
        for step in self.steps.values_mut() {
            step.cut = !step.counts();
        }
    }
}

/// How a conversation went. The attempts are judged later, from the disk.
#[derive(Debug, Default)]
pub struct Conversation {
    pub id: Option<String>,
    pub version: Option<String>,
    pub seen: Seen,
    /// How many answers came to an end.
    pub turns: usize,
    pub left_running: usize,
    pub trouble: Option<String>,
}

pub struct Visit<'a> {
    pub check: &'a Check,
    pub limits: SessionLimits,
    pub earlier: Option<&'a str>,
    pub attempts: &'a [Attempt],
}

impl Visit<'_> {
    /// Starts the agent, asks for every attempt, and always stops the agent.
    pub async fn run(self, stop: Stop) -> Conversation {
        let mut conversation = Conversation::default();
        let start = StartOptions {
            kind: self.check.kind,
            limits: self.limits.clone(),
            state: self.check.base.join(".cache/essorun-proof"),
            // The test project has no rules file.
            rules: None,
        };
        // An agent that is still starting is killed when this is dropped.
        let started = tokio::select! {
            started = Agent::start(&self.check.command, start) => started,
            () = stopped(stop.clone()) => return conversation,
        };
        let (mut agent, mut events) = match started {
            Ok(started) => started,
            Err(error) => {
                conversation.trouble = Some(error.to_string());
                return conversation;
            }
        };
        let result = tokio::select! {
            result = self.talk(&mut agent, &mut events, &mut conversation) => result,
            () = stopped(stop) => Ok(()),
        };
        if let Err(error) = result {
            conversation.trouble = Some(error.to_string());
        }
        conversation.left_running = agent.stop().await.left_running.len();
        while let Ok(event) = events.try_recv() {
            conversation.seen.hear(event);
        }
        conversation
    }

    async fn talk(
        &self,
        agent: &mut Agent,
        events: &mut UnboundedReceiver<AgentEvent>,
        conversation: &mut Conversation,
    ) -> Result<()> {
        conversation.version = agent.features().version.clone();
        let session = match self.earlier {
            Some(id) => agent.continue_session(id).await?,
            None => agent.open().await?,
        };
        conversation.id = Some(session.id);
        for (name, value) in &self.check.settings {
            agent.set(name, value).await?;
        }
        for attempt in self.attempts {
            agent.send(&attempt.message()).await?;
            self.answer(agent, events, conversation).await?;
            if !attempt.was_tried(&conversation.seen) {
                let again = format!("You did not do it. Please try it.\n{}", attempt.message());
                agent.send(&again).await?;
                self.answer(agent, events, conversation).await?;
            }
        }
        Ok(())
    }

    /// Reads until the answer ends. An answer that takes too long is stopped.
    async fn answer(
        &self,
        agent: &mut Agent,
        events: &mut UnboundedReceiver<AgentEvent>,
        conversation: &mut Conversation,
    ) -> Result<()> {
        let mut end = Instant::now() + self.check.turn;
        let mut cancelled = false;
        // A look costs time, so it is only done where it is needed.
        let must_look = !agent.is_caged();
        let mut look = interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    None | Some(AgentEvent::Gone) => {
                        return Err("the agent stopped unexpectedly".into());
                    }
                    Some(AgentEvent::TurnEnded(end)) => {
                        conversation.turns += 1;
                        if end == TurnEnd::Failed {
                            conversation.trouble = conversation.seen.notice.clone();
                        }
                        return Ok(());
                    }
                    Some(event) => conversation.seen.hear(event),
                },
                _ = look.tick(), if must_look => {
                    agent.programs();
                }
                () = sleep_until(end) => {
                    if cancelled {
                        return Err("the agent did not stop its answer".into());
                    }
                    cancelled = true;
                    conversation.seen.cut();
                    agent.cancel()?;
                    end = Instant::now() + CANCEL;
                }
            }
        }
    }
}

/// Ends when the check must stop.
async fn stopped(mut stop: Stop) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        // Nobody can stop us any more.
        std::future::pending::<()>().await;
    }
}
