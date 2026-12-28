//! An append-only history shaped into turns for the conversation page.

mod ending;
mod markdown;

pub use ending::{Ending, Waits};
pub use markdown::Passage;

use crate::clock::{MINUTE, SECOND};
use essorun_core::api::{
    AnswerChoice, Entry, FileInfo, Item, Moment, PlanStep, SessionState, ToolState, ToolStep,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
};

#[derive(Debug)]
pub enum Turn {
    User {
        number: u64,
        at: Moment,
        text: String,
        files: Vec<FileInfo>,
    },
    Agent(Box<AgentTurn>),
}

#[derive(Debug)]
pub enum Block {
    Text(Passage),
    Thought(Passage),
    Notice(String),
    /// The place of a question among the questions of its turn.
    Question(usize),
}

/// A step of the agent and the entry that changed it last.
#[derive(Debug)]
pub struct Step {
    pub tool: ToolStep,
    pub changed: u64,
    /// The tool named this step SandboxNetworkAccess.
    pub network_access: bool,
    /// The last output was supplied by a question rather than by the tool.
    pub question_output: bool,
}

/// `step` is all that was known about it when the user answered.
#[derive(Debug)]
pub struct Question {
    pub number: u64,
    pub step: ToolStep,
    /// The question belongs to a network access step.
    pub network_access: bool,
    pub choices: Vec<AnswerChoice>,
    pub answer: Option<Option<String>>,
}

#[derive(Debug, Default)]
pub struct AgentTurn {
    pub blocks: Vec<Block>,
    pub tools: Vec<Step>,
    pub plan: Vec<PlanStep>,
    pub questions: Vec<Question>,
    pub ending: Option<Ending>,
    /// Milliseconds of work until the last rest. Empty when it never worked.
    worked: Option<i64>,
    working_since: Option<Moment>,
    reads: BTreeMap<PathBuf, usize>,
    edits: BTreeMap<PathBuf, usize>,
    running: BTreeSet<usize>,
    tests: usize,
}

impl AgentTurn {
    pub fn is_working(&self) -> bool {
        self.working_since.is_some()
    }

    /// Time spent working, in milliseconds.
    pub fn work_duration(&self, now: Moment) -> i64 {
        self.worked.unwrap_or(0).saturating_add(self.span(now))
    }

    /// Whether there is a line above the answer. A notice between two turns has none.
    pub fn has_summary(&self) -> bool {
        self.is_working()
            || self.worked.is_some()
            || !self.tools.is_empty()
            || !self.plan.is_empty()
            || (self.blocks.iter()).any(|block| matches!(block, Block::Thought(_)))
    }

    /// The line above the answer, using the clock while the agent is busy.
    pub fn summary(&self, now: Moment) -> String {
        let duration = self.work_duration(now);
        let length = if duration < MINUTE {
            format!("{} s", duration / SECOND)
        } else {
            format!("{} min", duration / MINUTE)
        };
        if self.is_working() {
            let mut line = format!("Working for {length}");
            if let Some(tool) = self.running.last().and_then(|index| self.tools.get(*index)) {
                let tool = &tool.tool;
                let file = tool
                    .files
                    .first()
                    .and_then(|file| file.file_name())
                    .map(|file| file.to_string_lossy());
                let step = match (tool.kind.as_deref(), file) {
                    (Some("edit"), Some(file)) => Some(format!("changing {file}")),
                    (Some("read"), Some(file)) => Some(format!("reading {file}")),
                    _ => tool.title.clone(),
                };
                if let Some(step) = step {
                    line.push_str(", ");
                    line.push_str(&step);
                }
            }
            return line;
        }
        let mut words = vec![format!("Worked for {length}")];
        if !self.reads.is_empty() {
            words.push(format!(
                "read {} {}",
                self.reads.len(),
                plural(self.reads.len(), "file", "files")
            ));
        }
        if !self.edits.is_empty() {
            words.push(format!("changed {}", self.edits.len()));
        }
        if self.tests > 0 {
            words.push(format!(
                "ran {} {}",
                self.tests,
                plural(self.tests, "test", "tests")
            ));
        }
        words.join(", ")
    }

    fn span(&self, until: Moment) -> i64 {
        self.working_since
            .map_or(0, |since| until.0.saturating_sub(since.0).max(0))
    }

    /// The agent is done, or waits for the user.
    fn rest(&mut self, at: Moment) {
        if self.is_working() {
            self.worked = Some(self.work_duration(at));
            self.working_since = None;
        }
    }

    /// Counts the files of a step that began, and not those of a refused one.
    fn count_files(&mut self, index: usize, add: bool) {
        let step = &self.tools[index].tool;
        if !matches!(step.state, Some(ToolState::Running | ToolState::Done)) {
            return;
        }
        let count = match step.kind.as_deref() {
            Some("read" | "search") => &mut self.reads,
            Some("edit" | "delete" | "move") => &mut self.edits,
            _ => return,
        };
        for file in &step.files {
            if add {
                *count.entry(file.clone()).or_default() += 1;
            } else if let Some(times) = count.get_mut(file) {
                *times -= 1;
                if *times == 0 {
                    count.remove(file);
                }
            }
        }
    }
}

fn plural<'a>(count: usize, singular: &'a str, plural: &'a str) -> &'a str {
    if count == 1 { singular } else { plural }
}

#[derive(Default, Debug)]
pub struct History {
    pub turns: Vec<Turn>,
    newest: u64,
    active: Option<usize>,
    after_text: Option<(usize, bool)>,
    tools: HashMap<String, (usize, usize, usize)>,
    questions: BTreeMap<u64, (usize, usize)>,
    last_rest: Option<Rest>,
}

/// The end of some work: its entry, and why it ended.
#[derive(Debug)]
pub struct Rest {
    pub number: u64,
    pub state: SessionState,
    pub reason: Option<String>,
}

/// What to redraw after a new entry.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Changed {
    pub turns: Vec<usize>,
    pub questions: bool,
}

impl Changed {
    fn turn(index: usize) -> Self {
        Self {
            turns: vec![index],
            questions: false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Gap {
    pub expected: u64,
    pub received: u64,
}

impl History {
    pub fn newest(&self) -> u64 {
        self.newest
    }

    pub fn last_rest(&self) -> Option<&Rest> {
        self.last_rest.as_ref()
    }

    pub fn open_question(&self) -> Option<&Question> {
        self.questions
            .first_key_value()
            .and_then(|(&number, _)| self.question(number))
    }

    pub fn question(&self, number: u64) -> Option<&Question> {
        let &(turn, index) = self.questions.get(&number)?;
        match &self.turns[turn] {
            Turn::Agent(agent) => agent.questions.get(index),
            Turn::User { .. } => None,
        }
    }

    pub fn is_working(&self) -> bool {
        self.active.is_some_and(
            |turn| matches!(&self.turns[turn], Turn::Agent(agent) if agent.is_working()),
        )
    }

    /// Applies a single new entry. Duplicates are ignored and gaps are reported.
    pub fn push(&mut self, entry: Entry) -> Result<Changed, Gap> {
        if entry.number <= self.newest {
            return Ok(Changed::default());
        }
        if entry.number != self.newest + 1 {
            return Err(Gap {
                expected: self.newest + 1,
                received: entry.number,
            });
        }
        self.newest = entry.number;
        if let Item::State {
            state: state @ (SessionState::Ready | SessionState::Failed | SessionState::Interrupted),
            reason,
        } = &entry.item
        {
            self.last_rest = Some(Rest {
                number: entry.number,
                state: *state,
                reason: reason.clone(),
            });
        }
        let after_text = self.after_text.take();
        let number = entry.number;
        let at = entry.at;
        Ok(match entry.item {
            Item::User { text, files } => {
                let mut changed = Changed::default();
                if let Some(turn) = self.active.take() {
                    self.agent_at(turn).rest(at);
                    changed.turns.push(turn);
                }
                changed.turns.push(self.turns.len());
                self.turns.push(Turn::User {
                    number,
                    at,
                    text,
                    files,
                });
                changed
            }
            Item::Text { text } => self.text(false, after_text, &text),
            Item::Thought { text } => self.text(true, after_text, &text),
            Item::Tool(step) => {
                let (turn, _) = self.tool(number, step, false);
                Changed::turn(turn)
            }
            Item::Plan { steps } => {
                let turn = self.agent();
                self.agent_at(turn).plan = steps;
                Changed::turn(turn)
            }
            Item::Notice { text } => self.notice(text),
            Item::Question { step, choices } => {
                // The question names only what is new about its step.
                let (of, tool) = self.tool(number, step, true);
                let tool = &self.agent_at(of).tools[tool];
                let step = tool.tool.clone();
                let network_access = tool.network_access;
                let turn = self.agent();
                let agent = self.agent_at(turn);
                agent.rest(at);
                let index = agent.questions.len();
                agent.blocks.push(Block::Question(index));
                agent.questions.push(Question {
                    number,
                    step,
                    network_access,
                    choices,
                    answer: None,
                });
                self.questions.insert(number, (turn, index));
                Changed {
                    turns: vec![turn],
                    questions: true,
                }
            }
            Item::Answered { question, choice } => {
                if let Some((turn, index)) = self.questions.remove(&question) {
                    self.agent_at(turn).questions[index].answer = Some(choice);
                    Changed {
                        turns: vec![turn],
                        questions: true,
                    }
                } else {
                    Changed::default()
                }
            }
            Item::State { state, reason } => self.state(at, state, reason),
        })
    }

    fn agent(&mut self) -> usize {
        *self.active.get_or_insert_with(|| {
            self.turns.push(Turn::Agent(Box::default()));
            self.turns.len() - 1
        })
    }

    fn agent_at(&mut self, index: usize) -> &mut AgentTurn {
        match &mut self.turns[index] {
            Turn::Agent(agent) => agent,
            Turn::User { .. } => unreachable!("an agent turn"),
        }
    }

    fn notice(&mut self, text: String) -> Changed {
        let turn = self.agent();
        self.agent_at(turn).blocks.push(Block::Notice(text));
        Changed::turn(turn)
    }

    fn text(&mut self, thought: bool, previous: Option<(usize, bool)>, text: &str) -> Changed {
        let turn = self.agent();
        self.after_text = Some((turn, thought));
        let blocks = &mut self.agent_at(turn).blocks;
        if previous != Some((turn, thought)) {
            blocks.push(if thought {
                Block::Thought(Passage::default())
            } else {
                Block::Text(Passage::default())
            });
        }
        if let Some(Block::Text(passage) | Block::Thought(passage)) = blocks.last_mut() {
            passage.push(text);
        }
        Changed::turn(turn)
    }

    /// Joins what is new about a step with what is known, and returns its place.
    fn tool(&mut self, number: u64, step: ToolStep, question: bool) -> (usize, usize) {
        let id = step.id.clone();
        let (turn, index, counted) = if let Some(place) = self.tools.get(&id).copied() {
            place
        } else {
            let turn = self.agent();
            let agent = self.agent_at(turn);
            agent.tools.push(Step {
                tool: ToolStep {
                    id: id.clone(),
                    ..ToolStep::default()
                },
                changed: number,
                network_access: false,
                question_output: false,
            });
            (turn, agent.tools.len() - 1, 0)
        };
        let agent = self.agent_at(turn);
        let count_files = step.kind.is_some() || step.state.is_some() || !step.files.is_empty();
        if count_files {
            agent.count_files(index, false);
        }
        let old = &mut agent.tools[index];
        old.changed = number;
        if !question && let Some(title) = &step.title {
            old.network_access = title == "SandboxNetworkAccess";
        }
        if step.output.is_some()
            || step
                .more_output
                .as_ref()
                .is_some_and(|text| !text.is_empty())
        {
            old.question_output = question;
        }
        let update_tests = step.state.is_some()
            || step.output.is_some()
            || step.title.is_some()
            || step.more_output.is_some() && old.tool.state == Some(ToolState::Done);
        merge(&mut old.tool, step);
        if count_files {
            agent.count_files(index, true);
        }
        let step = &agent.tools[index].tool;
        if step.state == Some(ToolState::Running) {
            agent.running.insert(index);
        } else {
            agent.running.remove(&index);
        }
        let tests = if update_tests {
            tests_run(step)
        } else {
            counted
        };
        agent.tests = agent.tests - counted + tests;
        self.tools.insert(id, (turn, index, tests));
        self.update_questions(turn, index);
        (turn, index)
    }

    /// An open question shows the newest state of its step.
    fn update_questions(&mut self, turn: usize, tool: usize) {
        let open: Vec<_> = self.questions.values().copied().collect();
        if open.is_empty() {
            return;
        }
        let tool = &self.agent_at(turn).tools[tool];
        let step = tool.tool.clone();
        let network_access = tool.network_access;
        for (turn, question) in open {
            let question = &mut self.agent_at(turn).questions[question];
            if question.step.id == step.id {
                question.step = step.clone();
                question.network_access = network_access;
            }
        }
    }

    fn state(&mut self, at: Moment, state: SessionState, reason: Option<String>) -> Changed {
        use SessionState::*;
        match state {
            Preparing | Waiting | NeedsYou => match reason {
                Some(reason) => self.notice(reason),
                None => Changed::default(),
            },
            Working => {
                let turn = self.agent();
                self.agent_at(turn).working_since.get_or_insert(at);
                match reason {
                    Some(reason) => self.notice(reason),
                    None => Changed::turn(turn),
                }
            }
            Ready if self.active.is_none() && reason.is_none() => Changed::default(),
            Ready | Failed | Interrupted => {
                let turn = self.agent();
                let agent = self.agent_at(turn);
                agent.rest(at);
                agent.ending = Some(Ending::new(state, reason));
                self.active = None;
                let mut changed = Changed::turn(turn);
                for (_, (question_turn, index)) in std::mem::take(&mut self.questions) {
                    self.agent_at(question_turn).questions[index].answer = Some(None);
                    if !changed.turns.contains(&question_turn) {
                        changed.turns.push(question_turn);
                    }
                    changed.questions = true;
                }
                changed
            }
        }
    }
}

fn merge(old: &mut ToolStep, new: ToolStep) {
    if new.title.is_some() {
        old.title = new.title;
    }
    if new.kind.is_some() {
        old.kind = new.kind;
    }
    if new.state.is_some() {
        old.state = new.state;
    }
    if !new.files.is_empty() {
        old.files = new.files;
    }
    if new.input.is_some() {
        old.input = new.input;
    }
    if new.output.is_some() {
        old.output = new.output;
    }
    if let Some(more) = new.more_output {
        old.output.get_or_insert_with(String::new).push_str(&more);
    }
    if new.exit.is_some() {
        old.exit = new.exit;
    }
}

fn tests_run(step: &ToolStep) -> usize {
    if !matches!(step.state, Some(ToolState::Done | ToolState::Failed)) {
        return 0;
    }
    step.title
        .as_deref()
        .and_then(|title| {
            let mut words = title.split_whitespace();
            if !words.next()?.eq_ignore_ascii_case("ran") {
                return None;
            }
            let count = words.next()?.parse().ok()?;
            matches!(words.next(), Some("test" | "tests")).then_some(count)
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
