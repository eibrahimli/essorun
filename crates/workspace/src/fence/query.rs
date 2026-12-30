//! Runs the process-list helpers used by the fence and by the agent.

use std::{
    io::{ErrorKind, Read},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};

pub const LONGEST: Duration = Duration::from_secs(2);

/// A lost or late answer gives no evidence about the programs. A completed
/// lsof can return useful output even if some of the requested files are gone.
pub fn output(program: impl AsRef<Path>, args: &[&str], end: Instant) -> Option<String> {
    let end = end.min(Instant::now() + LONGEST);
    if Instant::now() >= end {
        return None;
    }
    let (mut read, write) = UnixStream::pair().ok()?;
    read.set_nonblocking(true).ok()?;
    let mut child = Command::new(program.as_ref())
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(write)))
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;

    let mut answer = Vec::new();
    let mut bytes = [0; 8192];
    let mut eof = false;
    while Instant::now() < end {
        if eof {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return matches!(status.code(), Some(0 | 1))
                        .then(|| String::from_utf8_lossy(&answer).into_owned());
                }
                Ok(None) => {}
                Err(_) => break,
            }
        } else {
            match read.read(&mut bytes) {
                Ok(0) => {
                    eof = true;
                    continue;
                }
                Ok(size) => {
                    answer.extend_from_slice(&bytes[..size]);
                    continue;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }
        sleep(Duration::from_millis(5).min(end.saturating_duration_since(Instant::now())));
    }

    // lsof can fork. The leader has not been reaped, so its group number
    // still belongs to this query. Kill before closing the socket or waiting.
    let _ = killpg(Pid::from_raw(child.id().cast_signed()), Signal::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
    None
}
