//! Finds and stops everything that a command started, on the Mac. There is no
//! closed list of programs there as in bubblewrap. A program can leave its group
//! and lose its parent within a moment, so there are several ways to find it:
//!
//! 1. Who started whom, and the process group. We look several times a second
//!    and remember what we saw.
//! 2. A mark in the environment. The Mac does not show it for its own programs.
//! 3. An open file that nobody else knows. Each program passes it on to the
//!    programs that it starts, except when it closes it.
//! 4. A program without a parent that is new since the start, and works in a
//!    folder of the command. Only for commands of the user, because at another
//!    time it could belong to an agent.
//!
//! A program that hides from all of them is missed. It stays in the fence: it
//! can still write only in the open folders.
//!
//! `crates/agent/src/process.rs` does the same for agents. This part also runs
//! on Linux, but only in tests.

use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use tokio::sync::oneshot;

use super::query::{LONGEST, output};

/// The name of the mark in the environment.
pub const MARK: &str = "ESSORUN_FENCE";
/// The number of the open file. Shells know only numbers with one digit.
const NUMBER: &str = "9";
/// Opens the file whose name comes first, and becomes the command after it.
pub const OPEN_FILE: &str = r#"exec 9<"$1" && shift && exec "$@""#;

const PS: &str = "/bin/ps";

/// How often we look while the command runs.
const PAUSE: Duration = Duration::from_millis(100);
const LONGEST_STOP: Duration = Duration::from_secs(10);
/// Without the first list nothing can start. Give a busy Mac more time and
/// retry if the list fails early.
const LONGEST_START: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Process {
    pid: i32,
    parent: i32,
    group: i32,
    /// The number of its user.
    user: u32,
    /// Tells programs apart that got the same number one after the other.
    started: String,
}

/// By number, with the start time.
type Programs = BTreeMap<i32, String>;

/// What tells the programs of one command apart from all others.
#[derive(Debug)]
pub struct Mark {
    /// A word that no other start has.
    pub word: String,
    /// The file that stays open. Its name holds the word.
    pub file: PathBuf,
    /// Only programs in these folders count for the last way.
    folders: Vec<PathBuf>,
    /// What ran before.
    before: Programs,
    /// The number of the user, who owns the file.
    user: u32,
}

impl Mark {
    /// `folder` is one that the command may read.
    pub fn new(folder: &Path, folders: Vec<PathBuf>) -> io::Result<Self> {
        Self::new_with(Path::new(PS), folder, folders)
    }

    fn new_with(ps: &Path, folder: &Path, folders: Vec<PathBuf>) -> io::Result<Self> {
        let all = first_list(ps, Instant::now() + LONGEST_START)
            .ok_or_else(|| io::Error::other("could not list programs before starting the fence"))?;
        let mut bytes = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let word: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let file = folder.join(format!(".essorun-{word}"));
        let mut new = OpenOptions::new();
        let new = new.write(true).create_new(true).open(&file)?;
        Ok(Self {
            word,
            file,
            folders,
            user: new.metadata()?.uid(),
            before: all.into_iter().map(|one| (one.pid, one.started)).collect(),
        })
    }

    fn is_new(&self, process: &Process) -> bool {
        self.before.get(&process.pid) != Some(&process.started)
    }

    /// Whether the open files of a program show that it is ours.
    fn is_on(&self, process: &Process, open: &OpenFiles) -> bool {
        let Some(open) = open.get(&process.pid) else {
            return false;
        };
        let alone = process.parent == 1 && self.is_new(process);
        let works_here = |folder: &PathBuf| Path::new(&open.folder).starts_with(folder);
        open.marked.ends_with(&self.word) || (alone && self.folders.iter().any(works_here))
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
    }
}

/// A family with a thread of its own. Looking takes time, and it must go on when
/// nobody waits any more. When this is dropped, everything is stopped.
#[derive(Debug)]
pub struct Watched {
    keep: mpsc::Sender<()>,
    done: oneshot::Receiver<()>,
}

impl Watched {
    /// Returns when everything has ended that we can find.
    pub async fn stop(self) {
        drop(self.keep);
        let _ = self.done.await;
    }
}

pub fn watch(first: i32, mark: Mark) -> io::Result<Watched> {
    let (keep, wait) = mpsc::channel::<()>();
    let (tell, done) = oneshot::channel();
    let work = move || {
        let mut family = Family::new(first, mark);
        while let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(PAUSE) {
            family.look();
        }
        family.stop();
        let _ = tell.send(());
    };
    std::thread::Builder::new().spawn(work)?;
    Ok(Watched { keep, done })
}

#[derive(Debug)]
struct Family {
    /// The first program. It leads the process group.
    first: i32,
    seen: Programs,
    mark: Mark,
}

impl Family {
    fn new(first: i32, mark: Mark) -> Self {
        Self {
            first,
            seen: Programs::new(),
            mark,
        }
    }

    /// Remembers what runs now.
    fn look(&mut self) {
        if let Some(all) = list(Instant::now() + LONGEST) {
            self.remember(&all);
        }
    }

    /// Returns when everything has ended that we can find, or after some
    /// seconds.
    fn stop(&mut self) {
        let end = Instant::now() + LONGEST_STOP;
        let lsof = ["/usr/sbin/lsof", "/usr/bin/lsof"]
            .into_iter()
            .map(Path::new)
            .find(|file| file.exists());
        self.stop_with(end, lsof);
    }

    fn stop_with(&mut self, end: Instant, lsof: Option<&Path>) {
        while Instant::now() < end && self.kill_all(end, lsof) != Some(0) {
            std::thread::sleep(
                Duration::from_millis(20).min(end.saturating_duration_since(Instant::now())),
            );
        }
    }

    fn remember(&mut self, all: &[Process]) {
        let now: BTreeMap<i32, &str> = all.iter().map(|one| (one.pid, &*one.started)).collect();
        if let Some(started) = now.get(&self.first) {
            let first = self.seen.entry(self.first);
            first.or_insert_with(|| (*started).to_owned());
        }
        loop {
            let before = self.seen.len();
            for process in all {
                // Another program can get a number only when its group is empty.
                // So a group whose leader has ended is still the same one.
                let ours = |pid| match now.get(&pid) {
                    Some(started) => self.seen.get(&pid).is_some_and(|seen| seen == started),
                    None => pid == self.first || self.seen.contains_key(&pid),
                };
                if ours(process.group) || ours(process.parent) {
                    self.seen.insert(process.pid, process.started.clone());
                }
            }
            if self.seen.len() == before {
                return;
            }
        }
    }

    /// Looks in every way. Returns None if a query did not answer.
    fn kill_all(&mut self, end: Instant, lsof: Option<&Path>) -> Option<usize> {
        let all = list(end)?;
        let mut known = self.kill_known(&all);
        let lost = self.lost(&all);
        if lost.is_empty() {
            return Some(known);
        }
        let marked = with_mark(&format!("{MARK}={}", self.mark.word), &lost, end);
        // Use the answer from ps while there is still time to check it. lsof
        // can take what is left of the stop budget.
        if let Some(pids) = marked.as_ref().filter(|pids| !pids.is_empty()) {
            known += self.kill_found(&all, end, |_, process| pids.contains(&process.pid))?;
        }
        let open = lsof.map_or_else(
            || Some(OpenFiles::new()),
            |lsof| open_files(lsof, &lost, end),
        );
        let found = self.kill_found(&all, end, |mark, process| {
            lost.contains(&process.pid)
                && open
                    .as_ref()
                    .is_some_and(|files| mark.is_on(process, files))
        })?;
        (marked.is_some() && open.is_some()).then_some(known + found)
    }

    fn kill_found(
        &mut self,
        before: &[Process],
        end: Instant,
        ours: impl Fn(&Mark, &Process) -> bool,
    ) -> Option<usize> {
        let now = list(end)?;
        for process in now.iter().filter(|one| ours(&self.mark, one)) {
            if before
                .iter()
                .any(|old| old.pid == process.pid && old.started == process.started)
            {
                self.seen.insert(process.pid, process.started.clone());
            }
        }
        Some(self.kill_known(&now))
    }

    /// Programs that could be ours, although nothing leads to them. A program
    /// whose parent has ended belongs to the first program of the system. So
    /// there is always such a one above all others that we do not know. Asking
    /// for its open files is slow, and most of the time there is none.
    fn lost(&self, all: &[Process]) -> Vec<i32> {
        let is_lost = |one: &&Process| {
            one.parent == 1
                && one.user == self.mark.user
                && self.mark.is_new(one)
                && self.seen.get(&one.pid) != Some(&one.started)
        };
        all.iter().filter(is_lost).map(|one| one.pid).collect()
    }

    fn kill_known(&mut self, all: &[Process]) -> usize {
        self.remember(all);
        let mut alive = 0;
        for process in all {
            let myself = process.pid.unsigned_abs() == std::process::id();
            if !myself && self.seen.get(&process.pid) == Some(&process.started) {
                let _ = kill(Pid::from_raw(process.pid), Signal::SIGKILL);
                alive += 1;
            }
        }
        alive
    }
}

/// What a program has open.
#[derive(Debug, Default, PartialEq, Eq)]
struct Open {
    /// The folder in which it works.
    folder: String,
    /// The file with our number.
    marked: String,
}

type OpenFiles = BTreeMap<i32, Open>;

/// Asks `lsof`, which belongs to the Mac.
fn open_files(lsof: &Path, pids: &[i32], end: Instant) -> Option<OpenFiles> {
    let pids = numbers(pids);
    let files = format!("cwd,{NUMBER}");
    // Without warnings, without looking up names, and everything has to fit.
    let args = [
        "-w", "-n", "-P", "-a", "-p", &pids, "-d", &files, "-F", "pfn",
    ];
    Some(parse_open_files(&output(lsof, &args, soon(end))?))
}

/// One field on each line, and its first letter says which one it is.
fn parse_open_files(text: &str) -> OpenFiles {
    let mut all = OpenFiles::new();
    let (mut pid, mut file) = (0, "");
    for line in text.lines() {
        let Some((kind, value)) = line.split_at_checked(1) else {
            continue;
        };
        match (kind, file) {
            ("p", _) => pid = value.parse().unwrap_or_default(),
            ("f", _) => file = value,
            ("n", "cwd") => all.entry(pid).or_default().folder = value.into(),
            ("n", NUMBER) => all.entry(pid).or_default().marked = value.into(),
            _ => {}
        }
    }
    all
}

fn numbers(pids: &[i32]) -> String {
    let pids: Vec<String> = pids.iter().map(i32::to_string).collect();
    pids.join(",")
}

/// Everything that runs on this machine, without programs that have ended.
fn list(end: Instant) -> Option<Vec<Process>> {
    ask_ps(Path::new(PS), soon(end))
}

fn first_list(ps: &Path, end: Instant) -> Option<Vec<Process>> {
    while Instant::now() < end {
        let all = ask_ps(ps, end);
        if all.is_some() {
            return all;
        }
        std::thread::sleep(
            Duration::from_millis(20).min(end.saturating_duration_since(Instant::now())),
        );
    }
    None
}

/// While a command runs or stops, one question may not take all the time.
fn soon(end: Instant) -> Instant {
    end.min(Instant::now() + LONGEST)
}

fn ask_ps(ps: &Path, end: Instant) -> Option<Vec<Process>> {
    let text = output(ps, &["-axo", "pid=,ppid=,pgid=,uid=,stat=,lstart="], end)?;
    let all: Vec<_> = text.lines().filter_map(parse).collect();
    // Even on an idle machine ps finds itself.
    (!all.is_empty()).then_some(all)
}

fn parse(line: &str) -> Option<Process> {
    let mut fields = line.split_whitespace();
    let mut number = || fields.next()?.parse().ok();
    let (pid, parent, group) = (number()?, number()?, number()?);
    let user = fields.next()?.parse().ok()?;
    if fields.next()?.starts_with('Z') {
        return None;
    }
    Some(Process {
        pid,
        parent,
        group,
        user,
        started: fields.collect::<Vec<_>>().join(" "),
    })
}

/// The Mac does not show the environment of its own programs, such as `/bin/sh`.
/// The environment can hold secrets, so nothing of it is kept.
fn with_mark(mark: &str, pids: &[i32], end: Instant) -> Option<Vec<i32>> {
    let options = if cfg!(target_os = "macos") {
        "-Eww"
    } else {
        "eww"
    };
    let text = output(
        PS,
        &[options, "-p", &numbers(pids), "-o", "pid=,command="],
        soon(end),
    )?;
    Some(
        text.lines()
            .filter(|line| line.split(' ').any(|word| word == mark))
            .filter_map(|line| line.split_whitespace().next()?.parse().ok())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::os::unix::{fs::PermissionsExt, process::CommandExt};

    use super::*;

    #[test]
    fn a_slow_helper_is_killed_and_collected() {
        let temp = tempfile::tempdir().unwrap();
        let pid = temp.path().join("pid");
        let start = Instant::now();
        let answer = output(
            "/bin/sh",
            &[
                "-c",
                "sleep 3 & printf '%s\\n' \"$$\" \"$!\" > \"$1\"; echo partial; wait",
                "sh",
                pid.to_str().unwrap(),
            ],
            start + Duration::from_millis(500),
        );
        let pids = fs::read_to_string(pid).unwrap();
        let mut pids = pids.lines().map(|pid| pid.parse().unwrap());
        assert_eq!(
            kill(Pid::from_raw(pids.next().unwrap()), None),
            Err(nix::errno::Errno::ESRCH)
        );
        assert_eq!(answer, None);
        assert!(start.elapsed() < Duration::from_secs(1));
        let forked = pids.next().unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        while list(end).unwrap().iter().any(|one| one.pid == forked) {
            assert!(Instant::now() < end, "the helper left a program running");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_helper_can_write_more_than_a_pipe_holds() {
        let answer = output(
            "/bin/dd",
            &["if=/dev/zero", "bs=65536", "count=16"],
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(answer.len(), 1024 * 1024);
        assert!(answer.bytes().all(|byte| byte == 0));
    }

    #[test]
    fn a_line_of_ps_is_read() {
        let line = "  12     1    12   501 Ss   Thu Dec 24 10:00:00 2026";
        let found = parse(line).unwrap();
        assert_eq!((found.pid, found.parent, found.group), (12, 1, 12));
        assert_eq!(found.user, 501);
        assert_eq!(found.started, "Thu Dec 24 10:00:00 2026");
        assert_eq!(parse("12 1 12 501 Z+ Thu Dec 24 10:00:00 2026"), None);
    }

    #[test]
    fn the_answer_of_lsof_is_read() {
        let text = "p12\nfcwd\nn/a b/c\nf9\nn/temp/.essorun-word\np13\nfcwd\nn/\n";
        let all = parse_open_files(text);
        let open = |folder: &str, marked: &str| Open {
            folder: folder.into(),
            marked: marked.into(),
        };
        assert_eq!(all[&12], open("/a b/c", "/temp/.essorun-word"));
        assert_eq!(all[&13], open("/", ""));
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn a_number_that_was_used_again_is_not_ours() {
        let process = |pid, parent, group, started: &str| Process {
            pid,
            parent,
            group,
            user: 501,
            started: started.into(),
        };
        let temp = tempfile::tempdir().unwrap();
        let mark = Mark::new(temp.path(), Vec::new()).unwrap();
        let mut family = Family::new(1000, mark);
        // The second one leads a group of its own.
        let first = [process(1000, 1, 1000, "a"), process(1001, 1000, 1001, "a")];
        family.remember(&first);
        // Both have ended. One child of the second one is left, and another
        // program has the number of the first one.
        let later = [
            process(1002, 1, 1001, "b"),
            process(1000, 1, 1000, "c"),
            process(1003, 1000, 1000, "c"),
        ];
        family.remember(&later);
        let seen: Vec<i32> = family.seen.keys().copied().collect();
        assert_eq!(seen, [1000, 1001, 1002]);
        assert_eq!(family.seen[&1000], "a");
    }

    /// Starts a script as on the Mac, without a fence, and stops its family.
    /// Nobody looks before that. Returns how many programs are left of those
    /// that wrote their number into `$OUT`.
    fn left_after_stop(
        script: &str,
        expected: usize,
        stop: impl FnOnce(&mut Family, &Path),
    ) -> usize {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let out = folder.join("pids");
        let work = folder.join("work");
        fs::create_dir(&work).unwrap();
        let mark = Mark::new(&folder, vec![work.clone()]).unwrap();
        // It hides the environment, as the Mac does for its own programs.
        let script = format!(
            "alone='use POSIX; fork and exit; setsid(); open F, \">>\", $ARGV[0];
                syswrite F, \"$$\\n\"; close F; exec \"sleep\", \"300\"'
             {script}"
        );
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", OPEN_FILE, "sh"])
            .arg(&mark.file)
            .args(["env", "-i", "/bin/sh", "-c", &script, "sh"])
            .arg(&out)
            .arg(&mark.word)
            .current_dir(&work)
            .process_group(0)
            .spawn()
            .unwrap();
        let end = Instant::now() + LONGEST_STOP;
        let pids = loop {
            let text = fs::read_to_string(&out).unwrap_or_default();
            let pids: Vec<i32> = text.lines().filter_map(|pid| pid.parse().ok()).collect();
            if pids.len() >= expected || Instant::now() >= end {
                break pids;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let alive = || {
            let all = list(Instant::now() + LONGEST).unwrap();
            all.into_iter()
                .filter(|one| pids.contains(&one.pid))
                .count()
        };
        let before = alive();
        let mut family = Family::new(child.id() as i32, mark);
        stop(&mut family, &folder);
        let left = alive();
        for pid in pids {
            let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
        }
        let _ = child.kill();
        child.wait().unwrap();
        assert_eq!(before, expected);
        left
    }

    #[test]
    fn programs_without_group_parent_and_mark_are_found() {
        // In the group. Alone, with the open file, in another folder. Alone, in
        // the folder of the command, without the open file.
        let script = r#"
            sleep 300 & echo $! >> "$1"
            (cd / && perl -e "$alone" "$1")
            perl -e "$alone" "$1" 9<&-
            wait"#;
        assert_eq!(left_after_stop(script, 3, |family, _| family.stop()), 0);
    }

    /// This is what the Mac does not cover: a program that leaves its group and
    /// its parent before we look, closes all files, works in another folder, and
    /// whose environment is not shown.
    #[test]
    fn a_program_that_hides_in_every_way_is_missed() {
        let script = r#"(cd / && perl -e "$alone" "$1" 9<&-); sleep 300"#;
        assert_eq!(left_after_stop(script, 1, |family, _| family.stop()), 1);
    }

    /// Works in the folder in which it lies.
    fn fake_tool(folder: &Path, name: &str, script: &str) -> PathBuf {
        let tool = folder.join(name);
        fs::write(
            &tool,
            format!("#!/bin/sh\ncd -- \"${{0%/*}}\" || exit 1\n{script}\n"),
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        tool
    }

    #[test]
    fn a_hanging_lsof_does_not_hold_up_stopping_known_programs() {
        let script = r#"sleep 300 & echo $! >> "$1"; (cd / && perl -e "$alone" "$1" 9<&-); wait"#;
        let mut elapsed = Duration::ZERO;
        let mut asked = false;
        let left = left_after_stop(script, 2, |family, folder| {
            let lsof = fake_tool(folder, "lsof", "touch asked; exec /bin/sleep 3");
            let start = Instant::now();
            family.stop_with(start + Duration::from_secs(1), Some(&lsof));
            elapsed = start.elapsed();
            asked = folder.join("asked").exists();
        });
        assert!(asked);
        assert_eq!(left, 1);
        assert!(elapsed < Duration::from_secs(2), "stop took {elapsed:?}");
    }

    #[test]
    fn a_helper_that_hangs_once_is_asked_again() {
        let script = r#"perl -e "$alone" "$1" 9<&-; wait"#;
        let left = left_after_stop(script, 1, |family, folder| {
            let lsof = fake_tool(
                folder,
                "lsof",
                r#"
                if [ ! -f asked ]; then
                    touch asked
                    exec /bin/sleep 6
                fi
                printf 'p%s\nfcwd\nn%s/work\n' "$(cat pids)" "$PWD"
            "#,
            );
            family.stop_with(Instant::now() + Duration::from_secs(5), Some(&lsof));
        });
        assert_eq!(left, 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_marked_orphan_is_stopped_before_a_slow_open_file_query() {
        let script = r#"
            (cd / && ESSORUN_FENCE="$2" perl -e "$alone" "$1" 9<&-)
            (cd / && perl -e "$alone" "$1" 9<&-)
            wait"#;
        let left = left_after_stop(script, 2, |family, folder| {
            let lsof = fake_tool(folder, "lsof", "touch asked; exec /bin/sleep 3");
            family.stop_with(Instant::now() + Duration::from_secs(1), Some(&lsof));
            assert!(folder.join("asked").exists());
        });
        assert_eq!(left, 1);
    }

    #[test]
    fn a_slow_first_list_does_not_fail_the_start() {
        let temp = tempfile::tempdir().unwrap();
        let ps = fake_tool(temp.path(), "ps", r#"/bin/sleep 6; exec /bin/ps "$@""#);
        let mark = Mark::new_with(&ps, temp.path(), Vec::new()).unwrap();
        let me = std::process::id().cast_signed();
        assert!(mark.before.contains_key(&me));
    }

    #[test]
    fn a_first_list_that_fails_once_is_asked_again() {
        let temp = tempfile::tempdir().unwrap();
        let script = r#"[ -f asked ] || { touch asked; exit 2; }; exec /bin/ps "$@""#;
        let ps = fake_tool(temp.path(), "ps", script);
        let mark = Mark::new_with(&ps, temp.path(), Vec::new()).unwrap();
        let me = std::process::id().cast_signed();
        assert!(mark.before.contains_key(&me));
    }
}
