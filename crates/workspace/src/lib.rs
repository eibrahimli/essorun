//! The workspaces of sessions: separate Git worktrees that belong to one
//! project. The user's own folder and branches are never changed.
//!
//! Everything in a workspace may have been written by an agent. So nothing in
//! it is trusted, not even its `.git` file, and code from it runs only in a
//! [`fence`].

mod address;
mod copy;
pub mod fence;
mod git;
mod large;
mod newest;
mod place;
mod publish;
mod pull_request;
mod retry_files;
mod stage;
mod work;

pub use git::spawn;
pub use place::Checkout;
pub use publish::{PushedBranch, PushedBranches, RemovedBranch};
pub use pull_request::{PullRequest, harmless, quoted};
pub use stage::{FileDiff, LeftOut};
pub use work::Leftovers;

pub enum RunCommitDifference {
    Checkout,
    Commit,
    Files(std::collections::BTreeMap<PathBuf, &'static str>),
}

#[cfg(debug_assertions)]
pub mod testing {
    use super::{Path, PathBuf, Project, Remote, Result, Source, Workspace, newest::Start};

    tokio::task_local! {
        pub(crate) static PLAIN_GIT: bool;
    }

    /// Is told where the work is, so that a test can end the program exactly there.
    pub static POINT: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

    /// Only for tests with trusted workspaces and Git settings.
    pub async fn without_fence<T>(work: impl Future<Output = T>) -> T {
        PLAIN_GIT.scope(true, work).await
    }

    pub async fn create(
        project: &Project,
        folder: &Path,
        branch: &str,
        copy: &[PathBuf],
        remote: Option<&Remote>,
    ) -> Result<(Workspace, Source)> {
        let start = remote.cloned().map_or(Start::Local, Start::Saved);
        without_fence(project.create_workspace(folder, branch, copy, start)).await
    }
}

#[cfg(debug_assertions)]
fn testing_point(name: &str) {
    if let Some(point) = testing::POINT.get() {
        point(name);
    }
}

#[cfg(not(debug_assertions))]
fn testing_point(_: &str) {}

use std::{
    fs, io,
    os::{fd::AsFd, unix::fs::PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use tokio::sync::Mutex;

/// What can go wrong. The texts are shown to the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("this folder is not a Git project. Run \"git init\" in it and make a first commit")]
    NotAGitProject,
    #[error("the project has no branch with the name \"{0}\"")]
    NoBranch(String),
    #[error("{0} is not a file inside the project")]
    NotInProject(PathBuf),
    /// Its data can also be on a disk that is not connected now.
    #[error("the project in {0} is gone. It was deleted or moved")]
    ProjectGone(PathBuf),
    /// Nothing was changed.
    #[error("{0} is not a workspace of this project")]
    NotAWorkspace(PathBuf),
    /// Nothing was committed, and everything is still in the workspace.
    #[error(
        "{0} is larger than 100 MB, and Git hosts such as GitHub refuse such files. Delete it, \
         name it in .gitignore, or use Git LFS for it"
    )]
    TooLarge(PathBuf),
    #[error("there are too many files to remember for a retry")]
    TooManyRetryFiles,
    #[error("Git could not {what}: {reason}")]
    Git { what: &'static str, reason: String },
    /// The branch or the pull request did not get to the Git host.
    #[error("{0}")]
    NotPublished(String),
    #[error(
        "The remote of this project is not the one with which the run began. \
         This try sent nothing. An earlier push may already be on the original remote. Set the old \
         address again with git remote set-url."
    )]
    DifferentRemote,
    #[error("The remote did not answer within {} seconds.", .0.as_secs())]
    RemoteTimeout(std::time::Duration),
    #[error("the sandbox for commands does not work on this machine: {0}")]
    NoFence(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// All programs that this work starts outside of the fence get this folder for
/// temporary files. It is the one of a session. On Linux, a new daemon finds the
/// programs of a killed one by it.
pub async fn with_temp<T>(temp: PathBuf, work: impl Future<Output = T>) -> T {
    git::TEMP.scope(Some(temp), work).await
}

/// A folder of the user that holds a Git project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// The top folder, without links.
    pub folder: PathBuf,
    /// The Git folder that all worktrees share. Agents may only read it.
    pub git_folder: PathBuf,
    pub main_branch: String,
    /// Git runs in the fence when it reads a workspace, and nothing in there may
    /// read these. For example the folder with the keys of the daemon.
    pub hidden: Vec<PathBuf>,
}

/// Where the newest version of the main branch came from. Those with `Local` are the
/// branch on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Remote,
    /// There is no remote.
    LocalNoRemote,
    /// It has everything that the remote has, and commits that the remote does
    /// not have yet.
    LocalAhead,
    /// The fetch failed. The text says why, in words for the user.
    LocalAfterProblem(String),
    /// The fetch failed too, but only the remote counts. This is its last version
    /// that Git knows.
    LastKnownRemote(String),
}

/// A workspace that is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub folder: PathBuf,
    pub branch: String,
    /// The commit from which the branch starts.
    pub start: String,
}

/// Where the work of a job goes. Ask for it before an agent works, and keep it.
#[derive(Clone, PartialEq, Eq)]
pub struct Remote {
    /// Where Git goes, after all rules of the user. It can hold a password, so it is
    /// never shown.
    pub address: String,
    /// The name of the main branch there.
    pub main_branch: String,
    /// The project on its Git host, such as `github.com/owner/name`. `None` when no
    /// pull request can be made there.
    pub repository: Option<String>,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Remote(\"{}\")", self.main_branch)
    }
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
    /// `hidden` becomes [`Self::hidden`].
    pub async fn open(
        folder: &Path,
        main_branch: Option<&str>,
        hidden: &[PathBuf],
    ) -> Result<Self> {
        place::open(folder, main_branch, hidden).await
    }

    /// Fetches the main branch and makes a worktree with a new branch from it.
    /// `copy` are ignored files of the user's folder, such as `.env`.
    /// Leaves nothing behind when it fails, or when nobody waits for it any more.
    pub async fn create(
        &self,
        folder: &Path,
        branch: &str,
        copy: &[PathBuf],
    ) -> Result<(Workspace, Source)> {
        self.create_workspace(folder, branch, copy, newest::Start::Newest)
            .await
    }

    /// Makes the workspace from the remote and branch saved for this run.
    pub async fn create_for_run(
        &self,
        folder: &Path,
        branch: &str,
        copy: &[PathBuf],
        remote: &Remote,
    ) -> Result<(Workspace, Source)> {
        self.create_workspace(folder, branch, copy, newest::Start::Saved(remote.clone()))
            .await
    }

    async fn create_workspace(
        &self,
        folder: &Path,
        branch: &str,
        copy: &[PathBuf],
        start: newest::Start,
    ) -> Result<(Workspace, Source)> {
        let (answer, waiting) = tokio::sync::oneshot::channel();
        let (project, folder) = (self.clone(), folder.to_owned());
        let (branch, copy) = (branch.to_owned(), copy.to_owned());
        git::spawn(async move {
            let done = place::create(&project, &folder, &branch, copy, start).await;
            if let Err(Ok((workspace, _))) = answer.send(done) {
                let _ = place::remove_created(&project, &workspace).await;
            }
        });
        waiting.await.map_err(|_| stopped())?
    }

    /// The commit from which [`Self::create_for_run`] starts.
    pub async fn run_start(&self, remote: &Remote) -> Result<(String, Source)> {
        newest::newest(self, newest::Start::Saved(remote.clone())).await
    }

    /// The text of a file in a commit, or `None` when it is not there. It never
    /// reads the workspace.
    pub async fn read(&self, commit: &str, file: &str) -> Result<Option<String>> {
        place::read(self, commit, file).await
    }

    /// The submodule folders named by a commit of this project.
    pub async fn submodules(&self, commit: &str) -> Result<Vec<PathBuf>> {
        place::submodules(self, commit).await
    }

    /// Keeps plain Git commands from opening submodules in an existing workspace.
    pub async fn protect_submodules(&self, workspace: &Workspace) -> Result<()> {
        place::protect_submodules(self, workspace).await
    }

    pub async fn unmerged(&self, workspace: &Workspace) -> Result<Unmerged> {
        place::unmerged(self, workspace).await
    }

    /// Counts paths changed since the start of the session in a throwaway index.
    pub async fn changed_files(&self, workspace: &Workspace, own_checkout: bool) -> Result<u32> {
        place::changed_files(self, workspace, own_checkout).await
    }

    /// The net changes from the start of the session, including new files.
    pub async fn review(&self, workspace: &Workspace, own_checkout: bool) -> Result<Vec<FileDiff>> {
        place::review(self, workspace, own_checkout).await
    }

    /// Checks the branch, index and non-ignored files against the run's saved commit.
    pub async fn run_commit_difference(
        &self,
        workspace: &Workspace,
        commit: &str,
        saved: Option<&str>,
    ) -> Result<Option<RunCommitDifference>> {
        place::run_commit_difference(self, workspace, commit, saved).await
    }

    /// Remembers differences for a retry. The first record uses the work picture's
    /// list of command output. Later records follow an already verified check.
    pub async fn remember_retry_files(
        &self,
        workspace: &Workspace,
        commit: &str,
        initial: bool,
    ) -> Result<String> {
        place::remember_retry_files(self, workspace, commit, initial).await
    }

    /// Commits changes on the workspace branch as the user of this machine.
    /// Uses saved work when there is a picture of the run. Copied files and
    /// nested Git projects are left out. Returns `None` when nothing changed.
    pub async fn commit(&self, workspace: &Workspace, message: &str) -> Result<Option<String>> {
        self.commit_if_running(workspace, message, Arc::new(Mutex::new(true)))
            .await
    }

    /// Also returns `None` if the run stopped before Git began to write the commit.
    pub async fn commit_if_running(
        &self,
        workspace: &Workspace,
        message: &str,
        may_commit: Arc<Mutex<bool>>,
    ) -> Result<Option<String>> {
        let (project, workspace) = (self.clone(), workspace.clone());
        let message = message.to_owned();
        to_the_end(async move { place::commit(&project, &workspace, &message, may_commit).await })
            .await
    }

    /// Opens work after setup, or opens it again after a check.
    pub async fn begin_work(&self, workspace: &Workspace, after_setup: bool) -> Result<()> {
        let (project, workspace) = (self.clone(), workspace.clone());
        to_the_end(async move { place::begin_work(&project, &workspace, after_setup).await }).await
    }

    /// Resumes work after a user's request. Returns true if the last picture had to be reused.
    /// `for_agent` is false when the check comes next. Then work that
    /// [`Self::restore_work`] has to put back stays closed.
    pub async fn resume_work(&self, workspace: &Workspace, for_agent: bool) -> Result<bool> {
        let (project, workspace) = (self.clone(), workspace.clone());
        to_the_end(async move { place::resume_work(&project, &workspace, for_agent).await }).await
    }

    /// Saves that a check begins, after [`Self::end_work`], or that it has ended. When
    /// Essorun ends in between, [`Self::leftovers`] has to come first.
    pub async fn mark_check(&self, workspace: &Workspace, runs: bool) -> Result<()> {
        let (project, workspace) = (self.clone(), workspace.clone());
        to_the_end(async move { place::mark_check(&project, &workspace, runs).await }).await
    }

    /// Call this before [`Self::end_work`]. It says what a check that was cut off left
    /// behind, and what the user changed since then. Nothing tells the two apart.
    /// `None` when nothing has to be done.
    pub async fn leftovers(
        &self,
        workspace: &Workspace,
        check_has_ended: bool,
    ) -> Result<Option<Leftovers>> {
        let (project, workspace) = (self.clone(), workspace.clone());
        to_the_end(async move { place::leftovers(&project, &workspace, check_has_ended).await })
            .await
    }

    /// Moves the leftovers into a folder in `place`, which is on the disk of the
    /// workspace, and puts the work back as it was before the check. The user has to
    /// know about it before.
    pub async fn restore_work(&self, workspace: &Workspace, place: &Path) -> Result<()> {
        let (project, workspace, place) = (self.clone(), workspace.clone(), place.to_owned());
        to_the_end(async move { place::restore_work(&project, &workspace, &place).await }).await
    }

    /// Closes work before the check. Reports whether it differs from the start.
    pub async fn end_work(&self, workspace: &Workspace) -> Result<bool> {
        let (project, workspace) = (self.clone(), workspace.clone());
        to_the_end(async move { place::end_work(&project, &workspace).await }).await
    }

    /// Names changes still in the workspace that were left out of the run's result.
    pub async fn left_out(&self, workspace: &Workspace, commit: &str) -> Result<LeftOut> {
        place::left_out(self, workspace, commit).await
    }

    /// The commit on the branch of the workspace whose message has exactly this
    /// line. It tells whether a commit was already made.
    pub async fn find_commit(&self, workspace: &Workspace, line: &str) -> Result<Option<String>> {
        publish::find_commit(self, workspace, line).await
    }

    /// The last commit of the branch, when somebody made one since it started.
    pub async fn new_commit(&self, workspace: &Workspace) -> Result<Option<String>> {
        publish::new_commit(self, workspace).await
    }

    /// Is there a branch with this name on this machine?
    pub async fn has_branch(&self, branch: &str) -> Result<bool> {
        publish::has_branch(self, branch).await
    }

    /// The remote of the main branch. `None` when there is none. An error when the
    /// user pushes to another project than the one of the main branch, or to several.
    pub async fn remote(&self) -> Result<Option<Remote>> {
        publish::remote(self).await
    }

    /// The branches of runs on the remote. Only those that Git knows from the last
    /// fetch, when it does not answer.
    pub async fn run_branches(&self, remote: &Remote) -> Result<Vec<String>> {
        publish::run_branches(self, remote).await
    }

    /// Sends the commit of a run to a branch of the remote, with the login of the
    /// user. `line` is the one of [`Self::find_commit`].
    ///
    /// It runs outside of the fence, so nothing in it comes from a workspace: the
    /// address was saved before, hooks are off, and nothing is ever overwritten.
    /// Nothing is sent when the remote of the project is another one now.
    /// Nothing is sent when the branch has other commits that the main branch of
    /// the remote does not have. When the commit is there already, nothing happens.
    pub async fn push(
        &self,
        remote: &Remote,
        workspace: &Workspace,
        line: &str,
        commit: &str,
        longest: Duration,
    ) -> Result<bool> {
        publish::push(self, remote, workspace, line, commit, longest).await
    }

    pub async fn pushed_branches(
        &self,
        remote: &Remote,
        longest: Duration,
    ) -> Result<PushedBranches> {
        publish::pushed_branches(self, remote, longest).await
    }

    pub async fn remove_pushed(
        &self,
        remote: &Remote,
        branch: &str,
        commit: &str,
        longest: Duration,
    ) -> Result<RemovedBranch> {
        publish::remove_pushed(self, remote, branch, commit, longest).await
    }

    /// Checks the head of the run's branch before opening a pull request.
    pub async fn check_pushed(
        &self,
        remote: &Remote,
        branch: &str,
        commit: &str,
        longest: Duration,
    ) -> Result<()> {
        publish::check_pushed(self, remote, branch, commit, longest).await
    }

    /// Removes the workspace and its branch for good. Everything that ran in it
    /// must have ended.
    ///
    /// When the user moved the project, open it at its new place and call this
    /// there: it still knows its workspaces. When it is gone for good, see
    /// [`Self::forget`].
    pub async fn remove(&self, workspace: &Workspace, root: &Path) -> Result<()> {
        let (project, workspace, root) = (self.clone(), workspace.clone(), root.to_owned());
        to_the_end(async move { place::remove(&project, &workspace, &root).await }).await
    }

    /// Deletes only the folder of a workspace whose project is gone
    /// ([`Error::ProjectGone`]), or whose place was taken by a project that does
    /// not know it ([`Error::NotAWorkspace`]). Work in it is lost.
    /// Both removal methods require a direct child of the caller's trusted
    /// workspace root.
    pub async fn forget(&self, workspace: &Workspace, root: &Path) -> Result<()> {
        let (project, workspace, root) = (self.clone(), workspace.clone(), root.to_owned());
        to_the_end(async move { place::forget(&project, &workspace, &root).await }).await
    }
}

/// Goes on when nobody waits any more. A Git command that is killed in the
/// middle would leave its lock behind.
async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    git::spawn(work).await.map_err(|_| stopped())?
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| stopped())?
}

fn stopped() -> Error {
    Error::Io(io::Error::other("the work was stopped in the middle"))
}

/// Finds a program in the folders of `PATH`. Relative folders do not count: an
/// agent could put a program there.
fn program(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|file| {
            let data = file.metadata();
            data.is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
        })
}

/// Deletes a folder, including read-only directories. The parent must be
/// trusted. Links within the tree, including a link in place of the folder
/// itself, are unlinked.
pub fn remove_tree(folder: &Path) -> io::Result<()> {
    // Drop a trailing slash or dot, which could make a link get followed.
    let folder = match (folder.parent(), folder.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a folder name",
            ));
        }
    };
    for _ in 0..3 {
        match fs::remove_dir_all(&folder) {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                open_up(nix::fcntl::AT_FDCWD, &folder)?;
            }
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            done => return done,
        }
    }
    match fs::remove_dir_all(&folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// Open each directory relative to its already open parent. Chmod the
/// descriptor, so replacing an entry with a link cannot redirect the change.
fn open_up(parent: impl AsFd, name: &(impl nix::NixPath + ?Sized)) -> io::Result<()> {
    use nix::{
        dir::Dir,
        errno::Errno,
        fcntl::{OFlag, openat},
        sys::stat::{Mode, fchmod, fstat},
    };

    let flags = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let folder = match openat(&parent, name, flags | OFlag::O_RDONLY, Mode::empty()) {
        Ok(folder) => folder,
        Err(Errno::ENOTDIR | Errno::ELOOP | Errno::ENOENT) => return Ok(()),
        Err(Errno::EACCES) => {
            make_readable(&parent, name)?;
            openat(&parent, name, flags | OFlag::O_RDONLY, Mode::empty())?
        }
        Err(error) => return Err(error.into()),
    };
    let mode = Mode::from_bits_truncate(fstat(&folder)?.st_mode);
    if !mode.contains(Mode::S_IRWXU) {
        fchmod(&folder, mode | Mode::S_IRWXU)?;
    }
    for entry in Dir::openat(&folder, c".", flags | OFlag::O_RDONLY, Mode::empty())? {
        let entry = entry?;
        let name = entry.file_name();
        if name != c"." && name != c".." {
            open_up(&folder, name)?;
        }
    }
    Ok(())
}

/// Nobody may read this folder, so it cannot be opened to change its rights.
/// Changes them by name. A link in its place is never followed.
fn make_readable(parent: impl AsFd, name: &(impl nix::NixPath + ?Sized)) -> io::Result<()> {
    use nix::{
        fcntl::AtFlags,
        sys::stat::{FchmodatFlags, Mode, SFlag, fchmodat, fstatat},
    };

    let data = fstatat(&parent, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
    if SFlag::from_bits_truncate(data.st_mode & SFlag::S_IFMT.bits()) == SFlag::S_IFDIR {
        fchmodat(&parent, name, Mode::S_IRWXU, FchmodatFlags::NoFollowSymlink)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::Permissions, os::unix::fs::symlink};

    #[test]
    fn deleting_read_only_folders_leaves_link_targets_alone() {
        let home = tempfile::tempdir().unwrap();
        let outside = home.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let file = outside.join("keep");
        fs::write(&file, "keep").unwrap();
        fs::set_permissions(&outside, Permissions::from_mode(0o750)).unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o640)).unwrap();

        let folder = home.path().join("delete");
        let nested = folder.join("read-only");
        fs::create_dir_all(&nested).unwrap();
        symlink(&outside, nested.join("link")).unwrap();
        fs::hard_link(&file, nested.join("hard-link")).unwrap();
        fs::set_permissions(&nested, Permissions::from_mode(0o555)).unwrap();
        let unreadable = folder.join("unreadable");
        fs::create_dir(&unreadable).unwrap();
        fs::write(unreadable.join("file"), "temporary").unwrap();
        fs::set_permissions(&unreadable, Permissions::from_mode(0o000)).unwrap();
        remove_tree(&folder).unwrap();
        assert!(!folder.exists());

        symlink(&outside, &folder).unwrap();
        // A trailing slash must not turn a link into a directory to traverse.
        remove_tree(&folder.join("")).unwrap();
        assert!(!folder.is_symlink());
        assert_eq!(fs::read_to_string(&file).unwrap(), "keep");
        assert_eq!(
            outside.metadata().unwrap().permissions().mode() & 0o777,
            0o750
        );
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o640);
    }
}
