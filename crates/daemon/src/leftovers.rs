//! Ends the programs that an earlier daemon left behind, because it was killed.
//!
//! This happens before anything else starts. Otherwise an old agent could still
//! work in a workspace while a new one continues the same conversation.
//!
//! A program is never looked for by its name. These ways lead to it:
//!
//! - The number and the start time, if they are from the present start of the
//!   machine. They are saved while an agent works, and while Git or a setup
//!   command runs.
//! - On Linux, for programs that were started after the last save: the folder
//!   for temporary files in their environment. That of an agent and of a setup
//!   command is ours. That of a Git command in the sandbox is in the project,
//!   but its path has the id of the session in it, which nobody else knows.
//!   This also finds a sandbox that was just starting when the daemon died.
//!   Then its own rule to end with the daemon does not count yet.
//!
//! We hold the lock, and nothing of our own has started yet. So whatever is
//! found here belongs to a daemon that is dead.

#[cfg(any(target_os = "linux", test))]
use std::path::Path;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use essorun_agent::process;
use essorun_core::id::Id;
use essorun_store::daemon::Program;
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};

/// How long programs may take to end by themselves.
const PATIENCE: Duration = Duration::from_secs(2);

/// What is known about the last daemon. On a Mac, only the programs help.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub struct Last {
    pub programs: Vec<Program>,
    /// Our folder for temporary files.
    pub temp: PathBuf,
    /// All sessions of this daemon.
    pub sessions: Vec<Id>,
}

/// A name that is different after each start of the machine. When the system does
/// not tell, all starts have the same one: then only the start time counts.
pub fn this_boot() -> String {
    let name = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()
    } else {
        std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "kern.bootsessionuuid"])
            .output()
            .ok()
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    name.unwrap_or_default().trim().to_owned()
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
    running
        .filter(|one| one.pid != me)
        .filter(|one| last.programs.contains(one) || has_our_temp(one.pid, last))
        .collect()
}

/// The environment can hold secrets, so nothing of it is kept.
#[cfg(target_os = "linux")]
fn has_our_temp(pid: i32, last: &Last) -> bool {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let environment = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    environment
        .split(|byte| *byte == 0)
        .filter_map(|one| one.strip_prefix(b"TMPDIR="))
        .any(|folder| is_ours(Path::new(OsStr::from_bytes(folder)), last))
}

#[cfg(any(target_os = "linux", test))]
fn is_ours(folder: &Path, last: &Last) -> bool {
    // `starts_with` compares whole names, so `temp-2` is not `temp`.
    folder.starts_with(&last.temp)
        || folder.iter().any(|name| {
            let name = name.to_str().unwrap_or_default();
            last.sessions.iter().any(|id| name == id.as_str())
        })
}

/// The Mac shows no environment of its own programs, so only the numbers count.
#[cfg(not(target_os = "linux"))]
fn has_our_temp(_: i32, _: &Last) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_folders_count() {
        let id = Id::random();
        let last = Last {
            programs: Vec::new(),
            temp: "/essorun/temp".into(),
            sessions: vec![Id::random(), id.clone()],
        };
        let check = |folder: &str| is_ours(Path::new(folder), &last);
        assert!(check("/essorun/temp/x/temp"));
        let git = |id: &Id| format!("/p/.git/worktrees/{id}/essorun-work-7-0/inside");
        assert!(check(&git(&id)));
        assert!(!check(&git(&Id::random())), "the session of another daemon");
        assert!(!check("/essorun/temp-2/x") && !check("/tmp") && !check(""));
    }

    #[test]
    fn the_start_of_the_machine_has_a_name_that_stays() {
        assert!(this_boot().len() > 30, "{:?}", this_boot());
        assert_eq!(this_boot(), this_boot());
    }
}
