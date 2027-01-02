//! Runs a command of the user, such as `npm test`, so that it can write only in
//! the workspace. The command itself comes from the user, but the code that it
//! starts may come from an agent.
//!
//! Linux uses bubblewrap ([`linux`]), the Mac its built-in sandbox ([`mac`]).
//! Both start the same small step inside the fence first. It reports "ready"
//! and then becomes the command. Without this word the command never started,
//! so a broken fence is never mistaken for a command that failed.

pub mod bubblewrap;
mod calls;
mod family;
mod linux;
mod mac;
mod output;
mod query;

use std::{
    ffi::{OsStr, OsString},
    io::{ErrorKind, PipeWriter, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    pin::{Pin, pin},
    process::{ExitStatus, Stdio},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt},
    net::unix::pipe,
    process::{Child, Command},
    sync::oneshot,
    time::{Instant, sleep, timeout, timeout_at},
};

use crate::{Error, Result, blocking, program};
use output::Tail;

/// What a command may do.
#[derive(Debug, Clone)]
pub struct Fence {
    /// The command runs here, and may write here.
    pub workspace: PathBuf,
    /// For temporary files. The command may write here.
    pub temp: PathBuf,
    pub cache: Option<Cache>,
    /// The command may not read these.
    pub hidden: Vec<PathBuf>,
    /// Only for setup commands.
    pub internet: bool,
    /// The command may make Unix sockets, which some programs use to talk to
    /// their own parts. Normally false. Linux cannot allow only its own ones: the
    /// command can then also talk to a program that makes its socket later, in a
    /// folder that is not hidden, and with internet to every one without a file.
    /// The Mac does not need this, and always allows only its own ones.
    pub own_sockets: bool,
    /// After this time, everything that the command started is stopped.
    pub longest: Duration,
}

/// A package cache that belongs to Essorun. The folder must exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cache {
    /// For setup commands, which fill it.
    Write(PathBuf),
    /// For check commands. They run code of the agent, which must not change
    /// what later sessions use.
    Read(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub ended: Ended,
    /// The last part of what the command wrote, both normal and error output.
    pub output: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Well,
    Badly { code: Option<i32> },
    TooLate,
}

/// Runs inside the fence, and reports on line 5. The command gets an empty input
/// and cannot use this line.
const FIRST_STEP: &str = r#"echo ready >&5 && exec 5>&- 0</dev/null && exec "$@""#;
/// Every user of the machine can see how programs were started, but not their
/// environment. So the command of the user comes in a variable, and is not
/// passed on to other programs.
const RUN: &str = r#"essorun_command=$ESSORUN_COMMAND; unset ESSORUN_COMMAND
eval "$essorun_command""#;
const COMMAND: &str = "ESSORUN_COMMAND";
/// Where the normal output goes, for the shells that start the fence.
const OUTPUT: &str = "ESSORUN_OUTPUT";
const READY: &str = "ready";

/// Nothing is started when the fence does not work, so trying again is safe.
/// It helps when a socket that we wanted to cover was gone a moment later.
const TRIES: u32 = 3;

/// How long we wait until Linux has cleaned up programs that were killed.
const CLEANING_UP: Duration = Duration::from_secs(10);
const LAST_REPORT: Duration = Duration::from_secs(1);
const REAP_FIRST: Duration = Duration::from_secs(1);

/// Logins of programs, in the home folder. No command may read them. Some are
/// folders in which a program puts its sockets.
const LOGINS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".codex",
    ".claude",
    ".claude.json",
    ".cursor",
    ".gemini",
    ".docker",
    ".colima",
    ".lima",
    ".orbstack",
    ".rd",
    ".kube",
    ".netrc",
    ".npmrc",
    ".yarnrc.yml",
    ".pypirc",
    ".pgpass",
    ".my.cnf",
    ".git-credentials",
    ".vault-token",
    ".terraform.d",
    ".password-store",
    ".bash_history",
    ".zsh_history",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".gem/credentials",
    ".mozilla",
    ".config/anthropic",
    ".config/chromium",
    ".config/gcloud",
    ".config/gh",
    ".config/git/credentials",
    ".config/glab-cli",
    ".config/google-chrome",
    ".config/op",
    ".config/opencode",
    ".config/rclone",
    ".local/share/keyrings",
    ".local/share/opencode",
    "Library/Application Support/Claude",
    "Library/Application Support/Firefox",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/com.apple.TCC",
    "Library/Cookies",
    "Library/Keychains",
    "Library/Messages",
    "Library/Safari",
];

/// The same, when the user chose another place. Then it stands in a variable.
/// Some of them name several files.
const MOVED_LOGINS: &[&str] = &[
    "CODEX_HOME",
    "CLAUDE_CONFIG_DIR",
    "GEMINI_CLI_HOME",
    "GH_CONFIG_DIR",
    "GLAB_CONFIG_DIR",
    "GNUPGHOME",
    "DOCKER_CONFIG",
    "KUBECONFIG",
    "AWS_CONFIG_FILE",
    "AWS_SHARED_CREDENTIALS_FILE",
    "AZURE_CONFIG_DIR",
    "CLOUDSDK_CONFIG",
    "NETRC",
    "NPM_CONFIG_USERCONFIG",
    "npm_config_userconfig",
    "PASSWORD_STORE_DIR",
    "PGPASSFILE",
];

const PASSED_ON: &[&str] = &[
    "HOME", "USER", "LOGNAME", "SHELL", "PATH", "TERM", "LANG", "TZ",
];

/// Leads package managers to a folder in the cache.
const CACHES: &[(&str, &str)] = &[
    ("XDG_CACHE_HOME", "xdg"),
    ("npm_config_cache", "npm"),
    ("npm_config_store_dir", "pnpm"),
    ("pnpm_config_store_dir", "pnpm"),
    ("YARN_CACHE_FOLDER", "yarn"),
    ("YARN_GLOBAL_FOLDER", "yarn-global"),
    ("COREPACK_HOME", "corepack"),
    ("BUN_INSTALL_CACHE_DIR", "bun"),
    ("PIP_CACHE_DIR", "pip"),
    ("UV_CACHE_DIR", "uv"),
    ("UV_PYTHON_INSTALL_DIR", "uv-python"),
    ("CARGO_HOME", "cargo"),
    ("GOMODCACHE", "go-mod"),
    ("GOCACHE", "go-build"),
];

/// These programs refuse to work when they cannot write their cache. So they
/// get an empty one when there is no other. Nothing that matters is missing then.
const WITHOUT_CACHE: &[(&str, &str)] = &[
    ("XDG_CACHE_HOME", "cache/xdg"),
    ("npm_config_cache", "cache/npm"),
    ("GOCACHE", "cache/go-build"),
];

/// The same, when the cache can only be read.
const NOT_READ_ONLY: &[(&str, &str)] = &[
    ("GOCACHE", "cache/go-build"),
    ("UV_CACHE_DIR", "cache/uv"),
    ("npm_config_logs_dir", "cache/npm-logs"),
];

/// A program that runs inside the fence.
pub(crate) struct Inside {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    /// Git needs to read the workspace, but not to write in it.
    pub may_write: bool,
    /// Where the normal output goes. Without a file it is mixed with the error
    /// output, in the order in which both came.
    pub output: Option<PathBuf>,
    pub background: bool,
}

/// Real folders, without links. The sandboxes compare real folders only.
#[derive(Debug)]
pub(super) struct Plan {
    workspace: PathBuf,
    /// The `.git` file of the workspace, when it is still a file.
    git_file: Option<PathBuf>,
    /// The command needs these, also when they are in a hidden folder.
    readable: Vec<PathBuf>,
    /// A folder can be in both lists. Then it can be written. The first one is
    /// for temporary files.
    writable: Vec<PathBuf>,
    hidden: Vec<PathBuf>,
    internet: bool,
    own_sockets: bool,
}

impl Plan {
    fn is_open(&self, path: &Path) -> bool {
        let mut open = self.readable.iter().chain(&self.writable);
        open.any(|folder| path.starts_with(folder))
    }

    /// Only a command that may write in the workspace is alone in it.
    async fn mark(&self, alone: bool) -> Result<Option<family::Mark>> {
        if !cfg!(target_os = "macos") {
            return Ok(None);
        }
        let temp = self.writable[0].clone();
        let mut folders = vec![temp.clone()];
        if alone {
            folders.push(self.workspace.clone());
        }
        blocking(move || Ok(Some(family::Mark::new(&temp, folders)?))).await
    }

    /// Hidden places outside of the open folders, and those inside of them. The
    /// second ones have to be hidden after the folders were opened.
    fn hidden(&self) -> (Vec<&PathBuf>, Vec<&PathBuf>) {
        self.hidden.iter().partition(|path| !self.is_open(path))
    }
}

impl Fence {
    /// Runs the command in a shell. An error means that the fence itself does
    /// not work. Then nothing was started.
    pub async fn run(&self, command: &str) -> Result<Outcome> {
        self.run_until(command, std::future::pending()).await
    }

    /// Also stops the command when asked, and waits for its programs to end.
    pub async fn run_until(
        &self,
        command: &str,
        stop: impl Future<Output = ()> + Send,
    ) -> Result<Outcome> {
        let inside = Inside {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), RUN.into()],
            env: vec![(COMMAND.into(), command.into())],
            may_write: true,
            output: None,
            background: false,
        };
        self.run_inside_until(&inside, stop).await
    }

    pub(crate) async fn run_inside(&self, inside: &Inside) -> Result<Outcome> {
        self.run_inside_until(inside, std::future::pending()).await
    }

    async fn run_inside_until(
        &self,
        inside: &Inside,
        stop: impl Future<Output = ()> + Send,
    ) -> Result<Outcome> {
        let values = inside.env.iter().map(|(_, value)| value);
        let mut texts = values.chain(&inside.args);
        if texts.any(|text| text.as_encoded_bytes().contains(&0)) {
            return Err(Error::NoFence("the command holds a zero byte".into()));
        }
        let end = Instant::now() + self.longest;
        let mut problem = String::new();
        let mut stop = pin!(stop);
        for _ in 0..TRIES {
            match self.attempt(inside, end, stop.as_mut(), Plan::mark).await? {
                Ok(outcome) => return Ok(outcome),
                Err(why) => problem = why,
            }
        }
        Err(Error::NoFence(problem))
    }

    /// The inner error says why the fence does not work.
    async fn attempt(
        &self,
        inside: &Inside,
        end: Instant,
        mut stop: Pin<&mut (dyn Future<Output = ()> + Send)>,
        make_mark: impl for<'a> AsyncFnOnce(&'a Plan, bool) -> Result<Option<family::Mark>>,
    ) -> Result<Result<Outcome, String>> {
        let may_write = inside.may_write;
        let plan = self.plan(may_write)?;
        let first_step: Vec<OsString> = ["/bin/sh", "-c", FIRST_STEP, "sh"]
            .into_iter()
            .map(OsString::from)
            .chain([inside.program.clone().into_os_string()])
            .chain(inside.args.iter().cloned())
            .collect();
        // The first list on the Mac or the version check on Linux can still be
        // running when a stop arrives. Any mark made after a stop is dropped.
        let prepare = async {
            let mark = make_mark(&plan, may_write).await?;
            let start = match &mark {
                Some(mark) => mac::start(&plan, mark, &first_step)?,
                None => linux::start(&plan, &first_step).await?,
            };
            Ok::<_, Error>((mark, start))
        };
        let (mark, start) = tokio::select! {
            biased;
            () = &mut stop => return Ok(Ok(Outcome {
                ended: Ended::TooLate,
                output: String::new(),
            })),
            prepared = prepare => prepared?,
        };
        let is_linux = mark.is_none();
        let Start {
            mut command,
            input,
            report,
            reporter,
        } = start;
        let (question, answer) = std::io::pipe()?;
        let (all, writer) = std::io::pipe()?;
        command
            .env_clear()
            .envs(self.environment())
            .envs(inside.env.iter().cloned())
            .stdin(question)
            .stdout(Stdio::from(reporter))
            .stderr(writer)
            .process_group(0)
            .kill_on_drop(true);
        if let Some(mark) = &mark {
            command.env(family::MARK, &mark.word);
        }
        if let Some(file) = &inside.output {
            command.env(OUTPUT, file);
        }
        if inside.background {
            crate::git::background(&mut command);
        }
        // The end of a pipe is seen only when nobody holds the other side.
        let first = First::start(command, report.try_clone()?, (answer, input)).await?;
        let mut group = Everything::new(first, mark)?;
        let mut report: Report = if is_linux {
            let report = UnixStream::from(report);
            report.set_nonblocking(true)?;
            Box::new(tokio::net::UnixStream::from_std(report)?)
        } else {
            Box::new(pipe::Receiver::from_owned_fd(report)?)
        };
        let mut all = pipe::Receiver::from_owned_fd(OwnedFd::from(all))?;

        let mut tail = Tail::default();
        let status = tokio::select! {
            status = group.wait() => Some(status?),
            () = tail.fill(&mut all) => tokio::select! {
                status = timeout_at(end, group.wait()) => status.ok().transpose()?,
                () = &mut stop => None,
            },
            () = tokio::time::sleep_until(end) => None,
            () = &mut stop => None,
        };
        let mut reported = Vec::new();
        group.stop(&mut report, &mut reported).await;
        // Everything has ended, so what is left in the pipe is the rest. On the
        // Mac a program that hides could still hold the pipe.
        let _ = timeout(Duration::from_secs(1), tail.fill(&mut all)).await;

        let ready = String::from_utf8_lossy(&reported)
            .lines()
            .any(|line| line == READY);
        let output = tail.text();
        Ok(match status {
            None => Ok(Outcome {
                ended: Ended::TooLate,
                output,
            }),
            Some(_) if !ready => Err(match output.trim() {
                "" => "it ended before it was ready".into(),
                text => text.into(),
            }),
            Some(status) => Ok(Outcome {
                ended: ended(status),
                output,
            }),
        })
    }

    fn plan(&self, may_write: bool) -> Result<Plan> {
        let workspace = real(&self.workspace)?;
        let mut writable = vec![real(&self.temp)?];
        if may_write {
            writable.push(workspace.clone());
        }
        let mut readable = vec![workspace.clone()];
        match &self.cache {
            Some(Cache::Write(cache)) => writable.push(real(cache)?),
            Some(Cache::Read(cache)) => {
                let cache = real(cache)?;
                if writable.iter().any(|folder| cache.starts_with(folder)) {
                    return Err(Error::NoFence(format!(
                        "{} should be read-only, but it is in a folder that is open",
                        cache.display()
                    )));
                }
                readable.push(cache);
            }
            None => {}
        }
        let mut hidden = Vec::new();
        for path in self.hidden.iter().cloned().chain(logins()) {
            // What does not exist cannot be read.
            match path.canonicalize() {
                Ok(path) => hidden.push(path),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(cannot_use(&path, &error)),
            }
        }
        hidden.sort();
        hidden.dedup();
        let both = |path: &&PathBuf| writable.contains(path) || readable.contains(path);
        if let Some(path) = hidden.iter().find(both) {
            return Err(Error::NoFence(format!(
                "{} should be hidden and open at the same time",
                path.display()
            )));
        }
        let git_file = workspace.join(".git");
        let is_file = git_file
            .symlink_metadata()
            .is_ok_and(|data| data.file_type().is_file());
        Ok(Plan {
            workspace,
            git_file: is_file.then_some(git_file),
            readable,
            writable,
            hidden,
            internet: self.internet,
            own_sockets: self.own_sockets,
        })
    }

    fn environment(&self) -> Vec<(OsString, OsString)> {
        let mut all: Vec<(OsString, OsString)> = PASSED_ON
            .iter()
            .filter_map(|name| Some(((*name).into(), std::env::var_os(name)?)))
            .collect();
        let mut set = |name: &str, value: &OsStr| all.push((name.into(), value.into()));
        set("TMPDIR", self.temp.as_os_str());
        set("CI", OsStr::new("1"));
        // The last one counts when a name comes twice.
        let (cache, in_temp) = match &self.cache {
            Some(Cache::Write(cache)) => (Some(cache), &[][..]),
            Some(Cache::Read(cache)) => (Some(cache), NOT_READ_ONLY),
            None => (None, WITHOUT_CACHE),
        };
        for (name, inside) in cache.iter().flat_map(|_| CACHES) {
            set(name, cache.unwrap_or(&self.temp).join(inside).as_os_str());
        }
        for (name, inside) in in_temp {
            set(name, self.temp.join(inside).as_os_str());
        }
        if cache.is_some() {
            // A linked file would be the same file in the workspace and in the
            // cache. Then a later command could change the cache.
            set("npm_config_package_import_method", OsStr::new("copy"));
            set("pnpm_config_package_import_method", OsStr::new("copy"));
            set("UV_LINK_MODE", OsStr::new("copy"));
            // Go makes its folders read-only, and they could not be deleted.
            set("GOFLAGS", OsStr::new("-modcacherw"));
        }
        all
    }
}

/// All places of [`LOGINS`] and [`MOVED_LOGINS`], also those that do not exist.
fn logins() -> Vec<PathBuf> {
    let mut all = Vec::new();
    if let Some(home) = std::env::home_dir() {
        all.extend(LOGINS.iter().map(|name| home.join(name)));
    }
    let variable = |name: &str| std::env::var_os(name).into_iter();
    for name in MOVED_LOGINS {
        all.extend(variable(name).flat_map(|value| {
            let paths: Vec<PathBuf> = std::env::split_paths(&value).collect();
            paths
        }));
    }
    for (name, usual) in [
        ("XDG_CONFIG_HOME", ".config/"),
        ("XDG_DATA_HOME", ".local/share/"),
        ("CARGO_HOME", ".cargo/"),
    ] {
        let inside = LOGINS.iter().filter_map(|login| login.strip_prefix(usual));
        for (folder, login) in variable(name).flat_map(|value| {
            let folder = PathBuf::from(value);
            inside.clone().map(move |login| (folder.clone(), login))
        }) {
            all.push(folder.join(login));
        }
    }
    all.retain(|path| path.is_absolute());
    all
}

fn real(path: &Path) -> Result<PathBuf> {
    let folder = path
        .canonicalize()
        .map_err(|error| cannot_use(path, &error))?;
    if !folder.is_dir() {
        return Err(Error::NoFence(format!(
            "{} is not a folder",
            path.display()
        )));
    }
    Ok(folder)
}

fn cannot_use(path: &Path, error: &std::io::Error) -> Error {
    Error::NoFence(format!("{} cannot be used: {error}", path.display()))
}

fn ended(status: ExitStatus) -> Ended {
    match status.code() {
        Some(0) => Ended::Well,
        // bubblewrap and shells report a signal as 128 and its number.
        Some(code) if (129..=128 + 64).contains(&code) => Ended::Badly { code: None },
        Some(code) => Ended::Badly { code: Some(code) },
        None => Ended::Badly { code: None },
    }
}

/// How the fence is started. The program gets `input` on line 0, reports on line
/// 1, and writes its output and errors on line 2.
pub(super) struct Start {
    command: Command,
    input: Vec<u8>,
    report: OwnedFd,
    reporter: OwnedFd,
}

type Report = Box<dyn AsyncRead + Unpin + Send>;

/// The program that makes the fence. It is stopped wherever it gets lost, also
/// when nobody waits for its start any more.
struct First {
    child: Option<Child>,
    /// Both must stay until the program is stopped.
    held: Option<Held>,
}

/// bubblewrap ends when it loses one of these. When that happens in its first
/// moments, it leaves its own first program behind.
struct Held {
    /// Writing a report to nobody would end it.
    _report: OwnedFd,
    /// Linux ends bubblewrap together with the thread that started it, not only
    /// with the whole program. The threads of tokio can end at any time, so the
    /// fence gets a thread of its own. That one waits until this is dropped.
    _thread: std::sync::mpsc::Sender<()>,
}

impl First {
    async fn start(
        mut command: Command,
        report: OwnedFd,
        (mut answer_to, input): (PipeWriter, Vec<u8>),
    ) -> Result<Self> {
        let (keep, wait) = std::sync::mpsc::channel::<()>();
        let (answer, started) = oneshot::channel();
        let runtime = tokio::runtime::Handle::current();
        let work = move || {
            let spawned = {
                let _inside = runtime.enter();
                command.spawn()
            };
            // Closes our side of the pipes.
            drop(command);
            let first = spawned.map(|child| Self {
                child: Some(child),
                held: Some(Held {
                    _report: report,
                    _thread: keep,
                }),
            });
            let _ = answer.send(first);
            // Fails only when the program has ended already.
            let _ = answer_to.write_all(&input);
            drop(answer_to);
            let _ = wait.recv();
        };
        std::thread::Builder::new()
            .name("fence".into())
            .spawn(work)?;
        started
            .await
            .map_err(|_| std::io::Error::other("the thread of the fence ended"))?
            .map_err(|error| Error::NoFence(error.to_string()))
    }

    fn pid(&self) -> Option<i32> {
        let pid = self.child.as_ref().and_then(Child::id);
        pid.and_then(|pid| i32::try_from(pid).ok())
    }

    async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        match &mut self.child {
            Some(child) => child.wait().await,
            None => Err(std::io::Error::other("the fence was stopped")),
        }
    }

    /// Does nothing when it has ended and we know it. On a busy machine this
    /// takes a moment, so it has a thread of its own. The receiver hears when it
    /// is done.
    fn kill(&mut self) -> oneshot::Receiver<()> {
        let (done, hear) = oneshot::channel();
        let (pid, held) = (self.pid(), self.held.take());
        if let (Some(mut child), Some(pid)) = (self.child.take(), pid) {
            // The child is kept until the end, so its number stays its own.
            let stop = move || {
                if cfg!(target_os = "linux") {
                    linux::stop(pid);
                }
                let _ = child.start_kill();
                let end = std::time::Instant::now() + REAP_FIRST;
                // Tokio reaps the child after drop if the system is still
                // taking it down when this wait ends.
                while matches!(child.try_wait(), Ok(None)) && std::time::Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(1));
                }
                drop(held);
                let _ = done.send(());
            };
            // Without a new thread, the child is dropped, and that kills it too.
            let _ = std::thread::Builder::new().spawn(stop);
        }
        hear
    }
}

impl Drop for First {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The fence and all programs in it.
struct Everything {
    first: First,
    /// Only on the Mac. Linux ends all programs of the fence by itself.
    family: Option<family::Watched>,
}

impl Everything {
    fn new(first: First, mark: Option<family::Mark>) -> Result<Self> {
        let family = match mark.zip(first.pid()) {
            Some((mark, pid)) => Some(family::watch(pid, mark)?),
            None => None,
        };
        Ok(Self { first, family })
    }

    /// Waits for the command. What it left in the background may still run.
    async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        self.first.wait().await
    }

    /// Returns when nothing runs any more. Reads the rest of the report, which
    /// also says which program is the first one inside of bubblewrap.
    async fn stop(&mut self, report: &mut Report, reported: &mut Vec<u8>) {
        let report_limit = if cfg!(target_os = "macos") {
            LAST_REPORT
        } else {
            CLEANING_UP
        };
        if let Some(family) = self.family.take() {
            family.stop().await;
        }
        let _ = self.first.kill().await;
        let _ = timeout(report_limit, report.read_to_end(reported)).await;
        if cfg!(target_os = "linux")
            && let Some(first) = linux::first_program(reported)
        {
            // Linux ends the first program only after all others in the fence.
            let end = Instant::now() + CLEANING_UP;
            while linux::runs(first) && Instant::now() < end {
                sleep(Duration::from_millis(2)).await;
            }
        }
    }
}

/// Finds a program without looking in relative folders, which an agent could fill.
fn fence_program(name: &str, missing: &str) -> Result<PathBuf> {
    program(name).ok_or_else(|| Error::NoFence(missing.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stop_answers_while_the_first_list_is_still_running() {
        let folder = tempfile::tempdir().unwrap();
        let fence = Fence {
            workspace: folder.path().into(),
            temp: folder.path().into(),
            cache: None,
            hidden: Vec::new(),
            internet: false,
            own_sockets: false,
            longest: Duration::from_secs(30),
        };
        let inside = Inside {
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Vec::new(),
            may_write: true,
            output: None,
            background: false,
        };
        let (stop, asked) = oneshot::channel();
        let (began, started) = oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let (made, file) = oneshot::channel();
        let mut asked = pin!(async { asked.await.unwrap() });
        let mut attempt = pin!(fence.attempt(
            &inside,
            Instant::now() + fence.longest,
            asked.as_mut(),
            async move |plan, _| {
                let temp = plan.writable[0].clone();
                blocking(move || {
                    began.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                    let mark = family::Mark::new(&temp, Vec::new())?;
                    made.send(mark.file.clone()).unwrap();
                    Ok(Some(mark))
                })
                .await
            },
        ));
        tokio::select! {
            result = &mut attempt => panic!("the attempt ended early: {result:?}"),
            result = started => result.unwrap(),
        }
        stop.send(()).unwrap();
        let outcome = timeout(Duration::from_secs(1), &mut attempt).await;
        release.send(()).unwrap();
        let path = timeout(Duration::from_secs(4), file)
            .await
            .unwrap()
            .unwrap();
        let outcome = outcome
            .expect("stop waited for the first list")
            .unwrap()
            .unwrap();
        assert_eq!(outcome.ended, Ended::TooLate);
        assert!(outcome.output.is_empty());
        timeout(Duration::from_secs(1), async {
            while path.exists() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the mark file was left behind");
    }
}
