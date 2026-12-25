//! `essorun open`: shows a session, follows it, and sends what the user types.

use std::io::{BufRead, IsTerminal};

use essorun_core::{
    api::{Problem, Reply, Request, SessionState},
    id::Id,
};
use tokio::sync::mpsc;

use crate::{
    line::{Line, Result, Trouble},
    screen, story,
    story::Story,
};

/// So many entries of a long history are shown at first.
const LAST_ENTRIES: u64 = 200;

const HELP: &str = "Type a message and press Enter. /cancel stops the agent, and /leave closes \
    this view. The work goes on without it.";

pub struct Options {
    pub all: bool,
    pub full: bool,
    pub json: bool,
}

/// Shows the session until the user leaves. Without a terminal, it ends when
/// everything was read from the input and the agent is done.
pub async fn open(line: &Line, session: &Id, options: Options) -> Result<()> {
    let newest = newest(line, session).await?.0;
    let after = if options.all {
        0
    } else {
        newest.saturating_sub(LAST_ENTRIES)
    };
    let is_terminal = std::io::stdin().is_terminal();
    let mut view = View {
        line,
        session,
        story: Story::new(options.full),
        shown: after,
        state: SessionState::Ready,
        leave_after: None,
        json: options.json,
    };
    if after > 0 && !options.json {
        screen::line("... (see the beginning with --all)");
    }
    if is_terminal && !options.json {
        screen::line(HELP);
    }
    let mut follow = line.follow(session, after).await?;
    let mut typed = read_input();
    let mut input_is_open = true;
    loop {
        tokio::select! {
            reply = follow.next() => {
                let Some(reply) = reply? else {
                    view.story.close();
                    return Err(Trouble::text(format!(
                        "Essorun has stopped. Your session is saved. Open it again with: essorun \
                         open {}",
                        session.short()
                    )));
                };
                view.show(reply);
            }
            text = typed.recv(), if input_is_open => match text {
                Some(text) => {
                    if !view.typed(&text).await? {
                        return Ok(());
                    }
                }
                // Ctrl-D closes the view at once.
                None if is_terminal => return Ok(()),
                None => {
                    input_is_open = false;
                    view.leave_after = Some(self::newest(line, session).await?.0);
                }
            }
        }
        if view.is_over() {
            view.story.close();
            return Ok(());
        }
    }
}

async fn newest(line: &Line, session: &Id) -> Result<(u64, SessionState)> {
    let request = Request::Read {
        session: session.clone(),
        after: u64::MAX,
        most: 1,
    };
    match line.ask(&request).await? {
        Reply::History { session, .. } => Ok((session.newest, session.state)),
        _ => Err(Trouble::text("the daemon gave a strange answer")),
    }
}

/// Reading from a terminal cannot be stopped, so it has a thread of its own.
fn read_input() -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel(1);
    std::thread::spawn(move || {
        for text in std::io::stdin().lock().lines() {
            let Ok(text) = text else { break };
            if sender.blocking_send(text).is_err() {
                break;
            }
        }
    });
    receiver
}

struct View<'a> {
    line: &'a Line,
    session: &'a Id,
    story: Story,
    /// The number of the last entry on the screen.
    shown: u64,
    state: SessionState,
    /// Leave when this entry was shown and the agent is done.
    leave_after: Option<u64>,
    json: bool,
}

impl View<'_> {
    fn show(&mut self, reply: Reply) {
        if self.json {
            screen::json(&reply);
        }
        let Reply::History { session, entries } = reply else {
            return;
        };
        for entry in &entries {
            if !self.json {
                self.story.show(entry);
            }
            self.shown = entry.number;
        }
        self.state = session.state;
        // Not all entries fit into one part.
        if self.shown < session.newest {
            self.state = SessionState::Working;
        }
    }

    fn is_over(&self) -> bool {
        self.leave_after.is_some_and(|last| self.shown >= last) && story::is_at_rest(self.state)
    }

    fn tell(&mut self, text: &str) {
        if self.json {
            screen::error(text);
        } else {
            self.story.line(text);
        }
    }

    /// Returns `false` when the user wants to leave.
    async fn typed(&mut self, text: &str) -> Result<bool> {
        let session = self.session.clone();
        let request = match text.trim() {
            "" => return Ok(true),
            "/leave" => return Ok(false),
            "/help" => {
                self.tell(HELP);
                return Ok(true);
            }
            "/cancel" => Request::Cancel { session },
            _ => match self.waiting_question(text).await? {
                Some(Ok(answer)) => answer,
                Some(Err(help)) => {
                    self.tell(&help);
                    return Ok(true);
                }
                None => Request::Say {
                    id: Id::random(),
                    session,
                    text: text.into(),
                },
            },
        };
        match self.line.ask(&request).await {
            Ok(_) => Ok(true),
            Err(Trouble::Problem(Problem::Busy)) => {
                self.tell(
                    "The agent still works, so your text was not sent. Wait, or stop the agent \
                     with /cancel.",
                );
                Ok(true)
            }
            Err(Trouble::Problem(problem)) => {
                self.tell(&format!("That did not work: {problem}."));
                Ok(true)
            }
            Err(trouble) => Err(trouble),
        }
    }

    /// While a question waits, only a choice is sent. A message for the agent
    /// must never become an answer by mistake.
    async fn waiting_question(
        &self,
        text: &str,
    ) -> Result<Option<std::result::Result<Request, String>>> {
        let Some((question, choices)) = find_question(self.line, self.session).await? else {
            return Ok(None);
        };
        Ok(Some(match story::choose(&choices, text) {
            Some(choice) => Ok(Request::Answer {
                session: self.session.clone(),
                question,
                choice: choice.id.clone(),
            }),
            None => Err(format!(
                "The agent waits for an answer. Type the number of a choice, 1 to {}, or stop the \
                 agent with /cancel. Your text was not sent.",
                choices.len()
            )),
        }))
    }
}

type OpenQuestion = (u64, Vec<essorun_core::api::AnswerChoice>);

/// Looks for the oldest question that waits for an answer, from the end of the
/// history to its beginning.
pub async fn find_question(line: &Line, session: &Id) -> Result<Option<OpenQuestion>> {
    let (newest, state) = newest(line, session).await?;
    if state != SessionState::NeedsYou {
        return Ok(None);
    }
    const PART: u64 = 200;
    let mut from = newest;
    while from > 0 {
        from = from.saturating_sub(PART);
        let mut story = Questions::default();
        let mut after = from;
        // Every part is read to the end, so later answers are seen too.
        while after < newest {
            let request = Request::Read {
                session: session.clone(),
                after,
                most: 1000,
            };
            let Reply::History { entries, .. } = line.ask(&request).await? else {
                break;
            };
            let Some(last) = entries.last() else { break };
            after = last.number;
            entries.into_iter().for_each(|entry| story.see(entry));
        }
        if let Some(found) = story.0.pop_first() {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

#[derive(Default)]
struct Questions(std::collections::BTreeMap<u64, Vec<essorun_core::api::AnswerChoice>>);

impl Questions {
    fn see(&mut self, entry: essorun_core::api::Entry) {
        use essorun_core::api::Item;
        match entry.item {
            Item::Question { choices, .. } => {
                self.0.insert(entry.number, choices);
            }
            Item::Answered { question, .. } => {
                self.0.remove(&question);
            }
            _ => {}
        }
    }
}
