//! Finds and stops everything that a command started, on the Mac. There is no
//! closed list of programs there as in bubblewrap, so there are three ways to
//! find them: who started whom, the process group, and a mark in the
//! environment. A program that hides from all three can be missed. It stays in
//! the fence: it can still write only in the open folders.
//!
//! `crates/agent/src/process.rs` does the same for agents. This part also runs
//! on Linux, but only in tests.

use std::{collections::BTreeMap, io::Read, time::Duration};

use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use tokio::time::sleep;

pub const MARK: &str = "ESSORUN_FENCE";

/// A word that no other start has.
pub fn mark() -> std::io::Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Process {
    pid: i32,
    parent: i32,
    group: i32,
    /// Tells programs apart that got the same number one after the other.
    started: String,
}

#[derive(Debug)]
pub struct Family {
    /// The first program. It leads the process group.
    first: i32,
    first_started: Option<String>,
    seen: BTreeMap<i32, String>,
    mark: String,
    stopped: bool,
}

impl Family {
    pub fn new(first: i32, mark: String) -> Self {
        Self {
            first,
            first_started: None,
            seen: BTreeMap::new(),
            mark: format!("{MARK}={mark}"),
            stopped: false,
        }
    }

    /// Remembers what runs now.
    pub async fn look(&mut self) {
        let all = tokio::task::spawn_blocking(list).await;
        self.remember(&all.unwrap_or_default());
    }

    /// Returns when everything has ended, or after about five seconds.
    pub async fn stop(&mut self) {
        for _ in 0..50 {
            if self.kill_all() == 0 {
                self.stopped = true;
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    fn remember(&mut self, all: &[Process]) {
        let first = all.iter().find(|process| process.pid == self.first);
        if self.first_started.is_none() {
            self.first_started = first.map(|process| process.started.clone());
        }
        // The number of the group is free again when the group is empty. Then
        // another program could have it.
        let ours = first.is_none_or(|now| Some(&now.started) == self.first_started.as_ref());
        loop {
            let before = self.seen.len();
            for process in all {
                let known = |pid| {
                    let now = all.iter().find(|process| process.pid == pid);
                    now.is_some_and(|now| self.seen.get(&pid) == Some(&now.started))
                };
                if (ours && (process.pid == self.first || process.group == self.first))
                    || known(process.parent)
                {
                    self.seen.insert(process.pid, process.started.clone());
                }
            }
            if self.seen.len() == before {
                return;
            }
        }
    }

    /// The number of programs that were still running.
    fn kill_all(&mut self) -> usize {
        let marked = with_mark(&self.mark);
        let all = list();
        for process in all.iter().filter(|process| marked.contains(&process.pid)) {
            self.seen.insert(process.pid, process.started.clone());
        }
        self.remember(&all);
        let mut alive = 0;
        for process in &all {
            if self.seen.get(&process.pid) == Some(&process.started) {
                let _ = kill(Pid::from_raw(process.pid), Signal::SIGKILL);
                alive += 1;
            }
        }
        alive
    }
}

impl Drop for Family {
    /// Nobody waits any more, so there is only a short time.
    fn drop(&mut self) {
        for _ in 0..5 {
            if self.stopped || self.kill_all() == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn ps(args: &[&str]) -> String {
    let output = std::process::Command::new("/bin/ps")
        .args(args)
        .env("LC_ALL", "C")
        .output();
    output.map_or_else(
        |_| String::new(),
        |output| String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

/// Everything that runs on this machine, without programs that have ended.
fn list() -> Vec<Process> {
    ps(&["-axo", "pid=,ppid=,pgid=,stat=,lstart="])
        .lines()
        .filter_map(parse)
        .collect()
}

fn parse(line: &str) -> Option<Process> {
    let mut fields = line.split_whitespace();
    let mut number = || fields.next()?.parse().ok();
    let (pid, parent, group) = (number()?, number()?, number()?);
    if fields.next()?.starts_with('Z') {
        return None;
    }
    Some(Process {
        pid,
        parent,
        group,
        started: fields.collect::<Vec<_>>().join(" "),
    })
}

/// The Mac does not show the environment of its own programs, such as `/bin/sh`.
/// The environment can hold secrets, so nothing of it is kept.
fn with_mark(mark: &str) -> Vec<i32> {
    let options = if cfg!(target_os = "macos") {
        "-xEww"
    } else {
        "xeww"
    };
    ps(&[options, "-o", "pid=,command="])
        .lines()
        .filter(|line| line.split(' ').any(|word| word == mark))
        .filter_map(|line| line.split_whitespace().next()?.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_ps_is_read() {
        let line = "  12     1    12 Ss   Thu Dec 24 10:00:00 2026";
        let found = parse(line).unwrap();
        assert_eq!((found.pid, found.parent, found.group), (12, 1, 12));
        assert_eq!(found.started, "Thu Dec 24 10:00:00 2026");
        assert_eq!(parse("12 1 12 Z+ Thu Dec 24 10:00:00 2026"), None);
    }

    /// One program stays in the group, one leaves it while its parent lives, and
    /// one leaves it and loses its parent.
    #[tokio::test]
    async fn everything_is_found_and_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("pids");
        let script = r#"
            alone='use POSIX; setsid(); open F, ">>", $ENV{OUT}; print F "$$\n"; close F; sleep 300'
            sleep 300 & echo $! >> "$OUT"
            perl -e "$alone" &
            (perl -e "$alone" &)
            wait"#;
        let mark = mark().unwrap();
        let mut child = tokio::process::Command::new("/bin/sh")
            .args(["-c", script])
            .env("OUT", &file)
            .env(MARK, &mark)
            .process_group(0)
            .spawn()
            .unwrap();
        let mut family = Family::new(child.id().unwrap() as i32, mark);
        let pids = loop {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let pids: Vec<i32> = text.lines().filter_map(|pid| pid.parse().ok()).collect();
            if pids.len() == 3 {
                break pids;
            }
            sleep(Duration::from_millis(20)).await;
        };
        let alive = || list().iter().filter(|one| pids.contains(&one.pid)).count();
        assert_eq!(alive(), 3);
        family.look().await;
        family.stop().await;
        child.wait().await.unwrap();
        assert_eq!(alive(), 0);
    }
}
