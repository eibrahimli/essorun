//! `essorun open`: shows a session, follows it, and sends what the user types.

use std::{
    io::{BufRead, IsTerminal},
    os::fd::AsFd,
    sync::{Arc, Mutex},
    time::Duration,
};

use essorun_core::{
    api::{Problem, Reply, Request, SessionInfo, SessionState},
    id::Id,
};
use nix::{
    errno::Errno,
    libc::_POSIX_VDISABLE,
    poll::{PollFd, PollFlags, poll},
    sys::termios::{LocalFlags, SetArg, SpecialCharacterIndices, tcgetattr, tcsetattr},
    unistd::read,
};
use tokio::sync::mpsc;

use crate::{
    line::{Line, Result, Trouble},
    screen, story,
    story::Story,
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
        story: Story::new(session, options.full),
        is_terminal,
        newest,
        shown: after,
        state: SessionState::Ready,
        leave_after: None,
        json: options.json,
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
            // What is typed can be an answer. So first everything is shown that
            // was there when the user began.
            text = typed.messages.recv(), if input_is_open && view.shown >= view.newest => match text {
                Some(text) => {
                    if !view.typed(&text).await? {
                        return Ok(());
                    }
                }
                // Ctrl-D closes the view at once.
                None if is_terminal => return Ok(()),
                None => {
                    input_is_open = false;
                    view.leave_after = Some(look(line, session).await?.newest);
                }
            }
        }
        if view.is_over() {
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

struct Input {
    messages: mpsc::Receiver<String>,
    terminal_mode: Arc<Mutex<()>>,
}

impl Drop for Input {
    fn drop(&mut self) {
        self.messages.close();
        // The reader can be blocked in a normal read. Only wait if it is
        // changing the terminal mode, so it can put the old mode back.
        drop(self.terminal_mode.lock());
    }
}

/// Reading from a terminal cannot be stopped, so it has a thread of its own.
fn read_input() -> Input {
    let (sender, messages) = mpsc::channel(1);
    let terminal_mode = Arc::new(Mutex::new(()));
    let mode = terminal_mode.clone();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        if stdin.is_terminal() {
            if let Err(error) = read_terminal(stdin, &sender, &mode) {
                screen::error(&format!("The terminal could not be read: {error}"));
            }
        } else {
            send_lines(stdin.lock(), &sender);
        }
    });
    Input {
        messages,
        terminal_mode,
    }
}

/// The daemon accepts at most this many bytes in one message.
const LONGEST_MESSAGE: usize = 1024 * 1024;

fn read_terminal(
    terminal: impl AsFd,
    sender: &mpsc::Sender<String>,
    mode: &Mutex<()>,
) -> nix::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        // A canonical read returns at most one line. There is no reader
        // buffering input that the short look below needs to see.
        let length = retry_interrupted(|| read(&terminal, &mut buffer))?;
        if length == 0 || sender.is_closed() {
            return Ok(());
        }
        let mut text = buffer[..length].to_vec();
        let ended = if text.ends_with(b"\n") {
            let _changing = mode.lock().map_err(|_| Errno::EIO)?;
            if sender.is_closed() {
                return Ok(());
            }
            read_paste(&terminal, sender, &mut text, &mut buffer)?
        } else {
            false
        };
        if text.pop_if(|last| *last == b'\n').is_some() {
            text.pop_if(|last| *last == b'\r');
        }
        if text.len() > LONGEST_MESSAGE {
            screen::error(
                "The message is too long. Put the text into a file of the project and name the file.",
            );
        } else {
            let Ok(text) = String::from_utf8(text) else {
                return Ok(());
            };
            if sender.blocking_send(text).is_err() {
                return Ok(());
            }
        }
        if ended {
            return Ok(());
        }
    }
}

fn read_paste(
    terminal: impl AsFd,
    sender: &mpsc::Sender<String>,
    text: &mut Vec<u8>,
    buffer: &mut [u8],
) -> nix::Result<bool> {
    use SpecialCharacterIndices::{VEOF, VMIN, VTIME};

    let saved = tcgetattr(&terminal)?;
    let end_of_input = saved.control_chars[VEOF as usize];
    let mut look = saved.clone();
    look.local_flags.remove(LocalFlags::ICANON);
    look.control_chars[VMIN as usize] = 1;
    look.control_chars[VTIME as usize] = 0;
    let result = retry_interrupted(|| tcsetattr(&terminal, SetArg::TCSANOW, &look))
        .and_then(|()| collect_paste(&terminal, sender, end_of_input, text, buffer));
    // Restore the mode even when polling or reading failed.
    retry_interrupted(|| tcsetattr(&terminal, SetArg::TCSANOW, &saved))?;
    result
}

fn collect_paste(
    terminal: impl AsFd,
    sender: &mpsc::Sender<String>,
    end_of_input: u8,
    text: &mut Vec<u8>,
    buffer: &mut [u8],
) -> nix::Result<bool> {
    let mut events = [PollFd::new(terminal.as_fd(), PollFlags::POLLIN)];
    let mut quiet = 10u16;
    while !sender.is_closed() && retry_interrupted(|| poll(&mut events, quiet))? > 0 {
        let length = retry_interrupted(|| read(&terminal, buffer))?;
        let piece = &buffer[..length];
        // In this mode Ctrl-D is a byte. Linux also exposes the EOF marker
        // if Ctrl-D reached the line editor before ICANON was turned off.
        let eof = piece.iter().position(|&byte| {
            end_of_input != _POSIX_VDISABLE && (byte == end_of_input || byte == _POSIX_VDISABLE)
        });
        let piece = &piece[..eof.unwrap_or(length)];
        // Keep enough to tell that a message is too long even after removing
        // a final CRLF. Read the rest of the paste without keeping it.
        let room = LONGEST_MESSAGE + 3 - text.len();
        text.extend_from_slice(&piece[..piece.len().min(room)]);
        if length == 0 || eof.is_some() {
            return Ok(true);
        }
        quiet = 30;
    }
    Ok(false)
}

fn retry_interrupted<T>(mut work: impl FnMut() -> nix::Result<T>) -> nix::Result<T> {
    loop {
        match work() {
            Err(Errno::EINTR) => continue,
            result => return result,
        }
    }
}

fn send_lines(input: impl BufRead, sender: &mpsc::Sender<String>) {
    for text in input.lines() {
        let Ok(text) = text else { break };
        if sender.blocking_send(text).is_err() {
            break;
        }
    }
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
        let mut done = None;
        let request = match text.trim() {
            "" => return Ok(true),
            "/leave" => return Ok(false),
            "/help" => {
                self.tell(HELP);
                return Ok(true);
            }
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
            Err(Trouble::Problem(Problem::Busy)) => {
                self.tell(
                    "The agent still works, so your text was not sent. Wait, or stop the agent \
                     with /cancel.",
                );
                Ok(true)
            }
            Err(Trouble::Problem(problem)) => {
                self.tell(&crate::sentence(&problem.to_string()));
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
            return Typed::Unclear(
                "No question is open any more, so nothing was sent. If this is a message, use \
                 \"essorun say\"."
                    .into(),
            );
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

#[cfg(test)]
mod tests {
    use super::*;
    use nix::pty::openpty;
    use std::{fs::File, io::Write};

    async fn received(receiver: &mut mpsc::Receiver<String>) -> Option<String> {
        tokio::time::timeout(Duration::from_secs(3), receiver.recv())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn terminal_input_groups_pasted_lines_and_restores_canonical_mode() {
        let long = (0..200).map(|_| "say").collect::<Vec<_>>().join("\n");
        for (text, end) in [
            ("say one\nsay two\nsay three", "\n"),
            ("say one\nsay two\nsay three", ""),
            (long.as_str(), "\n"),
            ("say done", "\n\x04"),
        ] {
            let pty = openpty(None, None).unwrap();
            let mut master = File::from(pty.master);
            let slave = File::from(pty.slave);
            let mut settings = tcgetattr(&slave).unwrap();
            settings
                .local_flags
                .insert(LocalFlags::ICANON | LocalFlags::ECHO);
            settings.control_chars[SpecialCharacterIndices::VEOF as usize] = 4;
            tcsetattr(&slave, SetArg::TCSANOW, &settings).unwrap();
            master.write_all(format!("{text}{end}").as_bytes()).unwrap();
            let (sender, mut receiver) = mpsc::channel(1);
            let input = slave.try_clone().unwrap();
            let reading =
                std::thread::spawn(move || read_terminal(input, &sender, &Mutex::new(())));
            assert_eq!(received(&mut receiver).await.as_deref(), Some(text));
            let after = tcgetattr(&slave).unwrap();
            // The Mac itself notes here that it reads waiting text again.
            let flags = after.local_flags.difference(LocalFlags::PENDIN);
            assert_eq!(flags, settings.local_flags);
            assert_eq!(after.control_chars, settings.control_chars);
            assert_eq!(after.input_flags, settings.input_flags);
            if !end.ends_with('\x04') {
                for line in ["1", "later"] {
                    writeln!(master, "{line}").unwrap();
                    assert_eq!(received(&mut receiver).await.as_deref(), Some(line));
                }
                master.write_all(b"\x04").unwrap();
            }
            assert_eq!(received(&mut receiver).await, None);
            reading.join().unwrap().unwrap();
        }
    }
}
