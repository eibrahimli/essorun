//! The seam between the daemon and `essorun_workspace`. The functions are the
//! same, so that the tests can use a simple stand-in without a sandbox. What only
//! asks Git about the project, or sends a commit to its remote, is not here: the
//! tests use the real functions for that.

use std::{
    path::{Path, PathBuf},
    pin::Pin,
};

use essorun_workspace::{
    Project, Remote, Result, Source, Unmerged, Workspace,
    fence::{Fence, Outcome},
};

/// A result that comes later.
pub type Later<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

pub trait Workspaces: Send + Sync {
    /// `hidden` are the folders that nothing in a workspace may read.
    fn open<'a>(
        &'a self,
        folder: &'a Path,
        main_branch: Option<&'a str>,
        hidden: &'a [PathBuf],
    ) -> Later<'a, Project>;

    fn create<'a>(
        &'a self,
        project: &'a Project,
        folder: &'a Path,
        branch: &'a str,
        copy: &'a [PathBuf],
        remote: Option<&'a Remote>,
    ) -> Later<'a, (Workspace, Source)>;

    fn read<'a>(
        &'a self,
        project: &'a Project,
        commit: &'a str,
        file: &'a str,
    ) -> Later<'a, Option<String>>;

    fn unmerged<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
    ) -> Later<'a, Unmerged>;

    /// Commits everything. `None` when nothing changed.
    fn commit<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        message: &'a str,
    ) -> Later<'a, Option<String>>;

    fn remove<'a>(&'a self, project: &'a Project, workspace: &'a Workspace) -> Later<'a, ()>;

    /// Deletes only the folder, which must be ours. For a project that is gone,
    /// or that does not know the workspace.
    fn forget<'a>(&'a self, project: &'a Project, workspace: &'a Workspace) -> Later<'a, ()>;

    fn run<'a>(&'a self, fence: &'a Fence, command: &'a str) -> Later<'a, Outcome>;
}

/// The real ones, from `essorun_workspace`.
pub struct RealWorkspaces;

impl Workspaces for RealWorkspaces {
    fn open<'a>(
        &'a self,
        folder: &'a Path,
        main_branch: Option<&'a str>,
        hidden: &'a [PathBuf],
    ) -> Later<'a, Project> {
        Box::pin(Project::open(folder, main_branch, hidden))
    }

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

    fn read<'a>(
        &'a self,
        project: &'a Project,
        commit: &'a str,
        file: &'a str,
    ) -> Later<'a, Option<String>> {
        Box::pin(project.read(commit, file))
    }

    fn unmerged<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
    ) -> Later<'a, Unmerged> {
        Box::pin(project.unmerged(workspace))
    }

    fn commit<'a>(
        &'a self,
        project: &'a Project,
        workspace: &'a Workspace,
        message: &'a str,
    ) -> Later<'a, Option<String>> {
        Box::pin(project.commit(workspace, message))
    }

    fn remove<'a>(&'a self, project: &'a Project, workspace: &'a Workspace) -> Later<'a, ()> {
        Box::pin(project.remove(workspace))
    }

    fn forget<'a>(&'a self, project: &'a Project, workspace: &'a Workspace) -> Later<'a, ()> {
        Box::pin(project.forget(workspace))
    }

    fn run<'a>(&'a self, fence: &'a Fence, command: &'a str) -> Later<'a, Outcome> {
        Box::pin(fence.run(command))
    }
}
