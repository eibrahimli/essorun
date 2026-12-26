//! What the tests of the real program need. None of this is in a release build.
//!
//! The environment variable `ESSORUN_TEST` holds [`TestSettings`] as JSON: a
//! fake agent, plain Git worktrees without a sandbox, shorter times, and the
//! point at which the daemon kills itself.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use essorun_agent::{AgentCommand, AgentKind};
use essorun_core::api::Moment;
use essorun_workspace::{
    Error, Project, Remote, Result, Source, Unmerged, Workspace,
    fence::{Ended, Fence, Outcome},
};
use serde::Deserialize;

use crate::{
    agents::Agents,
    clock::Clock,
    limits::Limits,
    workspaces::{Later, Workspaces},
};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TestSettings {
    /// The program and its arguments. It stands in for every agent.
    pub agent: Vec<String>,
    /// Variables that the agent gets on top of the clean ones.
    pub agent_env: BTreeMap<String, String>,
    pub agent_problem: Option<String>,
    pub plain_workspaces: bool,
    /// Numbers and milliseconds, by the names in [`Limits`].
    pub limits: BTreeMap<String, u64>,
    /// A file with the time in milliseconds. The clock of the jobs shows exactly
    /// this, and the test moves it.
    pub clock: Option<PathBuf>,
    /// The name of a [`point`]. `name:3` means the third time.
    pub die_at: Option<String>,
    /// The same, but there our own code has a fault.
    pub fault_at: Option<String>,
}

/// `None` when this is not a test.
pub fn settings() -> Option<&'static TestSettings> {
    static SETTINGS: OnceLock<Option<TestSettings>> = OnceLock::new();
    let read = || {
        let text = std::env::var("ESSORUN_TEST").ok()?;
        Some(serde_json::from_str(&text).expect("ESSORUN_TEST can be read"))
    };
    SETTINGS.get_or_init(read).as_ref()
}

/// Kills the daemon here with `kill -9`, or has a fault, when the test wants that.
pub fn point(name: &str) {
    static SEEN: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
    let Some(settings) = settings() else {
        return;
    };
    let is_now = |wanted: &Option<String>, seen: &AtomicU32| {
        let wanted = wanted.as_deref().unwrap_or_default();
        let (wanted, time) = wanted.split_once(':').unwrap_or((wanted, "1"));
        wanted == name && (seen.fetch_add(1, Ordering::SeqCst) + 1).to_string() == time
    };
    if is_now(&settings.fault_at, &SEEN[1]) {
        panic!("this fault belongs to a test, and its text is a secret-word");
    }
    if is_now(&settings.die_at, &SEEN[0]) {
        let me = nix::unistd::Pid::this();
        let _ = nix::sys::signal::kill(me, nix::sys::signal::Signal::SIGKILL);
        // The signal may need a moment. Nothing may happen in the meantime.
        std::thread::sleep(Duration::from_secs(60));
    }
}

impl TestSettings {
    pub fn change(&self, limits: &mut Limits) {
        for (name, &value) in &self.limits {
            let count = usize::try_from(value).expect("a small number");
            let time = Duration::from_millis(value);
            match name.as_str() {
                "working" => limits.working = count,
                "open" => limits.open = count,
                "preparing" => limits.preparing = count,
                "idle" => limits.idle = time,
                "cancel" => limits.cancel = time,
                "setup" => limits.setup = time,
                "work" => limits.work = time,
                "check" => limits.check = time,
                "push" => limits.push = time,
                "clock" => limits.clock = time,
                "disk" => limits.disk = value,
                "disk_percent" => limits.disk_percent = value,
                "collect" => limits.collect = time,
                "look" => limits.look = time,
                "stop" => limits.stop = time,
                other => panic!("there is no limit {other}"),
            }
        }
    }
}

/// A clock that stands still until the test moves it.
pub struct FileClock(pub PathBuf);

impl Clock for FileClock {
    fn now(&self) -> Moment {
        // The test replaces the whole file at once, so it is never half written.
        let text = std::fs::read_to_string(&self.0).expect("the test made the clock");
        Moment(text.trim().parse().expect("the clock shows a number"))
    }
}

/// One program that stands in for every agent.
pub struct FakeAgents(pub TestSettings);

fn pair((name, value): (&String, &String)) -> (OsString, OsString) {
    (name.into(), value.into())
}

impl Agents for FakeAgents {
    fn command(&self, _: AgentKind) -> essorun_agent::Result<AgentCommand> {
        let (program, args) = self.0.agent.split_first().expect("the test names an agent");
        Ok(AgentCommand {
            program: program.into(),
            args: args.iter().map(Into::into).collect(),
            env: self.0.agent_env.iter().map(pair).collect(),
        })
    }

    fn problem(&self, _: AgentKind) -> Option<String> {
        self.0.agent_problem.clone()
    }

    fn warning(&self) -> Option<String> {
        None
    }
}

/// Simple Git worktrees. Nothing here is safe against a bad agent: that is the
/// work of `essorun_workspace`.
pub struct PlainWorkspaces;

async fn output(folder: &Path, args: &[&str]) -> Result<Output> {
    let mut git = tokio::process::Command::new("git");
    git.args(args).current_dir(folder).stdin(Stdio::null());
    Ok(git.output().await?)
}

async fn git(folder: &Path, args: &[&str]) -> Result<String> {
    let output = output(folder, args).await?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr).into_owned();
        let what = "do what the test wants";
        return Err(Error::Git { what, reason });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn text(path: &Path) -> &str {
    path.to_str().expect("tests use simple names")
}

impl Workspaces for PlainWorkspaces {
    fn open<'a>(
        &'a self,
        folder: &'a Path,
        main_branch: Option<&'a str>,
        hidden: &'a [PathBuf],
    ) -> Later<'a, Project> {
        Box::pin(async move {
            let ask = ["rev-parse", "--show-toplevel", "--absolute-git-dir"];
            let found = git(folder, &ask).await.map_err(|_| Error::NotAGitProject)?;
            let (top, git_folder) = found.split_once('\n').ok_or(Error::NotAGitProject)?;
            Ok(Project {
                folder: top.into(),
                git_folder: git_folder.into(),
                main_branch: main_branch.unwrap_or("main").into(),
                hidden: hidden.to_vec(),
            })
        })
    }

    fn create<'a>(
        &'a self,
        project: &'a Project,
        folder: &'a Path,
        branch: &'a str,
        copy: &'a [PathBuf],
        remote: Option<&'a Remote>,
    ) -> Later<'a, (Workspace, Source)> {
        Box::pin(async move {
            let (start, source) = if let Some(remote) = remote {
                project.run_start(remote).await?
            } else {
                let start = git(&project.folder, &["rev-parse", &project.main_branch]).await?;
                (start, Source::LocalNoRemote)
            };
            // Several sessions can start at the same time, and Git locks its files. A
            // try that failed can leave the branch behind, and "-B" takes it over.
            let add = ["worktree", "add", "-B", branch, text(folder), &start];
            let mut tries = 0;
            while let Err(error) = git(&project.folder, &add).await {
                tries += 1;
                if tries == 20 {
                    return Err(error);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            for file in copy {
                std::fs::copy(project.folder.join(file), folder.join(file))?;
            }
            let workspace = Workspace {
                folder: folder.into(),
                branch: branch.into(),
                start,
            };
            Ok((workspace, source))
        })
    }

    fn read<'a>(
        &'a self,
        project: &'a Project,
        commit: &'a str,
        file: &'a str,
    ) -> Later<'a, Option<String>> {
        Box::pin(async move {
            let place = format!("{commit}:{file}");
            Ok(git(&project.folder, &["show", &place]).await.ok())
        })
    }

    fn unmerged<'a>(&'a self, _: &'a Project, workspace: &'a Workspace) -> Later<'a, Unmerged> {
        Box::pin(async move {
            let folder = &workspace.folder;
            let new = format!("{}..HEAD", workspace.start);
            let commits = git(folder, &["rev-list", "--count", &new]).await?;
            let files = git(folder, &["status", "--porcelain"]).await?;
            Ok(Unmerged {
                commits: commits.parse().unwrap_or(0),
                files: u32::try_from(files.lines().count()).unwrap_or(u32::MAX),
            })
        })
    }

    fn commit<'a>(
        &'a self,
        _: &'a Project,
        workspace: &'a Workspace,
        message: &'a str,
    ) -> Later<'a, Option<String>> {
        Box::pin(async move {
            let folder = &workspace.folder;
            // A daemon that was killed can leave the lock of Git behind.
            let lock = git(folder, &["rev-parse", "--git-path", "index.lock"]).await?;
            let _ = std::fs::remove_file(folder.join(lock));
            git(folder, &["add", "--all"]).await?;
            let same = output(folder, &["diff", "--cached", "--quiet"]).await?;
            if same.status.success() {
                return Ok(None);
            }
            let commit = [
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "--quiet",
                "-m",
                message,
            ];
            git(folder, &commit).await?;
            git(folder, &["rev-parse", "HEAD"]).await.map(Some)
        })
    }

    fn remove<'a>(&'a self, project: &'a Project, workspace: &'a Workspace) -> Later<'a, ()> {
        Box::pin(async move {
            // It may be half made, so every step may find nothing to do.
            let folder = text(&workspace.folder);
            let remove = ["worktree", "remove", "--force", "--force", folder];
            output(&project.folder, &remove).await?;
            if workspace.folder.exists() {
                std::fs::remove_dir_all(&workspace.folder)?;
            }
            output(&project.folder, &["worktree", "prune"]).await?;
            let branch = ["branch", "--delete", "--force", &workspace.branch];
            output(&project.folder, &branch).await?;
            Ok(())
        })
    }

    fn forget<'a>(&'a self, _: &'a Project, workspace: &'a Workspace) -> Later<'a, ()> {
        Box::pin(async move {
            if workspace.folder.exists() {
                std::fs::remove_dir_all(&workspace.folder)?;
            }
            Ok(())
        })
    }

    fn run<'a>(&'a self, fence: &'a Fence, command: &'a str) -> Later<'a, Outcome> {
        Box::pin(async move {
            let mut shell = tokio::process::Command::new("/bin/sh");
            shell
                .args(["-c", command])
                .current_dir(&fence.workspace)
                .env("TMPDIR", &fence.temp)
                .stdin(Stdio::null())
                .kill_on_drop(true);
            let Ok(output) = tokio::time::timeout(fence.longest, shell.output()).await else {
                return Ok(Outcome {
                    ended: Ended::TooLate,
                    output: String::new(),
                });
            };
            let output = output?;
            let ended = if output.status.success() {
                Ended::Well
            } else {
                let code = output.status.code();
                Ended::Badly { code }
            };
            let output = [output.stdout, output.stderr].concat();
            Ok(Outcome {
                ended,
                output: String::from_utf8_lossy(&output).into_owned(),
            })
        })
    }
}
