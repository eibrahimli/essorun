//! Starting one program in its own process group, and stopping everything
//! that belongs to it.
//!
//! Agents start commands, and commands start more programs. Some of them make
//! a group of their own, so killing one group is not enough. We remember every
//! descendant that we have seen, by number and start time, and stop those too.

use std::{collections::BTreeMap, process::Stdio, sync::Arc, time::Duration};

use nix::{
    sys::signal::{Signal, kill, killpg},
    unistd::Pid,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{Instant, sleep},
};

use crate::{AgentCommand, Error, Result, clean_environment};

/// One running program. The start time makes sure that a number which the
/// system uses again for another program is never mistaken for the old one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    pub parent: i32,
    pub group: i32,
    pub started: u64,
}

/// Lists all programs on this machine that we may see.
pub fn list() -> Vec<Process> {
    system::list()
}

/// `root` and everything that it started, directly or not. Programs in the
/// group of `root` count too, also when their own parent is already gone.
pub fn family(root: i32) -> Vec<Process> {
    family_in(&list(), root)
}

fn family_in(all: &[Process], root: i32) -> Vec<Process> {
    let mut found: Vec<Process> = all
        .iter()
        .filter(|process| process.pid == root || process.group == root)
        .copied()
        .collect();
    let mut next = 0;
    while next < found.len() {
        let parent = found[next].pid;
        for process in all {
            if process.parent == parent && !found.iter().any(|known| known.pid == process.pid) {
                found.push(*process);
            }
        }
        next += 1;
    }
    found
}

/// What was still running after [`Running::stop`] did everything it could.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StopReport {
    /// Normally empty.
    pub left_running: Vec<i32>,
    /// True when the program did not end by itself after we closed its input.
    pub forced: bool,
}

/// A started program and everything that it started.
#[derive(Debug)]
pub(crate) struct Running {
    pid: i32,
    child: Child,
    seen: BTreeMap<i32, u64>,
    stderr: Arc<std::sync::Mutex<Tail>>,
    stopped: bool,
}

impl Running {
    /// Starts the program with the clean environment, in `folder`.
    pub fn start(
        command: &AgentCommand,
        folder: &std::path::Path,
        extra_env: &[(std::ffi::OsString, std::ffi::OsString)],
    ) -> Result<(Self, ChildStdin, ChildStdout)> {
        let mut child = Command::new(&command.program)
            .args(&command.args)
            .current_dir(folder)
            .env_clear()
            .envs(clean_environment())
            .envs(command.env.iter().cloned())
            .envs(extra_env.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(Error::Start)?;
        let pid = child.id().and_then(|pid| i32::try_from(pid).ok());
        let (Some(pid), Some(stdin), Some(stdout), Some(stderr)) = (
            pid,
            child.stdin.take(),
            child.stdout.take(),
            child.stderr.take(),
        ) else {
            return Err(Error::Start(std::io::Error::other("no input or output")));
        };
        let tail = Arc::new(std::sync::Mutex::new(Tail::default()));
        tokio::spawn({
            let tail = tail.clone();
            async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(mut tail) = tail.lock() {
                        tail.push(line);
                    }
                }
            }
        });
        let running = Self {
            pid,
            child,
            seen: BTreeMap::new(),
            stderr: tail,
            stopped: false,
        };
        Ok((running, stdin, stdout))
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// The last lines of the error output. They can hold private text, so they
    /// are only for the user and never for a log.
    pub fn stderr(&self) -> String {
        self.stderr
            .lock()
            .map(|tail| tail.text())
            .unwrap_or_default()
    }

    /// Remembers what runs now, so that it can be stopped later.
    pub fn look(&mut self) {
        let all = list();
        for process in family_in(&all, self.pid) {
            self.seen.insert(process.pid, process.started);
        }
        // Children of something that we saw before and that is already gone
        // have a new parent. Their group still leads to them.
        let known: Vec<i32> = self.seen.keys().copied().collect();
        for process in &all {
            if known.contains(&process.group) && known.contains(&process.pid) {
                self.seen.insert(process.pid, process.started);
            }
        }
    }

    fn alive(&self) -> Vec<Process> {
        list()
            .into_iter()
            .filter(|process| {
                process.group == self.pid || self.seen.get(&process.pid) == Some(&process.started)
            })
            .collect()
    }

    /// Stops the program and everything that it started. Its input must be
    /// closed first: a connector then ends by itself and cleans up.
    pub async fn stop(mut self, patience: Duration) -> StopReport {
        let mut report = StopReport::default();
        self.look();
        if !self.wait_until_gone(patience).await {
            report.forced = true;
            self.signal(Signal::SIGTERM);
            if !self.wait_until_gone(Duration::from_secs(2)).await {
                self.signal(Signal::SIGKILL);
                self.wait_until_gone(Duration::from_secs(5)).await;
            }
        }
        report.left_running = self.alive().iter().map(|process| process.pid).collect();
        self.stopped = report.left_running.is_empty();
        report
    }

    async fn wait_until_gone(&mut self, patience: Duration) -> bool {
        let end = Instant::now() + patience;
        loop {
            // Collects the exit status, or the program stays in the list as a zombie.
            let _ = self.child.try_wait();
            self.look();
            if self.alive().is_empty() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    fn signal(&self, signal: Signal) {
        // The group number stays reserved while any member is alive.
        let alive = self.alive();
        if alive.iter().any(|process| process.group == self.pid) {
            let _ = killpg(Pid::from_raw(self.pid), signal);
        }
        for process in alive {
            if process.group != self.pid {
                let _ = kill(Pid::from_raw(process.pid), signal);
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.stopped {
            self.look();
            self.signal(Signal::SIGKILL);
        }
    }
}

/// The last lines of the error output, with a limit on its size.
#[derive(Debug, Default)]
struct Tail {
    lines: std::collections::VecDeque<String>,
    bytes: usize,
}

impl Tail {
    const MOST: usize = 8 * 1024;

    fn push(&mut self, mut line: String) {
        if line.len() > Self::MOST {
            let mut end = Self::MOST;
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
        }
        self.bytes += line.len();
        self.lines.push_back(line);
        while self.bytes > Self::MOST {
            let Some(old) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= old.len();
        }
    }

    fn text(&self) -> String {
        let lines: Vec<&str> = self.lines.iter().map(String::as_str).collect();
        lines.join("\n")
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::Process;

    pub fn list() -> Vec<Process> {
        let Ok(folder) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        folder
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .filter_map(read)
            .collect()
    }

    fn read(pid: i32) -> Option<Process> {
        parse(
            pid,
            &std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?,
        )
    }

    /// The name of a program can hold spaces and brackets, so everything is
    /// read after the last closing bracket.
    pub(super) fn parse(pid: i32, stat: &str) -> Option<Process> {
        let fields: Vec<&str> = stat[stat.rfind(')')? + 1..].split_whitespace().collect();
        if matches!(*fields.first()?, "Z" | "X") {
            return None;
        }
        Some(Process {
            pid,
            parent: fields.get(1)?.parse().ok()?,
            group: fields.get(2)?.parse().ok()?,
            started: fields.get(19)?.parse().ok()?,
        })
    }
}

#[cfg(not(target_os = "linux"))]
mod system {
    use super::Process;
    use std::hash::{DefaultHasher, Hash, Hasher};

    pub fn list() -> Vec<Process> {
        let output = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,pgid=,stat=,lstart="])
            .env("LC_ALL", "C")
            .output();
        let Ok(output) = output else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&output.stdout);
        text.lines().filter_map(parse).collect()
    }

    pub(super) fn parse(line: &str) -> Option<Process> {
        let mut fields = line.split_whitespace();
        let pid = fields.next()?.parse().ok()?;
        let parent = fields.next()?.parse().ok()?;
        let group = fields.next()?.parse().ok()?;
        if fields.next()?.starts_with('Z') {
            return None;
        }
        // The start time is text here. Only "the same or not" matters.
        let mut hash = DefaultHasher::new();
        fields.collect::<Vec<_>>().hash(&mut hash);
        Some(Process {
            pid,
            parent,
            group,
            started: hash.finish(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: i32, parent: i32, group: i32) -> Process {
        Process {
            pid,
            parent,
            group,
            started: 1,
        }
    }

    #[test]
    fn a_family_has_children_in_other_groups_and_orphans_in_ours() {
        let all = [
            process(1, 0, 1),
            process(10, 1, 10),
            process(11, 10, 10),
            process(12, 11, 12),
            process(13, 12, 13),
            process(14, 1, 10),
            process(20, 1, 20),
        ];
        let mut pids: Vec<i32> = family_in(&all, 10).iter().map(|p| p.pid).collect();
        pids.sort();
        assert_eq!(pids, [10, 11, 12, 13, 14]);
    }

    #[test]
    fn we_can_see_ourselves() {
        let me = std::process::id() as i32;
        assert!(list().iter().any(|process| process.pid == me));
    }

    #[test]
    fn the_error_output_keeps_only_the_end() {
        let mut tail = Tail::default();
        for number in 0..5000 {
            tail.push(format!("line {number}"));
        }
        assert!(tail.text().len() < 2 * Tail::MOST);
        assert!(tail.text().ends_with("line 4999"));
        tail.push("ä".repeat(Tail::MOST));
        assert!(tail.text().len() <= Tail::MOST + 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_with_brackets_is_read_correctly() {
        let stat = "7 (a) b) S 3 5 5 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 4242 0 0";
        let found = system::parse(7, stat).unwrap();
        assert_eq!((found.parent, found.group, found.started), (3, 5, 4242));
        assert_eq!(system::parse(7, "7 (a) Z 3 5 5 0"), None);
    }
}
