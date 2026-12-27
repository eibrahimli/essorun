//! Starts Git so that nothing in a workspace can start a program.
//!
//! Git never looks for its folder by itself: an agent could have replaced it.
//! Commands that read files of a workspace run in the fence ([`crate::stage`]).
//! All others get only the Git folder of the project, which agents cannot
//! change, and run here.

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::OnceLock,
    time::Duration,
};

use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::{sleep, timeout},
};

use crate::{Error, Result, program};

tokio::task_local! {
    /// The folder for temporary files that the programs get. By this folder, a new
    /// daemon finds the programs that a killed one has left behind.
    pub static TEMP: Option<PathBuf>;
}

/// Like `tokio::spawn`, but the programs that this work starts keep the folder of
/// [`with_temp`](crate::with_temp).
pub fn spawn<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    let temp = TEMP.try_with(Clone::clone).unwrap_or_default();
    #[cfg(debug_assertions)]
    let work = crate::testing::PLAIN_GIT.scope(
        crate::testing::PLAIN_GIT
            .try_with(|plain| *plain)
            .unwrap_or(false),
        work,
    );
    tokio::spawn(TEMP.scope(temp, work))
}

/// For one Git command. Large projects need time.
pub const LONGEST: Duration = Duration::from_secs(10 * 60);

/// These settings are stronger than all settings of the user and the project.
const SETTINGS: &[(&str, &str)] = &[
    // Nothing starts by itself.
    ("core.hooksPath", "/dev/null"),
    ("core.fsmonitor", "false"),
    ("core.pager", "cat"),
    ("core.askPass", ""),
    ("credential.interactive", "false"),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
    ("commit.gpgSign", "false"),
    ("submodule.recurse", "false"),
    ("fetch.recurseSubmodules", "false"),
    ("diff.ignoreSubmodules", "all"),
    // Nothing extra is written into the Git folder of the user.
    ("fetch.writeCommitGraph", "false"),
    ("worktree.useRelativePaths", "false"),
    ("core.splitIndex", "false"),
    ("core.untrackedCache", "false"),
    // Settings that would make our commands fail.
    ("core.safecrlf", "false"),
    ("i18n.commitEncoding", "UTF-8"),
    ("pack.packSizeLimit", "0"),
];

/// The environment for every Git command. `more` are settings for this one.
pub fn environment(git_folder: &Path, more: &[(&str, &OsStr)]) -> Vec<(OsString, OsString)> {
    let mut all: Vec<(OsString, OsString)> = Vec::new();
    let mut set = |name: &str, value: &OsStr| all.push((name.into(), value.into()));
    set("GIT_DIR", git_folder.as_os_str());
    for (name, value) in [
        ("LC_ALL", "C"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ASKPASS", ""),
        ("SSH_ASKPASS_REQUIRE", "never"),
        ("GCM_INTERACTIVE", "never"),
        ("GIT_EDITOR", "false"),
        ("GIT_PAGER", "cat"),
        ("GIT_ADVICE", "0"),
    ] {
        set(name, OsStr::new(value));
    }
    let count = SETTINGS.len() + more.len();
    set("GIT_CONFIG_COUNT", OsStr::new(&count.to_string()));
    let settings = SETTINGS
        .iter()
        .map(|(name, value)| (*name, OsStr::new(value)));
    for (number, (name, value)) in settings.chain(more.iter().copied()).enumerate() {
        set(&format!("GIT_CONFIG_KEY_{number}"), OsStr::new(name));
        set(&format!("GIT_CONFIG_VALUE_{number}"), value);
    }
    all
}

pub fn path() -> Result<PathBuf> {
    static REAL: OnceLock<Option<PathBuf>> = OnceLock::new();
    let git = program("git").ok_or_else(|| Error::Git {
        what: "start",
        reason: "it is not installed".into(),
    })?;
    // On the Mac, this one is only a guide that looks for the real one each time.
    if cfg!(target_os = "macos") && git == Path::new("/usr/bin/git") {
        let real = REAL.get_or_init(|| {
            let mut guide = std::process::Command::new("/usr/bin/xcrun");
            let answer = guide.args(["--find", "git"]).output().ok()?;
            let real = PathBuf::from(line(&answer.stdout));
            (real.is_absolute() && real.is_file()).then_some(real)
        });
        return Ok(real.clone().unwrap_or(git));
    }
    Ok(git)
}

/// What a command reads.
pub enum Input {
    Nothing,
    Text(Vec<u8>),
    File(File),
}

pub struct Answer {
    pub status: ExitStatus,
    pub output: Vec<u8>,
    pub errors: Vec<u8>,
}

/// Git for one Git folder.
#[derive(Debug, Clone)]
pub struct Git {
    folder: PathBuf,
    objects: PathBuf,
    local_only: bool,
}

impl Git {
    pub fn new(git_folder: &Path) -> Self {
        Self {
            folder: git_folder.to_owned(),
            objects: git_folder.join("objects"),
            local_only: false,
        }
    }

    pub fn local(git_folder: &Path) -> Self {
        Self {
            local_only: true,
            ..Self::new(git_folder)
        }
    }

    pub fn with_objects(mut self, objects: PathBuf) -> Self {
        self.objects = objects;
        self
    }

    pub fn objects(&self) -> &Path {
        &self.objects
    }

    /// The Git folder is named, and there is no work tree. So the current folder
    /// is one in which nothing can be found.
    pub fn command<A: AsRef<OsStr>>(&self, args: &[A]) -> Result<Command> {
        self.command_with(args, &[])
    }

    pub fn command_with<A: AsRef<OsStr>>(
        &self,
        args: &[A],
        settings: &[(&str, &OsStr)],
    ) -> Result<Command> {
        let mut command = clean_command("/bin/sh".as_ref());
        command.envs(environment(&self.folder, settings));
        if self.local_only {
            local_only(&mut command);
        }
        if self.objects != self.folder.join("objects") {
            command.env("GIT_OBJECT_DIRECTORY", &self.objects);
        }
        // The daemon closes everything that it makes to other users. In the
        // folder of the user, Git has to do what it does for the user.
        command.args(["-c", r#"umask "$0" && exec "$@""#, &self.umask()]);
        command.arg(path()?).args(args).current_dir("/");
        Ok(command)
    }

    /// The rights that new files do not get. We do not know the setting of the
    /// user, but the folder of all objects was made with it. Git itself adds what
    /// `core.sharedRepository` says.
    fn umask(&self) -> String {
        let folder = self.folder.join("objects");
        let common = fs::read_to_string(self.folder.join("commondir"));
        let folder = match common {
            Ok(common) => self.folder.join(common.trim_end()).join("objects"),
            Err(_) => folder,
        };
        let mode = folder
            .metadata()
            .map_or(0o700, |data| data.permissions().mode());
        format!("{:03o}", !mode & 0o077)
    }

    /// `None` when Git says no.
    pub async fn ask<A: AsRef<OsStr>>(&self, args: &[A]) -> Result<Option<Vec<u8>>> {
        let answer = run(self.command(args)?, Input::Nothing).await?;
        Ok(answer.status.success().then_some(answer.output))
    }

    /// `what` completes the sentence "Git could not ...".
    pub async fn run<A: AsRef<OsStr>>(&self, what: &'static str, args: &[A]) -> Result<Vec<u8>> {
        // Another Git command holds a lock for a very short time.
        for pause in 1..=20 {
            let answer = run(self.command(args)?, Input::Nothing).await?;
            if answer.status.success() {
                return Ok(answer.output);
            }
            if !is_busy(&answer.errors) || pause == 20 {
                return Err(problem(what, &answer.errors));
            }
            sleep(Duration::from_millis(10 * pause)).await;
        }
        unreachable!("the last round returns")
    }

    pub async fn feed<A: AsRef<OsStr>>(
        &self,
        what: &'static str,
        args: &[A],
        input: Input,
    ) -> Result<Vec<u8>> {
        let answer = run(self.command(args)?, input).await?;
        if !answer.status.success() {
            return Err(problem(what, &answer.errors));
        }
        Ok(answer.output)
    }

    /// The number of the commit to which exactly this name leads.
    pub async fn commit_of(&self, full_name: &str) -> Result<Option<String>> {
        let there = ["show-ref", "--verify", "--quiet", full_name];
        if self.ask(&there).await?.is_none() {
            return Ok(None);
        }
        let commit = format!("{full_name}^{{commit}}");
        let found = self
            .ask(&["rev-parse", "--verify", "--quiet", &commit])
            .await?;
        Ok(found.map(|output| line(&output)))
    }
}

/// Reading a partial clone must not download objects into the user's Git data.
pub fn local_only(command: &mut Command) {
    command.env("GIT_OPTIONAL_LOCKS", "0");
    command.env("GIT_NO_LAZY_FETCH", "1");
    // Older Git versions can still try a fetch. No transport can run.
    command.env("GIT_ALLOW_PROTOCOL", "");
}

#[allow(unsafe_code)]
pub fn background(command: &mut Command) {
    use nix::libc;
    // Only the child changes priority. These calls use integer arguments and
    // run before exec, so Git and all of its children inherit the priority.
    unsafe {
        command.pre_exec(|| {
            libc::nice(10);
            #[cfg(target_os = "linux")]
            {
                const PROCESS: libc::c_int = 1;
                const IDLE: libc::c_int = 3 << 13;
                libc::syscall(libc::SYS_ioprio_set as libc::c_long, PROCESS, 0, IDLE);
            }
            #[cfg(target_os = "macos")]
            libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, libc::PRIO_DARWIN_BG);
            Ok(())
        });
    }
}

/// Git as the user would start it, but without the variables that could lead it
/// somewhere else.
pub fn plain_command() -> Result<Command> {
    Ok(clean_command(&path()?))
}

pub fn clean_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    command.env_remove("EMAIL");
    let _ = TEMP.try_with(|temp| {
        if let Some(temp) = temp {
            command.env("TMPDIR", temp);
        }
    });
    command
}

pub async fn run(command: Command, input: Input) -> Result<Answer> {
    let answer = run_for(LONGEST, command, input).await?;
    answer.ok_or_else(|| Error::Git {
        what: "finish its work",
        reason: "it took too long".into(),
    })
}

/// `None` when the time was over. Then the command and everything in its group
/// was stopped.
pub async fn run_for(longest: Duration, command: Command, input: Input) -> Result<Option<Answer>> {
    start(longest, command, input, false).await
}

/// The same for a command that goes to another machine with the login of the
/// user. Nothing that it started may stay behind.
pub async fn run_alone(
    longest: Duration,
    command: Command,
    input: Input,
) -> Result<Option<Answer>> {
    start(longest, command, input, true).await
}

async fn start(
    longest: Duration,
    mut command: Command,
    input: Input,
    end_all: bool,
) -> Result<Option<Answer>> {
    let (stdin, text) = match input {
        Input::Nothing => (Stdio::null(), None),
        Input::File(file) => (file.into(), None),
        Input::Text(text) => (Stdio::piped(), Some(text)),
    };
    let mut child = command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let mut group = Group(child.id().and_then(|pid| i32::try_from(pid).ok()));
    if let (Some(mut stdin), Some(text)) = (child.stdin.take(), text) {
        tokio::spawn(async move { stdin.write_all(&text).await });
    }
    let output = collect(child.stdout.take());
    let errors = collect(child.stderr.take());
    let Ok(status) = timeout(longest, child.wait()).await else {
        // Git removes its locks and temporary files when it is asked to end.
        group.signal(Signal::SIGTERM);
        if timeout(Duration::from_secs(3), child.wait()).await.is_err() {
            group.signal(Signal::SIGKILL);
            child.wait().await?;
        }
        return Ok(None);
    };
    if end_all {
        // The system gives a number to somebody else only after it went through
        // all others, so this can only reach what is left of the group.
        group.signal(Signal::SIGKILL);
    }
    // The number belongs to nobody any more.
    group.0 = None;
    Ok(Some(Answer {
        status: status?,
        output: finish(output).await,
        errors: finish(errors).await,
    }))
}

type Collected = (
    tokio::task::JoinHandle<()>,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
);

fn collect(from: Option<impl AsyncRead + Unpin + Send + 'static>) -> Collected {
    let all = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let task = tokio::spawn({
        let all = all.clone();
        async move {
            let Some(mut from) = from else { return };
            let mut piece = [0; 8 * 1024];
            while let Ok(length @ 1..) = from.read(&mut piece).await {
                if let Ok(mut all) = all.lock() {
                    all.extend_from_slice(&piece[..length]);
                }
            }
        }
    });
    (task, all)
}

/// SSH can keep a connection open in the background and hold the pipe. So after
/// the end of Git we wait only for what is already there.
async fn finish((mut task, all): Collected) -> Vec<u8> {
    if timeout(Duration::from_millis(500), &mut task)
        .await
        .is_err()
    {
        task.abort();
    }
    all.lock()
        .map(|mut all| std::mem::take(&mut *all))
        .unwrap_or_default()
}

/// Stops a process group when nobody waits for it any more.
struct Group(Option<i32>);

impl Group {
    fn signal(&self, signal: Signal) {
        if let Some(group) = self.0 {
            let _ = killpg(Pid::from_raw(group), signal);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(Signal::SIGKILL);
    }
}

/// Another Git command works in the same project at this moment. Trying again
/// helps.
pub fn is_busy(errors: &[u8]) -> bool {
    let text = String::from_utf8_lossy(errors);
    // A worktree that is being made or removed has no commit for a moment.
    let half_ready = text.contains("bad object worktrees/");
    half_ready
        || (text.contains(".lock'") && text.contains("File exists"))
        || text.contains("could not create directory of")
        || (text.contains("cannot lock ref") && text.contains("but expected"))
}

pub fn problem(what: &'static str, errors: &[u8]) -> Error {
    Error::Git {
        what,
        reason: readable(&String::from_utf8_lossy(errors)),
    }
}

/// Error texts of Git for the user: short, without its prefixes, and without
/// addresses, because an address can hold a password.
pub fn readable(errors: &str) -> String {
    const MOST: usize = 600;
    let mut text = String::new();
    for line in errors.lines().filter(|line| !line.starts_with("hint:")) {
        let line = ["fatal: ", "error: "]
            .iter()
            .fold(line.trim(), |line, start| line.trim_start_matches(start));
        if line.is_empty() || text.len() > MOST {
            continue;
        }
        if !text.is_empty() {
            text.push_str(". ");
        }
        let words = line.split(' ').map(|word| match word.contains("://") {
            true => "(address)",
            false => word,
        });
        text.push_str(&words.collect::<Vec<_>>().join(" "));
    }
    if text.is_empty() {
        text.push_str("it gave no reason");
    }
    match text.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text,
    }
}

/// The output without the line break at its end.
pub fn line(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    text.strip_suffix('\n').unwrap_or(&text).to_owned()
}

/// The parts of an output in which a zero byte ends each part.
pub fn parts(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
}

/// The path in a gitlink entry from `ls-tree` or `ls-files --stage`.
pub fn gitlink_path(entry: &[u8]) -> Option<&[u8]> {
    entry.strip_prefix(b"160000 ")?;
    let tab = entry.iter().position(|&byte| byte == b'\t')?;
    Some(&entry[tab + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_not_shown() {
        let text = "fatal: unable to access 'https://me:secret@example.org/x/': no\nhint: try\n";
        assert_eq!(readable(text), "unable to access (address) no");
        assert_eq!(readable(""), "it gave no reason");
        assert!(readable(&"\u{e4}".repeat(5000)).len() < 1300);
    }
}
