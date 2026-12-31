//! What the user types or pastes into a terminal.
//!
//! The line mode of a terminal keeps only a part of a long line (4095 bytes on
//! Linux, 1024 on a Mac) and drops the rest without a word. So we read without
//! it, and show and correct the text ourselves.
//!
//! The terminal is asked to mark what is pasted ("bracketed paste"). A marked
//! text can have any length and any pause in it, and only Enter sends it. Some
//! terminals mark nothing. There, lines that arrive together are one message.
//!
//! - [`Typing`] turns bytes into messages. It knows no terminal.
//! - [`Mode`] changes the terminal and puts it back at every end. Ctrl-C and
//!   Ctrl-Z stay signals, so they work at any time, also in a paste whose end
//!   never comes.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use nix::{
    errno::Errno,
    libc::O_NOCTTY,
    sys::{
        select::{FdSet, select},
        signal::{SigSet, Signal, raise},
        termios::{
            FlushArg, LocalFlags, SetArg, SpecialCharacterIndices, Termios, tcflush, tcgetattr,
            tcsetattr,
        },
        time::{TimeVal, TimeValLike},
    },
    unistd::{read, ttyname},
};
use tokio::sync::mpsc;

use crate::screen;

/// The daemon accepts at most this many bytes in one message.
const LONGEST_MESSAGE: usize = 1024 * 1024;

/// Milliseconds. So quickly nobody types something after Enter.
const TOGETHER: i64 = 10;
/// After the second line, a slow terminal gets more time.
const STILL_TOGETHER: i64 = 30;

const MARK_PASTES: &[u8] = b"\x1b[?2004h";
const MARK_NO_PASTES: &[u8] = b"\x1b[?2004l";
const PASTE_ENDS: &[u8] = b"\x1b[201~";

const ENTER: u8 = b'\n';
const ESCAPE: u8 = 0x1b;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Message(String),
    /// Nothing is sent, and the user is told why.
    NotSent(&'static str),
    Leave,
}

/// Where the next byte belongs.
#[derive(Debug, Default, PartialEq, Eq)]
enum Place {
    #[default]
    Typed,
    /// After Escape. Most keys without a letter send a sequence.
    Escape,
    Sequence(Vec<u8>),
    /// The number says how much of the end mark is already here.
    Paste(usize),
}

#[derive(Debug, Default)]
struct Typing {
    text: Vec<u8>,
    is_too_long: bool,
    place: Place,
    /// Enter was pressed. More text that arrives now belongs to it, in a
    /// terminal that marks no paste.
    is_entered: bool,
    /// So much of the text is on the screen.
    shown: usize,
}

impl Typing {
    /// `screen` gets what the user should see.
    fn take(&mut self, bytes: &[u8], screen: &mut String) -> Vec<Event> {
        let mut events = Vec::new();
        for &byte in bytes {
            self.take_byte(byte, screen, &mut events);
        }
        self.show(screen);
        events
    }

    fn take_byte(&mut self, byte: u8, screen: &mut String, events: &mut Vec<Event>) {
        match &mut self.place {
            Place::Paste(known) => {
                if byte == PASTE_ENDS[*known] {
                    *known += 1;
                    if *known == PASTE_ENDS.len() {
                        self.place = Place::Typed;
                    }
                    return;
                }
                // It only looked like the end. Escape is only its first sign.
                let known = std::mem::take(known);
                self.keep(&PASTE_ENDS[..known]);
                if byte == ESCAPE {
                    self.place = Place::Paste(1);
                } else {
                    self.keep(&[byte]);
                }
            }
            Place::Escape if byte == b'[' || byte == b'O' => {
                self.place = Place::Sequence(vec![byte]);
            }
            // With Alt, a letter has Escape in front.
            Place::Escape if (b' '..0x80).contains(&byte) => self.place = Place::Typed,
            Place::Sequence(sequence) if byte >= b' ' => {
                sequence.push(byte);
                if !(b'@'..=b'~').contains(&byte) {
                    // No real one is so long.
                    if sequence.len() > 32 {
                        self.place = Place::Typed;
                    }
                    return;
                }
                let begins_paste = sequence == b"[200~";
                self.place = Place::Typed;
                if begins_paste {
                    if self.is_entered {
                        events.push(self.message());
                    }
                    self.place = Place::Paste(0);
                }
            }
            Place::Typed | Place::Escape | Place::Sequence(_) => {
                self.place = Place::Typed;
                self.take_key(byte, screen, events);
            }
        }
    }

    fn take_key(&mut self, byte: u8, screen: &mut String, events: &mut Vec<Event>) {
        const BACKSPACE: u8 = 0x7f;
        const CTRL_D: u8 = 0x04;
        const CTRL_H: u8 = 0x08;
        const CTRL_U: u8 = 0x15;
        const CTRL_W: u8 = 0x17;
        match byte {
            ENTER => {
                self.keep(&[ENTER]);
                self.is_entered = true;
            }
            ESCAPE => self.place = Place::Escape,
            BACKSPACE | CTRL_H => {
                self.show(screen);
                self.remove_letter(screen);
            }
            CTRL_W => {
                self.show(screen);
                let is_space = |last: Option<char>| last.is_some_and(char::is_whitespace);
                while is_space(self.last_letter()) {
                    self.remove_letter(screen);
                }
                while self.last_letter().is_some() && !is_space(self.last_letter()) {
                    self.remove_letter(screen);
                }
            }
            CTRL_U => {
                self.show(screen);
                if !self.text.is_empty() {
                    screen.push_str(" ^U\n");
                }
                *self = Self::default();
            }
            CTRL_D if self.is_entered => events.extend([self.message(), Event::Leave]),
            CTRL_D if self.text.is_empty() => events.push(Event::Leave),
            b'\t' => self.keep(b"\t"),
            0..b' ' => {}
            letter => self.keep(&[letter]),
        }
    }

    fn keep(&mut self, bytes: &[u8]) {
        // The breaks at the end do not count.
        if self.text.len() + bytes.len() > LONGEST_MESSAGE + 2 {
            self.is_too_long = true;
        } else if !self.is_too_long {
            self.text.extend_from_slice(bytes);
        }
    }

    /// Nothing more arrives for now. `None` means that the user still types.
    fn pause(&mut self) -> Option<Event> {
        // The key Escape alone. The next letter does not belong to it.
        if self.place == Place::Escape {
            self.place = Place::Typed;
        }
        let is_whole = self.is_entered && self.place == Place::Typed;
        is_whole.then(|| self.message())
    }

    /// Does the text wait for a pause? Then it can still grow.
    fn waits(&self) -> bool {
        self.is_entered || self.place == Place::Escape
    }

    /// The text is over. The next one begins.
    fn message(&mut self) -> Event {
        let Self {
            mut text,
            is_too_long,
            ..
        } = std::mem::take(self);
        // That of Enter, and one at the end of a paste.
        for _ in 0..2 {
            text.pop_if(|last| *last == ENTER);
        }
        if is_too_long || text.len() > LONGEST_MESSAGE {
            return Event::NotSent(
                "The message is too long, so it was not sent. Put the text into a file of the \
                 project and name the file.",
            );
        }
        String::from_utf8(text).map_or(
            Event::NotSent(
                "The text has signs that are not UTF-8, so it was not sent. Set your terminal to \
                 UTF-8 and try again.",
            ),
            Event::Message,
        )
    }

    /// Puts on the screen what is new. A letter waits until it is whole.
    fn show(&mut self, screen: &mut String) {
        while self.shown < self.text.len() {
            let rest = &self.text[self.shown..];
            let (good, problem) = match str::from_utf8(rest) {
                Ok(_) => (rest.len(), None),
                Err(error) => (error.valid_up_to(), Some(error.error_len())),
            };
            let good_text = str::from_utf8(&rest[..good]).unwrap_or_default();
            screen.extend(good_text.chars().map(visible));
            self.shown += good;
            match problem {
                Some(Some(bad)) => {
                    screen.push('?');
                    self.shown += bad;
                }
                // The rest of the letter is still on its way.
                Some(None) => return,
                None => {}
            }
        }
    }

    fn last_letter(&self) -> Option<char> {
        let start = self.last_start()?;
        // A broken letter is shown like this too.
        let letter = str::from_utf8(&self.text[start..]).ok();
        Some(letter.and_then(|text| text.chars().next()).unwrap_or('?'))
    }

    /// Where the last letter begins.
    fn last_start(&self) -> Option<usize> {
        let last = self.text.len().checked_sub(1)?;
        let first = last.saturating_sub(3);
        let whole = (first..last).find(|start| {
            let letter = str::from_utf8(&self.text[*start..]);
            letter.is_ok_and(|letter| letter.chars().count() == 1)
        });
        Some(whole.unwrap_or(last))
    }

    /// Together with the accents that sit on it.
    fn remove_letter(&mut self, screen: &mut String) {
        while let (Some(letter), Some(start)) = (self.last_letter(), self.last_start()) {
            let was_shown = start < self.shown;
            self.text.truncate(start);
            self.shown = self.shown.min(start);
            if letter == '\n' {
                // The screen has no way back to the line before, so show it again.
                let line = self.text.iter().rposition(|byte| *byte == ENTER);
                self.shown = line.map_or(0, |end| end + 1);
                screen.push('\n');
                self.show(screen);
                return;
            }
            if is_mark(letter) {
                continue;
            }
            if was_shown {
                for _ in visible(letter).chars() {
                    screen.push_str("\u{8} \u{8}");
                }
            }
            return;
        }
    }
}

/// Takes no place of its own, such as an accent.
fn is_mark(letter: char) -> bool {
    !letter.is_control() && letter.escape_debug().count() > 1 && !r#"\'""#.contains(letter)
}

/// A pasted text must not control the terminal.
fn visible(letter: char) -> String {
    match letter {
        '\n' => "\n".into(),
        '\t' => "    ".into(),
        '\0'..='\x1f' => format!("^{}", char::from(letter as u8 + b'@')),
        letter if crate::clean::text(letter.encode_utf8(&mut [0; 4])).is_empty() => "?".into(),
        letter => letter.into(),
    }
}

/// A terminal whose mode was changed.
struct Changed {
    before: Termios,
    input: OwnedFd,
    /// The same terminal, for writing. The output of the program can be a file.
    output: Option<File>,
}

/// Only one terminal is ever used. It is kept here, so that every end of the
/// program can put it back.
static TERMINAL: Mutex<Option<Changed>> = Mutex::new(None);

fn terminal() -> MutexGuard<'static, Option<Changed>> {
    TERMINAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Puts the terminal back, if it was changed. Call it before the program ends in
/// a way that drops nothing.
pub fn put_back() {
    let _ = restore_terminal(true);
}

fn restore_terminal(after_input: bool) -> bool {
    if let Some(mut changed) = terminal().take() {
        if let Some(output) = &mut changed.output {
            let _ = output.write_all(MARK_NO_PASTES);
        }
        let mode = if changed.output.is_none() {
            if after_input {
                discard_paste(&changed);
            } else {
                // A signal can arrive while a line-mode read is still blocked.
                std::thread::sleep(Duration::from_millis(STILL_TOGETHER as u64));
                let _ = again(|| tcflush(&changed.input, FlushArg::TCIFLUSH));
            }
            SetArg::TCSAFLUSH
        } else {
            SetArg::TCSANOW
        };
        let _ = again(|| tcsetattr(&changed.input, mode, &changed.before));
        return true;
    }
    false
}

fn discard_paste(changed: &Changed) {
    // Let select see even a fragment without a newline. Keep echo off.
    let mut mode = changed.before.clone();
    mode.local_flags
        .remove(LocalFlags::ICANON | LocalFlags::ECHO);
    mode.control_chars[SpecialCharacterIndices::VMIN as usize] = 1;
    mode.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
    if again(|| tcsetattr(&changed.input, SetArg::TCSANOW, &mode)).is_err() {
        return;
    }
    let end = Instant::now() + Duration::from_secs(1);
    loop {
        let _ = again(|| tcflush(&changed.input, FlushArg::TCIFLUSH));
        let wait = end
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(100));
        if wait.is_zero() || !more_arrives(&changed.input, wait.as_millis() as i64) {
            break;
        }
    }
}

/// Puts the terminal back when it is dropped.
pub struct Mode(());

impl Drop for Mode {
    fn drop(&mut self) {
        put_back();
    }
}

impl Mode {
    /// Reads the terminal from now on. The end of the messages means that the
    /// user wants to leave.
    pub fn begin(sender: mpsc::Sender<String>, handle_interrupt: bool) -> std::io::Result<Self> {
        let mode = Self::set(false, handle_interrupt)?;
        std::thread::spawn(move || {
            if let Err(error) = read_terminal(&sender) {
                screen::error(&format!("The terminal could not be read: {error}"));
            }
        });
        Ok(mode)
    }
    /// Keep terminal line editing while hiding recovery words.
    pub fn hidden() -> std::io::Result<Self> {
        Self::set(true, false)
    }

    fn set(secret: bool, handle_interrupt: bool) -> std::io::Result<Self> {
        // Before any other thread begins, so that all of them have it. The
        // signals come to `watch_signals` then.
        let signals = SigSet::from_iter([
            Signal::SIGINT,
            Signal::SIGTERM,
            Signal::SIGHUP,
            Signal::SIGTSTP,
        ]);
        signals.thread_block()?;
        let mode = Self(());
        change(secret)?;
        std::thread::spawn(move || watch_signals(signals, secret, handle_interrupt));
        Ok(mode)
    }
}

fn change(secret: bool) -> std::io::Result<()> {
    let input = std::io::stdin().as_fd().try_clone_to_owned()?;
    let before = tcgetattr(&input)?;
    let mut mode = before.clone();
    mode.local_flags.remove(LocalFlags::ECHO);
    let mut output = if secret {
        None
    } else {
        mode.local_flags
            .remove(LocalFlags::ICANON | LocalFlags::IEXTEN);
        mode.control_chars[SpecialCharacterIndices::VMIN as usize] = 1;
        mode.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
        let named = ttyname(&input).map_err(std::io::Error::from);
        let named = named.and_then(|path| {
            let mut options = OpenOptions::new();
            options.write(true).custom_flags(O_NOCTTY).open(path)
        });
        // In some containers it has no name. Then the input can mostly write too.
        Some(match named {
            Ok(output) => output,
            Err(_) => File::from(input.try_clone()?),
        })
    };
    let mut terminal = terminal();
    again(|| tcsetattr(&input, SetArg::TCSANOW, &mode))?;
    if let Some(output) = &mut output {
        let _ = output.write_all(MARK_PASTES);
    }
    *terminal = Some(Changed {
        before,
        input,
        output,
    });
    Ok(())
}

/// Puts the terminal back, and then does what the signal does without us.
fn watch_signals(signals: SigSet, secret: bool, handle_interrupt: bool) {
    while let Ok(signal) = again(|| signals.wait()) {
        let changed = restore_terminal(false);
        // All of them, so that `kill` also ends a program that Ctrl-Z stopped.
        let _ = signals.thread_unblock();
        let _ = raise(signal);
        if handle_interrupt && signal == Signal::SIGINT {
            // The async command reports its delivery status and exits.
            return;
        }
        // Still here: the program was stopped with Ctrl-Z and goes on now, or
        // it was told to ignore this signal.
        let _ = signals.thread_block();
        if changed {
            if change(secret).is_err() {
                std::process::exit(1);
            }
            if secret && signal == Signal::SIGTSTP {
                screen::line("\nThe hidden input was cleared. Please enter it again.");
            }
        }
    }
}

fn read_terminal(sender: &mpsc::Sender<String>) -> nix::Result<()> {
    let input = std::io::stdin();
    let mut typing = Typing::default();
    let mut buffer = [0; 8192];
    loop {
        let length = again(|| read(&input, &mut buffer))?;
        if length == 0 {
            return Ok(());
        }
        let mut screen = String::new();
        let mut events = typing.take(&buffer[..length], &mut screen);
        show(&screen);
        let patience = if typing.text.iter().filter(|byte| **byte == ENTER).count() > 1 {
            STILL_TOGETHER
        } else {
            TOGETHER
        };
        if typing.waits() && !more_arrives(&input, patience) {
            events.extend(typing.pause());
        }
        for event in events {
            match event {
                Event::Message(text) => {
                    if sender.blocking_send(text).is_err() {
                        return Ok(());
                    }
                }
                Event::NotSent(why) => screen::error(why),
                Event::Leave => return Ok(()),
            }
        }
    }
}

fn show(text: &str) {
    if let Some(output) = terminal()
        .as_mut()
        .and_then(|changed| changed.output.as_mut())
    {
        let _ = output.write_all(text.as_bytes());
    }
}

/// Not `poll`: on a Mac it does not know `/dev/tty`. Every strange answer means
/// that nothing arrives.
fn more_arrives(input: impl AsFd, milliseconds: i64) -> bool {
    let input = input.as_fd();
    let found = again(|| {
        let mut set = FdSet::new();
        set.insert(input);
        let mut time = TimeVal::milliseconds(milliseconds);
        select(None, &mut set, None, None, &mut time).map(|_| set.contains(input))
    });
    found == Ok(true)
}

fn again<T>(mut work: impl FnMut() -> nix::Result<T>) -> nix::Result<T> {
    loop {
        match work() {
            Err(Errno::EINTR) => {}
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What comes out when everything arrives at once, and then nothing more.
    fn typed(bytes: &[u8]) -> (Vec<Event>, String) {
        let (mut typing, mut screen) = (Typing::default(), String::new());
        let mut events = typing.take(bytes, &mut screen);
        events.extend(typing.pause());
        (events, screen)
    }

    /// The same, one byte at a time and with a pause after each.
    fn slowly(bytes: &[u8]) -> (Vec<Event>, String) {
        let (mut typing, mut screen) = (Typing::default(), String::new());
        let mut events = Vec::new();
        for byte in bytes {
            events.extend(typing.take(&[*byte], &mut screen));
            // A sequence of a key is never cut for so long.
            if typing.place != Place::Escape {
                events.extend(typing.pause());
            }
        }
        (events, screen)
    }

    fn message(text: &str) -> Vec<Event> {
        vec![Event::Message(text.into())]
    }

    #[test]
    fn a_marked_paste_waits_for_enter() {
        let paste = "\x1b[200~one\nəki\n\nthree\n\x1b[201~".as_bytes();
        for read in [typed, slowly] {
            assert_eq!(read(paste).0, []);
            let all = [b"say: ", paste, b"!\n"].concat();
            assert_eq!(read(&all).0, message("say: one\nəki\n\nthree\n!"));
            // The break at the end of the paste is left out.
            let all = [paste, b"\n"].concat();
            assert_eq!(read(&all).0, message("one\nəki\n\nthree"));
        }
    }

    #[test]
    fn a_paste_can_be_cut_at_every_place() {
        let all = "a\x1b[200~b\n\x1b[20ə\x1b\x1b[201~\n".as_bytes();
        for cut in 0..=all.len() {
            let (mut typing, mut screen) = (Typing::default(), String::new());
            let mut events = typing.take(&all[..cut], &mut screen);
            events.extend(typing.take(&all[cut..], &mut screen));
            events.extend(typing.pause());
            assert_eq!(events, message("ab\n\u{1b}[20ə\u{1b}"), "{cut}");
            assert_eq!(screen, "ab\n^[[20ə^[\n", "{cut}");
        }
    }

    #[test]
    fn without_marks_only_a_pause_ends_the_text() {
        let text = b"one\ntwo\nthree";
        assert_eq!(typed(text).0, message("one\ntwo\nthree"));
        assert_eq!(typed(b"one\ntwo\n").0, message("one\ntwo"));
        let events = slowly(b"one\ntwo\n").0;
        assert_eq!(events, [message("one"), message("two")].concat());
        // Enter for the first text, and then a paste.
        let events = typed(b"one\n\x1b[200~two\x1b[201~\n").0;
        assert_eq!(events, [message("one"), message("two")].concat());
    }

    #[test]
    fn a_text_can_be_corrected() {
        for (keys, text) in [
            ("abc\x7f\x08d\n", "ad"),
            ("aə\x7f\n", "a"),
            ("ae\u{301}\x7f\n", "a"),
            ("👍\x7fa\n", "a"),
            ("\x7f\x7fa\n", "a"),
            ("one two  \x17three\n", "one three"),
            ("wrong\x15right\n", "right"),
            ("\x1b[200~a\nb\x1b[201~\x7f\x7fc\n", "ac"),
        ] {
            for read in [typed, slowly] {
                assert_eq!(read(keys.as_bytes()).0, message(text), "{keys:?}");
            }
        }
        assert_eq!(typed(b"ab\x7f").1, "ab\u{8} \u{8}");
    }

    #[test]
    fn other_keys_are_not_in_the_text() {
        let keys = b"a\x1b[A\x1b[1;5C\x1bOP\x1bx\x01\x0bb\0\n";
        for read in [typed, slowly] {
            let (events, screen) = read(keys);
            assert_eq!((events, screen.as_str()), (message("ab"), "ab\n"));
        }
        // The key Escape alone, and then a letter.
        let (mut typing, mut screen) = (Typing::default(), String::new());
        typing.take(b"\x1b", &mut screen);
        assert_eq!(typing.pause(), None);
        assert_eq!(typing.take(b"a\n", &mut screen), []);
        assert_eq!(typing.pause(), message("a").pop());
    }

    #[test]
    fn ctrl_d_leaves_only_from_an_empty_line() {
        assert_eq!(typed(b"\x04").0, [Event::Leave]);
        assert_eq!(typed(b"a\x04\n").0, message("a"));
        assert_eq!(typed(b"a\n\x04").0[1], Event::Leave);
        assert_eq!(slowly(b"a\n\x04").0[1], Event::Leave);
    }

    #[test]
    fn a_text_that_cannot_be_sent_is_refused_and_not_cut() {
        let longest = "ə".repeat(LONGEST_MESSAGE / 2);
        let paste = |text: &str| typed(format!("\x1b[200~{text}\n\x1b[201~\n").as_bytes()).0;
        assert_eq!(paste(&longest), message(&longest));
        for more in ["x", "xyz", &longest] {
            let events = paste(&(longest.clone() + more));
            assert!(
                matches!(events[..], [Event::NotSent(_)]),
                "{}",
                events.len()
            );
        }
        let (events, screen) = typed(b"a\xffb\n");
        assert!(matches!(events[..], [Event::NotSent(_)]), "{events:?}");
        assert_eq!(screen, "a?b\n");
        // The next one is good again.
        assert_eq!(slowly(b"\xff\nab\n").0[1..], message("ab"));
    }

    #[test]
    fn a_paste_does_not_control_the_terminal() {
        let (_, screen) = typed("\x1b[200~\x1b[2J\x07\r\u{9b}5n\u{202e}\ta\x1b[201~".as_bytes());
        assert_eq!(screen, "^[[2J^G^M?5n?    a");
    }
}
