//! Shows the history of a session as text.

use std::collections::{BTreeMap, HashMap};

use essorun_core::api::{
    AnswerChoice, Entry, Item, PlanStep, SessionInfo, SessionState, ToolState, ToolStep,
};

use crate::{clean, screen};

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

pub struct Story {
    full: bool,
    last: Last,
    /// The last sign was not a line break.
    is_open: bool,
    steps: HashMap<String, Step>,
    /// The choices of the questions, to show the name of the answer.
    questions: BTreeMap<u64, Vec<AnswerChoice>>,
}

impl Story {
    pub fn new(full: bool) -> Self {
        Self {
            full,
            last: Last::Line,
            is_open: false,
            steps: HashMap::new(),
            questions: BTreeMap::new(),
        }
    }

    fn text(&mut self, kind: Last, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.last != kind {
            self.close();
            if kind == Last::Thought {
                screen::piece("(thinking) ");
            }
            self.last = kind;
        }
        screen::piece(text);
        self.is_open = !text.ends_with('\n');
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
            Item::User { text } => {
                self.close();
                for line in text.lines() {
                    screen::line(&format!("> {line}"));
                }
            }
            Item::Text { text } => self.text(Last::Text, text),
            Item::Thought { text } => self.text(Last::Thought, text),
            Item::Tool(step) => self.step(step),
            Item::Plan { steps } => self.plan(steps),
            Item::Notice { text } => self.line(&format!("! {text}")),
            Item::Question { step, choices } => self.ask(entry.number, step, choices),
            Item::Answered { question, choice } => self.answered(*question, choice.as_deref()),
            Item::State { state, reason } => {
                let word = state_word(*state);
                self.line(&match reason {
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
        for (number, line) in output.split_inclusive('\n').enumerate() {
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

    fn ask(&mut self, number: u64, step: &ToolStep, choices: &[AnswerChoice]) {
        let title = step.title.as_deref().unwrap_or("May I do this?");
        // Everything is shown, because the user decides about it.
        self.line(&format!("? The agent asks: {title}"));
        for more in step.input.iter().chain(&step.output) {
            for line in more.lines() {
                screen::line(&format!("    {line}"));
            }
        }
        for (number, choice) in (1..).zip(choices) {
            screen::line(&format!("  {number}  {}", clean::line(&choice.name)));
        }
        self.questions.insert(number, choices.to_vec());
    }

    fn answered(&mut self, question: u64, choice: Option<&str>) {
        let choices = self.questions.remove(&question).unwrap_or_default();
        self.line(&match choice {
            Some(id) => {
                let named = choices.into_iter().find(|choice| choice.id == id);
                let name = named.map_or_else(|| id.to_owned(), |choice| choice.name);
                format!("  Answer: {}", clean::line(&name))
            }
            None => "  The question is gone.".into(),
        });
    }
}

/// Finds the choice that the user means: its number, its id or its name.
pub fn choose<'a>(choices: &'a [AnswerChoice], typed: &str) -> Option<&'a AnswerChoice> {
    let typed = typed.trim();
    let number = typed.parse::<usize>().ok();
    let by_number = number.and_then(|number| choices.get(number.checked_sub(1)?));
    by_number.or_else(|| {
        let same = |choice: &&AnswerChoice| {
            choice.id == typed || choice.name.to_lowercase() == typed.to_lowercase()
        };
        choices.iter().find(same)
    })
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
    match state {
        SessionState::Preparing | SessionState::Waiting | SessionState::Working => false,
        SessionState::NeedsYou
        | SessionState::Ready
        | SessionState::Interrupted
        | SessionState::Failed => true,
    }
}

/// One line for a list.
pub fn in_a_list(session: &SessionInfo) -> String {
    format!(
        "{}  {:<24}  {:<20}  {:<11}  {}",
        session.id.short(),
        state_word(session.state),
        clean::line(&session.project),
        clean::line(&session.agent),
        clean::line(&session.title),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_has_a_number_an_id_and_a_name() {
        let choice = |id: &str, name: &str| AnswerChoice {
            id: id.into(),
            name: name.into(),
            allows: false,
        };
        let choices = [choice("yes", "Allow once"), choice("no", "Refuse")];
        let find = |typed: &str| choose(&choices, typed).map(|choice| choice.id.as_str());
        assert_eq!(find("1"), Some("yes"));
        assert_eq!(find(" 2 "), Some("no"));
        assert_eq!(find("no"), Some("no"));
        assert_eq!(find("allow ONCE"), Some("yes"));
        for wrong in ["0", "3", "", "y"] {
            assert_eq!(find(wrong), None, "{wrong}");
        }
    }
}
