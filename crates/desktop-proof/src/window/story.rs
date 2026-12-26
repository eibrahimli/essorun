//! What is said in a conversation: the texts of the drawings, and a long
//! conversation that is the same on every start.

use super::sessions::{self, Session};
use gpui_kit::SharedString;

/// One entry of a conversation. Lines separate the entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    You(SharedString),
    Agent(Turn),
}

/// What an agent did and said between two messages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    /// One line that stands for all steps, such as "Worked for 4 min".
    pub summary: SharedString,
    pub steps: Vec<SharedString>,
    pub steps_open: bool,
    /// Markdown.
    pub answer: String,
    pub state: State,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Done,
    Working,
    Asks(Question),
    /// The user has answered the question.
    Answered(SharedString),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub text: &'static str,
    pub command: &'static str,
}

fn you(text: &'static str) -> Entry {
    Entry::You(text.into())
}

fn done(summary: &'static str, answer: &str) -> Entry {
    Entry::Agent(Turn {
        summary: summary.into(),
        steps: steps(summary.len(), 4),
        answer: answer.into(),
        ..Turn::default()
    })
}

fn asks(summary: &'static str, answer: &str, text: &'static str, command: &'static str) -> Entry {
    Entry::Agent(Turn {
        summary: summary.into(),
        steps: steps(summary.len(), 3),
        answer: answer.into(),
        state: State::Asks(Question { text, command }),
        ..Turn::default()
    })
}

fn working(summary: &'static str) -> Entry {
    Entry::Agent(Turn {
        summary: summary.into(),
        state: State::Working,
        ..Turn::default()
    })
}

/// The conversation of the drawing with so many parts. With more parts, a
/// conversation shows less of its beginning.
pub fn drawn(session: &Session, parts: usize) -> Vec<Entry> {
    match session.id {
        sessions::LOGIN => {
            let mut entries = login();
            let hidden = match parts {
                1 => 0,
                2 => 2,
                _ => 4,
            };
            entries.drain(..hidden);
            entries
        }
        sessions::TRANSLATE => vec![
            you("Translate the checkout page into German and Polish."),
            done(
                "Worked for 3 min, read 14 files, changed 3",
                if parts < 4 {
                    "The page has 42 texts. I moved them to `de.json` and `pl.json`, and the page \
                     now reads them from there. The address form needed more room, because the \
                     German words are longer."
                } else {
                    "The page has 42 texts. I moved them to `de.json` and `pl.json`, and the page \
                     now reads them from there."
                },
            ),
            you("Use the polite form in German, please."),
            working("Working for 12 min, changing de.json"),
        ],
        sessions::STYLES => vec![
            you("Remove the styles that nothing uses any more."),
            working("Working for 3 min, reading checkout.css"),
        ],
        sessions::INVOICES => vec![
            you("Add a button that saves an invoice as a PDF."),
            asks(
                "Worked for 5 min, read 11 files, changed 5",
                "The button is on the page of the invoice. To make the PDF, I need one more \
                 package.",
                "Install the package pdf-lib?",
                "npm install pdf-lib",
            ),
        ],
        sessions::PAGES => vec![
            you("The product pages open slowly on a phone."),
            done(
                "Worked for 2 min, read 21 files",
                "The pictures are much larger than the screen of a phone. I am making a small \
                 version of each one, and phones load only that.",
            ),
            you("Keep the sharp ones for large screens."),
            working("Working for 6 min, changing gallery.ts"),
        ],
        id if id < sessions::SESSIONS.len() => vec![
            you("Please start with the smallest change."),
            done("Worked for 1 min, changed 1", "Done. Nothing else uses it."),
        ],
        _ => Vec::new(),
    }
}

fn login() -> Vec<Entry> {
    vec![
        you("How does the login work in this project?"),
        done(
            "Worked for 1 min, read 9 files",
            "The login page sends the email and password to `auth.ts`. When they are right, the \
             server starts a session, and the browser keeps it in a cookie. A session should last \
             30 days.",
        ),
        you("People get logged out after a few minutes. Find out why and fix it."),
        done(
            "Worked for 4 min, read 12 files, changed 2",
            "Found it. The session is renewed with the browser’s clock, so a computer whose clock \
             runs a few minutes fast ends its own session. I now use the server’s time in \
             `session.ts`, and `login.test.ts` checks a clock that is ten minutes fast.",
        ),
        you("Good. Please check the password reset too, it looks similar."),
        asks(
            "Worked for 2 min, ran 51 tests",
            "It had the same mistake, and I fixed it the same way. All 51 tests pass. I would \
             like to push the branch, so that you can open a pull request.",
            "Push this branch to GitHub?",
            "git push -u origin fix-login-clock",
        ),
    ]
}

/// A conversation with so many entries. The same `seed` always gives the same.
pub fn long(seed: usize, entries: usize) -> Vec<Entry> {
    (0..entries).map(|index| entry(seed, index)).collect()
}

fn entry(seed: usize, index: usize) -> Entry {
    let mut dice = Dice::new(seed, index);
    if index.is_multiple_of(2) {
        let sentences = 1 + dice.roll(3);
        return Entry::You(sentences_of(&mut dice, sentences).into());
    }
    let minutes = 1 + dice.roll(14);
    let files = 2 + dice.roll(30);
    Entry::Agent(Turn {
        summary: format!("Worked for {minutes} min, read {files} files").into(),
        steps: steps(dice.roll(FILES.len()), 3 + dice.roll(6)),
        answer: answer(&mut dice),
        ..Turn::default()
    })
}

/// What the writing agent says after `turns` earlier turns.
pub fn written(seed: usize, turns: usize) -> String {
    let mut dice = Dice::new(seed + 1_000, turns);
    let mut text = answer(&mut dice);
    text.push_str("\n\n");
    text.push_str(&answer(&mut dice));
    text
}

pub fn steps(first: usize, count: usize) -> Vec<SharedString> {
    (first..first + count)
        .map(|step| {
            let file = FILES[step % FILES.len()];
            match step % 3 {
                0 => format!("Read {file}"),
                1 => format!("Searched for the uses of {file}"),
                _ => format!("Changed {file}"),
            }
            .into()
        })
        .collect()
}

const FILES: [&str; 8] = [
    "auth.ts",
    "session.ts",
    "login.test.ts",
    "checkout.ts",
    "invoice.ts",
    "gallery.ts",
    "prices.json",
    "address.ts",
];

const SENTENCES: [&str; 14] = [
    "The page asks for the same data twice.",
    "I changed one line in `session.ts`, and nothing else uses it.",
    "This is slow only when the list is long.",
    "The test in `login.test.ts` now covers this case, too.",
    "Two files still use the old name, so I left it there for now.",
    "A customer with a **very long name** would not fit into the box.",
    "The server answers in 40 milliseconds, but the page waits for all pictures.",
    "I would like to look at the address form next, because it has the same problem.",
    "Größe, café and 東京 are shown correctly.",
    "Nothing changes for people who are already signed in.",
    "The rounding happens once, at the very end, in `prices.json`.",
    "It works on a phone, on a small window and on a large screen.",
    "Please tell me when I should stop here.",
    "All tests pass.",
];

fn sentences_of(dice: &mut Dice, count: usize) -> String {
    let mut text = String::new();
    for _ in 0..count {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(SENTENCES[dice.roll(SENTENCES.len())]);
    }
    text
}

fn answer(dice: &mut Dice) -> String {
    let start = 1 + dice.roll(5);
    let mut text = sentences_of(dice, start);
    match dice.roll(5) {
        0 => {
            text.push_str("\n\n");
            for _ in 0..2 + dice.roll(5) {
                text.push_str("- ");
                text.push_str(&sentences_of(dice, 1));
                text.push('\n');
            }
        }
        1 => {
            text.push_str("\n\n```ts\n");
            for line in 0..3 + dice.roll(9) {
                let file = FILES[dice.roll(FILES.len())];
                text.push_str(&format!("const part{line} = await load(\"{file}\");\n"));
            }
            text.push_str("```\n\n");
            text.push_str(&sentences_of(dice, 1));
        }
        2 => {
            for _ in 0..1 + dice.roll(3) {
                text.push_str("\n\n");
                let count = 2 + dice.roll(4);
                text.push_str(&sentences_of(dice, count));
            }
        }
        _ => {}
    }
    text
}

/// Numbers that look random and are the same on every start.
struct Dice(u64);

impl Dice {
    fn new(seed: usize, index: usize) -> Self {
        Self((seed as u64) << 32 | index as u64)
    }

    /// A number below `sides`.
    fn roll(&mut self, sides: usize) -> usize {
        // SplitMix64, by Sebastiano Vigna, in the public domain.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^= mixed >> 31;
        (mixed % sides as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_conversation_is_varied_and_always_the_same() {
        let entries = long(1, 10_000);
        assert_eq!(entries.len(), 10_000);
        assert_eq!(entries[5_000..5_100], long(1, 10_000)[5_000..5_100]);
        assert_ne!(entries[..100], long(2, 100)[..]);

        let answers: Vec<&str> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Agent(turn) => Some(turn.answer.as_str()),
                Entry::You(_) => None,
            })
            .collect();
        for piece in ["```ts", "\n- ", "`session.ts`", "**", "\n\n"] {
            let count = answers
                .iter()
                .filter(|answer| answer.contains(piece))
                .count();
            assert!(count > 100, "{piece:?} is in {count} answers");
        }
        assert!(answers.iter().any(|answer| answer.len() < 60));
        assert!(answers.iter().any(|answer| answer.len() > 600));
    }

    #[test]
    fn with_more_parts_a_conversation_shows_less_of_its_beginning() {
        let session = &sessions::SESSIONS[sessions::LOGIN];
        let whole = drawn(session, 1);
        assert_eq!(whole.len(), 6);
        assert_eq!(drawn(session, 2), whole[2..]);
        assert_eq!(drawn(session, 4), whole[4..]);
    }
}
