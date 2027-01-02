//! Shows the history of a session as text.
//!
//! What the agent writes is indented by two spaces, and every line of Essorun
//! begins at the left edge. So an agent cannot write something that looks like a
//! question or a message of Essorun.

use std::{
    collections::{BTreeMap, HashMap},
    time::Instant,
};

use essorun_core::{
    api::{Entry, Item, PlanStep, SessionInfo, SessionState, ToolState, ToolStep},
    id::Id,
};

use crate::{clean, permission, question::Question, screen};

/// Lines of output that are shown for one step, unless the user wants all.
const MOST_LINES: usize = 12;

/// What the last thing on the screen was. Pieces of the same text belong
/// together, without a line break.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Last {
    Line,
    Text,
    Thought,
    Output(String),
}

#[derive(Debug, Default)]
struct Step {
    title: String,
    shown_lines: usize,
}

/// A question that is on the screen and waits for an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub question: Question,
    pub since: Instant,
}

pub struct Story {
    session: Id,
    invocation: String,
    full: bool,
    last: Last,
    /// The last sign was not a line break.
    is_open: bool,
    steps: HashMap<String, Step>,
    /// All questions that were shown and are not answered yet, by their number.
    open: BTreeMap<u64, Shown>,
    /// A question was shown before, but it may be answered now.
    had_question: bool,
}

impl Story {
    pub fn new(session: &Id, invocation: String, full: bool) -> Self {
        Self {
            session: session.clone(),
            invocation,
            full,
            last: Last::Line,
            is_open: false,
            steps: HashMap::new(),
            open: BTreeMap::new(),
            had_question: false,
        }
    }

    pub fn open_questions(&self) -> &BTreeMap<u64, Shown> {
        &self.open
    }

    pub fn had_question(&self) -> bool {
        self.had_question
    }

    /// Something of Essorun that can hold text of others. Only its first line
    /// begins at the left edge.
    fn block(&mut self, text: &str) {
        self.line(&clean::text(text).trim_end().replace('\n', "\n    "));
    }

    fn text(&mut self, kind: Last, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.last != kind {
            self.close();
            if kind == Last::Thought {
                screen::piece("  (thinking) ");
                self.is_open = true;
            }
            self.last = kind;
        }
        // It is made safe first, because that can make new lines.
        for line in clean::text(text).split_inclusive('\n') {
            if !self.is_open {
                screen::piece("  ");
            }
            screen::piece(line);
            self.is_open = !line.ends_with('\n');
        }
    }

    /// Ends a text, so that the next thing begins on its own line.
    pub fn close(&mut self) {
        if self.is_open {
            screen::line("");
        }
        self.is_open = false;
        self.last = Last::Line;
    }

    pub fn line(&mut self, text: &str) {
        self.close();
        screen::line(text);
    }

    pub fn show(&mut self, entry: &Entry) {
        match &entry.item {
            Item::User { text, files } => {
                self.close();
                // It is made safe first, because that can make new lines.
                for line in clean::text(text).lines() {
                    screen::line(&format!("> {line}"));
                }
                for file in files {
                    let name = clean::text(&file.name);
                    screen::line(&format!(
                        "  {name} ({} · {} bytes)",
                        file.kind.label(),
                        file.size
                    ));
                }
            }
            Item::Text { text } => self.text(Last::Text, text),
            Item::Thought { text } => self.text(Last::Thought, text),
            Item::Tool(step) => self.step(step),
            Item::Plan { steps } => self.plan(steps),
            Item::Notice { text } => self.block(&format!("! {text}")),
            Item::Question { step, .. } => {
                if let Some(question) = Question::read(entry) {
                    self.ask(question, step);
                }
            }
            Item::Answered { question, choice } => self.answered(*question, choice.as_deref()),
            Item::State { state, reason } => {
                let word = state_word(*state);
                self.block(&match reason {
                    Some(reason) => format!("[{word}] {reason}"),
                    None => format!("[{word}]"),
                });
            }
        }
    }

    fn step(&mut self, step: &ToolStep) {
        if let Some(title) = &step.title {
            let title = clean::line(title);
            let known = self.steps.entry(step.id.clone()).or_default();
            if known.title != title {
                known.title = title.clone();
                self.line(&format!("* {title}"));
            }
        }
        let output = step.output.iter().chain(&step.more_output);
        for output in output {
            self.output(&step.id, output);
        }
        let end = match (step.state, step.exit) {
            (_, Some(code)) if code != 0 => format!("failed with the code {code}"),
            (Some(ToolState::Failed), _) => "failed".into(),
            _ => return,
        };
        let title = self.steps.get(&step.id).map(|step| step.title.clone());
        self.line(&format!("* {}: {end}", title.unwrap_or_default()));
    }

    /// The first lines of an output. The pieces can end in the middle of a line.
    fn output(&mut self, id: &str, output: &str) {
        let kind = Last::Output(id.to_owned());
        let goes_on = self.last == kind && self.is_open;
        if self.last != kind {
            self.close();
            self.last = kind;
        }
        let shown = self.steps.entry(id.to_owned()).or_default();
        for (number, line) in clean::text(output).split_inclusive('\n').enumerate() {
            let is_new = number > 0 || !goes_on;
            if is_new {
                shown.shown_lines += 1;
            }
            if !self.full && shown.shown_lines > MOST_LINES {
                if shown.shown_lines == MOST_LINES + 1 && is_new {
                    screen::line("  | ... (see everything with --full)");
                }
                self.is_open = false;
                continue;
            }
            if is_new {
                screen::piece("  | ");
            }
            screen::piece(line);
            self.is_open = !line.ends_with('\n');
        }
    }

    fn plan(&mut self, steps: &[PlanStep]) {
        self.line("Plan:");
        for step in steps {
            let mark = if step.done { "x" } else { " " };
            screen::line(&format!("  [{mark}] {}", clean::line(&step.text)));
        }
    }

    fn ask(&mut self, question: Question, step: &ToolStep) {
        let number = question.number;
        // Everything is shown, because the user decides about it.
        let title = step.title.as_deref().unwrap_or(&question.title);
        self.block(&format!("? Question {number}. The agent asks: {title}"));
        for more in step.input.iter().chain(&step.output) {
            for line in clean::text(more).lines() {
                screen::line(&format!("    {line}"));
            }
        }
        for (number, choice) in (1..).zip(&question.choices) {
            screen::line(&format!("  {number}  {}", clean::line(&choice.name)));
        }
        let session = self.session.short();
        screen::line(&format!(
            "  Type the number here, or run: {} answer {session} {number} 1",
            self.invocation
        ));
        self.had_question = true;
        let since = Instant::now();
        self.open.insert(number, Shown { question, since });
    }

    fn answered(&mut self, number: u64, choice: Option<&str>) {
        let question = self.open.remove(&number).map(|shown| shown.question);
        let name = question
            .as_ref()
            .map_or_else(|| number.to_string(), Question::named);
        self.line(&match choice {
            Some(id) => {
                let choice = question.as_ref().and_then(|question| question.choose(id));
                let choice = choice.map_or(id, |choice| choice.name.as_str());
                format!(
                    "  Question {name} was answered with: {}",
                    clean::line(choice)
                )
            }
            None => format!("  Question {name} is gone. Nobody answered it."),
        });
    }
}

pub fn state_word(state: SessionState) -> &'static str {
    match state {
        SessionState::Preparing => "preparing",
        SessionState::Waiting => "waiting for a free place",
        SessionState::Working => "working",
        SessionState::NeedsYou => "needs you",
        SessionState::Ready => "ready",
        SessionState::Interrupted => "interrupted",
        SessionState::Failed => "failed",
    }
}

/// True when nothing happens until the user does something.
pub fn is_at_rest(state: SessionState) -> bool {
    !is_working(state) || state == SessionState::NeedsYou
}

/// True when there is something that the user can stop.
pub fn is_working(state: SessionState) -> bool {
    match state {
        SessionState::Preparing
        | SessionState::Waiting
        | SessionState::Working
        | SessionState::NeedsYou => true,
        SessionState::Ready | SessionState::Interrupted | SessionState::Failed => false,
    }
}

/// What this session is, and where the user finds the work of the agent.
pub fn introduce(session: &SessionInfo) {
    let workspace = session.workspace.display().to_string();
    let branch = if session.branch.is_empty() {
        "Detached HEAD"
    } else {
        &session.branch
    };
    let mode = mode(session);
    for (what, text) in [
        ("Project:", session.project.as_str()),
        ("Agent:", &session.agent),
        ("Mode:", &mode),
        ("State:", state_word(session.state)),
        ("Branch:", branch),
        ("Workspace:", &workspace),
    ] {
        screen::line(&format!("{what:<10} {}", clean::line(text)));
    }
    screen::line("");
}

/// What the agent may do without asking. An older daemon does not say it.
fn mode(session: &SessionInfo) -> String {
    session
        .permission
        .map_or_else(|| "unknown".into(), permission::shown)
}

/// One line for a list.
pub fn in_a_list(session: &SessionInfo) -> String {
    format!(
        "{}  {:<24}  {:<20}  {:<11}  {:<16}  {}",
        session.id.short(),
        state_word(session.state),
        clean::line(&session.project),
        clean::line(&session.agent),
        mode(session),
        clean::line(&session.title),
    )
}

pub(crate) fn last_known(at: essorun_core::api::Moment) -> String {
    match jiff::Timestamp::from_millisecond(at.0) {
        Ok(time) => format!("last known at {time}"),
        Err(_) => "last known from the server copy".into(),
    }
}
