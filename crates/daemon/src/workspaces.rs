//! The seam between the daemon and `essorun_workspace`. The functions are the
//! same, so that the tests can use a simple stand-in without a sandbox. What only
//! asks Git about the project, or sends a commit to its remote, is not here: the
//! tests use the real functions for that.

use std::{
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

use essorun_workspace::{
    LeftOut, Leftovers, Project, Remote, Result, RunCommitDifference, Source, Unmerged, Workspace,
    fence::{Fence, Outcome},
};
use tokio::sync::{Mutex, oneshot};

pub async fn stop_when_asked(stop: Option<oneshot::Receiver<()>>) {
    if let Some(stop) = stop {
        let _ = stop.await;
    } else {
        std::future::pending().await
    }
}

/// A result that comes later.
pub type Later<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

pub trait Workspaces: Send + Sync {
    fn create<'a>(
        &'a self,
        project: &'a Project,
        folder: &'a Path,
        branch: &'a str,
        copy: &'a [PathBuf],
        remote: Option<&'a Remote>,
    ) -> Later<'a, (Workspace, Source)>;

    fn unmerged<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
    ) -> Later<'a, Unmerged>;

    fn changed_files<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        own_checkout: bool,
    ) -> Later<'a, u32> {
        Box::pin(project.changed_files(workspace, own_checkout))
    }

    fn review<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        own_checkout: bool,
    ) -> Later<'a, Vec<essorun_workspace::FileDiff>> {
        Box::pin(project.review(workspace, own_checkout))
    }

    fn begin_work<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        after_setup: bool,
    ) -> Later<'a, ()>;

    fn run_commit_difference<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        commit: &'a str,
        saved: Option<&'a str>,
    ) -> Later<'a, Option<RunCommitDifference>> {
        Box::pin(project.run_commit_difference(workspace, commit, saved))
    }

    fn remember_retry_files<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        commit: &'a str,
        initial: bool,
    ) -> Later<'a, String> {
        Box::pin(project.remember_retry_files(workspace, commit, initial))
    }

    fn resume_work<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        for_agent: bool,
    ) -> Later<'a, bool>;

    fn mark_check<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        runs: bool,
    ) -> Later<'a, ()> {
        Box::pin(project.mark_check(workspace, runs))
    }

    fn leftovers<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        check_has_ended: bool,
    ) -> Later<'a, Option<Leftovers>> {
        Box::pin(project.leftovers(workspace, check_has_ended))
    }

    fn restore_work<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        place: &'a Path,
    ) -> Later<'a, ()> {
        Box::pin(project.restore_work(workspace, place))
    }

    fn end_work<'a>(&'a self, project: &'a Project, workspace: &'a Workspace) -> Later<'a, bool>;

    fn left_out<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        commit: &'a str,
    ) -> Later<'a, LeftOut>;

    fn commit_run<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        message: &'a str,
        may_commit: Arc<Mutex<bool>>,
    ) -> Later<'a, Option<String>>;

    fn run<'a>(
        &'a self,
        fence: &'a Fence,
        command: &'a str,
        stop: Option<oneshot::Receiver<()>>,
    ) -> Later<'a, Outcome>;
}

/// The real ones, from `essorun_workspace`.
pub struct RealWorkspaces;

impl Workspaces for RealWorkspaces {
    fn create<'a>(
        &'a self,
        project: &'a Project,
        folder: &'a Path,
        branch: &'a str,
        copy: &'a [PathBuf],
        remote: Option<&'a Remote>,
    ) -> Later<'a, (Workspace, Source)> {
        match remote {
            Some(remote) => Box::pin(project.create_for_run(folder, branch, copy, remote)),
            None => Box::pin(project.create(folder, branch, copy)),
        }
    }

    fn unmerged<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
    ) -> Later<'a, Unmerged> {
        Box::pin(project.unmerged(workspace))
    }

    fn begin_work<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        after_setup: bool,
    ) -> Later<'a, ()> {
        Box::pin(project.begin_work(workspace, after_setup))
    }

    fn resume_work<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        for_agent: bool,
    ) -> Later<'a, bool> {
        Box::pin(project.resume_work(workspace, for_agent))
    }

    fn end_work<'a>(&'a self, project: &'a Project, workspace: &'a Workspace) -> Later<'a, bool> {
        Box::pin(project.end_work(workspace))
    }

    fn left_out<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        commit: &'a str,
    ) -> Later<'a, LeftOut> {
        Box::pin(project.left_out(workspace, commit))
    }

    fn commit_run<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        message: &'a str,
        may_commit: Arc<Mutex<bool>>,
    ) -> Later<'a, Option<String>> {
        Box::pin(project.commit_if_running(workspace, message, may_commit))
    }

    fn run<'a>(
        &'a self,
        fence: &'a Fence,
        command: &'a str,
        stop: Option<oneshot::Receiver<()>>,
    ) -> Later<'a, Outcome> {
        Box::pin(fence.run_until(command, stop_when_asked(stop)))
    }
}
