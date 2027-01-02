//! Makes, finds, commits and removes workspaces.
//!
//! Git keeps a folder for each worktree: `worktrees/<name>` in the Git folder of
//! the project. We call it `own`. Agents can only read it, so it is trusted, and
//! what we remember about a workspace is there too.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
    sync::{Arc, Weak},
};

use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::{
    Error, Project, Result, RunCommitDifference, Source, Unmerged, Workspace, blocking,
    copy::copy,
    git::{self, Git, Input, line, problem},
    newest::{Start, newest},
    ref_lock, remove_tree, retry_files,
    stage::{self, LeftOut, check_out, is_sparse, look, mark_submodules},
    to_the_end,
    work::Work,
};

/// Holds the name of the branch that was made for the workspace.
const BRANCH: &str = "essorun-branch";
/// Keeps Git from forgetting a workspace whose `.git` file is gone. It is
/// written together with the worktree, so it also marks one that is not ready.
const LOCK: &str = "Essorun uses this workspace";

/// Adding a worktree reads the other worktrees while writing its own.
async fn lock_worktrees(common: &Path) -> OwnedMutexGuard<()> {
    static LOCKS: Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>> = Mutex::const_new(BTreeMap::new());
    let lock = {
        let mut locks = LOCKS.lock().await;
        locks.retain(|_, lock| lock.strong_count() != 0);
        match locks.get(common).and_then(Weak::upgrade) {
            Some(lock) => lock,
            None => {
                let lock = Arc::new(Mutex::new(()));
                locks.insert(common.to_owned(), Arc::downgrade(&lock));
                lock
            }
        }
    };
    lock.lock_owned().await
}

pub async fn open(folder: &Path, main_branch: Option<&str>, hidden: &[PathBuf]) -> Result<Project> {
    let folder = folder.canonicalize()?;
    if !folder.is_dir() {
        return Err(Error::NotAGitProject);
    }
    let ask = async |args: &[&str]| ask_here(&folder, args).await;
    let cannot = |reason: &str| Error::Git {
        what: "open the project",
        reason: reason.into(),
    };
    let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let Some(git_folder) = ask(&common).await? else {
        return Err(Error::NotAGitProject);
    };
    let Some(top) = ask(&["rev-parse", "--show-toplevel"]).await? else {
        return Err(cannot(
            "this folder holds no files of the project, only the data of Git (a bare \
             repository). Choose a folder in which the project is checked out",
        ));
    };
    let git_folder = git_folder.canonicalize()?;
    let git = Git::new(&git_folder);

    let main_branch = match main_branch {
        Some(name) => {
            if !exists(&git, name).await? {
                return Err(Error::NoBranch(name.into()));
            }
            name.to_owned()
        }
        None => {
            let remote = ["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"];
            let remote = git.ask(&remote).await?.map(|name| line(&name));
            let remote = remote.and_then(|name| {
                let name = name.strip_prefix("refs/remotes/origin/")?;
                Some(name.to_owned())
            });
            let current = ask(&["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
            let current = current.and_then(|name| name.to_str().map(str::to_owned));
            let choices = [remote, Some("main".into()), Some("master".into()), current];
            let mut found = None;
            for name in choices.into_iter().flatten() {
                if found.is_none() && exists(&git, &name).await? {
                    found = Some(name);
                }
            }
            let Some(found) = found else {
                let some = to_the_end(async move {
                    let _worktrees = lock_worktrees(&git_folder).await;
                    git.ask(&["rev-list", "--all", "--max-count=1"]).await
                })
                .await?;
                return Err(cannot(
                    match some.is_some_and(|commit| !commit.is_empty()) {
                        true => "it is not clear which branch is the main branch. Name it",
                        false => "it has no commit yet. Make a first commit",
                    },
                ));
            };
            found
        }
    };
    Ok(Project {
        folder: top.canonicalize()?,
        git_folder,
        main_branch,
        hidden: hidden.to_vec(),
    })
}

/// Git discovers the checkout only for queries that need its own HEAD or paths.
async fn ask_here(folder: &Path, args: &[&str]) -> Result<Option<PathBuf>> {
    let answer = git_here(folder, args).await?;
    let output = answer.output.strip_suffix(b"\n").unwrap_or(&answer.output);
    let path = PathBuf::from(OsStr::from_bytes(output));
    Ok(answer.status.success().then_some(path))
}

async fn git_here(folder: &Path, args: &[&str]) -> Result<git::Answer> {
    let mut command = git::plain_command()?;
    let settings = git::environment(Path::new(""), &[]);
    command.envs(settings).env_remove("GIT_DIR");
    git::local_only(&mut command);
    command.args(args).current_dir(folder);
    git::run(command, Input::Nothing).await
}

/// The state and Git paths of the user's checkout, found without changing it.
pub struct Checkout {
    pub folder: PathBuf,
    pub branch: String,
    pub commit: String,
    pub git_paths: Vec<PathBuf>,
    common: PathBuf,
}

impl Checkout {
    /// The real Git folders of a checkout, without reading its branch or commit.
    pub async fn git_folders(folder: &Path) -> Result<[PathBuf; 2]> {
        let local = ask_here(folder, &["rev-parse", "--absolute-git-dir"]).await?;
        let common = ask_here(
            folder,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?;
        let (Some(local), Some(common)) = (local, common) else {
            return Err(Error::NotAGitProject);
        };
        Ok([local.canonicalize()?, common.canonicalize()?])
    }

    pub async fn open(folder: &Path) -> Result<Self> {
        let folder = folder.canonicalize()?;
        let marker = folder.join(".git");
        let kind = marker.symlink_metadata()?.file_type();
        // Keep the marker itself protected. A symlink would be resolved by
        // the agent's path rules and leave the marker without that protection.
        if !(kind.is_dir() || kind.is_file()) {
            return Err(Error::NotAGitProject);
        }
        let ask = async |args: &[&str]| ask_here(&folder, args).await;
        let top = ask(&["rev-parse", "--show-toplevel"]).await?;
        if top.map(|top| top.canonicalize()).transpose()?.as_ref() != Some(&folder) {
            return Err(Error::NotAGitProject);
        }
        let [local, common] = Self::git_folders(&folder).await?;
        let head = ask(&["symbolic-ref", "--quiet", "HEAD"]).await?;
        let branch = head.map_or_else(String::new, |head| {
            let head = head.to_string_lossy();
            head.strip_prefix("refs/heads/").unwrap_or(&head).to_owned()
        });
        let commit = ask(&["rev-parse", "--verify", "HEAD^{commit}"]).await?;
        let commit =
            commit.ok_or_else(|| other("the project's folder has no commit at HEAD".into()))?;
        let mut git_paths = vec![marker, local, common.clone()];
        git_paths.sort();
        git_paths.dedup();
        Ok(Self {
            folder,
            branch,
            commit: commit.to_string_lossy().into_owned(),
            git_paths,
            common,
        })
    }

    /// Checks the index, HEAD and Git's worktree list without opening a nested repository.
    pub async fn check_for_nested_repositories(&self) -> Result<()> {
        let list = async |what, args: &[&str]| {
            let answer = git_here(&self.folder, args).await?;
            if !answer.status.success() {
                return Err(problem(what, &answer.errors));
            }
            Ok(answer.output)
        };
        let index = ["ls-files", "--stage", "-z"];
        let head = ["ls-tree", "-r", "-z", "--full-tree", "HEAD"];
        for args in [index.as_slice(), head.as_slice()] {
            let listing = list("list the submodules", args).await?;
            if let Some(path) = git::parts(&listing).find_map(git::gitlink_path) {
                let path = OsStr::from_bytes(path);
                return Err(other(format!(
                    "The submodule {path:?} is inside the project's folder. Use a new worktree."
                )));
            }
        }
        let args = ["worktree", "list", "--porcelain", "-z"];
        let listing = list("list the worktrees", &args).await?;
        let mut entries = git::parts(&listing).peekable();
        while let Some(entry) = entries.next() {
            let Some(path) = entry.strip_prefix(b"worktree ") else {
                continue;
            };
            if entries.next_if_eq(&b"bare".as_slice()).is_some() {
                continue;
            }
            let path = Path::new(OsStr::from_bytes(path));
            let real = match path.canonicalize() {
                Ok(real) => real,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if let Ok(inside) = real.strip_prefix(&self.folder)
                && !inside.as_os_str().is_empty()
            {
                return Err(other(format!(
                    "The worktree {inside:?} is inside the project's folder. Use a new worktree."
                )));
            }
        }
        Ok(())
    }

    /// Reads the project rules from a commit, where the agent cannot change them.
    pub async fn read(&self, commit: &str, file: &str) -> Result<Option<String>> {
        read_commit(&Git::local(&self.common), commit, file).await
    }
}

/// The branch may be only on the remote until now.
async fn exists(git: &Git, name: &str) -> Result<bool> {
    let local = git.commit_of(&format!("refs/heads/{name}")).await?;
    if local.is_some() {
        return Ok(true);
    }
    let remotes = git.run("list the remotes", &["remote"]).await?;
    for remote in String::from_utf8_lossy(&remotes).lines() {
        let there = format!("refs/remotes/{remote}/{name}");
        if git.commit_of(&there).await?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub async fn create(
    project: &Project,
    folder: &Path,
    branch: &str,
    files: Vec<PathBuf>,
    start: Start,
) -> Result<(Workspace, Source)> {
    let what = "make the workspace";
    let cannot = |reason: String| Error::Git { what, reason };
    must_exist(project)?;
    if !project.folder.is_dir() {
        return Err(Error::ProjectGone(project.folder.clone()));
    }
    let git = Git::new(&project.git_folder);
    // Git also knows short forms such as "@{-1}" and gives back what they mean.
    let checked = git.ask(&["check-ref-format", "--branch", branch]).await?;
    if checked.is_none_or(|name| line(&name) != branch) {
        return Err(cannot(format!(
            "\"{branch}\" cannot be the name of a branch"
        )));
    }
    let full_name = format!("refs/heads/{branch}");
    if git
        .ask(&["show-ref", "--verify", "--quiet", &full_name])
        .await?
        .is_some()
    {
        return Err(cannot(format!("the branch \"{branch}\" exists already")));
    }
    let parents = Parents::make(folder)?;
    let folder = real(folder)?;
    if folder.symlink_metadata().is_ok() {
        return Err(cannot(format!("{} exists already", folder.display())));
    }
    let (start, source) = newest(project, start).await?;

    // The branch comes later. So a workspace that is not ready never owns a
    // branch without saying so.
    let mut args: Vec<OsString> = ["worktree", "add", "--quiet", "--detach", "--no-checkout"]
        .map(OsString::from)
        .into();
    args.extend(["--lock", "--reason", LOCK, "--"].map(OsString::from));
    args.extend([folder.clone().into(), OsString::from(&start)]);
    // Project::create_workspace keeps this task alive if the caller leaves.
    {
        let _worktrees = lock_worktrees(&project.git_folder).await;
        git.run(what, &args).await?;
    }

    let workspace = Workspace {
        folder,
        branch: branch.to_owned(),
        start,
    };
    match fill(project, &workspace, &full_name, files).await {
        Ok(()) => {
            parents.keep();
            Ok((workspace, source))
        }
        Err(error) => {
            // The first problem is the one that the user has to know.
            let _ = remove_created(project, &workspace).await;
            Err(error)
        }
    }
}

async fn fill(
    project: &Project,
    workspace: &Workspace,
    full_name: &str,
    files: Vec<PathBuf>,
) -> Result<()> {
    let what = "make the branch";
    let own = own_folder(project, &[&workspace.folder])?.ok_or_else(|| not_ours(workspace))?;
    // Git made it with the rights that it uses in the project.
    fs::set_permissions(&workspace.folder, fs::Permissions::from_mode(0o700))?;
    fs::write(own.join(BRANCH), &workspace.branch)?;
    {
        let _worktrees = lock_worktrees(&project.git_folder).await;
        // An empty old value means that the branch must not exist.
        let (branch, start) = (&workspace.branch, &workspace.start);
        let args = [full_name, start, ""];
        let made = ref_lock::change(project, &own, branch, what, start, &args).await;
        if let Err(error) = made {
            // So it is not ours, and must not be removed.
            fs::remove_file(own.join(BRANCH))?;
            return Err(error);
        }
        let head = ["symbolic-ref", "HEAD", full_name];
        Git::new(&own).run(what, &head).await?;
    }
    check_out(project, &workspace.folder, &own, &workspace.start).await?;
    let (project, folder) = (project.clone(), workspace.folder.clone());
    blocking(move || copy(&project, &folder, &own, &files)).await
}

/// The folders above a new workspace. Those that we made are removed again,
/// except when the workspace is ready.
struct Parents(Vec<PathBuf>);

impl Parents {
    fn make(folder: &Path) -> Result<Self> {
        let above = folder.ancestors().skip(1);
        let missing = above.take_while(|folder| !folder.exists());
        let missing: Vec<PathBuf> = missing.map(Path::to_owned).collect();
        if let Some(parent) = missing.first() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        Ok(Self(missing))
    }

    fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for Parents {
    fn drop(&mut self) {
        // Fails when somebody else uses it already, and that is right.
        for folder in &self.0 {
            let _ = fs::remove_dir(folder);
        }
    }
}

/// The path without links, also when nothing is there yet.
fn real(folder: &Path) -> Result<PathBuf> {
    match (folder.parent(), folder.file_name()) {
        (Some(parent), Some(name)) if folder.is_absolute() => Ok(parent.canonicalize()?.join(name)),
        _ => Err(other(format!(
            "{} is not a full path to a folder",
            folder.display()
        ))),
    }
}

/// Tells a project that is gone from other problems.
fn must_exist(project: &Project) -> Result<()> {
    match project.git_folder.join("HEAD").symlink_metadata() {
        Ok(_) => Ok(()),
        Err(error) => match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
                Err(Error::ProjectGone(project.folder.clone()))
            }
            _ => Err(error.into()),
        },
    }
}

/// The folder that Git has for a workspace. The workspace itself is not asked,
/// because an agent can write there.
fn own_folder(project: &Project, folders: &[&Path]) -> Result<Option<PathBuf>> {
    must_exist(project)?;
    let all = match fs::read_dir(project.git_folder.join("worktrees")) {
        Ok(all) => all,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    for entry in all {
        let own = entry?.path();
        let Ok(text) = fs::read(own.join("gitdir")) else {
            continue;
        };
        let text = text.strip_suffix(b"\n").unwrap_or(&text);
        let file = own.join(OsStr::from_bytes(text));
        if file.parent().is_some_and(|parent| {
            folders.contains(&parent)
                || real(parent).is_ok_and(|parent| folders.contains(&parent.as_path()))
        }) {
            return Ok(Some(own));
        }
    }
    Ok(None)
}

/// A workspace that we made, as Git knows it.
fn find(project: &Project, workspace: &Workspace) -> Result<PathBuf> {
    let own = own_folder(project, &[&real(&workspace.folder)?])?;
    let own = own
        .filter(|own| own.join(BRANCH).exists())
        .ok_or_else(|| not_ours(workspace))?;
    stage::recover_index_lock(&own)?;
    Ok(own)
}

fn not_ours(workspace: &Workspace) -> Error {
    Error::NotAWorkspace(workspace.folder.clone())
}

fn other(text: String) -> Error {
    Error::Io(io::Error::other(text))
}

pub async fn read(project: &Project, commit: &str, file: &str) -> Result<Option<String>> {
    must_exist(project)?;
    read_commit(&Git::new(&project.git_folder), commit, file).await
}

async fn read_commit(git: &Git, commit: &str, file: &str) -> Result<Option<String>> {
    let what = "read a file of a commit";
    let commit = format!("{commit}^{{commit}}");
    let args = ["rev-parse", "--verify", "--end-of-options", &commit];
    let commit = line(&git.run(what, &args).await?);
    let plain = |part| matches!(part, Component::Normal(_));
    if file.is_empty() || !Path::new(file).components().all(plain) {
        return Ok(None);
    }
    if file.contains('\n') {
        return Err(problem(what, b"its name has a line break"));
    }
    // Follows links inside of the commit, such as AGENTS.md -> CLAUDE.md.
    let args = ["cat-file", "--batch", "--follow-symlinks"];
    let question = format!("{commit}:{file}\n").into_bytes();
    let answer = git.feed(what, &args, Input::Text(question)).await?;
    // "<number> blob <size>", then the text and a line break.
    let end = answer.iter().position(|byte| *byte == b'\n');
    let (head, text) = answer.split_at(end.map_or(answer.len(), |end| end + 1));
    let head = String::from_utf8_lossy(head);
    let mut head = head.split_whitespace().skip(1);
    if head.next() != Some("blob") {
        return Ok(None);
    }
    let size = head.next().and_then(|size| size.parse().ok());
    match size.and_then(|size: usize| text.get(..size)) {
        Some(text) => Ok(Some(String::from_utf8_lossy(text).into_owned())),
        None => Err(problem(what, b"its answer was not complete")),
    }
}

pub async fn submodules(project: &Project, commit: &str) -> Result<Vec<PathBuf>> {
    must_exist(project)?;
    let args = [
        "ls-tree",
        "-r",
        "-z",
        "--full-tree",
        "--end-of-options",
        commit,
    ];
    let listing = Git::new(&project.git_folder)
        .run("list the submodules", &args)
        .await?;
    let paths = git::parts(&listing)
        .filter_map(git::gitlink_path)
        .map(|path| PathBuf::from(OsStr::from_bytes(path)));
    Ok(paths.collect())
}

pub async fn protect_submodules(project: &Project, workspace: &Workspace) -> Result<()> {
    let own = find(project, workspace)?;
    let has_submodules = mark_submodules(&own, &own.join("index"), &workspace.start, true).await?;
    if has_submodules && is_sparse(&own).await? {
        return Err(problem(
            "keep the submodules closed",
            b"the workspace is a sparse checkout. Run git sparse-checkout disable in it and try \
              again",
        ));
    }
    Ok(())
}

pub async fn unmerged(project: &Project, workspace: &Workspace) -> Result<Unmerged> {
    let what = "count the commits";
    let own = find(project, workspace)?;
    let full_name = format!("refs/heads/{}", workspace.branch);
    let but = format!("--exclude={}", workspace.branch);
    let git = Git::new(&own);
    // The user can have made commits in the workspace without a branch.
    let head = git
        .ask(&["rev-parse", "--verify", "--quiet", "HEAD"])
        .await?;
    let branch = git.commit_of(&full_name).await?;
    let tips: Vec<String> = head
        .map(|head| line(&head))
        .into_iter()
        .chain(branch.clone())
        .collect();
    let mut commits = 0;
    if !tips.is_empty() {
        let mut args = vec!["rev-list", "--count"];
        args.extend(tips.iter().map(String::as_str));
        args.extend(["--not", &but, "--branches", "--remotes"]);
        let count = line(&git.run(what, &args).await?);
        commits = count.parse().unwrap_or(u32::MAX);
    }
    let folder = real(&workspace.folder)?;
    let mut files = 0;
    if folder.symlink_metadata().is_ok() {
        let before = branch.unwrap_or_else(|| workspace.start.clone());
        files = look(project, &folder, &own, &workspace.start, &before)
            .await?
            .count()
            .await?;
    }
    Ok(Unmerged { commits, files })
}

async fn for_review(
    project: &Project,
    workspace: &Workspace,
    own_checkout: bool,
) -> Result<(PathBuf, PathBuf, String)> {
    let folder = real(&workspace.folder)?;
    if folder != workspace.folder || !folder.symlink_metadata()?.is_dir() {
        return Err(not_ours(workspace));
    }
    let (own, head) = if own_checkout {
        let checkout = Checkout::open(&folder).await?;
        if checkout.folder != project.folder || checkout.common != project.git_folder {
            return Err(not_ours(workspace));
        }
        let [own, _] = Checkout::git_folders(&folder).await?;
        (own, checkout.commit)
    } else {
        let own = find(project, workspace)?;
        let git = Git::local(&own);
        let mut command = git.command(&["rev-parse", "--verify", "HEAD^{commit}"])?;
        git::background(&mut command);
        let head = git::run(command, Input::Nothing).await?;
        if !head.status.success() {
            return Err(problem("find the current commit", &head.errors));
        }
        (own, line(&head.output))
    };
    if is_sparse(&own).await? {
        return Err(other("the workspace is a sparse checkout".into()));
    }
    Ok((folder, own, head))
}

pub async fn review(
    project: &Project,
    workspace: &Workspace,
    own_checkout: bool,
) -> Result<Vec<stage::FileDiff>> {
    let (folder, own, head) = for_review(project, workspace, own_checkout).await?;
    stage::review(project, &folder, &own, &workspace.start, &head).await
}

pub async fn changed_files(
    project: &Project,
    workspace: &Workspace,
    own_checkout: bool,
) -> Result<u32> {
    let (folder, own, head) = for_review(project, workspace, own_checkout).await?;
    stage::changed_files(project, &folder, &own, &workspace.start, &head).await
}

pub async fn commit(
    project: &Project,
    workspace: &Workspace,
    message: &str,
    may_commit: Arc<Mutex<bool>>,
) -> Result<Option<String>> {
    let what = "commit";
    let cannot = |reason: String| Error::Git { what, reason };
    let own = find(project, workspace)?;
    let folder = real(&workspace.folder)?;
    if !folder.symlink_metadata().is_ok_and(|data| data.is_dir()) {
        return Err(cannot(format!("{} is gone", folder.display())));
    }
    let git = Git::new(&project.git_folder);
    for role in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
        // Otherwise Git would make up a name and an address.
        let args = ["-c", "user.useConfigOnly=true", "var", role];
        if git.ask(&args).await?.is_none() {
            return Err(cannot(
                "it does not know your name. Run git config --global user.name \"Your Name\" and \
                 git config --global user.email \"you@example.com\" on this machine"
                    .into(),
            ));
        }
    }

    let full_name = format!("refs/heads/{}", workspace.branch);
    must_be_settled(&own, workspace)?;
    let work = work(project, workspace, &own);
    let saved = match work.load()? {
        Some(state) => Some(work.end(Some(state)).await?),
        None => None,
    };
    let Some(parent) = git.commit_of(&full_name).await? else {
        return Err(not_on_branch(workspace));
    };
    let (tree, staged) = match saved {
        Some(mut state) => (work.on_parent(&mut state, &parent).await?, None),
        None => {
            let staged = look(project, &folder, &own, &workspace.start, &parent)
                .await?
                .stage()
                .await?;
            if !staged.changed {
                let _ = staged.finish(project, &parent).await;
                return Ok(None);
            }
            staged.keep(project).await?;
            (staged.tree.clone(), Some(staged))
        }
    };
    if staged.is_none() {
        if tree == work.tree_of(&parent).await? {
            return Ok(None);
        }
        work.keep_tree(&tree, &parent).await?;
    }

    // The trees are read from Git's objects. Neither the worktree nor a submodule is opened.
    let links = [
        "diff-tree",
        "-r",
        "--raw",
        "--no-commit-id",
        "--no-renames",
        "--ignore-submodules=none",
        "-z",
        &parent,
        &tree,
    ];
    let changes = git
        .run("check the submodules of the commit", &links)
        .await?;
    let changes_submodule = git::parts(&changes).step_by(2).any(|entry| {
        let mut modes = entry.split(|&byte| byte == b' ');
        modes.next() == Some(b":160000") || modes.next() == Some(b"160000")
    });
    if changes_submodule {
        return Err(cannot(
            "a submodule entry would change. Your work is still in the workspace".into(),
        ));
    }

    // Saving a stop and writing the commit cannot overlap.
    let may_commit = may_commit.lock().await;
    if !*may_commit {
        return Ok(None);
    }
    let mut message = message.replace('\0', "");
    if !message.ends_with('\n') {
        message.push('\n');
    }
    let args = ["commit-tree", "--no-gpg-sign", &tree, "-p", &parent];
    let new = git
        .feed(what, &args, Input::Text(message.into_bytes()))
        .await?;
    let new = line(&new);
    // Fails when somebody else changed the branch in the meantime.
    let args = ["-m", "commit", &full_name, &new, &parent];
    stage::remember_index(&own, &new)?;
    ref_lock::change(project, &own, &workspace.branch, what, &new, &args).await?;
    drop(may_commit);
    // The commit is done, and the next one does not need this. So a problem here
    // does not matter.
    let done = match staged {
        Some(staged) => staged.finish(project, &new).await,
        None => stage::reset_index(&own, &new).await,
    };
    if done.is_ok() {
        let _ = stage::forget_index(&own);
    }
    Ok(Some(new))
}

/// Does what comes after a commit, if that was cut off. Somebody can have worked on since
/// then. What they staged stays, and nothing changes after a commit or in a merge of theirs.
pub async fn take_over_commit(
    project: &Project,
    workspace: &Workspace,
    commit: &str,
) -> Result<()> {
    let own = find(project, workspace)?;
    let full_name = format!("refs/heads/{}", workspace.branch);
    let last = Git::new(&project.git_folder).commit_of(&full_name).await?;
    if last.as_deref() == Some(commit) && must_be_settled(&own, workspace).is_ok() {
        stage::complete_index(&own, commit).await?;
    }
    Ok(())
}

pub async fn run_commit_difference(
    project: &Project,
    workspace: &Workspace,
    commit: &str,
    saved: Option<&str>,
) -> Result<Option<RunCommitDifference>> {
    let folder = real(&workspace.folder)?;
    if folder != workspace.folder || !folder.symlink_metadata()?.is_dir() {
        return Err(not_ours(workspace));
    }
    let own = find(project, workspace)?;
    if !on_branch(&own, workspace)? {
        return Ok(Some(RunCommitDifference::Checkout));
    }
    must_be_settled(&own, workspace)?;
    if is_sparse(&own).await? {
        return Err(other("the workspace is a sparse checkout".into()));
    }
    let git = Git::local(&own);
    if git.commit_of("HEAD").await?.as_deref() != Some(commit) {
        return Ok(Some(RunCommitDifference::Commit));
    }
    let args = [
        "diff-index",
        "--cached",
        "--name-only",
        "--no-ext-diff",
        "--ignore-submodules=none",
        "-z",
        commit,
        "--",
    ];
    let staged = git.run("read the index", &args).await?;
    let mut files = stage::commit_file_differences(project, &folder, &own, commit).await?;
    for path in git::parts(&staged) {
        files.insert(PathBuf::from(OsStr::from_bytes(path)), "staged");
    }
    if let Some(saved) = saved {
        let saved = saved.to_owned();
        blocking(move || {
            retry_files::compare(&folder, &own, &mut files, &saved)?;
            Ok((!files.is_empty()).then_some(RunCommitDifference::Files(files)))
        })
        .await
    } else {
        Ok((!files.is_empty()).then_some(RunCommitDifference::Files(files)))
    }
}

pub async fn remember_retry_files(
    project: &Project,
    workspace: &Workspace,
    commit: &str,
    initial: bool,
) -> Result<String> {
    let difference = run_commit_difference(project, workspace, commit, None).await?;
    let mut files = match difference {
        None => BTreeMap::new(),
        Some(RunCommitDifference::Files(files))
            if !files.values().any(|kind| *kind == "staged") =>
        {
            files
        }
        _ => return Err(other("the workspace branch or index changed".into())),
    };
    let own = find(project, workspace)?;
    if initial {
        let work = work(project, workspace, &own);
        let allowed = work.left_out(commit).await?.by_commands;
        let copied = stage::Copied::of(&own, &workspace.folder)?;
        files.retain(|path, _| {
            allowed.binary_search(path).is_ok() || copied.has(path.as_os_str().as_bytes())
        });
    }
    files.retain(|_, kind| *kind != "Git project");
    let folder = workspace.folder.clone();
    blocking(move || retry_files::remember(&folder, &own, &files)).await
}

fn on_branch(own: &Path, workspace: &Workspace) -> Result<bool> {
    let head = fs::read(own.join("HEAD"))?;
    Ok(line(&head) == format!("ref: refs/heads/{}", workspace.branch))
}

fn not_on_branch(workspace: &Workspace) -> Error {
    let branch = &workspace.branch;
    Error::Git {
        what: "commit",
        reason: format!("the workspace is not on its branch \"{branch}\" any more"),
    }
}

/// In the middle of a merge or a rebase by hand, files can hold both versions of a
/// conflict. Nothing of that may count as work.
pub fn must_be_settled(own: &Path, workspace: &Workspace) -> Result<()> {
    const UNFINISHED: [&str; 5] = [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ];
    if UNFINISHED.iter().any(|name| own.join(name).exists()) {
        return Err(Error::Git {
            what: "commit",
            reason: "a merge or a rebase is not finished in the workspace. Finish it there or \
                     take it back, and try again"
                .into(),
        });
    }
    if !on_branch(own, workspace)? {
        return Err(not_on_branch(workspace));
    }
    Ok(())
}

fn work<'a>(project: &'a Project, workspace: &'a Workspace, own: &'a Path) -> Work<'a> {
    Work {
        project,
        workspace,
        own,
    }
}

pub async fn begin_work(project: &Project, workspace: &Workspace, after_setup: bool) -> Result<()> {
    let own = find(project, workspace)?;
    work(project, workspace, &own).begin(after_setup).await
}

pub async fn resume_work(project: &Project, workspace: &Workspace) -> Result<bool> {
    let own = find(project, workspace)?;
    work(project, workspace, &own).resume().await
}

pub async fn end_work(project: &Project, workspace: &Workspace) -> Result<bool> {
    let own = find(project, workspace)?;
    let work = work(project, workspace, &own);
    let state = work.end(work.load()?).await?;
    Ok(state.tree != work.start_tree().await?)
}

pub async fn left_out(project: &Project, workspace: &Workspace, commit: &str) -> Result<LeftOut> {
    let own = find(project, workspace)?;
    work(project, workspace, &own).left_out(commit).await
}

pub async fn remove(project: &Project, workspace: &Workspace, root: &Path) -> Result<()> {
    let folder = removal_folder(workspace, root)?;
    remove_owned(project, workspace, folder).await
}

/// Rolls back a workspace just returned by creation in this crate.
pub(super) async fn remove_created(project: &Project, workspace: &Workspace) -> Result<()> {
    remove_owned(project, workspace, workspace.folder.clone()).await
}

async fn remove_owned(project: &Project, workspace: &Workspace, folder: PathBuf) -> Result<()> {
    let what = "remove the workspace";
    let cannot = |reason: String| Error::Git { what, reason };
    let there = folder.symlink_metadata().ok();
    let worktrees = lock_worktrees(&project.git_folder).await;
    let Some(own) = own_folder(project, &[&folder, &workspace.folder])? else {
        // It was removed before.
        return match there {
            None => Ok(()),
            Some(_) => Err(not_ours(workspace)),
        };
    };
    let branch = fs::read_to_string(own.join(BRANCH)).ok();
    let lock = fs::read_to_string(own.join("locked")).unwrap_or_default();
    let is_ours = branch.is_some() || lock.trim_end() == LOCK;
    if !is_ours || folder == project.folder || there.is_some_and(|data| !data.is_dir()) {
        return Err(not_ours(workspace));
    }
    if let Some(branch) = &branch {
        if *branch != workspace.branch {
            return Err(cannot(format!("its branch is \"{branch}\"")));
        }
        if let Some(place) = open_elsewhere(project, &own, branch)? {
            return Err(cannot(format!(
                "the branch \"{branch}\" is open in {}. Switch to another branch there first",
                place.display()
            )));
        }
        ref_lock::clear(project, &own, branch)?;
    }
    drop(worktrees);

    // In this order, so that it can be done again after a problem.
    blocking(move || Ok(remove_tree(&folder)?)).await?;
    let _worktrees = lock_worktrees(&project.git_folder).await;
    if let Some(branch) = branch {
        let git = Git::new(&project.git_folder);
        let full_name = format!("refs/heads/{branch}");
        if git
            .ask(&["show-ref", "--verify", "--quiet", &full_name])
            .await?
            .is_some()
        {
            git.run(what, &["update-ref", "-d", &full_name]).await?;
        }
        // Git writes these when the user pushes the branch by hand.
        let section = format!("branch.{branch}");
        for name in ["remote", "merge"] {
            let name = format!("{section}.{name}");
            if git
                .ask(&["config", "--local", "--get", &name])
                .await?
                .is_some()
            {
                let args = ["config", "--local", "--remove-section", &section];
                git.run(what, &args).await?;
                break;
            }
        }
    }
    let worktrees = project.git_folder.join("worktrees");
    blocking(move || Ok(remove_tree(&own)?)).await?;
    // Works only when it is empty. Git does the same.
    let _ = fs::remove_dir(worktrees);
    Ok(())
}

/// Even when the project is missing, a removal needs a direct child of the
/// trusted workspace root. Ancestors may be links, but the root and child
/// themselves must be directories. Git may still record the old path after
/// Essorun's data has moved.
fn removal_folder(workspace: &Workspace, root: &Path) -> Result<PathBuf> {
    let path = &workspace.folder;
    let (Some(name), Some(parent)) = (path.file_name(), path.parent()) else {
        return Err(not_ours(workspace));
    };
    let real_root = root.canonicalize()?;
    if !root.symlink_metadata()?.is_dir() {
        return Err(not_ours(workspace));
    }
    match parent.canonicalize() {
        Ok(parent) if parent == real_root => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound && path.is_absolute() => {}
        Ok(_) => return Err(not_ours(workspace)),
        Err(error) => return Err(error.into()),
    }
    let folder = real_root.join(name);
    match folder.symlink_metadata() {
        Ok(data) if data.is_dir() => Ok(folder),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(folder),
        _ => Err(not_ours(workspace)),
    }
}

pub async fn forget(project: &Project, workspace: &Workspace, root: &Path) -> Result<()> {
    let folder = removal_folder(workspace, root)?;
    match own_folder(project, &[&folder, &workspace.folder]) {
        Ok(None) | Err(Error::ProjectGone(_)) => {}
        Ok(Some(_)) => {
            return Err(other(format!(
                "the project of {} is still there. Remove the workspace instead",
                folder.display()
            )));
        }
        Err(error) => return Err(error),
    }
    let Ok(data) = folder.symlink_metadata() else {
        return Ok(());
    };
    // Nothing proves that the folder is ours. So at least it must not hold
    // anything that is certainly not.
    let home = std::env::home_dir();
    let others = [
        Some(&project.folder),
        Some(&project.git_folder),
        home.as_ref(),
    ];
    let holds_others = others.into_iter().flatten().any(|other| {
        let real = other.canonicalize();
        other.starts_with(&folder) || real.is_ok_and(|real| real.starts_with(&folder))
    });
    if holds_others || !data.is_dir() {
        return Err(not_ours(workspace));
    }
    blocking(move || Ok(remove_tree(&folder)?)).await
}

/// Another folder in which the branch is checked out.
fn open_elsewhere(project: &Project, own: &Path, branch: &str) -> Result<Option<PathBuf>> {
    let head = format!("ref: refs/heads/{branch}");
    let is_open = |folder: &Path| {
        let text = fs::read_to_string(folder.join("HEAD"));
        text.is_ok_and(|text| text.trim_end() == head)
    };
    if is_open(&project.git_folder) {
        let folder = project.git_folder.parent();
        return Ok(Some(folder.unwrap_or(&project.git_folder).to_owned()));
    }
    for entry in fs::read_dir(project.git_folder.join("worktrees"))? {
        let other = entry?.path();
        if other != own && is_open(&other) {
            let folder = fs::read_to_string(other.join("gitdir")).unwrap_or_default();
            return Ok(Some(folder.trim_end().trim_end_matches("/.git").into()));
        }
    }
    Ok(None)
}
