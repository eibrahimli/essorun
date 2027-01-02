//! Starting one program in its own process group, and stopping everything
//! that belongs to it.
//!
//! Agents start commands, and commands start more programs. Some of them make
//! a group of their own, so killing one group is not enough. There are two ways
//! to find the others:
//!
//! - On Linux, when systemd runs us, every agent gets a control group (cgroup).
//!   A program stays in it or in a group below it, and all of these are stopped
//!   together. Only a program that runs outside the sandbox of the agent could
//!   move itself somewhere else.
//! - Everywhere else we remember every descendant that we have seen, by number
//!   and start time. For a program whose parent ended before we looked, we look
//!   for a mark in its environment, which is made up for each start and passed
//!   on to every program. A program that hides this can be missed.

use std::{collections::BTreeMap, io::Read, process::Stdio, sync::Arc, time::Duration};

use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    task::JoinHandle,
    time::{Instant, sleep},
};

use crate::{AgentCommand, Error, Result, clean_environment};

const MARK: &str = "ESSORUN_AGENT";

/// A word that no other start has.
fn mark() -> Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(Error::Start)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// How long we wait for the error output of a program that has ended.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// How long programs may go on when the one that started them has ended.
const ALONE: Duration = Duration::from_millis(500);

/// One running program. The start time makes sure that a number which the
/// system uses again for another program is never mistaken for the old one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    pub parent: i32,
    pub group: i32,
    pub started: u64,
}

/// Lists all programs on this machine that we may see. `None` means that the
/// system gave no answer. It never means that nothing runs.
pub fn list() -> Option<Vec<Process>> {
    #[cfg(debug_assertions)]
    if is_silent() {
        return None;
    }
    system::list()
}

/// Stands in for a `ps` that gives no answer: while the file with this name
/// exists. Only tests set the variable, and a release build does not know it.
#[cfg(debug_assertions)]
fn is_silent() -> bool {
    std::env::var_os("ESSORUN_SILENT_PS").is_some_and(|file| std::path::Path::new(&file).exists())
}

fn started(pid: i32) -> Option<u64> {
    started_in(&list()?, pid)
}

fn started_in(all: &[Process], pid: i32) -> Option<u64> {
    let process = all.iter().find(|process| process.pid == pid);
    process.map(|process| process.started)
}

/// `root` and everything that it started, directly or not. Programs in the
/// group of `root` count too, also when their own parent is already gone.
/// `None` means the same as for [`list`].
pub fn family(root: i32) -> Option<Vec<Process>> {
    Some(family_in(&list()?, root))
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
    /// The system did not say what still runs, so `left_running` says nothing.
    pub no_answer: bool,
    /// True when the program did not end by itself after we closed its input.
    pub forced: bool,
}

/// A started program and everything that it started.
#[derive(Debug)]
pub(crate) struct Running {
    pid: i32,
    /// When our program started. Its number can be given to another one later.
    started: Option<u64>,
    child: Child,
    seen: BTreeMap<i32, u64>,
    cage: Option<cage::Cage>,
    /// Stands in the environment of everything that this agent starts.
    mark: String,
    stderr: Arc<std::sync::Mutex<Tail>>,
    /// Reads the error output until its end.
    reader: JoinHandle<()>,
    stopped: bool,
}

impl Running {
    /// Starts the program with the clean environment, in `folder`.
    pub fn start(
        command: &AgentCommand,
        folder: &std::path::Path,
        temp: &std::path::Path,
        extra_env: &[(std::ffi::OsString, std::ffi::OsString)],
    ) -> Result<(Self, ChildStdin, ChildStdout)> {
        let mark = mark()?;
        let mut child = Command::new(&command.program)
            .args(&command.args)
            .current_dir(folder)
            .env_clear()
            .envs(clean_environment())
            .envs(command.env.iter().cloned())
            .envs(extra_env.iter().cloned())
            .env("TMPDIR", temp)
            .env(MARK, &mark)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(Error::Start)?;
        let mark = format!("{MARK}={mark}");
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
        let reader = tokio::spawn({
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
            started: started(pid),
            child,
            seen: BTreeMap::new(),
            cage: cage::Cage::around(pid, &mark),
            mark,
            stderr: tail,
            reader,
            stopped: false,
        };
        Ok((running, stdin, stdout))
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// True when no program of the agent can hide from [`Self::stop`].
    pub fn is_caged(&self) -> bool {
        self.cage.is_some()
    }

    /// Gives the last lines of the error output time to arrive. Something that
    /// the program left running can hold it open, so this does not wait long.
    pub async fn stderr_at_the_end(&self) -> String {
        let end = Instant::now() + LAST_WORDS;
        while !self.reader.is_finished() && Instant::now() < end {
            sleep(Duration::from_millis(10)).await;
        }
        self.stderr()
    }

    /// The last lines of the error output. They can hold private text, so they
    /// are only for the user and never for a log.
    pub fn stderr(&self) -> String {
        self.stderr
            .lock()
            .map(|tail| tail.text())
            .unwrap_or_default()
    }

    /// Remembers what runs now, so that it can be stopped later, and says what it
    /// is. `None` means the same as for [`list`].
    pub fn look(&mut self) -> Option<Vec<i32>> {
        if let Some(cage) = &self.cage {
            return Some(cage.members());
        }
        let all = list()?;
        self.remember(&all);
        Some(self.alive_in(&all).map(|process| process.pid).collect())
    }

    fn remember(&mut self, all: &[Process]) {
        let leader = started_in(all, self.pid);
        // The list could not be read at the start. As long as we did not collect
        // the exit status, nobody else can have this number.
        if self.started.is_none() && self.child.id().is_some() {
            self.started = leader;
        }
        if leader.is_none_or(|now| Some(now) == self.started) {
            for process in family_in(all, self.pid) {
                self.seen.insert(process.pid, process.started);
            }
        }
    }

    fn alive(&self) -> Option<Vec<Process>> {
        let all = list()?;
        Some(self.alive_in(&all).copied().collect())
    }

    fn alive_in<'a>(&'a self, all: &'a [Process]) -> impl Iterator<Item = &'a Process> {
        let caged = self.cage.as_ref().map(cage::Cage::members);
        let caged = caged.unwrap_or_default();
        // The number of our group is free again as soon as the group is empty.
        let ours = !all
            .iter()
            .any(|process| process.pid == self.pid && Some(process.started) != self.started);
        all.iter().filter(move |process| {
            (ours && process.group == self.pid)
                || caged.contains(&process.pid)
                || self.seen.get(&process.pid) == Some(&process.started)
        })
    }

    /// Stops the program and everything that it started. Its input must be
    /// closed first: a connector then ends by itself and cleans up.
    pub async fn stop(mut self, patience: Duration) -> StopReport {
        let mut report = StopReport::default();
        self.look();
        self.look_for_orphans();
        if !self.wait_until_gone(patience).await {
            report.forced = true;
            self.signal(Signal::SIGTERM);
            if !self.wait_until_gone(Duration::from_secs(2)).await {
                self.signal(Signal::SIGKILL);
                self.wait_until_gone(Duration::from_secs(5)).await;
            }
        }
        // Something could have been started while we were stopping the others.
        if let Some(cage) = &self.cage {
            cage.kill();
        }
        let end = Instant::now() + Duration::from_secs(1);
        while self.look_for_orphans() && Instant::now() < end {
            sleep(Duration::from_millis(5).min(end.saturating_duration_since(Instant::now())))
                .await;
        }
        if !self.wait_until_gone(Duration::ZERO).await {
            self.signal(Signal::SIGKILL);
            self.wait_until_gone(Duration::from_secs(1)).await;
        }
        if let Some(alive) = self.alive() {
            report.left_running = alive.iter().map(|process| process.pid).collect();
            self.stopped = alive.is_empty();
        } else {
            report.no_answer = true;
        }
        report
    }

    /// Finds programs that belong to us, although nothing leads to them any more.
    /// True when another look could find a program that is still starting.
    fn look_for_orphans(&mut self) -> bool {
        if self.cage.is_some() {
            return false;
        }
        let (marked, pending) = system::with_mark(&self.mark);
        for process in marked {
            self.seen.insert(process.pid, process.started);
        }
        pending
    }

    /// Waits until everything has ended. When the program itself has ended,
    /// nobody will stop the others any more, so they get only a short time.
    async fn wait_until_gone(&mut self, patience: Duration) -> bool {
        let mut end = Instant::now() + patience;
        let mut leader_runs = true;
        loop {
            // Collects the exit status, or the program stays in the list as a zombie.
            if leader_runs && !matches!(self.child.try_wait(), Ok(None)) {
                leader_runs = false;
                end = end.min(Instant::now() + ALONE);
            }
            if let Some(all) = list() {
                if self.cage.is_none() {
                    self.remember(&all);
                }
                if self.alive_in(&all).next().is_none() {
                    return true;
                }
            }
            if Instant::now() >= end {
                return false;
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    fn signal(&self, signal: Signal) {
        if let Some(alive) = self.alive() {
            for process in alive {
                let _ = kill(Pid::from_raw(process.pid), signal);
            }
        } else if let Some(pid) = self.child.id() {
            // Until it is reaped only this child can have the number.
            let _ = kill(Pid::from_raw(pid.cast_signed()), signal);
        }
        if let (Signal::SIGKILL, Some(cage)) = (signal, &self.cage) {
            cage.kill();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.stopped {
            self.look();
            if self.look_for_orphans() {
                std::thread::sleep(Duration::from_millis(2));
                self.look_for_orphans();
            }
            self.signal(Signal::SIGKILL);
        }
    }
}

/// A control group around one agent. Linux keeps every new program in the group
/// of the program that started it.
#[cfg(target_os = "linux")]
mod cage {
    use std::{fs, path::PathBuf};

    #[derive(Debug)]
    pub struct Cage(PathBuf);

    impl Cage {
        /// Works only in a part of the control groups that belongs to us, for
        /// example in a systemd service of the user.
        pub fn around(pid: i32, mark: &str) -> Option<Self> {
            #[cfg(debug_assertions)]
            if std::env::var_os("ESSORUN_TEST_NO_AGENT_CGROUP").is_some() {
                return None;
            }
            let own = fs::read_to_string("/proc/self/cgroup").ok()?;
            let own = own.lines().find_map(|line| line.strip_prefix("0::/"))?;
            let folder = PathBuf::from("/sys/fs/cgroup")
                .join(own)
                .join(format!("essorun-agent-{pid}"));
            // One that is left from an earlier program with this number is empty.
            let _ = fs::remove_dir(&folder);
            fs::create_dir(&folder).ok()?;
            let cage = Self(folder);
            cage.take(pid).ok()?;
            cage.gather(pid, mark).then_some(cage)
        }

        fn take(&self, pid: i32) -> std::io::Result<()> {
            fs::write(self.0.join("cgroup.procs"), pid.to_string())
        }

        /// On a busy machine the program can have started others before it came in
        /// here. They and their children would stay outside, so they are brought
        /// in too, until a look finds nobody outside. `false` means that someone
        /// could not be brought in.
        fn gather(&self, pid: i32, mark: &str) -> bool {
            for _ in 0..100 {
                let Some(all) = super::list() else {
                    return false;
                };
                let (marked, pending) = super::system::with_mark(mark);
                let inside = self.members();
                let mut outside = super::family_in(&all, pid);
                outside.extend(marked);
                outside.retain(|process| !inside.contains(&process.pid));
                if outside.is_empty() && !pending {
                    return true;
                }
                for process in outside {
                    match self.take(process.pid) {
                        // It has ended.
                        Err(error) if error.raw_os_error() == Some(nix::libc::ESRCH) => {}
                        Err(_) => return false,
                        Ok(()) => {}
                    }
                }
            }
            false
        }

        /// Everything in this group and in the groups below it.
        pub fn members(&self) -> Vec<i32> {
            let mut members = Vec::new();
            for folder in self.folders() {
                let text = fs::read_to_string(folder.join("cgroup.procs")).unwrap_or_default();
                members.extend(text.lines().filter_map(|pid| pid.parse::<i32>().ok()));
            }
            members
        }

        /// This group and all groups below it, the deepest one last.
        fn folders(&self) -> Vec<PathBuf> {
            let mut folders = vec![self.0.clone()];
            let mut next = 0;
            while next < folders.len() {
                let inside = fs::read_dir(&folders[next]).into_iter().flatten().flatten();
                let inside =
                    inside.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
                folders.extend(inside.map(|entry| entry.path()).collect::<Vec<_>>());
                next += 1;
            }
            folders
        }

        /// Linux stops everything in this group and below it at once.
        pub fn kill(&self) {
            let _ = fs::write(self.0.join("cgroup.kill"), "1");
        }
    }

    impl Drop for Cage {
        fn drop(&mut self) {
            // After a kill it takes a moment until the groups are empty.
            for folder in self.folders().iter().rev() {
                for _ in 0..20 {
                    match fs::remove_dir(folder) {
                        Err(error) if error.kind() == std::io::ErrorKind::ResourceBusy => {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        _ => break,
                    }
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod cage {
    #[derive(Debug)]
    pub struct Cage;

    impl Cage {
        pub fn around(_: i32, _: &str) -> Option<Self> {
            None
        }

        pub fn members(&self) -> Vec<i32> {
            Vec::new()
        }

        pub fn kill(&self) {}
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
    use std::{fs, os::unix::fs::MetadataExt};

    #[cfg(test)]
    thread_local! {
        pub(super) static DURING_EXEC: std::cell::Cell<(i32, u8)> = const { std::cell::Cell::new((0, 0)) };
    }

    #[cfg(test)]
    fn during_exec(pid: i32) -> bool {
        DURING_EXEC.with(|test| {
            let (orphan, reads) = test.get();
            if pid != orphan || reads == 0 {
                return false;
            }
            test.set((orphan, reads - 1));
            true
        })
    }

    pub fn list() -> Option<Vec<Process>> {
        let folder = std::fs::read_dir("/proc").ok()?;
        Some(
            folder
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
                .filter_map(read)
                .collect(),
        )
    }

    /// The programs of this user that have `mark` in their environment. The
    /// environment can hold secrets, so nothing of it is kept.
    pub fn with_mark(mark: &str) -> (Vec<Process>, bool) {
        let Ok(ours) = fs::metadata("/proc/self") else {
            return (Vec::new(), false);
        };
        let user = ours.uid();
        let mut pending = false;
        let marked = |process: &Process| {
            #[cfg(test)]
            if during_exec(process.pid) {
                pending = true;
                return false;
            }
            let folder = format!("/proc/{}", process.pid);
            if !fs::metadata(&folder).is_ok_and(|data| data.uid() == user) {
                return false;
            }
            let Ok(environment) = fs::read(format!("{folder}/environ")) else {
                return false;
            };
            if environment.is_empty() {
                pending |= fs::read_to_string(format!("{folder}/stat"))
                    .is_ok_and(|stat| waiting_for_environment(&stat));
            }
            environment
                .split(|byte| *byte == 0)
                .any(|one| one == mark.as_bytes())
        };
        let Some(all) = list() else {
            return (Vec::new(), true);
        };
        (all.into_iter().filter(marked).collect(), pending)
    }

    pub(super) fn waiting_for_environment(stat: &str) -> bool {
        let Some(fields) = fields(stat) else {
            return false;
        };
        // PF_KTHREAD and PF_EXITING: neither has a new environment on its way.
        let inactive = 0x0020_0004;
        let Some(flags) = fields.get(6).and_then(|word| word.parse::<u32>().ok()) else {
            return false;
        };
        // Field 28 is the start of the stack, and 50 and 51 bound the environment.
        // During exec those can still be zero. After env -i the bounds are equal
        // and nonzero. Unequal bounds mean exec finished since the empty read.
        match (fields.get(25), fields.get(47), fields.get(48)) {
            (Some(stack), Some(start), Some(end)) => {
                flags & inactive == 0 && (*stack == "0" || *end == "0" || start != end)
            }
            _ => false,
        }
    }

    fn read(pid: i32) -> Option<Process> {
        parse(
            pid,
            &std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?,
        )
    }

    pub(super) fn parse(pid: i32, stat: &str) -> Option<Process> {
        let fields = fields(stat)?;
        Some(Process {
            pid,
            parent: fields.get(1)?.parse().ok()?,
            group: fields.get(2)?.parse().ok()?,
            started: fields.get(19)?.parse().ok()?,
        })
    }

    /// The name can hold spaces and brackets. Fields after it start at 3.
    fn fields(stat: &str) -> Option<Vec<&str>> {
        let (_, rest) = stat.rsplit_once(')')?;
        let fields: Vec<_> = rest.split_whitespace().collect();
        (!matches!(*fields.first()?, "Z" | "X")).then_some(fields)
    }
}

#[cfg(not(target_os = "linux"))]
mod system {
    use super::Process;
    use crate::query::{LONGEST, output};
    use std::{
        hash::{DefaultHasher, Hash, Hasher},
        time::Instant,
    };

    pub fn list() -> Option<Vec<Process>> {
        let text = output(
            "/bin/ps",
            &["-axo", "pid=,ppid=,pgid=,stat=,lstart="],
            Instant::now() + LONGEST,
        )?;
        let all: Vec<_> = text.lines().filter_map(parse).collect();
        (!all.is_empty()).then_some(all)
    }

    /// The programs of this user that have `mark` in their environment. The Mac
    /// does not show the environment of its own programs, such as `/bin/sh`.
    pub fn with_mark(mark: &str) -> (Vec<Process>, bool) {
        let Some(text) = output(
            "/bin/ps",
            &["-xEww", "-o", "pid=,command="],
            Instant::now() + LONGEST,
        ) else {
            return (Vec::new(), true);
        };
        let marked: Vec<i32> = text
            .lines()
            .filter(|line| line.split(' ').any(|word| word == mark))
            .filter_map(|line| line.split_whitespace().next()?.parse().ok())
            .collect();
        let Some(all) = list() else {
            return (Vec::new(), true);
        };
        (
            all.into_iter()
                .filter(|process| marked.contains(&process.pid))
                .collect(),
            false,
        )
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
        assert!(list().unwrap().iter().any(|process| process.pid == me));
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

    /// On a busy machine the program can be faster than we are. What it has
    /// started by then must not stay outside of the control group.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_late_control_group_holds_everything() {
        let command = AgentCommand {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "sh -c 'setsid sleep 15 & echo $! > \"$TMPDIR/orphan\"'
                setsid sleep 15 & echo $! > \"$TMPDIR/pid\"; wait"
                    .into(),
            ],
            env: Vec::new(),
        };
        let temp = tempfile::tempdir().unwrap();
        let started = Running::start(&command, temp.path(), temp.path(), &[]);
        let (mut running, _stdin, _stdout) = started.unwrap();
        if running.cage.take().is_none() {
            eprintln!("this machine gives us no control groups");
            return;
        }
        let read = |name: &str| -> Option<i32> {
            let text = std::fs::read_to_string(temp.path().join(name)).ok()?;
            text.trim().parse().ok()
        };
        let mut two = None;
        while two.is_none() {
            sleep(Duration::from_millis(10)).await;
            two = read("orphan").zip(read("pid"));
        }
        let (orphan, other) = two.unwrap();
        // Until now they were in the first one. Put them back where we are.
        let own = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let own = own.lines().find_map(|line| line.strip_prefix("0::/"));
        let own = std::path::Path::new("/sys/fs/cgroup").join(own.unwrap());
        for pid in [running.pid, orphan, other] {
            std::fs::write(own.join("cgroup.procs"), pid.to_string()).unwrap();
        }
        running.cage = cage::Cage::around(running.pid, &running.mark);
        let members = running.look().unwrap();
        for pid in [running.pid, orphan, other] {
            assert!(members.contains(&pid), "{pid} is not in {members:?}");
        }
        let report = running.stop(Duration::ZERO).await;
        assert!(report.left_running.is_empty(), "{report:?}");
        let all = list().unwrap();
        assert!(!all.iter().any(|one| one.pid == orphan || one.pid == other));
    }

    /// The program starts another one in a group of its own and ends at once.
    /// Nothing leads to the other one any more, and there is no control group.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_orphan_is_found_without_a_control_group() {
        let command = AgentCommand {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "setsid sleep 15 & echo $! > \"$TMPDIR/pid\"".into(),
            ],
            env: Vec::new(),
        };
        for attempt in 0..50 {
            let temp = tempfile::tempdir().unwrap();
            let started = Running::start(&command, temp.path(), temp.path(), &[]);
            let (mut running, _stdin, _stdout) = started.unwrap();
            running.cage = None;
            running.child.wait().await.unwrap();
            let orphan = std::fs::read_to_string(temp.path().join("pid")).unwrap();
            let orphan: i32 = orphan.trim().parse().unwrap();
            let started = started_in(&list().unwrap(), orphan).unwrap();
            if attempt == 0 {
                // Make sure the first two looks miss the mark, even on a fast
                // machine. The other starts race with the real exec.
                tokio::time::timeout(Duration::from_secs(2), async {
                    while !list()
                        .unwrap()
                        .iter()
                        .any(|process| process.pid == orphan && process.group == orphan)
                    {
                        sleep(Duration::from_millis(1)).await;
                    }
                })
                .await
                .unwrap();
                system::DURING_EXEC.set((orphan, 2));
            }
            let report = running.stop(Duration::ZERO).await;
            system::DURING_EXEC.set((0, 0));
            let left = started_in(&list().unwrap(), orphan) == Some(started);
            if left {
                let _ = kill(Pid::from_raw(orphan), Signal::SIGKILL);
            }
            assert!(
                !left && report.left_running.is_empty(),
                "start {attempt}: {report:?}"
            );
        }
    }

    /// The first look at the list of programs can fail. The other program has a
    /// group of its own and hides the mark, as the programs of a Mac do.
    #[tokio::test]
    async fn the_family_is_found_when_the_start_time_was_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let other = "env -i /usr/bin/perl -e 'setpgrp(0, 0); exec \"/bin/sleep\", \"300\"'";
        let command = AgentCommand {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), format!("{other} & wait").into()],
            env: Vec::new(),
        };
        let started = Running::start(&command, temp.path(), temp.path(), &[]);
        let (mut running, _stdin, _stdout) = started.unwrap();
        (running.cage, running.started) = (None, None);
        let leader = running.pid();
        let find = || {
            let all = list().unwrap().into_iter();
            all.filter(|one| one.parent == leader && one.group == one.pid)
                .map(|one| one.pid)
                .next()
        };
        let mut found = None;
        for _ in 0..100 {
            found = find();
            if found.is_some() {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
        let other = found.expect("the other program starts");
        let report = running.stop(Duration::from_millis(100)).await;
        assert!(report.left_running.is_empty());
        let left = list()
            .unwrap()
            .into_iter()
            .find(|process| process.pid == other);
        if left.is_some() {
            let _ = kill(Pid::from_raw(other), Signal::SIGKILL);
        }
        assert_eq!(left, None, "a program was left running");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_with_brackets_is_read_correctly() {
        let stat = "7 (a) b) S 3 5 5 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 4242 0 0";
        let found = system::parse(7, stat).unwrap();
        assert_eq!((found.parent, found.group, found.started), (3, 5, 4242));
        assert_eq!(system::parse(7, "7 (a) Z 3 5 5 0"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_empty_environment_is_distinguished_from_exec() {
        let output = std::process::Command::new("/bin/cat")
            .arg("/proc/self/stat")
            .env_clear()
            .output()
            .unwrap();
        assert!(output.status.success());
        let stat = String::from_utf8(output.stdout).unwrap();
        assert!(!system::waiting_for_environment(&stat));
        let (name, rest) = stat.rsplit_once(')').unwrap();
        let mut fields: Vec<_> = rest.split_whitespace().collect();
        assert_eq!(fields[47], fields[48]); // env_start and env_end
        assert_ne!(fields[48], "0");
        fields[48] = "0";
        assert!(system::waiting_for_environment(&format!(
            "{name}) {}",
            fields.join(" ")
        )));
    }
}
