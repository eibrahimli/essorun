//! Ends the programs that an earlier daemon left behind, because it was killed.
//!
//! This happens before anything else starts. Otherwise an old agent could still
//! work in a workspace while a new one continues the same conversation.
//!
//! A program is never looked for by its name. These ways lead to it:
//!
//! - The number and the start time. They are saved while an agent works, and
//!   while Git or a setup command runs.
//! - On Linux, for programs that were started after the last save: our folder
//!   for temporary files in the environment, which every agent and every setup
//!   command gets. And a sandbox that hides our private folder, which only the
//!   sandboxes of this daemon do. bubblewrap ends together with the daemon, but
//!   not when the daemon dies in the very moment in which it starts.
//!
//! We hold the lock, and nothing of our own has started yet. So whatever is
//! found here belongs to a daemon that is dead.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use essorun_agent::process;
use essorun_store::daemon::Program;
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};

/// How long programs may take to end by themselves.
const PATIENCE: Duration = Duration::from_secs(2);

/// What is known about the last daemon.
pub struct Last {
    pub programs: Vec<Program>,
    /// Our folder for temporary files.
    pub temp: PathBuf,
    /// Our folder that every sandbox hides.
    pub private: PathBuf,
}

/// Ends all programs of the last daemon, and returns those that still run. It
/// waits, so call it from a thread that may wait.
pub fn end(last: &Last) -> Vec<Program> {
    for signal in [Signal::SIGTERM, Signal::SIGKILL] {
        let end = Instant::now() + PATIENCE;
        let mut told: Vec<Program> = Vec::new();
        loop {
            let left = find(last);
            if left.is_empty() {
                return left;
            }
            if Instant::now() >= end {
                break;
            }
            for program in left {
                // One of them may have started another one in the meantime.
                if !told.contains(&program) {
                    let _ = kill(Pid::from_raw(program.pid), signal);
                    told.push(program);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    find(last)
}

fn find(last: &Last) -> Vec<Program> {
    let me = std::process::id().cast_signed();
    let running = process::list().into_iter().map(|one| Program {
        pid: one.pid,
        started: one.started,
    });
    let is_ours = |one: &Program| {
        last.programs.contains(one)
            || uses_our_temp(one.pid, &last.temp)
            || is_our_sandbox(one.pid, &last.private)
    };
    running
        .filter(|one| one.pid != me && is_ours(one))
        .collect()
}

/// What Linux tells about a program: a list of texts, each with a zero byte at
/// its end. Programs of other users have none for us.
#[cfg(target_os = "linux")]
fn list(pid: i32, what: &str) -> Vec<Vec<u8>> {
    let all = std::fs::read(format!("/proc/{pid}/{what}")).unwrap_or_default();
    all.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect()
}

/// The environment can hold secrets, so nothing of it is kept.
#[cfg(target_os = "linux")]
fn uses_our_temp(pid: i32, temp: &Path) -> bool {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    list(pid, "environ")
        .iter()
        .filter_map(|one| one.strip_prefix(b"TMPDIR="))
        // `starts_with` compares whole names, so `temp-2` is not `temp`.
        .any(|folder| Path::new(OsStr::from_bytes(folder)).starts_with(temp))
}

/// The user can open our folder with another program too, for example with an
/// editor. So the name of the folder alone is not enough.
#[cfg(target_os = "linux")]
fn is_our_sandbox(pid: i32, private: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let words = list(pid, "cmdline");
    let has = |word: &[u8]| words.iter().any(|one| one == word);
    has(b"--die-with-parent") && has(b"--unshare-pid") && has(private.as_os_str().as_bytes())
}

/// The Mac shows no environment of its own programs, and its sandbox leaves no
/// trace in the command line. So only the numbers count there.
#[cfg(not(target_os = "linux"))]
fn uses_our_temp(_: i32, _: &Path) -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
fn is_our_sandbox(_: i32, _: &Path) -> bool {
    false
}
