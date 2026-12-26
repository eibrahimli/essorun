//! Owns the pseudo terminal and keeps process work off the window thread.

use super::{
    Start,
    palette::{self, Palette},
};
use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::Dimensions,
    sync::FairMutex,
    term::{Config, Osc52, Term},
    tty,
};
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use std::{
    env,
    ffi::OsString,
    fs::File,
    io,
    io::{ErrorKind, Read},
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc as thread_channel,
    },
    thread,
    time::{Duration, Instant},
};

pub(super) const CELL_WIDTH_POINTS: f32 = 7.2;
pub(super) const ROW_HEIGHT_POINTS: u16 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Size {
    pub columns: u16,
    pub lines: u16,
}

impl Size {
    pub fn window(self) -> WindowSize {
        WindowSize {
            num_lines: self.lines,
            num_cols: self.columns,
            cell_width: CELL_WIDTH_POINTS.round() as u16,
            cell_height: ROW_HEIGHT_POINTS,
        }
    }
}

impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.columns.into()
    }

    fn screen_lines(&self) -> usize {
        self.lines.into()
    }

    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
}

pub(super) enum Notice {
    Terminal(Event),
    Started,
    Failed,
    Stopped,
}

#[derive(Clone)]
pub(super) struct Listener {
    notices: UnboundedSender<Notice>,
    output: Arc<Output>,
}

#[derive(Default)]
struct Output {
    queued: AtomicBool,
    latest: Mutex<Option<Instant>>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup => {
                *self.output.latest.lock().unwrap() = Some(Instant::now());
                if self.output.queued.swap(true, Ordering::AcqRel) {
                    return;
                }
            }
            Event::ChildExit(_)
            | Event::ColorRequest(..)
            | Event::TextAreaSizeRequest(_)
            | Event::PtyWrite(_) => {}
            _ => return,
        }
        let _ = self.notices.unbounded_send(Notice::Terminal(event));
    }
}

enum Connection {
    Starting { size: Size, input: Vec<Vec<u8>> },
    Open(EventLoopSender),
    Closed,
}

pub(super) type Grid = Arc<FairMutex<Term<Listener>>>;

pub(super) struct Session {
    pub grid: Grid,
    output: Arc<Output>,
    connection: Arc<Mutex<Connection>>,
}

impl Session {
    pub fn open(start: Start, size: Size) -> (Self, UnboundedReceiver<Notice>) {
        let (notices, receive) = mpsc::unbounded();
        let output = Arc::new(Output::default());
        let listener = Listener {
            notices: notices.clone(),
            output: output.clone(),
        };
        let config = Config {
            kitty_keyboard: true,
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        let grid = Arc::new(FairMutex::new(Term::new(config, &size, listener.clone())));
        let connection = Arc::new(Mutex::new(Connection::Starting {
            size,
            input: Vec::new(),
        }));
        let session = Self {
            grid: grid.clone(),
            output,
            connection: connection.clone(),
        };
        if thread::Builder::new()
            .name("terminal supervisor".into())
            .spawn(move || {
                let notice = match run(start, grid, listener, &connection) {
                    Ok(()) => Notice::Stopped,
                    Err(_) => Notice::Failed,
                };
                *connection.lock().unwrap() = Connection::Closed;
                let _ = notices.unbounded_send(notice);
            })
            .is_err()
        {
            // The receiver closes and the view shows the startup error.
            *session.connection.lock().unwrap() = Connection::Closed;
        }
        (session, receive)
    }

    pub fn read_wakeup(&self) {
        self.output.queued.store(false, Ordering::Release);
    }

    pub fn last_output(&self) -> Option<Instant> {
        *self.output.latest.lock().unwrap()
    }

    pub fn write(&self, bytes: Vec<u8>) -> bool {
        let mut connection = self.connection.lock().unwrap();
        match &mut *connection {
            Connection::Open(sender) => sender.send(Msg::Input(bytes.into())).is_ok(),
            Connection::Starting { input, .. } => {
                input.push(bytes);
                true
            }
            Connection::Closed => false,
        }
    }

    pub fn answer(&self, event: Event, size: Size, palette: &Palette) {
        let reply = match event {
            Event::PtyWrite(text) => text,
            Event::ColorRequest(index, reply) => {
                // The event only gives the index. Read the parser's latest colour.
                let colour = palette.resolve(index, self.grid.lock().colors());
                reply(palette::as_rgb(colour))
            }
            Event::TextAreaSizeRequest(_) => {
                // The PTY's integer cell width rounds down. CSI 14 t asks for the whole area.
                let width = (CELL_WIDTH_POINTS * f32::from(size.columns)).round() as u32;
                let height = u32::from(ROW_HEIGHT_POINTS) * u32::from(size.lines);
                format!("\x1b[4;{height};{width}t")
            }
            _ => return,
        };
        self.write(reply.into_bytes());
    }

    pub fn resize(&self, size: Size) {
        let mut connection = self.connection.lock().unwrap();
        match &mut *connection {
            Connection::Starting { size: pending, .. } => *pending = size,
            Connection::Open(sender) => {
                let _ = sender.send(Msg::Resize(size.window()));
            }
            Connection::Closed => {}
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let previous = std::mem::replace(&mut *self.connection.lock().unwrap(), Connection::Closed);
        if let Connection::Open(sender) = previous {
            let _ = sender.send(Msg::Shutdown);
        }
    }
}

fn run(
    start: Start,
    grid: Grid,
    listener: Listener,
    connection: &Mutex<Connection>,
) -> io::Result<()> {
    let size = match *connection.lock().unwrap() {
        Connection::Starting { size, .. } => size,
        _ => return Ok(()),
    };
    let pty = tty::new(&options(start)?, size.window(), 0)?;
    let reader = pty.file().try_clone()?;
    let pid = pty.child().id();
    let event_loop = EventLoop::new(grid, listener.clone(), pty, true, false)?;
    let sender = event_loop.channel();
    {
        let mut state = connection.lock().unwrap();
        match &mut *state {
            Connection::Starting {
                size: latest,
                input,
            } => {
                if *latest != size {
                    let _ = sender.send(Msg::Resize(latest.window()));
                }
                for bytes in std::mem::take(input) {
                    let _ = sender.send(Msg::Input(bytes.into()));
                }
                *state = Connection::Open(sender);
                let _ = listener.notices.unbounded_send(Notice::Started);
            }
            _ => {
                let _ = sender.send(Msg::Shutdown);
            }
        }
    }
    let stopped = event_loop.spawn().join();
    // Only read the clone once the event loop has stopped reading.
    drain_while_closing(reader, pid, || drop(stopped));
    Ok(())
}

fn drain_while_closing(mut reader: File, pid: u32, close: impl FnOnce()) {
    let (closed, wait) = thread_channel::channel();
    thread::scope(move |scope| {
        scope.spawn(move || {
            const GRACE: Duration = Duration::from_secs(2);
            // macOS gives about 1 KB per read, so a longer wait here can use up GRACE.
            const ACTIVE_POLL: Duration = Duration::from_micros(250);
            const IDLE_POLL: Duration = Duration::from_millis(5);
            let deadline = Instant::now() + GRACE;
            let mut poll = ACTIVE_POLL;
            let mut buffer = [0; 8192];
            let mut eof = false;
            let mut killed = false;
            loop {
                if wait.try_recv() != Err(thread_channel::TryRecvError::Empty) {
                    break;
                }
                if !killed && Instant::now() >= deadline {
                    // Alacritty starts a new session with the child's PID as its group ID.
                    let _ = Command::new("/bin/kill")
                        .args(["-KILL", "--", &format!("-{pid}")])
                        .output();
                    killed = true;
                }
                if !eof {
                    match reader.read(&mut buffer) {
                        Ok(0) => {}
                        Ok(_) => {
                            poll = ACTIVE_POLL;
                            continue;
                        }
                        Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                        Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                        Err(_) => eof = true,
                    }
                }
                // The cloned descriptor shares the master's non-blocking mode.
                if wait.recv_timeout(poll) != Err(thread_channel::RecvTimeoutError::Timeout) {
                    break;
                }
                poll = (poll * 2).min(IDLE_POLL);
            }
        });
        close();
        let _ = closed.send(());
    });
}

fn options(start: Start) -> io::Result<tty::Options> {
    let unset = unset_args(env::vars_os().map(|(key, _)| key))?;
    let folder = start
        .folder
        .or_else(|| env::var_os("HOME").map(PathBuf::from));
    if let Some(folder) = &folder
        && !folder.metadata()?.is_dir()
    {
        return Err(io::Error::from(io::ErrorKind::NotADirectory));
    }
    let mut options = tty::Options {
        shell: shell(start.program, unset),
        working_directory: folder,
        drain_on_exit: true,
        ..tty::Options::default()
    };
    options.env.insert("TERM".into(), "xterm-256color".into());
    options.env.insert("COLORTERM".into(), "truecolor".into());
    options.env.insert("TERM_PROGRAM".into(), "essorun".into());
    options.env.insert(
        "TERM_PROGRAM_VERSION".into(),
        env!("CARGO_PKG_VERSION").into(),
    );
    if env::var_os("LANG").is_none_or(|value| value.is_empty()) {
        options.env.insert("LANG".into(), "en_US.UTF-8".into());
    }
    Ok(options)
}

fn unset_args(keys: impl IntoIterator<Item = OsString>) -> io::Result<Vec<String>> {
    const PREFIXES: [&[u8]; 4] = [b"CLAUDE_CODE_", b"CLAUDECODE", b"CODEX_", b"ITERM_"];
    let mut unset = Vec::new();
    for key in keys {
        if PREFIXES
            .iter()
            .any(|prefix| key.as_encoded_bytes().starts_with(prefix))
        {
            unset.push("-u".into());
            unset.push(key.into_string().map_err(|_| {
                io::Error::new(ErrorKind::InvalidInput, "invalid terminal environment name")
            })?);
        }
    }
    Ok(unset)
}

fn shell(program: Vec<String>, mut unset: Vec<String>) -> Option<tty::Shell> {
    let mut program = program.into_iter();
    if unset.is_empty() {
        return program
            .next()
            .map(|name| tty::Shell::new(name, program.collect()));
    }

    // Alacritty only adds environment entries. Start the shell through env to remove them.
    unset.push("--".into());
    if let Some(name) = program.next() {
        unset.push(name);
        unset.extend(program);
    } else {
        unset.push(env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()));
        unset.push("-l".into());
    }
    Some(tty::Shell::new("/usr/bin/env".into(), unset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::index::{Column, Line, Point};
    use std::fs;

    pub(super) const SIZE: Size = Size {
        columns: 120,
        lines: 12,
    };

    pub(super) fn script(script: &str) -> Start {
        Start {
            program: vec!["/bin/sh".into(), "-c".into(), script.into()],
            folder: Some("/tmp".into()),
        }
    }

    fn until(mut check: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !check() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the terminal"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn row(session: &Session, line: i32) -> String {
        let term = session.grid.lock();
        (0..term.columns())
            .map(|column| term.grid()[Point::new(Line(line), Column(column))].c)
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn child_uses_the_folder_and_environment_and_leaves_final_output() {
        let folder = tempfile::tempdir().unwrap();
        let mut start = script(
            "printf '%s\\n' \"$TERM $COLORTERM $TERM_PROGRAM $TERM_PROGRAM_VERSION\"; pwd -P; printf 'last line'; exit 7",
        );
        start.folder = Some(folder.path().into());
        let (session, mut notices) = Session::open(start, SIZE);
        let mut code = None;
        until(|| {
            while let Ok(notice) = notices.try_recv() {
                match notice {
                    Notice::Terminal(Event::ChildExit(status)) => code = status.code(),
                    Notice::Stopped => return true,
                    Notice::Failed => panic!("failed to open PTY"),
                    _ => {}
                }
            }
            false
        });
        assert_eq!(code, Some(7));
        assert_eq!(
            row(&session, 0),
            concat!(
                "xterm-256color truecolor essorun ",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert_eq!(
            row(&session, 1),
            folder.path().canonicalize().unwrap().to_str().unwrap()
        );
        assert_eq!(row(&session, 2), "last line");
    }

    #[test]
    fn input_and_resize_reach_the_child() {
        let (session, _) = Session::open(
            script(
                "/bin/stty -echo; printf 'ready\\n'; IFS= read -r line; /bin/stty size; printf '%s' \"$line\"",
            ),
            SIZE,
        );
        until(|| row(&session, 0) == "ready");
        let size = Size {
            columns: 93,
            lines: 15,
        };
        session.grid.lock().resize(size);
        session.resize(size);
        assert!(session.write("ə ğ ş\n".as_bytes().to_vec()));
        until(|| row(&session, 2) == "ə ğ ş");
        assert_eq!(row(&session, 1), "15 93");
    }

    #[test]
    fn replies_to_queries_from_a_real_program() {
        use crate::look::Theme;
        use gpui_kit::rgb;

        const EXPECTED: &[u8] =
            b"\x1b[?1u\x1b[1;1R\x1b[?6c\x1b[8;12;120t\x1b[4;240;864t\x1b]10;rgb:f4f4/f5f5/f6f6\x07";
        let program = format!(
            r#"
            /bin/stty raw -echo
            printf '\033[>1u\033[?u\033[6n\033[c\033[18t\033[14t\033]10;?\007'
            reply=$(/bin/dd bs=1 count={} 2>/dev/null)
            if [ "$reply" = "$(printf '\033[?1u\033[1;1R\033[?6c\033[8;12;120t\033[4;240;864t\033]10;rgb:f4f4/f5f5/f6f6\007')" ]; then
                printf 'replies arrived'
            fi
        "#,
            EXPECTED.len()
        );
        let palette = Palette {
            theme: Theme::Dark,
            background: rgb(0x0b0d10),
            foreground: rgb(0xf4f5f6),
            quiet: rgb(0xa3a8b2),
            selection: rgb(0x1f232a),
        };
        let (session, mut notices) = Session::open(script(&program), SIZE);
        until(|| {
            while let Ok(notice) = notices.try_recv() {
                if let Notice::Terminal(event) = notice {
                    session.answer(event, SIZE, &palette);
                }
            }
            row(&session, 0) == "replies arrived"
        });
    }

    #[test]
    fn env_removes_only_the_requested_prefixes() {
        let keys = [
            "CLAUDE_CODE_TEST",
            "CLAUDECODE",
            "CLAUDECODE_TEST",
            "CODEX_TEST",
            "ITERM_TEST",
            "ESSORUN_KEEP",
        ];
        let unset = unset_args(keys.map(OsString::from)).unwrap();
        let program = vec!["/usr/bin/printenv".to_owned()];
        let mut args = unset.clone();
        args.extend(["--".to_owned(), program[0].clone()]);
        assert_eq!(
            shell(program, unset),
            Some(tty::Shell::new("/usr/bin/env".into(), args.clone()))
        );
        let output = Command::new("/usr/bin/env")
            .env_clear()
            .envs(keys.map(|key| (key, "example")))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"ESSORUN_KEEP=example\n");
    }

    fn alive(pid: &str) -> bool {
        Command::new("/bin/kill")
            .args(["-0", pid])
            .output()
            .unwrap()
            .status
            .success()
    }

    fn wait_for_stop(notices: &mut UnboundedReceiver<Notice>) {
        until(|| {
            while let Ok(notice) = notices.try_recv() {
                match notice {
                    Notice::Stopped => return true,
                    Notice::Failed => panic!("terminal failed"),
                    _ => {}
                }
            }
            false
        });
    }

    #[test]
    fn closing_drains_a_program_that_prints_on_hangup() {
        let folder = tempfile::tempdir().unwrap();
        let mut start = script(
            r#"
            trap 'printf "%262144s" x; printf done > finished; exit' HUP
            printf '%s\n' "$$"
            read -r line
        "#,
        );
        start.folder = Some(folder.path().into());
        let (session, mut notices) = Session::open(start, SIZE);
        until(|| row(&session, 0).parse::<u32>().is_ok());
        let pid = row(&session, 0);
        drop(session);
        wait_for_stop(&mut notices);
        assert!(!alive(&pid));
        assert_eq!(fs::read(folder.path().join("finished")).unwrap(), b"done");
    }

    #[test]
    fn closing_kills_the_process_group_if_it_ignores_hangup() {
        let (session, mut notices) = Session::open(
            script(
                r#"
                trap '' HUP
                /bin/sleep 120 &
                printf '%s %s\n' "$$" "$!"
                wait
            "#,
            ),
            SIZE,
        );
        until(|| row(&session, 0).split_whitespace().count() == 2);
        let pids = row(&session, 0);
        assert!(pids.split_whitespace().all(alive));
        let closing = Instant::now();
        drop(session);
        wait_for_stop(&mut notices);
        assert!(closing.elapsed() >= Duration::from_secs(2));
        until(|| pids.split_whitespace().all(|pid| !alive(pid)));
    }

    #[test]
    fn closing_drains_output_already_waiting_in_the_pty() {
        let folder = tempfile::tempdir().unwrap();
        let mut start = script(
            r#"
            trap 'printf done > finished; exit' HUP
            printf ready > ready
            while :; do printf "%65536s\n" x; done
        "#,
        );
        start.folder = Some(folder.path().into());
        // No event loop reads this PTY. Its buffer fills before shutdown.
        let pty = tty::new(&options(start).unwrap(), SIZE.window(), 0).unwrap();
        let reader = pty.file().try_clone().unwrap();
        let pid = pty.child().id();
        until(|| folder.path().join("ready").exists());
        thread::sleep(Duration::from_millis(50));
        drain_while_closing(reader, pid, || drop(pty));
        assert_eq!(fs::read(folder.path().join("finished")).unwrap(), b"done");
        assert!(!alive(&pid.to_string()));
    }
}
