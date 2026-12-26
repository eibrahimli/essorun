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
    term::{Config, Osc52, Term, color::Colors},
    tty,
};
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use std::{
    env, io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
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
    wakeup: Arc<AtomicBool>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup if self.wakeup.swap(true, Ordering::AcqRel) => return,
            Event::Wakeup
            | Event::ChildExit(_)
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
    wakeup: Arc<AtomicBool>,
    connection: Arc<Mutex<Connection>>,
}

impl Session {
    pub fn open(start: Start, size: Size) -> (Self, UnboundedReceiver<Notice>) {
        let (notices, receive) = mpsc::unbounded();
        let wakeup = Arc::new(AtomicBool::new(false));
        let listener = Listener {
            notices: notices.clone(),
            wakeup: wakeup.clone(),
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
            wakeup,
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
        self.wakeup.store(false, Ordering::Release);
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
            _ => return Ok(()),
        }
    }
    // Joining also drops the PTY, hangs up the child and reaps it.
    drop(event_loop.spawn().join());
    Ok(())
}

fn options(start: Start) -> io::Result<tty::Options> {
    let mut args = start.program.into_iter();
    let folder = start
        .folder
        .or_else(|| env::var_os("HOME").map(PathBuf::from));
    if let Some(folder) = &folder
        && !folder.metadata()?.is_dir()
    {
        return Err(io::Error::from(io::ErrorKind::NotADirectory));
    }
    let mut options = tty::Options {
        shell: args
            .next()
            .map(|program| tty::Shell::new(program, args.collect())),
        working_directory: folder,
        drain_on_exit: true,
        ..tty::Options::default()
    };
    options.env.insert("TERM".into(), "xterm-256color".into());
    options.env.insert("COLORTERM".into(), "truecolor".into());
    if env::var_os("LANG").is_none_or(|value| value.is_empty()) {
        options.env.insert("LANG".into(), "en_US.UTF-8".into());
    }
    Ok(options)
}

pub(super) fn answer(
    event: Event,
    size: Size,
    palette: &Palette,
    overrides: &Colors,
) -> Option<String> {
    Some(match event {
        Event::PtyWrite(text) => text,
        Event::ColorRequest(index, reply) => {
            reply(palette::as_rgb(palette.resolve(index, overrides)))
        }
        Event::TextAreaSizeRequest(_) => {
            // The PTY's integer cell width rounds down. CSI 14 t asks for the whole area.
            let width = (CELL_WIDTH_POINTS * f32::from(size.columns)).round() as u32;
            let height = u32::from(ROW_HEIGHT_POINTS) * u32::from(size.lines);
            format!("\x1b[4;{height};{width}t")
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::index::{Column, Line, Point};
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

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
        let mut start =
            script("printf '%s\\n' \"$TERM $COLORTERM\"; pwd -P; printf 'last line'; exit 7");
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
        assert_eq!(row(&session, 0), "xterm-256color truecolor");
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
        let mut bytes = Vec::new();
        until(|| {
            while let Ok(notice) = notices.try_recv() {
                if let Notice::Terminal(event) = notice {
                    let overrides = *session.grid.lock().colors();
                    if let Some(text) = answer(event, SIZE, &palette, &overrides) {
                        bytes.extend_from_slice(text.as_bytes());
                        assert!(session.write(text.into_bytes()));
                    }
                }
            }
            row(&session, 0) == "replies arrived"
        });
        assert_eq!(bytes, EXPECTED);
    }

    #[test]
    fn dropping_the_terminal_reaps_the_child() {
        let (session, _) = Session::open(script("printf '%s\\n' \"$$\"; exec /bin/cat"), SIZE);
        let mut pid = String::new();
        until(|| {
            pid = row(&session, 0);
            pid.parse::<u32>().is_ok()
        });
        let exists = || {
            Command::new("/bin/kill")
                .args(["-0", &pid])
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(exists());
        drop(session);
        until(|| !exists());
    }
}
