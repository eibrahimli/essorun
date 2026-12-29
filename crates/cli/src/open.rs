//! `essorun open`: shows a session, follows it, and sends what the user types.

use std::{
    io::{BufRead, IsTerminal},
    time::Duration,
};

use essorun_core::{
    api::{Reply, Request, SessionInfo, SessionState},
    id::Id,
};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

use crate::{
    line::{FollowBatch, FollowItem, Line, Result, Trouble},
    screen, story,
    story::Story,
    typing::Mode,
};

/// So many entries of a long history are shown at first.
const LAST_ENTRIES: u64 = 200;

const HELP: &str = "Type a message and press Enter. /cancel stops the agent, /continue sends what \
    still waits, and /leave closes this view. The work goes on without it.";

/// A question must be on the screen for this long before a typed answer counts.
/// Otherwise it could appear in the moment in which the user answers another one.
const TIME_TO_READ: Duration = Duration::from_millis(700);

pub struct Options {
    pub all: bool,
    pub full: bool,
    pub json: bool,
}

#[derive(PartialEq, Eq)]
enum Connection {
    Following,
    Lost,
    WaitingForHistory,
}

/// Shows the session until the user leaves. Without a terminal, it ends when
/// everything was read from the input and the agent is done.
pub async fn open(line: &Line, session: &Id, options: Options) -> Result<()> {
    let info = look(line, session).await?;
    let newest = info.newest;
    let after = if options.all {
        0
    } else {
        newest.saturating_sub(LAST_ENTRIES)
    };
    let is_terminal = std::io::stdin().is_terminal();
    let mut view = View {
        line,
        session,
        story: Story::new(session, line.invocation(), options.full),
        is_terminal,
        newest,
        shown: after,
        state: SessionState::Ready,
        queue: Default::default(),
        leave_after: None,
        json: options.json,
        offline: false,
    };
    if !options.json {
        story::introduce(&info);
    }
    if after > 0 && !options.json {
        screen::line("... (see the beginning with --all)");
    }
    if is_terminal && !options.json {
        screen::line(HELP);
    }
    let mut follow = line.follow(session, after).await?;
    let (sender, mut typed) = mpsc::channel(1);
    let mut interrupt = if line.is_remote() {
        Some(signal(SignalKind::interrupt()).map_err(Trouble::text)?)
    } else {
        None
    };
    let _mode = if is_terminal {
        Some(Mode::begin(sender, interrupt.is_some()).map_err(Trouble::text)?)
    } else {
        read_lines(sender);
        None
    };
    let mut input_is_open = true;
    let mut connection = Connection::Following;
    loop {
        // A typed answer counts only after the history has been shown.
        // During a break we still read input so that we can refuse it at once.
        let can_read = connection == Connection::Lost
            || (connection == Connection::Following && view.shown >= view.newest);
        tokio::select! {
            _ = async { interrupt.as_mut().expect("remote interrupt handler").recv().await }, if interrupt.is_some() => {
                view.story.close();
                return Ok(());
            }
            reply = follow.next() => {
                let Some(reply) = reply? else {
                    view.story.close();
                    return Err(Trouble::text(format!(
                        "Essorun has stopped. Your session is saved. Open it again with: {} open {}",
                        line.invocation(),
                        session.short()
                    )));
                };
                match reply {
                    FollowItem::Reconnecting => {
                        connection = Connection::Lost;
                        view.tell("The connection was lost. Trying again.");
                    }
                    FollowItem::Reconnected => {
                        // The input and the news can be ready on the same turn.
                        // Refuse what was already entered before announcing the return.
                        while let Ok(text) = typed.try_recv() {
                            if !view.typed(&text, true).await? {
                                return Ok(());
                            }
                        }
                        connection = Connection::WaitingForHistory;
                        view.tell("The connection is back.");
                    }
                    FollowItem::History(update) => {
                        connection = Connection::Following;
                        let FollowBatch { batch, gaps, through, offline } = *update;
                        if offline && !view.offline {
                            view.tell(&format!("The server reports the machine is offline. {}.", story::last_known(batch.session.changed)));
                        }
                        view.offline = offline;
                        view.show(batch, gaps, through);
                    }
                }
            }
            text = typed.recv(), if input_is_open && can_read => match text {
                Some(text) => {
                    if !view.typed(&text, connection == Connection::Lost).await? {
                        return Ok(());
                    }
                }
                // Ctrl-D closes the view at once.
                None if is_terminal => return Ok(()),
                None => {
                    input_is_open = false;
                    view.leave_after = Some(if line.is_remote() { view.newest } else { look(line, session).await?.newest });
                }
            }
        }
        if connection == Connection::Following && view.is_over() {
            view.story.close();
            return Ok(());
        }
    }
}

/// The session as it is now.
async fn look(line: &Line, session: &Id) -> Result<SessionInfo> {
    let request = Request::Read {
        session: session.clone(),
        after: u64::MAX,
        most: 1,
    };
    match line.ask(&request).await? {
        Reply::History { session, .. } => Ok(session),
        _ => Err(Trouble::text("the daemon gave a strange answer")),
    }
}

/// Reading cannot be stopped, so it has a thread of its own.
fn read_lines(sender: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        for text in std::io::stdin().lock().lines() {
            let Ok(text) = text else { break };
            if sender.blocking_send(text).is_err() {
                break;
            }
        }
    });
}

struct View<'a> {
    line: &'a Line,
    session: &'a Id,
    story: Story,
    is_terminal: bool,
    /// The number of the newest entry when the view was opened.
    newest: u64,
    /// The number of the last entry on the screen.
    shown: u64,
    state: SessionState,
    queue: essorun_core::api::QueueSummary,
    /// Leave when this entry was shown and the agent is done.
    leave_after: Option<u64>,
    json: bool,
    offline: bool,
}

impl View<'_> {
    fn show(
        &mut self,
        batch: essorun_client::History,
        gaps: Vec<essorun_client::computer::HistoryGap>,
        through: Option<u64>,
    ) {
        let essorun_client::History { session, entries } = batch;
        let mut gaps = gaps.into_iter().peekable();
        let mut json_entries = Vec::new();
        for entry in entries {
            while gaps.peek().is_some_and(|gap| gap.last < entry.number) {
                if self.json && !json_entries.is_empty() {
                    screen::json(&Reply::History {
                        session: session.clone(),
                        entries: std::mem::take(&mut json_entries),
                    });
                }
                self.tell(&format!("{}.", gaps.next().expect("peeked gap")));
            }
            self.shown = entry.number;
            if self.json {
                json_entries.push(entry);
            } else {
                self.story.show(&entry);
            }
        }
        if self.json {
            screen::json(&Reply::History {
                session: session.clone(),
                entries: json_entries,
            });
        }
        for gap in gaps {
            self.tell(&format!("{gap}."));
        }
        if let Some(through) = through {
            self.shown = through;
            self.newest = self.newest.max(session.newest);
        }
        if !self.json
            && self.queue != session.queue
            && (self.queue.waiting > 0 || session.queue.waiting > 0)
        {
            let paused = if session.queue.paused {
                " (paused)"
            } else {
                ""
            };
            self.tell(&format!(
                "Queue{paused}: {} waiting.",
                session.queue.waiting
            ));
        }
        self.queue = session.queue;
        self.state = session.state;
        if self.shown < session.newest {
            self.state = SessionState::Working;
        }
    }

    fn is_over(&self) -> bool {
        self.leave_after
            .is_some_and(|last| self.shown >= last.max(self.newest))
            && (self.offline || story::is_at_rest(self.state))
    }

    fn tell(&mut self, text: &str) {
        if self.json {
            screen::error(text);
        } else {
            self.story.line(text);
        }
    }

    /// Returns `false` when the user wants to leave.
    async fn typed(&mut self, text: &str, connection_lost: bool) -> Result<bool> {
        let session = self.session.clone();
        let mut done = None;
        let request = match text.trim() {
            "/leave" => return Ok(false),
            "/help" => {
                self.tell(HELP);
                return Ok(true);
            }
            _ if connection_lost => {
                self.tell("Not sent. The connection is lost.");
                return Ok(true);
            }
            "" => return Ok(true),
            "/cancel" => Request::Cancel { session },
            "/continue" => Request::Continue { session },
            _ => match self.understand(text) {
                Typed::Answer { request, said } => {
                    done = Some(said);
                    *request
                }
                Typed::Unclear(help) => {
                    self.tell(&help);
                    return Ok(true);
                }
                Typed::Message => Request::Say {
                    queue: false,
                    files: Vec::new(),
                    id: Id::random(),
                    session,
                    text: text.into(),
                },
            },
        };
        match self.line.ask(&request).await {
            Ok(_) => {
                if let Some(said) = done {
                    self.tell(&said);
                }
                Ok(true)
            }
            Err(error) if error.is_busy() => {
                self.tell(&self.line.busy_hint(self.session));
                Ok(true)
            }
            Err(Trouble::Problem(problem)) => {
                self.tell(&crate::sentence(&problem.to_string()));
                Ok(true)
            }
            Err(
                trouble @ (Trouble::Remote(_)
                | Trouble::RemoteOnce { .. }
                | Trouble::SavedRemote { .. }),
            ) => {
                self.tell(&crate::sentence(&trouble.to_string()));
                Ok(true)
            }
            Err(trouble) => Err(trouble),
        }
    }

    /// While a question is open, a text is never sent as a message, and an answer
    /// only goes to a question that is on the screen.
    fn understand(&self, text: &str) -> Typed {
        let open = self.story.open_questions();
        let mut words = text.trim().splitn(2, ' ');
        let first = words.next().and_then(|word| word.parse::<u64>().ok());
        let named = first.and_then(|number| Some((open.get(&number)?, words.next()?)));
        let (shown, choice) = match (named, open.len()) {
            (Some(named), _) => named,
            (None, 0) => return self.without_question(text),
            (None, 1) => match open.first_key_value() {
                Some((_, only)) => (only, text),
                None => return Typed::Message,
            },
            (None, many) => {
                let names: Vec<String> =
                    open.values().map(|shown| shown.question.named()).collect();
                let last = open.keys().next_back().copied().unwrap_or_default();
                return Typed::Unclear(format!(
                    "{many} questions are open: {}. Type the number of the question and that of \
                     your choice, for example: {last} 1",
                    names.join(", ")
                ));
            }
        };
        let question = &shown.question;
        let Some(choice) = question.choose(choice) else {
            return Typed::Unclear(format!(
                "Question {} is open, so your text was not sent. Type the number of your choice: \
                 {}. Or stop the agent with /cancel.",
                question.named(),
                question.all_choices()
            ));
        };
        if self.is_terminal && shown.since.elapsed() < TIME_TO_READ {
            return Typed::Unclear(format!(
                "Question {} is new. Read it first, and then type your answer again.",
                question.named()
            ));
        }
        Typed::Answer {
            request: Box::new(Request::Answer {
                session: self.session.clone(),
                question: question.number,
                choice: choice.id.clone(),
            }),
            said: question.you_answered(choice),
        }
    }

    fn without_question(&self, text: &str) -> Typed {
        if self.state == SessionState::NeedsYou {
            return Typed::Unclear(
                "The agent asked something further up, so your text was not sent. Show it with \
                 --all."
                    .into(),
            );
        }
        // Somebody else was faster, and this was meant as an answer.
        let is_number = text.trim().parse::<u64>().is_ok();
        if is_number && self.story.had_question() {
            return Typed::Unclear(format!(
                "No question is open any more, so nothing was sent. If this is a message, use \
                 \"{} say\".",
                self.line.invocation()
            ));
        }
        Typed::Message
    }
}

/// What the user means.
enum Typed {
    Message,
    Answer {
        request: Box<Request>,
        /// Repeats what was answered.
        said: String,
    },
    /// Nothing is sent, and the user is told why.
    Unclear(String),
}
