//! The workspaces of sessions: separate Git worktrees that belong to one
//! project. The user's own folder and branches are never changed.
//!
//! Everything in a workspace may have been written by an agent. So nothing in
//! it is trusted, not even its `.git` file, and code from it runs only in a
//! [`fence`].

pub mod fence;

use std::path::{Path, PathBuf};

/// What can go wrong. The texts are shown to the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("this folder is not a Git project. Run \"git init\" in it and make a first commit")]
    NotAGitProject,
    #[error("the project has no branch with the name \"{0}\"")]
    NoBranch(String),
    #[error("{0} is not a file inside the project")]
    NotInProject(PathBuf),
    #[error("Git could not {what}: {reason}")]
    Git { what: &'static str, reason: String },
    #[error("the sandbox for commands does not work on this machine: {0}")]
    NoFence(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A folder of the user that holds a Git project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// The top folder, without links.
    pub folder: PathBuf,
    /// The Git folder that all worktrees share. Agents may only read it.
    pub git_folder: PathBuf,
    pub main_branch: String,
}

/// Where the newest version of the main branch came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Remote,
    /// There is no remote.
    LocalOnly,
    /// The remote did not answer. The text says why.
    LocalAfterProblem(String),
}

/// A workspace that is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub folder: PathBuf,
    pub branch: String,
    /// The commit from which the branch starts.
    pub start: String,
}

/// Work that would be lost if the workspace were removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unmerged {
    /// Commits that are on no other branch and not on a remote.
    pub commits: u32,
    /// Changed or new files that are in no commit.
    pub files: u32,
}

impl Project {
    /// Looks at a folder. Finds the main branch when `main_branch` is `None`.
    pub async fn open(_folder: &Path, _main_branch: Option<&str>) -> Result<Self> {
        todo!("round 2")
    }

    /// Fetches the main branch and makes a worktree with a new branch from it.
    /// `copy` are ignored files of the user's folder, such as `.env`.
    /// Leaves nothing behind when it fails.
    pub async fn create(
        &self,
        _folder: &Path,
        _branch: &str,
        _copy: &[PathBuf],
    ) -> Result<(Workspace, Source)> {
        todo!("round 2")
    }

    /// The text of a file in a commit, or `None` when it is not there. It never
    /// reads the workspace.
    pub async fn read(&self, _commit: &str, _file: &str) -> Result<Option<String>> {
        todo!("round 2")
    }

    pub async fn unmerged(&self, _workspace: &Workspace) -> Result<Unmerged> {
        todo!("round 2")
    }

    /// Commits everything in the workspace on its branch, as the user of this
    /// machine. `None` when nothing changed. The files that were copied from the
    /// user's folder are never committed.
    pub async fn commit(&self, _workspace: &Workspace, _message: &str) -> Result<Option<String>> {
        todo!("round 2")
    }

    /// Removes the workspace and its branch for good.
    pub async fn remove(&self, _workspace: &Workspace) -> Result<()> {
        todo!("round 2")
    }
}
