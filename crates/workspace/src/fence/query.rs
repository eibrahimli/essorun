//! Runs helpers that must return an answer within a time limit.
//!
//! A helper can hang in the system itself. Then it does not even end when it is
//! killed. Nobody waits for such a one: it is put aside and collected later.

use std::{
    io::{ErrorKind, Read},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, sleep},
    time::{Duration, Instant},
};

use nix::{
    errno::Errno,
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::signal::{Signal, killpg},
    unistd::Pid,
};

/// How long one question normally may take.
pub const LONGEST: Duration = Duration::from_secs(2);
/// How long we wait for a helper to end after we killed it.
const LONGEST_KILL: Duration = Duration::from_millis(200);
/// How often we look whether the helpers that were put aside have ended. Also
/// the first pause before the same question is asked again.
const PAUSE: Duration = Duration::from_secs(1);
/// How often we look whether the answer is still wanted.
const LOOK: Duration = Duration::from_millis(100);

/// A file's number, size and change time. An installer can preserve the
/// modification time, but the system sets the change time.
pub type FileMark = (u64, u64, i64, i64);

pub fn file_mark(file: &Path) -> Option<FileMark> {
    let data = std::fs::metadata(file).ok()?;
    Some((data.ino(), data.size(), data.ctime(), data.ctime_nsec()))
}

/// A lost or late answer gives no evidence about the programs. A completed
/// lsof can return useful output even if some of the requested files are gone.
pub fn output(program: impl AsRef<Path>, args: &[&str], end: Instant) -> Option<String> {
    let mut command = Command::new(program.as_ref());
    command.args(args).env("LC_ALL", "C");
    static NEVER: AtomicBool = AtomicBool::new(false);
    output_of(command, end, &NEVER)
}

/// As soon as `stopped` is true, nobody wants the answer any more. Then the helper
/// is killed as at the end of its time.
pub fn output_of(command: Command, end: Instant, stopped: &AtomicBool) -> Option<String> {
    let (status, answer) = run(command, end, stopped)?;
    matches!(status.code(), Some(0 | 1)).then_some(answer)
}

pub fn successful_output_of(
    command: Command,
    end: Instant,
    stopped: &AtomicBool,
) -> Option<String> {
    let (status, answer) = run(command, end, stopped)?;
    status.success().then_some(answer)
}

fn run(command: Command, end: Instant, stopped: &AtomicBool) -> Option<(ExitStatus, String)> {
    static HELPERS: Helpers = Helpers::new(has_ended);
    HELPERS.output_with_socket(command, end, stopped, UnixStream::pair)
}

/// Also collects it, so that no zombie is left.
fn has_ended(child: &mut Child) -> bool {
    !matches!(child.try_wait(), Ok(None))
}

/// Knows the helpers that did not end when they were killed.
struct Helpers {
    aside: Mutex<Aside>,
    /// Tests replace this, because they cannot make a program that survives.
    has_ended: fn(&mut Child) -> bool,
}

struct Aside {
    all: Vec<Stuck>,
    /// Whether the thread runs that collects them.
    collecting: bool,
}

struct Stuck {
    child: Child,
    program: PathBuf,
    /// The first argument tells the questions to one program apart. When one of
    /// them hangs, the others can still get an answer.
    question: String,
    since: Instant,
}

impl Helpers {
    const fn new(has_ended: fn(&mut Child) -> bool) -> Self {
        Self {
            aside: Mutex::new(Aside {
                all: Vec::new(),
                collecting: false,
            }),
            has_ended,
        }
    }

    #[cfg(test)]
    fn output(&'static self, program: &Path, args: &[&str], end: Instant) -> Option<String> {
        let mut command = Command::new(program);
        command.args(args).env("LC_ALL", "C");
        self.output_with_socket(command, end, &AtomicBool::new(false), UnixStream::pair)
            .map(|(_, answer)| answer)
    }

    fn output_with_socket(
        &'static self,
        mut command: Command,
        end: Instant,
        stopped: &AtomicBool,
        socket: impl FnOnce() -> std::io::Result<(UnixStream, UnixStream)>,
    ) -> Option<(ExitStatus, String)> {
        let program = PathBuf::from(command.get_program());
        let question = command
            .get_args()
            .next()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let is_over = || Instant::now() >= end || stopped.load(Ordering::SeqCst);
        if is_over() || !self.may_ask(&program, &question) {
            return None;
        }
        let (mut read, write) = socket().ok()?;
        read.set_nonblocking(true).ok()?;
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::from(OwnedFd::from(write)))
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .ok()?;
        drop(command);

        let mut answer = Vec::new();
        let mut bytes = [0; 32 * 1024];
        let mut eof = false;
        while !is_over() {
            if eof {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        return Some((status, String::from_utf8_lossy(&answer).into_owned()));
                    }
                    Ok(None) => {}
                    Err(_) => break,
                }
                sleep(Duration::from_millis(5).min(end.saturating_duration_since(Instant::now())));
            } else {
                match read.read(&mut bytes) {
                    Ok(0) => eof = true,
                    Ok(size) => answer.extend_from_slice(&bytes[..size]),
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        let mut fds = [PollFd::new(read.as_fd(), PollFlags::POLLIN)];
                        let remaining = end.saturating_duration_since(Instant::now()).min(LOOK);
                        let timeout = PollTimeout::try_from(remaining).unwrap_or(PollTimeout::MAX);
                        // Read again on hangup too. The writer can close with
                        // data still in the socket.
                        match poll(&mut fds, timeout) {
                            Ok(_) | Err(Errno::EINTR) => {}
                            Err(_) => break,
                        }
                    }
                    Err(_) => break,
                }
            }
        }

        // The helper can fork. The leader has not been reaped, so its group number
        // still belongs to this query. Kill before closing the socket or waiting.
        let _ = killpg(Pid::from_raw(child.id().cast_signed()), Signal::SIGKILL);
        let _ = child.kill();
        let end = Instant::now() + LONGEST_KILL;
        while !(self.has_ended)(&mut child) {
            if Instant::now() >= end {
                self.put_aside(Stuck {
                    child,
                    program,
                    question,
                    since: Instant::now(),
                });
                break;
            }
            sleep(Duration::from_millis(5));
        }
        None
    }

    /// The same question would probably hang again. So the pause gets longer
    /// with each one that hangs, and there are never many of them.
    fn may_ask(&self, program: &Path, question: &str) -> bool {
        let aside = self.aside();
        let same = |one: &&Stuck| one.program == program && one.question == question;
        let mut pause = PAUSE;
        let mut last = None;
        for one in aside.all.iter().filter(same) {
            if last.is_some() {
                pause = pause.saturating_mul(2);
            }
            last = last.max(Some(one.since));
        }
        last.is_none_or(|last| last.elapsed() >= pause)
    }

    fn put_aside(&'static self, stuck: Stuck) {
        let mut aside = self.aside();
        aside.all.push(stuck);
        if !aside.collecting {
            // Without a new thread, the next one that hangs tries it again.
            let thread = thread::Builder::new().name("old helpers".into());
            aside.collecting = thread.spawn(|| self.collect()).is_ok();
        }
    }

    /// Runs until none is left. Nobody waits for this.
    fn collect(&self) {
        loop {
            sleep(PAUSE);
            let mut aside = self.aside();
            aside
                .all
                .retain_mut(|one| !(self.has_ended)(&mut one.child));
            if aside.all.is_empty() {
                aside.collecting = false;
                return;
            }
        }
    }

    fn aside(&self) -> MutexGuard<'_, Aside> {
        self.aside.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::atomic::Ordering::SeqCst};

    use nix::sys::signal::kill;

    use super::*;

    /// Writes its number into a file and hangs.
    const HANG: &str = r#"echo $$ > "$1"; exec /bin/sleep 300"#;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_small_socket_can_drain_a_large_answer_quickly() {
        use nix::sys::socket::{setsockopt, sockopt::SndBuf};

        static HELPERS: Helpers = Helpers::new(has_ended);
        // Leave the socket empty briefly between bursts, as when a helper
        // gathers more data. The reader should wake as soon as it can read.
        let writer =
            r#"$| = 1; for (1..256) { print "\0" x 4096; select undef, undef, undef, 0.0005 }"#;
        let start = Instant::now();
        let mut command = Command::new("/usr/bin/perl");
        command.args(["-e", writer]);
        let end = start + Duration::from_secs(2);
        let answer = HELPERS.output_with_socket(command, end, &AtomicBool::new(false), || {
            let (read, write) = UnixStream::pair()?;
            setsockopt(&write, SndBuf, &1024)?;
            Ok((read, write))
        });
        let took = start.elapsed();
        let (status, answer) = answer.unwrap_or_else(|| panic!("no answer after {took:?}"));
        assert!(status.success());
        assert_eq!(answer.len(), 1024 * 1024);
        assert!(answer.bytes().all(|byte| byte == 0));
        assert!(took < Duration::from_millis(1500), "reading took {took:?}");
    }

    #[test]
    fn a_helper_is_killed_when_nobody_wants_its_answer_any_more() {
        static STOPPED: AtomicBool = AtomicBool::new(false);
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("pid");
        let hang = || {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", HANG, "sh"]).arg(&file);
            output_of(command, Instant::now() + 30 * PAUSE, &STOPPED)
        };
        let start = Instant::now();
        thread::scope(|scope| {
            let answer = scope.spawn(hang);
            while fs::read_to_string(&file).unwrap_or_default().is_empty() {
                assert!(start.elapsed() < 20 * PAUSE, "it was not started");
                sleep(Duration::from_millis(5));
            }
            STOPPED.store(true, SeqCst);
            assert_eq!(answer.join().unwrap(), None);
        });
        assert!(start.elapsed() < 25 * PAUSE);
        let pid = fs::read_to_string(&file).unwrap();
        let pid = Pid::from_raw(pid.trim().parse().unwrap());
        assert_eq!(kill(pid, None), Err(Errno::ESRCH));
        // And no other one is started.
        fs::remove_file(&file).unwrap();
        assert_eq!(hang(), None);
        assert!(!file.exists());
    }

    /// Lets go of the helpers after some seconds, so that a test which waits for
    /// them fails and does not hang.
    fn let_go_later(go: &'static AtomicBool) {
        thread::spawn(|| {
            sleep(Duration::from_secs(10));
            go.store(true, SeqCst);
        });
    }

    #[test]
    fn a_helper_that_survives_its_kill_is_collected_later() {
        static GO: AtomicBool = AtomicBool::new(false);
        static HELPERS: Helpers = Helpers::new(|child| GO.load(SeqCst) && has_ended(child));
        let_go_later(&GO);
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("pid");
        let shell = Path::new("/bin/sh");

        let start = Instant::now();
        let args = ["-c", HANG, "sh", file.to_str().unwrap()];
        assert_eq!(HELPERS.output(shell, &args, start + PAUSE), None);
        let took = start.elapsed();
        assert!(took < Duration::from_secs(3), "waited for {took:?}");

        // Another question to the same program gets its answer.
        let end = Instant::now() + LONGEST;
        let answer = HELPERS.output(shell, &["-ec", "echo yes"], end);
        assert_eq!(answer.as_deref(), Some("yes\n"));

        // It is still there, and nobody has collected it.
        let pid = fs::read_to_string(&file).unwrap();
        let pid = Pid::from_raw(pid.trim().parse().unwrap());
        assert_eq!(kill(pid, None), Ok(()));
        GO.store(true, SeqCst);
        let end = Instant::now() + 5 * PAUSE;
        while HELPERS.aside().collecting {
            assert!(Instant::now() < end, "the helper was not collected");
            sleep(Duration::from_millis(5));
        }
        assert_eq!(kill(pid, None), Err(Errno::ESRCH));
        assert!(HELPERS.aside().all.is_empty());

        // Now the same question is asked at once.
        let answer = HELPERS.output(shell, &["-c", "echo yes"], Instant::now() + LONGEST);
        assert_eq!(answer.as_deref(), Some("yes\n"));
    }

    #[test]
    fn a_question_that_hangs_is_asked_again_after_a_growing_pause() {
        static GO: AtomicBool = AtomicBool::new(false);
        static HELPERS: Helpers = Helpers::new(|child| GO.load(SeqCst) && has_ended(child));
        let_go_later(&GO);
        // As the stop does it. The first two pauses are 1 s and 2 s.
        let end = Instant::now() + Duration::from_millis(2800);
        while Instant::now() < end {
            let soon = Instant::now() + Duration::from_millis(300);
            let answer = HELPERS.output(Path::new("/bin/sleep"), &["300"], soon);
            assert_eq!(answer, None);
            sleep(Duration::from_millis(20));
        }
        let hanging = HELPERS.aside().all.len();
        GO.store(true, SeqCst);
        assert_eq!(hanging, 2);
    }
}
