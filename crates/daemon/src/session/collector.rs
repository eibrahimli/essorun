//! Joins the many small pieces of an answer, so that a long answer does not
//! make thousands of entries.

use essorun_agent::AgentEvent;
use essorun_core::api::{Item, ToolState, ToolStep};
use tokio::time::Instant;

use crate::words;

/// Pieces that follow each other are joined up to this size.
const LARGEST_PIECE: usize = 4096;
/// With more than this, nobody waits for the clock before saving.
const MANY_ITEMS: usize = 64;
const MANY_BYTES: usize = 256 * 1024;

/// What the last pieces were. Only the same kind can be joined.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Text,
    Thought,
    /// The output of the step with this id.
    Output(String),
}

/// Entries that are not saved yet.
#[derive(Debug, Default)]
pub struct Collector {
    items: Vec<Item>,
    /// The end of the text that still grows.
    growing: Option<(Kind, String)>,
    bytes: usize,
    since: Option<Instant>,
}

impl Collector {
    /// Takes everything that belongs to the history. Other events are ignored.
    pub fn add(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Text(text) => self.grow(Kind::Text, &text),
            AgentEvent::Thought(text) => self.grow(Kind::Thought, &text),
            AgentEvent::Notice(text) => self.push(Item::Notice {
                text: words::shorten(text),
            }),
            AgentEvent::Plan(steps) => self.push(Item::Plan {
                steps: words::plan(steps),
            }),
            AgentEvent::Tool(step) => self.step(words::step(step)),
            AgentEvent::UserText(_)
            | AgentEvent::Settings(_)
            | AgentEvent::Permission(_)
            | AgentEvent::TurnEnded(_)
            | AgentEvent::Gone => {}
        }
    }

    fn step(&mut self, mut step: ToolStep) {
        // The output of a command comes line by line.
        let Some(output) = step.more_output.take() else {
            return self.push(Item::Tool(step));
        };
        let id = step.id.clone();
        let only_output = ToolStep {
            id: id.clone(),
            ..ToolStep::default()
        };
        let output_only = step == only_output;
        // The title comes before the output, and the end comes after it.
        let ends = matches!(step.state, Some(ToolState::Done | ToolState::Failed));
        if !output_only && !ends {
            self.push(Item::Tool(step.clone()));
        }
        self.grow(Kind::Output(id), &output);
        if !output_only && ends {
            self.push(Item::Tool(step));
        }
    }

    fn grow(&mut self, kind: Kind, mut text: &str) {
        if self.growing.as_ref().is_some_and(|(now, _)| *now != kind) {
            self.close();
        }
        while !text.is_empty() {
            self.since.get_or_insert_with(Instant::now);
            let (_, grown) = self
                .growing
                .get_or_insert_with(|| (kind.clone(), String::new()));
            let fits = text.floor_char_boundary(LARGEST_PIECE - grown.len());
            grown.push_str(&text[..fits]);
            self.bytes += fits;
            text = &text[fits..];
            if !text.is_empty() {
                self.close();
            }
        }
    }

    pub fn push(&mut self, item: Item) {
        self.close();
        self.since.get_or_insert_with(Instant::now);
        self.bytes += size(&item);
        self.items.push(item);
    }

    fn close(&mut self) {
        if let Some((kind, text)) = self.growing.take() {
            self.items.push(match kind {
                Kind::Text => Item::Text { text },
                Kind::Thought => Item::Thought { text },
                Kind::Output(id) => Item::Tool(ToolStep {
                    id,
                    more_output: Some(text),
                    ..ToolStep::default()
                }),
            });
        }
    }

    /// Since when something waits to be saved.
    pub fn since(&self) -> Option<Instant> {
        self.since
    }

    pub fn is_large(&self) -> bool {
        self.items.len() >= MANY_ITEMS || self.bytes >= MANY_BYTES
    }

    /// How much text waits here, in bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn take(&mut self) -> Vec<Item> {
        self.close();
        self.since = None;
        self.bytes = 0;
        std::mem::take(&mut self.items)
    }
}

/// About how much memory an entry needs. Only texts can be large.
fn size(item: &Item) -> usize {
    match item {
        Item::User { text, .. }
        | Item::Text { text }
        | Item::Thought { text }
        | Item::Notice { text } => text.len(),
        Item::Tool(step) | Item::Question { step, .. } => {
            let texts = [&step.title, &step.input, &step.output, &step.more_output];
            texts.into_iter().flatten().map(String::len).sum()
        }
        Item::Plan { steps } => steps.iter().map(|step| step.text.len()).sum(),
        Item::Answered { .. } | Item::State { .. } => 0,
    }
}

#[cfg(test)]
mod tests {
    use essorun_agent::{ToolState as AgentToolState, ToolStep as AgentStep};

    use super::*;

    fn text(text: &str) -> AgentEvent {
        AgentEvent::Text(text.into())
    }

    fn output(id: &str, output: &str) -> AgentEvent {
        AgentEvent::Tool(AgentStep {
            id: id.into(),
            more_output: Some(output.into()),
            ..AgentStep::default()
        })
    }

    #[test]
    fn pieces_are_joined_until_something_else_comes() {
        let mut collector = Collector::default();
        assert_eq!(collector.since(), None);
        collector.add(text("one "));
        collector.add(text("two"));
        collector.add(AgentEvent::Thought("hm".into()));
        collector.add(text("three"));
        assert!(collector.since().is_some());
        let words: Vec<_> = collector
            .take()
            .into_iter()
            .map(|item| match item {
                Item::Text { text } | Item::Thought { text } => text,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(words, ["one two", "hm", "three"]);
        assert!(collector.take().is_empty() && collector.since().is_none());
    }

    #[test]
    fn a_long_text_becomes_several_entries_and_loses_nothing() {
        let mut collector = Collector::default();
        let long = "ä€x".repeat(5000);
        collector.add(text("begin"));
        collector.add(text(&long));
        let mut all = String::new();
        for item in collector.take() {
            let Item::Text { text } = item else {
                panic!("only text")
            };
            assert!(text.len() <= LARGEST_PIECE && !text.is_empty());
            all.push_str(&text);
        }
        assert_eq!(all, format!("begin{long}"));
    }

    #[test]
    fn the_output_of_two_commands_is_not_mixed() {
        let mut collector = Collector::default();
        collector.add(output("a", "1\n"));
        collector.add(output("a", "2\n"));
        collector.add(output("b", "3\n"));
        collector.add(AgentEvent::Tool(AgentStep {
            id: "b".into(),
            more_output: Some("4\n".into()),
            state: Some(AgentToolState::Done),
            exit: Some(0),
            ..AgentStep::default()
        }));
        let steps: Vec<_> = collector
            .take()
            .into_iter()
            .map(|item| match item {
                Item::Tool(step) => (step.id, step.more_output, step.exit),
                other => panic!("{other:?}"),
            })
            .collect();
        let step =
            |id: &str, output: Option<&str>, exit| (id.to_owned(), output.map(str::to_owned), exit);
        assert_eq!(
            steps,
            [
                step("a", Some("1\n2\n"), None),
                step("b", Some("3\n4\n"), None),
                step("b", None, Some(0)),
            ]
        );
    }
}
