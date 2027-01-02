//! Ends the programs that an earlier daemon left behind, because it was killed.
//!
//! This happens before anything else starts. Otherwise an old agent could still
//! work in a workspace while a new one continues the same conversation.
//!
//! A program is never looked for by its name. These ways lead to it:
//!
//! - The number and the start time, if they are from the present start of the
//!   machine. They are saved while an agent works, and while Git, a setup command or
//!   a check runs. What they started after the last save is found by its
//!   parent. This matters on the Mac, where a check does not end with the daemon.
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

use essorun_agent::process::{self, Process};
use essorun_core::id::Id;
use essorun_store::daemon::Program;
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};

/// How long programs may take to end by themselves.
const PATIENCE: Duration = Duration::from_secs(2);

/// How long we ask again when the system does not say which programs run.
const LONGEST_SILENCE: Duration = Duration::from_secs(10);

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

/// Ends all programs of the last daemon, and returns those that still run.
/// `None` means that the system did not say what runs. It waits, so call it
/// from a thread that may wait.
pub fn end(last: &Last) -> Option<Vec<Program>> {
    end_with(last, LONGEST_SILENCE, process::list)
}

/// Tests replace `list`.
fn end_with(
    last: &Last,
    silence: Duration,
    list: impl Fn() -> Option<Vec<Process>>,
) -> Option<Vec<Program>> {
    let find = || Some(find(last, &wait_for(silence, &list)?));
    for signal in [Signal::SIGTERM, Signal::SIGKILL] {
        let end = Instant::now() + PATIENCE;
        let mut told: Vec<Program> = Vec::new();
        loop {
            let left = find()?;
            if left.is_empty() {
                return Some(left);
            }
            // Only after the signal, because the answer can take long.
            let is_over = Instant::now() >= end;
            for program in left {
                // One of them may have started another one in the meantime.
                if !told.contains(&program) {
                    let _ = kill(Pid::from_raw(program.pid), signal);
                    told.push(program);
                }
            }
            if is_over {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    find()
}

/// Asks again until there is an answer, but not for ever.
fn wait_for<T>(silence: Duration, ask: impl Fn() -> Option<T>) -> Option<T> {
    let end = Instant::now() + silence;
    loop {
        let answer = ask();
        if answer.is_some() || Instant::now() >= end {
            return answer;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn find(last: &Last, all: &[Process]) -> Vec<Program> {
    let me = std::process::id().cast_signed();
    let program = |one: &Process| Program {
        pid: one.pid,
        started: one.started,
    };
    let is_saved = |one: &Process| last.programs.contains(&program(one));
    let mut found: Vec<&Process> = all
        .iter()
        .filter(|one| is_saved(one) || has_our_temp(one.pid, last))
        .collect();
    let mut next = 0;
    while next < found.len() {
        let parent = found[next].pid;
        for one in all.iter().filter(|one| one.parent == parent) {
            if !found.iter().any(|known| known.pid == one.pid) {
                found.push(one);
            }
        }
        next += 1;
    }
    found.retain(|one| one.pid != me);
    found.into_iter().map(program).collect()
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

    /// A program that an earlier daemon could have left.
    struct Old(std::process::Child);

    impl Old {
        fn start() -> Self {
            let mut sleep = std::process::Command::new("/bin/sleep");
            Self(sleep.arg("300").spawn().unwrap())
        }

        fn as_last(&self) -> Last {
            let pid = self.0.id().cast_signed();
            let all = process::list().unwrap();
            let started = all.iter().find(|one| one.pid == pid).unwrap().started;
            Last {
                programs: vec![Program { pid, started }],
                temp: "/essorun/temp".into(),
                sessions: Vec::new(),
            }
        }

        fn runs(&mut self) -> bool {
            self.0.try_wait().unwrap().is_none()
        }
    }

    impl Drop for Old {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn what_a_saved_program_started_later_counts_too() {
        let one = |pid, parent, group, started| Process {
            pid,
            parent,
            group,
            started,
        };
        let last = Last {
            programs: [(10, 5), (20, 5)]
                .map(|(pid, started)| Program { pid, started })
                .into(),
            temp: "/essorun/temp".into(),
            sessions: Vec::new(),
        };
        let all = [
            one(10, 1, 10, 5),
            // Started by it, and then in a group of its own.
            one(11, 10, 11, 6),
            one(12, 11, 12, 7),
            // The number 20 belongs to somebody else now.
            one(20, 1, 20, 9),
            one(21, 20, 20, 9),
            one(30, 1, 30, 5),
            one(31, 30, 30, 5),
        ];
        let pids = |all: &[Process]| -> Vec<_> {
            find(&last, all).into_iter().map(|one| one.pid).collect()
        };
        assert_eq!(pids(&all), [10, 11, 12]);
    }

    #[test]
    fn without_an_answer_nobody_says_that_all_have_ended() {
        let mut old = Old::start();
        let left = end_with(&old.as_last(), Duration::from_millis(100), || None);
        assert_eq!(left, None);
        assert!(old.runs(), "the test proves something");
    }

    #[test]
    fn a_missing_answer_is_asked_for_again() {
        let mut old = Old::start();
        let asked = std::cell::Cell::new(0);
        let list = || {
            asked.set(asked.get() + 1);
            // Every second answer is missing.
            (asked.get() % 2 == 0).then(process::list)?
        };
        let left = end_with(&old.as_last(), Duration::from_secs(5), list);
        assert_eq!(left, Some(Vec::new()));
        assert!(!old.runs());
    }

    #[test]
    fn a_program_is_ended_also_when_each_answer_takes_long() {
        let mut old = Old::start();
        let list = || {
            std::thread::sleep(PATIENCE + Duration::from_millis(100));
            process::list()
        };
        let left = end_with(&old.as_last(), Duration::from_secs(5), list);
        assert_eq!(left, Some(Vec::new()));
        assert!(!old.runs());
    }

    #[test]
    fn the_start_of_the_machine_has_a_name_that_stays() {
        assert!(this_boot().len() > 30, "{:?}", this_boot());
        assert_eq!(this_boot(), this_boot());
    }
}
