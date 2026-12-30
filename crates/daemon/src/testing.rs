//! What the tests of the real program need. None of this is in a release build.
//!
//! The environment variable `ESSORUN_TEST` holds [`TestSettings`] as JSON: a
//! fake agent, plain Git worktrees without a sandbox, shorter times, and the
//! point at which the daemon kills itself.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use essorun_agent::{AgentCommand, AgentKind};
use essorun_core::api::Moment;
use essorun_workspace::{
    LeftOut, Project, Remote, RunCommitDifference, Source, Unmerged, Workspace,
    fence::{Ended, Fence, Outcome},
    testing::{create, without_fence},
};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use serde::Deserialize;
use tokio::sync::{Mutex, oneshot};

use crate::{
    agents::Agents,
    clock::Clock,
    limits::Limits,
    workspaces::{Later, Workspaces, stop_when_asked},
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
    pub full_disk_gate: Option<PathBuf>,
    /// Fail this many queued sends before any text can leave the daemon.
    pub stop_before_queued_send: u32,
    /// Dial through a test relay while authenticating the real server address.
    pub remote_proxy: Option<std::net::SocketAddr>,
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

/// Refuse a particular save while the test holds its gate.
pub fn full_at(step: &str) -> essorun_store::Result<()> {
    if let Some(gate) = settings().and_then(|settings| settings.full_disk_gate.as_ref())
        && std::fs::read_to_string(gate).is_ok_and(|wanted| wanted == step)
    {
        std::fs::write(gate.with_extension("tried"), "").expect("the test gate is writable");
        return Err(essorun_store::Error::Full);
    }
    Ok(())
}

pub fn stop_before_queued_send() -> bool {
    static TRIES: AtomicU32 = AtomicU32::new(0);
    settings().is_some_and(|settings| {
        TRIES.fetch_add(1, Ordering::Relaxed) < settings.stop_before_queued_send
    })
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
                "removal_look" => limits.removal_look = time,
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

impl Workspaces for PlainWorkspaces {
    fn run_commit_difference<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        commit: &'a str,
        saved: Option<&'a str>,
    ) -> Later<'a, Option<RunCommitDifference>> {
        Box::pin(without_fence(
            project.run_commit_difference(workspace, commit, saved),
        ))
    }

    fn remember_retry_files<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        commit: &'a str,
        initial: bool,
    ) -> Later<'a, String> {
        Box::pin(without_fence(
            project.remember_retry_files(workspace, commit, initial),
        ))
    }

    fn create<'a>(
        &'a self,
        project: &'a Project,
        folder: &'a Path,
        branch: &'a str,
        copy: &'a [PathBuf],
        remote: Option<&'a Remote>,
    ) -> Later<'a, (Workspace, Source)> {
        Box::pin(create(project, folder, branch, copy, remote))
    }

    fn unmerged<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
    ) -> Later<'a, Unmerged> {
        Box::pin(without_fence(project.unmerged(workspace)))
    }

    fn changed_files<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        own_checkout: bool,
    ) -> Later<'a, u32> {
        Box::pin(without_fence(
            project.changed_files(workspace, own_checkout),
        ))
    }

    fn review<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        own_checkout: bool,
    ) -> Later<'a, Vec<essorun_workspace::FileDiff>> {
        Box::pin(without_fence(project.review(workspace, own_checkout)))
    }

    fn begin_work<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        after_setup: bool,
    ) -> Later<'a, ()> {
        Box::pin(without_fence(project.begin_work(workspace, after_setup)))
    }

    fn resume_work<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
    ) -> Later<'a, bool> {
        Box::pin(without_fence(project.resume_work(workspace)))
    }

    fn end_work<'a>(&'a self, project: &'a Project, workspace: &'a Workspace) -> Later<'a, bool> {
        Box::pin(without_fence(project.end_work(workspace)))
    }

    fn left_out<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        commit: &'a str,
    ) -> Later<'a, LeftOut> {
        Box::pin(without_fence(project.left_out(workspace, commit)))
    }

    fn commit_run<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        message: &'a str,
        may_commit: Arc<Mutex<bool>>,
    ) -> Later<'a, Option<String>> {
        Box::pin(without_fence(
            project.commit_if_running(workspace, message, may_commit),
        ))
    }

    fn run<'a>(
        &'a self,
        fence: &'a Fence,
        command: &'a str,
        stop: Option<oneshot::Receiver<()>>,
    ) -> Later<'a, Outcome> {
        Box::pin(async move {
            let mut shell = tokio::process::Command::new("/bin/sh");
            shell
                .args(["-c", command])
                .current_dir(&fence.workspace)
                .env("TMPDIR", &fence.temp)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0)
                .kill_on_drop(true);
            let child = shell.spawn()?;
            let group = child.id().map(|pid| Pid::from_raw(pid.cast_signed()));
            let output = child.wait_with_output();
            let mut output = std::pin::pin!(output);
            let now = tokio::select! {
                done = &mut output => Some(done?),
                () = tokio::time::sleep(fence.longest) => None,
                () = stop_when_asked(stop) => None,
            };
            if let Some(group) = group {
                let _ = killpg(group, Signal::SIGKILL);
            }
            let Some(output_now) = now else {
                let _ = output.await;
                return Ok(Outcome {
                    ended: Ended::TooLate,
                    output: String::new(),
                });
            };
            let output = output_now;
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
