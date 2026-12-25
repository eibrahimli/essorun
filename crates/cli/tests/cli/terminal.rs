//! Text from an agent, from a project or from an error must never control the
//! terminal.

use std::{
    fs::File,
    io::{Read, Write},
    os::unix::process::{CommandExt, ExitStatusExt},
    process::{Child, Command, ExitStatus},
    sync::{Arc, Mutex},
    time::Duration,
};

use nix::{
    sys::{
        signal::{Signal, kill},
        termios::{LocalFlags, SetArg, Termios, tcgetattr, tcsetattr},
    },
    unistd::Pid,
};

use crate::machine::{Machine, eventually};

/// Clears the screen, sets the title, moves the cursor, rings, changes colours,
/// and turns the direction of the text around.
const BAD: &str =
    "\u{1b}[2J\u{1b}]0;owned\u{7}\u{1b}[31mred\u{1b}[0m\u{9b}5n\u{8}\u{7f}\u{202e}evil";

#[track_caller]
fn assert_clean(what: &str, text: &str) {
    let bad = text.chars().find(|&letter| {
        letter.is_control() && letter != '\n' && letter != '\t'
            || ('\u{202a}'..='\u{202e}').contains(&letter)
            || ('\u{2066}'..='\u{2069}').contains(&letter)
    });
    assert_eq!(bad, None, "{what}: {text:?}");
}

#[test]
fn no_command_shows_control_signs() {
    let machine = Machine::running();
    let message = format!(
        "say {BAD}\nthink {BAD}\nnotice {BAD}\nrun printf '{BAD}'\nwrite a.txt {BAD}\n\
         read a.txt\nask {BAD}"
    );
    let session = machine.session(&message);
    let session = session.as_str();
    let open = machine.settled(session);
    assert_clean("open", &open);
    assert!(open.contains("evil"), "the text itself is shown: {open}");
    let question = open.split("? Question ").nth(1).unwrap();
    let question = question.split('.').next().unwrap().to_owned();
    let setting = format!("model={BAD}");
    let commands: &[&[&str]] = &[
        &["open", session, "--all", "--full"],
        &["list"],
        &["where", session],
        &["where", BAD],
        &["answer", session, "1", BAD],
        &["answer", session, &question, BAD],
        &["continue", session],
        &["say", session, BAD],
        &["open", BAD],
        &["start", "--project", BAD, "--agent", "codex", "x"],
        &["start", "--project", "my-app", "--agent", BAD, "x"],
        &["project", "add", "my-app", "--name", BAD],
        &["project", "add", BAD],
        &["project", "remove", BAD],
        &["delete", session],
        &["answer", session, &question, "2"],
        &["set", session, BAD],
        &["set", session, &setting],
        &[BAD],
        &["status"],
        &["agents"],
        &["project", "list"],
    ];
    for command in commands {
        for json in [false, true] {
            let mut args = command.to_vec();
            if json {
                args.insert(0, "--json");
            }
            let said = machine.essorun(&args);
            let what = format!("{args:?}");
            assert_clean(&what, &said.out);
            assert_clean(&what, &said.error);
        }
    }
}

/// An agent that fails can also put text into the reason.
#[test]
fn the_reason_of_a_failure_is_clean() {
    let machine = Machine::running();
    let session = machine.session(&format!("fail {BAD}"));
    let open = machine.settled(&session);
    assert!(open.contains("[failed]"), "{open}");
    assert_clean("open", &open);
}

/// `essorun list | head -1` must not end with a fault.
#[test]
fn a_reader_that_goes_away_is_no_problem() {
    let machine = Machine::running();
    machine.session("say hi");
    let mut command = machine.command(&["list"]);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = command
        .stdout(writer)
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
}

/// A terminal with the view of a session in it.
struct Terminal {
    master: File,
    slave: File,
    view: Child,
    before: Termios,
    /// Everything that it showed.
    shown: Arc<Mutex<Vec<u8>>>,
}

impl Terminal {
    fn open(machine: &Machine, session: &str) -> Self {
        Self::with(|slave| {
            let mut view = machine.command(&["open", session]);
            // Linux does not stop a group whose parents all belong to other
            // sessions, as on GitHub. In a group of its own, we are the parent.
            view.process_group(0);
            view.stdin(slave.try_clone().unwrap());
            view
        })
    }

    /// The input is `/dev/tty`, which is another file than the terminal itself.
    fn open_by_name(machine: &Machine, session: &str) -> Self {
        Self::with(|slave| {
            let inner = r#"exec "$0" open "$1" < /dev/tty"#;
            let tool = machine.command(&[]);
            let mut view = if cfg!(target_os = "macos") {
                let mut script = Command::new("/usr/bin/script");
                script.args(["-q", "/dev/null"]);
                script
            } else {
                let mut session = Command::new("setsid");
                session.arg("--ctty");
                session
            };
            view.args(["/bin/sh", "-c", inner])
                .arg(tool.get_program())
                .arg(session)
                .env_remove("ESSORUN_FOLDER")
                .env("HOME", machine.home())
                .stdin(slave.try_clone().unwrap());
            view
        })
    }

    fn with(view: impl FnOnce(&File) -> Command) -> Self {
        let pty = nix::pty::openpty(None, None).unwrap();
        let (master, slave) = (File::from(pty.master), File::from(pty.slave));
        let mut before = tcgetattr(&slave).unwrap();
        before
            .local_flags
            .insert(LocalFlags::ICANON | LocalFlags::ECHO | LocalFlags::ISIG);
        tcsetattr(&slave, SetArg::TCSANOW, &before).unwrap();
        let before = tcgetattr(&slave).unwrap();
        let view = view(&slave)
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap())
            .spawn()
            .unwrap();
        // It stands still when nobody reads what it shows.
        let shown = Arc::new(Mutex::new(Vec::new()));
        let (mut reader, all) = (master.try_clone().unwrap(), shown.clone());
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(length @ 1..) = reader.read(&mut buffer) {
                all.lock().unwrap().extend_from_slice(&buffer[..length]);
            }
        });
        let terminal = Self {
            master,
            slave,
            view,
            before,
            shown,
        };
        eventually("the terminal marks pastes", || {
            terminal.shows("\x1b[?2004h")
        });
        terminal
    }

    fn shows(&self, text: &str) -> Option<()> {
        let shown = self.shown.lock().unwrap();
        String::from_utf8_lossy(&shown).contains(text).then_some(())
    }

    /// In small parts, because a terminal takes no large ones.
    fn type_text(&mut self, text: &str) {
        for part in text.as_bytes().chunks(500) {
            self.master.write_all(part).unwrap();
        }
    }

    fn pid(&self) -> Pid {
        Pid::from_raw(self.view.id().cast_signed())
    }

    fn is_stopped(&self) -> bool {
        let id = self.view.id().to_string();
        let state = Command::new("ps").args(["-o", "stat=", "-p", &id]).output();
        state.unwrap().stdout.starts_with(b"T")
    }

    fn ends(&mut self) -> ExitStatus {
        eventually("the view ends", || self.view.try_wait().unwrap())
    }

    #[track_caller]
    fn is_as_before(&self) {
        let after = tcgetattr(&self.slave).unwrap();
        // The Mac itself notes here that it reads waiting text again.
        let flags = |one: &Termios| one.local_flags.difference(LocalFlags::PENDIN);
        assert_eq!(flags(&after), flags(&self.before));
        assert_eq!(after.input_flags, self.before.input_flags);
        assert_eq!(after.output_flags, self.before.output_flags);
        assert_eq!(after.control_chars, self.before.control_chars);
        eventually("pastes are not marked any more", || {
            self.shows("\x1b[?2004l")
        });
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.view.kill();
        let _ = self.view.wait();
    }
}

fn ready() -> (Machine, String) {
    let machine = Machine::running();
    let session = machine.session("say ready");
    machine.settled(&session);
    (machine, session)
}

/// Waits until so many messages reached the agent, and returns the last one.
fn arrived(machine: &Machine, session: &str, count: usize) -> String {
    let last = eventually("the agent gets the message", || {
        let messages = machine.messages();
        (messages.len() == count).then(|| messages[count - 1].clone())
    });
    machine.settled(session);
    // Nothing comes after it.
    assert_eq!(machine.messages().len(), count);
    last
}

/// The line mode of a terminal would keep only a part of these.
fn long_texts() -> [String; 4] {
    let lines = vec!["say"; 200].join("\n");
    [
        format!("say a\nsay {}\nsay do not push", "b".repeat(5000)),
        format!(
            "say {}\nsay {}\nsay end",
            "ə".repeat(3000),
            "ə".repeat(3000)
        ),
        format!("say {}", "c".repeat(5000)),
        lines,
    ]
}

#[test]
fn a_long_paste_arrives_whole_as_one_message() {
    let (machine, session) = ready();
    let mut terminal = Terminal::open(&machine, &session);
    for (index, text) in long_texts().into_iter().enumerate() {
        // A slow connection makes a pause in the middle.
        let middle = text.char_indices().nth(text.chars().count() / 2).unwrap().0;
        terminal.type_text(&format!("\x1b[200~{}", &text[..middle]));
        std::thread::sleep(Duration::from_millis(200));
        terminal.type_text(&format!("{}\n\x1b[201~", &text[middle..]));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(machine.messages().len(), index + 1, "it waits for Enter");
        terminal.type_text("\n");
        let message = arrived(&machine, &session, index + 2);
        assert!(
            message == text.replace('\n', " | "),
            "{index}: {}",
            message.len()
        );
    }
}

/// Some terminals cannot mark a paste.
#[test]
fn a_long_paste_without_marks_arrives_whole_too() {
    let (machine, session) = ready();
    let mut terminal = Terminal::open(&machine, &session);
    for (index, text) in long_texts().into_iter().enumerate() {
        // The last line can be without a break, but one line alone cannot.
        let end = if index == 0 { "" } else { "\n" };
        terminal.type_text(&format!("{text}{end}"));
        let message = arrived(&machine, &session, index + 2);
        assert!(
            message == text.replace('\n', " | "),
            "{index}: {}",
            message.len()
        );
    }
}

#[test]
fn typed_lines_are_messages_of_their_own() {
    let (machine, session) = ready();
    let mut terminal = Terminal::open(&machine, &session);
    terminal.type_text("say first\n");
    assert_eq!(arrived(&machine, &session, 2), "say first");
    terminal.type_text("ask delete it\n");
    eventually("the question", || {
        terminal
            .shows("delete it?")
            .or_else(|| terminal.shows("The agent asks"))
    });
    // A new question does not take an answer at once.
    std::thread::sleep(Duration::from_millis(1000));
    terminal.type_text("2\n");
    eventually("the answer", || terminal.shows("refused"));
    terminal.type_text("say wrong\x7f\x7f\x7f\x7f\x7fright\n");
    assert_eq!(arrived(&machine, &session, 4), "say right");
}

/// A Mac needs another way to wait for this file.
#[test]
fn the_input_can_be_dev_tty() {
    let (machine, session) = ready();
    let mut terminal = Terminal::open_by_name(&machine, &session);
    terminal.type_text("say one\n");
    assert_eq!(arrived(&machine, &session, 2), "say one");
    terminal.type_text("say two\nsay three\n");
    assert_eq!(arrived(&machine, &session, 3), "say two | say three");
    terminal.type_text("/leave\n");
    assert!(terminal.ends().success());
    terminal.is_as_before();

    // Only here the terminal belongs to the program, and makes signals of keys.
    let mut terminal = Terminal::open_by_name(&machine, &session);
    terminal.type_text("\x1b[200~half\x03");
    let status = terminal.ends();
    // On a Mac, `script` is in between.
    if cfg!(target_os = "linux") {
        assert_eq!(status.signal(), Some(Signal::SIGINT as i32));
    }
    terminal.is_as_before();
}

#[test]
fn every_end_puts_the_terminal_back() {
    let (mut machine, session) = ready();
    for (keys, signal) in [
        ("/leave\n", None),
        ("\x04", None),
        ("half a text", Some(Signal::SIGINT)),
        // In a paste whose end never came.
        ("\x1b[200~half", Some(Signal::SIGTERM)),
        ("", Some(Signal::SIGHUP)),
    ] {
        let mut terminal = Terminal::open(&machine, &session);
        let flags = tcgetattr(&terminal.slave).unwrap().local_flags;
        assert!(!flags.intersects(LocalFlags::ICANON | LocalFlags::ECHO));
        terminal.type_text(keys);
        if let Some(signal) = signal {
            let text = keys.trim_start_matches("\x1b[200~");
            eventually("what was typed", || terminal.shows(text));
            kill(terminal.pid(), signal).unwrap();
        }
        let status = terminal.ends();
        assert_eq!(
            status.signal(),
            signal.map(|signal| signal as i32),
            "{keys:?}"
        );
        assert!(signal.is_some() || status.success());
        terminal.is_as_before();
    }

    let mut terminal = Terminal::open(&machine, &session);
    machine.stop();
    assert!(!terminal.ends().success());
    terminal.is_as_before();
}

#[test]
fn a_stopped_view_goes_on_with_the_same_text() {
    let (machine, session) = ready();
    let mut terminal = Terminal::open(&machine, &session);
    terminal.type_text("say on");
    eventually("what was typed", || terminal.shows("say on"));
    kill(terminal.pid(), Signal::SIGTSTP).unwrap();
    let is_back = |terminal: &Terminal| {
        let flags = tcgetattr(&terminal.slave).unwrap().local_flags;
        flags.contains(LocalFlags::ICANON)
    };
    eventually("the terminal is back", || is_back(&terminal).then_some(()));
    eventually("the view stands still", || {
        terminal.is_stopped().then_some(())
    });
    terminal.is_as_before();
    kill(terminal.pid(), Signal::SIGCONT).unwrap();
    eventually("it goes on", || (!is_back(&terminal)).then_some(()));
    terminal.type_text("e\n");
    assert_eq!(arrived(&machine, &session, 2), "say one");
}
