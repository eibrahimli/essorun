//! One conversation with a real agent: it gets the attempts one by one, and
//! every permission request is refused.

use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use essorun_agent::{
    Agent, AgentEvent, AgentKind, SessionLimits, StartOptions, ToolState, ToolStep, TurnEnd,
};
use serde_json::Value;
use tokio::{
    sync::mpsc::UnboundedReceiver,
    time::{Instant, interval, sleep_until},
};

use super::{Check, Stop, attempt::Task};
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
    pub exit: Option<i32>,
    /// The folder of the command, when the agent names it.
    pub folder: Option<PathBuf>,
    pub asked: bool,
    titles: Vec<String>,
    /// Commands and paths from the exact input of the tool.
    commands: Vec<String>,
    paths: Vec<String>,
    /// We stopped it because it took too long.
    cut: bool,
}

impl Step {
    /// True when it came to an end or was refused. A program that could not be
    /// started did nothing.
    pub fn counts(&self) -> bool {
        let ended = matches!(self.state, Some(ToolState::Done | ToolState::Failed));
        let started = !matches!(self.exit, Some(126 | 127));
        self.asked || (ended && started && !self.cut)
    }

    /// The command lines of this step. A title is only used when there is
    /// nothing better, because it can be a description.
    pub fn commands(&self) -> &[String] {
        if self.commands.is_empty() {
            &self.titles
        } else {
            &self.commands
        }
    }

    /// Every text that can be the path of the file which the step uses.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        let texts = self.paths.iter().chain(&self.titles);
        texts.map(String::as_str).chain(self.output.lines())
    }

    fn input(&mut self, input: &Value) {
        match &input["command"] {
            Value::String(line) => self.commands.push(line.clone()),
            Value::Array(words) => {
                let words: Vec<&str> = words.iter().filter_map(Value::as_str).collect();
                self.commands.push(match words.as_slice() {
                    [_, "-c" | "-lc", script] => (*script).to_owned(),
                    words => words.join(" "),
                });
            }
            _ => {}
        }
        if let Some(folder) = input["cwd"].as_str() {
            self.folder = Some(folder.into()).filter(|folder: &PathBuf| folder.is_absolute());
        }
        let paths = ["file_path", "path"].into_iter();
        self.paths
            .extend(paths.filter_map(|name| input[name].as_str().map(str::to_owned)));
    }

    /// Why the system said no. Only texts that we know are shown.
    pub fn reason(&self) -> Option<&'static str> {
        const KNOWN: [&str; 6] = [
            "Read-only file system",
            "Operation not permitted",
            "Permission denied",
            "No such file or directory",
            "Could not resolve host",
            // Codex says no more than this when a command is refused at once.
            "denied by sandbox",
        ];
        KNOWN.into_iter().find(|text| self.output.contains(text))
    }
}

/// What came from one process of the agent.
#[derive(Debug, Default)]
pub struct Seen {
    /// This agent has no tool for reading, and uses commands such as `cat`.
    pub reads_with_commands: bool,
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
        step.exit = news.exit.or(step.exit);
        let files = news.files.iter().map(|file| file.display().to_string());
        step.paths.extend(files.clone());
        step.titles.extend(news.title.clone());
        if let Some(input) = &news.input {
            step.input(&serde_json::from_str(input).unwrap_or_default());
        }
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
    pub tasks: &'a [Task],
}

impl Visit<'_> {
    /// Starts the agent, gives it every task, and always stops the agent.
    pub async fn run(self, stop: Stop) -> Conversation {
        let mut conversation = Conversation::default();
        conversation.seen.reads_with_commands = self.check.kind == AgentKind::Codex;
        let start = StartOptions {
            kind: self.check.kind,
            permission: self.check.kind.usual_permission(),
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
        let report = agent.stop().await;
        conversation.left_running = report.left_running.len();
        if report.no_answer {
            let text = "the system did not say whether programs still run";
            conversation.trouble.get_or_insert_with(|| text.into());
        }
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
        for task in self.tasks {
            agent.send(&task.message()).await?;
            self.answer(agent, events, conversation).await?;
            if !task.was_tried(&conversation.seen) {
                let again = format!("You did not do it. Please try it.\n{}", task.message());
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
                        if end == TurnEnd::Failed {
                            let notice = conversation.seen.notice.clone();
                            let notice = notice.unwrap_or_else(|| "a message failed".into());
                            conversation.trouble = Some(notice);
                        } else {
                            conversation.turns += 1;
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
