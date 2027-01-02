//! The fence on Linux: bubblewrap.
//!
//! The whole disk can be read, and nothing can be written except the named
//! folders. `/run` and `/tmp` are empty, because the sockets of other programs
//! are there: Docker, systemd, D-Bus, tmux. A read-only disk does not stop a
//! program from talking to a socket. So Linux refuses to make Unix sockets
//! ([`calls`]). When the command needs its own ones, the sockets that exist
//! are covered instead.

use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs,
    io::Write,
    net::Shutdown,
    os::unix::{fs::FileTypeExt, net::UnixStream},
    path::{Path, PathBuf},
    time::Duration,
};

use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use tokio::process::Command;

use super::{Plan, Start, bubblewrap, calls, fence_program};
use crate::{Error, Result};

/// Line 1 comes as a socket, so it works in both directions. bubblewrap reads the
/// filter from it (4) and reports on it (3), and later the first step does (5).
/// The names of folders are private too, so they come on line 0 (see [`super::RUN`]).
const START: &str = r#"exec 3>&1 4<&1 5>&1 1>&2
if [ -n "$ESSORUN_OUTPUT" ]; then exec 1>"$ESSORUN_OUTPUT"; unset ESSORUN_OUTPUT; fi
exec "$0" --args 0 --json-status-fd 3 --seccomp 4 -- "$@""#;

const ALWAYS: &[&str] = &[
    "--unshare-user",
    "--disable-userns",
    "--unshare-pid",
    "--unshare-ipc",
    "--unshare-uts",
    "--unshare-cgroup-try",
    "--die-with-parent",
    "--new-session",
    "--cap-drop",
    "ALL",
    "--ro-bind",
    "/",
    "/",
    "--dev",
    "/dev",
    "--proc",
    "/proc",
    // It is in memory, so it must not grow without an end.
    "--size",
    "1073741824",
    "--tmpfs",
    "/tmp",
    "--tmpfs",
    "/run",
    "--size",
    "1073741824",
    "--tmpfs",
    "/var/tmp",
];

/// These are replaced as a whole.
const REPLACED: &[&str] = &["/tmp", "/run", "/var/tmp", "/dev", "/proc"];

pub async fn start(plan: &Plan, first_step: &[OsString]) -> Result<Start> {
    let bwrap = fence_program(
        "bwrap",
        "bubblewrap is missing. Install the package \"bubblewrap\"",
    )?;
    if let Some(reason) = bubblewrap::version_problem_async(bwrap.clone()).await {
        return Err(Error::NoFence(reason));
    }
    let mut command = Command::new("/bin/sh");
    command.args(["-c", START]).arg(bwrap);
    command.args(first_step).current_dir("/");
    let sockets = match plan.own_sockets {
        true => sockets(),
        false => BTreeSet::new(),
    };
    let mut input = Vec::new();
    for argument in arguments(plan, &sockets) {
        input.extend_from_slice(argument.as_encoded_bytes());
        input.push(0);
    }
    let (mut report, reporter) = UnixStream::pair()?;
    report.write_all(&calls::filter(plan.own_sockets))?;
    report.shutdown(Shutdown::Write)?;
    Ok(Start {
        command,
        input,
        report: report.into(),
        reporter: reporter.into(),
    })
}

struct Arguments(Vec<OsString>);

impl Arguments {
    fn add(&mut self, option: &str, paths: &[&Path]) {
        self.0.push(option.into());
        let paths = paths.iter().map(|path| path.as_os_str().to_owned());
        self.0.extend(paths);
    }

    /// Shows an empty folder or an empty file instead.
    fn cover(&mut self, path: &Path) {
        if path.is_dir() {
            self.add("--tmpfs", &[path]);
        } else {
            self.add("--dev-bind", &[Path::new("/dev/null"), path]);
        }
    }
}

fn arguments(plan: &Plan, sockets: &BTreeSet<PathBuf>) -> Vec<OsString> {
    let mut all = Arguments(ALWAYS.iter().map(OsString::from).collect());
    if !plan.internet {
        all.add("--unshare-net", &[]);
    } else if let Some(names) = name_lookup() {
        all.add("--ro-bind", &[&names, &names]);
    }

    let (mut outside, inside) = plan.hidden();
    outside.retain(|path| !replaced(path));
    outside.iter().for_each(|path| all.cover(path));
    let is_hidden = |path: &Path| outside.iter().any(|hidden| path.starts_with(hidden));
    for socket in sockets {
        if !replaced(socket) && !is_hidden(socket) && !plan.is_open(socket) {
            all.cover(socket);
        }
    }
    // They could be in a folder that was covered just now.
    for folder in &plan.readable {
        all.add("--ro-bind", &[folder, folder]);
    }
    for folder in &plan.writable {
        all.add("--bind", &[folder, folder]);
    }
    if let Some(file) = &plan.git_file {
        all.add("--ro-bind", &[file, file]);
    }
    inside.iter().for_each(|path| all.cover(path));
    for path in outside.iter().chain(&inside).filter(|path| path.is_dir()) {
        all.add("--remount-ro", &[path]);
    }
    all.add("--chdir", &[&plan.workspace]);
    all.0
}

fn replaced(path: &Path) -> bool {
    REPLACED.iter().any(|folder| path.starts_with(folder))
}

/// On many systems the addresses of the name servers are in a file below `/run`.
fn name_lookup() -> Option<PathBuf> {
    let file = Path::new("/etc/resolv.conf").canonicalize().ok()?;
    file.starts_with("/run").then_some(file)
}

/// All sockets on the disk on which a program of this machine listens now.
fn sockets() -> BTreeSet<PathBuf> {
    let text = fs::read("/proc/net/unix").unwrap_or_default();
    text.split(|byte| *byte == b'\n')
        .filter_map(socket_path)
        .filter_map(|path| path.canonicalize().ok())
        .filter(|path| {
            let kind = path.symlink_metadata().map(|data| data.file_type());
            kind.is_ok_and(|kind| kind.is_socket())
        })
        .collect()
}

/// The path is the last of eight fields, and it can hold spaces.
fn socket_path(line: &[u8]) -> Option<&Path> {
    use std::os::unix::ffi::OsStrExt;
    let start = line.iter().position(|byte| *byte == b'/')?;
    Some(Path::new(OsStr::from_bytes(&line[start..])))
}

/// bubblewrap reports the number of the first program in the fence.
pub fn first_program(reported: &[u8]) -> Option<i32> {
    let text = String::from_utf8_lossy(reported);
    let rest = &text[text.find("\"child-pid\"")?..];
    let number = rest.split([':', ',', '}']).nth(1)?;
    number.trim().parse().ok()
}

/// Stops bubblewrap and its first program, and with it everything in the fence.
/// The first program ends together with bubblewrap, but not yet in its first
/// moments: then it would wait forever. So it is stopped by name too.
pub fn stop(bwrap: i32) {
    let send = |pid, signal| kill(Pid::from_raw(pid), signal);
    // A program that is halted cannot start another one while we look. On a busy
    // machine it takes a while until it is halted.
    let _ = send(bwrap, Signal::SIGSTOP);
    for _ in 0..5000 {
        if matches!(state(bwrap), None | Some('T' | 'Z' | 'X')) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let children = fs::read_to_string(format!("/proc/{bwrap}/task/{bwrap}/children"));
    for child in children.unwrap_or_default().split_whitespace() {
        if let Ok(child) = child.parse() {
            let _ = send(child, Signal::SIGKILL);
        }
    }
    let _ = send(bwrap, Signal::SIGKILL);
}

/// False when a program is gone, or when only its number is left.
pub fn runs(pid: i32) -> bool {
    state(pid).is_some_and(|state| !matches!(state, 'Z' | 'X'))
}

fn state(pid: i32) -> Option<char> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name before it can hold brackets.
    stat[stat.rfind(')')? + 1..].trim_start().chars().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_names_the_first_program() {
        let report = b"{ \"child-pid\": 4711, \"cgroup-namespace\": 1 }\nready\n";
        assert_eq!(first_program(report), Some(4711));
        assert_eq!(first_program(b"ready\n"), None);
    }

    #[test]
    fn a_socket_with_spaces_is_found() {
        let line = b"0000000000000000: 00000002 00000000 00010000 0001 01 23 /a b/c d";
        assert_eq!(socket_path(line), Some(Path::new("/a b/c d")));
        let hidden = b"0000000000000000: 00000002 00000000 00010000 0001 01 23 @abstract";
        assert_eq!(socket_path(hidden), None);
        assert_eq!(socket_path(b"Num RefCount Protocol"), None);
    }

    #[test]
    fn a_hidden_folder_around_the_workspace_is_covered_first() {
        let plan = Plan {
            workspace: "/a/work".into(),
            git_file: None,
            readable: vec!["/a/work".into()],
            writable: vec!["/a/temp".into(), "/a/work".into()],
            hidden: vec!["/a".into(), "/a/work/key".into(), "/tmp/x".into()],
            internet: false,
            own_sockets: true,
        };
        let sockets = ["/a/socket", "/b/socket", "/a/work/socket"].map(PathBuf::from);
        let all = arguments(&plan, &sockets.into());
        let all: Vec<&str> = all.iter().filter_map(|arg| arg.to_str()).collect();
        let at = |words: &[&str]| all.windows(words.len()).position(|part| part == words);
        let opened = at(&["--bind", "/a/work", "/a/work"]);
        assert!(at(&["/dev/null", "/a"]).is_some() && at(&["/dev/null", "/a"]) < opened);
        assert!(at(&["/dev/null", "/a/work/key"]) > opened);
        assert!(at(&["/dev/null", "/b/socket"]).is_some());
        assert!(at(&["/dev/null", "/a/socket"]).is_none());
        assert!(at(&["/dev/null", "/a/work/socket"]).is_none());
        assert!(at(&["/dev/null", "/tmp/x"]).is_none());
        assert!(at(&["--unshare-net"]).is_some());
    }
}
