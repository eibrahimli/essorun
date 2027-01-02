//! Reads the workspace with Git, to see or to commit what changed.
//!
//! This is the only place where Git opens files that an agent wrote. It runs in
//! the fence, and there it can write only in a folder that is thrown away: with
//! its own index and its own store of objects. So even a program that Git
//! starts there, such as a filter from the user's settings that uses a script of
//! the project, changes nothing. What comes out is one number, the tree, and the
//! objects of it, which are checked before they get into the project.

mod review;
pub use review::FileDiff;
pub(super) use review::review;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata},
    io::{self, ErrorKind, Read, Seek, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use nix::{
    errno::Errno,
    fcntl::{Flock, FlockArg, OFlag},
};

use crate::{
    Error, Project, Result,
    copy::copied,
    fence::{Ended, Fence, Inside},
    git::{self, Git, Input, line, parts, problem, readable},
    large, remove_tree,
};

/// Claude Code leaves these behind when it is killed: empty and read-only.
const LEFT_BEHIND: &[&str] = &[
    ".bashrc",
    ".bash_profile",
    ".profile",
    ".zshrc",
    ".zprofile",
    ".gitconfig",
    ".gitmodules",
    ".idea",
    ".vscode",
    ".mcp.json",
    ".ripgreprc",
];

/// Claude Code leaves this one behind in every workspace.
const ALSO_LEFT_BEHIND: &str = ".claude/.cc-writes";

/// The folder for large files, in the one that is thrown away.
const LARGE: &str = "large";

/// A folder for one piece of work. It is removed at the end.
pub(crate) struct Scratch(pub PathBuf);

impl Scratch {
    const NAME: &str = "essorun-work-";

    pub(crate) fn new(own: &Path) -> Result<Self> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let ours = format!("{}{}-", Self::NAME, std::process::id());
        // Left from a daemon that was killed.
        for entry in fs::read_dir(own)?.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(Self::NAME) && !name.starts_with(&ours) {
                let _ = remove_tree(&entry.path());
            }
        }
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let folder = own.join(format!("{ours}{number}"));
        fs::create_dir(&folder)?;
        let scratch = Self(folder);
        fs::create_dir_all(scratch.inside().join("objects/info"))?;
        Ok(scratch)
    }

    /// Programs in the fence can write here, and nowhere else. So after the
    /// first of them ran, nothing in here is trusted: a file could be a link.
    fn inside(&self) -> PathBuf {
        self.0.join("inside")
    }

    /// Writes a question for Git. The fence can read it, but not change it.
    fn ask(&self, name: &str, text: impl AsRef<[u8]>) -> Result<()> {
        Ok(fs::write(self.0.join(name), text)?)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = remove_tree(&self.0);
    }
}

struct IndexLock {
    path: PathBuf,
    guard: Flock<File>,
}

impl IndexLock {
    const GUARD: &str = "essorun-index-lock";
    const MARK: &[u8] = b"Essorun index lock\n";

    fn try_guard(path: &Path, create: bool) -> io::Result<Option<Flock<File>>> {
        let file = File::options()
            .read(true)
            .write(true)
            .create(create)
            .mode(0o600)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
            .open(path);
        let file = match file {
            Ok(file) => file,
            Err(error) if !create && error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::other(
                "the Essorun index lock guard is not a file",
            ));
        }
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(guard) => Ok(Some(guard)),
            Err((_, Errno::EWOULDBLOCK)) => Ok(None),
            Err((_, error)) => Err(error.into()),
        }
    }

    // The guard stays in the worktree's Git directory. Only its hard link can
    // be ours, and only the daemon holding the advisory lock may remove it.
    fn clear_owned(path: &Path, guard: &File) -> io::Result<()> {
        let file = match path.symlink_metadata() {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let guard = guard.metadata()?;
        if file.dev() == guard.dev() && file.ino() == guard.ino() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    async fn take(path: PathBuf) -> Result<Self> {
        let marker = path.with_file_name(Self::GUARD);
        for pause in 1..=20 {
            if let Some(guard) = Self::try_guard(&marker, true)? {
                Self::clear_owned(&path, &guard)?;
                if guard.metadata()?.len() != Self::MARK.len() as u64 {
                    guard.write_all_at(Self::MARK, 0)?;
                    guard.set_len(Self::MARK.len() as u64)?;
                }
                match fs::hard_link(&marker, &path) {
                    Ok(()) => return Ok(Self { path, guard }),
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error.into()),
                }
            }
            if pause < 20 {
                tokio::time::sleep(Duration::from_millis(10 * pause)).await;
            }
        }
        Err(problem(
            "lock the workspace index",
            b"index.lock is held by another operation",
        ))
    }

    fn recover(own: &Path) -> Result<()> {
        let path = own.join("index.lock");
        if path.symlink_metadata().is_ok_and(|data| data.is_file())
            && let Some(guard) = Self::try_guard(&own.join(Self::GUARD), false)?
        {
            Self::clear_owned(&path, &guard)?;
        }
        Ok(())
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        let _ = Self::clear_owned(&self.path, &self.guard);
    }
}

pub fn recover_index_lock(own: &Path) -> Result<()> {
    IndexLock::recover(own)
}

fn copy_index(mut index: File, to: &Path) -> std::io::Result<()> {
    let modified = index.metadata()?.modified()?;
    let mut copy = File::create(to)?;
    std::io::copy(&mut index, &mut copy)?;
    copy.set_modified(modified)
}

/// A copy of the live index that replaces it at the end. Until then, Git of somebody else
/// cannot change the live one.
struct Draft {
    copy: PathBuf,
    scratch: Scratch,
    _lock: IndexLock,
}

impl Draft {
    async fn of(own: &Path) -> Result<Self> {
        let lock = IndexLock::take(own.join("index.lock")).await?;
        let scratch = Scratch::new(own)?;
        let copy = scratch.0.join("index");
        match File::open(own.join("index")) {
            Ok(index) => copy_index(index, &copy)?,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(Self {
            copy,
            scratch,
            _lock: lock,
        })
    }

    fn publish(self, own: &Path) -> Result<()> {
        Ok(fs::rename(&self.copy, own.join("index"))?)
    }
}

async fn rewrite_index<'a>(
    git: &Git,
    own: &Path,
    index: &Path,
    what: &'static str,
    commands: impl IntoIterator<Item = (Vec<&'a str>, Input)>,
) -> Result<()> {
    if index != own.join("index") {
        return change_index(git, index, what, commands).await;
    }
    let draft = Draft::of(own).await?;
    change_index(git, &draft.copy, what, commands).await?;
    draft.publish(own)
}

/// Git can't check racy stat entries when it runs outside the worktree.
/// A metadata-only edit must keep their old timestamp until Git can check
/// them in the worktree. Publish the live index only after restoring the time.
async fn change_index<'a>(
    git: &Git,
    index: &Path,
    what: &'static str,
    commands: impl IntoIterator<Item = (Vec<&'a str>, Input)>,
) -> Result<()> {
    let modified = match index.metadata() {
        Ok(data) => Some(data.modified()?),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    for (args, input) in commands {
        ask_index(git, index, what, &args, input).await?;
    }
    if let Some(modified) = modified {
        let file = File::open(index)?;
        if file.metadata()?.modified()? > modified {
            file.set_modified(modified)?;
        }
    }
    Ok(())
}

async fn ask_index(
    git: &Git,
    index: &Path,
    what: &'static str,
    args: &[&str],
    input: Input,
) -> Result<Vec<u8>> {
    let mut command = git.command(args)?;
    command.env("GIT_INDEX_FILE", index);
    let answer = git::run(command, input).await?;
    if !answer.status.success() {
        return Err(problem(what, &answer.errors));
    }
    Ok(answer.output)
}

const UPDATE: &str = "update the index";

pub async fn reset_index(own: &Path, commit: &str) -> Result<()> {
    rewrite_index(
        &Git::new(own),
        own,
        &own.join("index"),
        UPDATE,
        [(vec!["read-tree", "-i", "--reset", commit], Input::Nothing)],
    )
    .await
}

/// The index as it was before the branch got a commit, after a line with the commit. It
/// is there until the index knows the commit too.
const INDEX_BEFORE: &str = "essorun-index-before";

/// Call this before the branch gets the commit.
pub fn remember_index(own: &Path, commit: &str) -> Result<()> {
    let mut before = File::create(own.join(INDEX_BEFORE))?;
    writeln!(before, "{commit}")?;
    match File::open(own.join("index")) {
        Ok(mut index) => io::copy(&mut index, &mut before).map(drop)?,
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub fn forget_index(own: &Path) -> Result<()> {
    Ok(fs::remove_file(own.join(INDEX_BEFORE))?)
}

/// Lets the index know this commit, after an end that came too early. Only entries that
/// are still as they were before the commit change. All others are from somebody who
/// worked there since then. They stay, and nothing takes their place.
pub async fn complete_index(own: &Path, commit: &str) -> Result<()> {
    let before = match fs::read(own.join(INDEX_BEFORE)) {
        Ok(before) => before,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let Some(before) = before.strip_prefix(format!("{commit}\n").as_bytes()) else {
        return Ok(());
    };
    let draft = Draft::of(own).await?;
    let old = draft.scratch.0.join("before");
    if !before.is_empty() {
        fs::write(&old, before)?;
    }
    let git = Git::local(own);
    let before = index_differences(&git, &old, commit).await?;
    let mut ours = index_differences(&git, &draft.copy, commit).await?;
    // Git does not say which versions a conflict (U) has.
    ours.retain(|path, entry| !entry.ends_with(b"U") && before.get(path) == Some(entry));

    let list = ["ls-files", "-v", "-z"];
    let list = ask_index(&git, &draft.copy, UPDATE, &list, Input::Nothing).await?;
    let marks: HashMap<_, _> = parts(&list).map(|entry| (&entry[2..], entry[0])).collect();
    let is_theirs = |path: &[u8]| marks.contains_key(path) && !ours.contains_key(path);
    let theirs = marks.keys().filter(|path| is_theirs(path));
    let above_theirs: HashSet<_> = theirs.flat_map(|path| parents(path)).collect();

    let (mut entries, mut skip, mut unchanged) = (Vec::new(), Vec::new(), Vec::new());
    for (path, entry) in &ours {
        // ":<mode> <mode> <number> <number> <kind>", and the commit is always first.
        let mut words = entry[1..].split(|byte| *byte == b' ');
        let mode = words.next().unwrap_or_default();
        let number = words.nth(1).unwrap_or_default();
        let is_gone = mode == b"000000";
        // Somebody made a folder out of a file, or a file out of a folder.
        if !is_gone && (above_theirs.contains(&**path) || parents(path).any(is_theirs)) {
            continue;
        }
        entries.extend([mode, b" ", number, b"\t", path, b"\0"].concat());
        if is_gone {
            continue;
        }
        // The new entry does not have the marks of the old one. Nobody looks at submodules.
        let mark = marks.get(&**path).copied().unwrap_or(b'H');
        if mode == b"160000" || mark.eq_ignore_ascii_case(&b'S') {
            skip.extend([path, &b"\0"[..]].concat());
        }
        if mark.is_ascii_lowercase() {
            unchanged.extend([path, &b"\0"[..]].concat());
        }
    }
    let args = vec!["update-index", "-z", "--index-info"];
    let mut commands = vec![(args, Input::Text(entries))];
    for (mark, paths) in [("--skip-worktree", skip), ("--assume-unchanged", unchanged)] {
        if !paths.is_empty() {
            let args = vec!["update-index", "-z", mark, "--stdin"];
            commands.push((args, Input::Text(paths)));
        }
    }
    change_index(&git, &draft.copy, UPDATE, commands).await?;
    draft.publish(own)?;
    forget_index(own)
}

/// What is not the same in an index and in a commit, by path. A file that is only
/// announced (`git add -N`) is not in the index.
async fn index_differences(
    git: &Git,
    index: &Path,
    commit: &str,
) -> Result<HashMap<Vec<u8>, Vec<u8>>> {
    let args = [
        "diff-index",
        "--cached",
        "--raw",
        "--no-renames",
        "--no-abbrev",
        "--ita-invisible-in-index",
        "--ignore-submodules=none",
        "-z",
        commit,
        "--",
    ];
    let list = ask_index(git, index, UPDATE, &args, Input::Nothing).await?;
    let mut list = parts(&list);
    let mut all = HashMap::new();
    while let (Some(entry), Some(path)) = (list.next(), list.next()) {
        all.insert(path.to_vec(), entry.to_vec());
    }
    Ok(all)
}

/// Git in the fence, for one workspace.
struct Fenced<'a> {
    fence: Fence,
    own: &'a Path,
    scratch: Scratch,
    count_only: bool,
}

impl<'a> Fenced<'a> {
    fn new(project: &Project, folder: &Path, own: &'a Path, from: &Path) -> Result<Self> {
        let scratch = Scratch::new(own)?;
        let fence = Fence {
            workspace: folder.to_owned(),
            temp: scratch.inside(),
            cache: None,
            hidden: project.hidden.clone(),
            internet: false,
            own_sockets: false,
            longest: git::LONGEST,
        };
        fs::write(
            scratch.inside().join("objects/info/alternates"),
            alternate(from),
        )?;
        Ok(Self {
            fence,
            own,
            scratch,
            count_only: false,
        })
    }

    async fn for_count(
        project: &Project,
        folder: &Path,
        own: &'a Path,
        head: &str,
        reuse_index: bool,
    ) -> Result<Self> {
        let mut git = Self::new(project, folder, own, &project.git_folder.join("objects"))?;
        git.count_only = true;
        // A separate Git directory keeps every configured filter out. Git
        // still reads the workspace's ignore and attribute files in the fence.
        fs::create_dir_all(git.file("refs"))?;
        fs::write(git.file("HEAD"), format!("{head}\n"))?;
        fs::write(git.file("config"), count_config(own, head).await?)?;
        for name in ["info/exclude", "info/attributes"] {
            let source = project.git_folder.join(name);
            if source.metadata().is_ok_and(|data| data.is_file()) {
                fs::create_dir_all(git.file("info"))?;
                fs::copy(source, git.file(name))?;
            }
        }
        let index = own.join("index");
        if reuse_index
            && index.symlink_metadata().is_ok_and(|data| data.is_file())
            && let Ok(index) = File::open(index)
        {
            copy_index(index, &git.file("index"))?;
        }
        Ok(git)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.scratch.inside().join(name)
    }

    /// Runs a script in which `"$0"` is Git, and `$ASKED` is the folder with our
    /// questions. Returns its normal output.
    async fn run(
        &self,
        what: &'static str,
        script: &str,
        args: &[&str],
        may_write: bool,
    ) -> Result<File> {
        // Git LFS writes large files there, and not into the project.
        let large = self.file(LARGE);
        let own = self.scratch.inside();
        let git_dir = if self.count_only { &own } else { self.own };
        let mut env = git::environment(git_dir, &[("lfs.storage", large.as_os_str())]);
        let mut set = |name: &str, value: OsString| env.push((name.into(), value));
        if self.count_only {
            set("GIT_CONFIG_GLOBAL", "/dev/null".into());
            set("GIT_CONFIG_SYSTEM", "/dev/null".into());
            set("GIT_NO_LAZY_FETCH", "1".into());
            set("GIT_ALLOW_PROTOCOL", "".into());
        }
        set("ASKED", self.scratch.0.clone().into());
        set("GIT_WORK_TREE", self.fence.workspace.clone().into());
        set("GIT_INDEX_FILE", self.file("index").into());
        set("GIT_OBJECT_DIRECTORY", self.file("objects").into());
        // Git LFS would load large files from a server, and there is no internet
        // here. The small files that stand for them are left as they are.
        set("GIT_LFS_SKIP_SMUDGE", "1".into());
        if let Some(folder) = std::env::var_os("XDG_CONFIG_HOME") {
            set("XDG_CONFIG_HOME", folder);
        }
        let mut all: Vec<OsString> = vec!["-c".into(), script.into(), git::path()?.into()];
        all.extend(args.iter().map(OsString::from));
        // Outside of the folder that the fence may change.
        let path = self.scratch.0.join("output");
        let output = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)?;
        let inside = Inside {
            program: "/bin/sh".into(),
            args: all,
            env,
            may_write,
            output: Some(path),
            background: self.count_only,
        };
        let outcome = self.run_inside(&inside, &output).await?;
        match outcome.ended {
            Ended::Well => {
                let mut output = output;
                output.rewind()?;
                Ok(output)
            }
            Ended::Badly { .. } => Err(match failed_filter(&outcome.output) {
                Some(reason) => Error::Git { what, reason },
                None => problem(what, outcome.output.as_bytes()),
            }),
            Ended::TooLate => Err(problem(what, b"it took too long")),
        }
    }

    async fn run_inside(&self, inside: &Inside, _output: &File) -> Result<crate::fence::Outcome> {
        #[cfg(debug_assertions)]
        if crate::testing::PLAIN_GIT
            .try_with(|plain| *plain)
            .unwrap_or(false)
        {
            let mut command = git::clean_command(&inside.program);
            command
                .args(&inside.args)
                .envs(inside.env.iter().cloned())
                .current_dir(&self.fence.workspace);
            if inside.background {
                git::background(&mut command);
            }
            let result = git::run(command, Input::Nothing).await?;
            _output.try_clone()?.write_all(&result.output)?;
            return Ok(crate::fence::Outcome {
                ended: if result.status.success() {
                    Ended::Well
                } else {
                    Ended::Badly {
                        code: result.status.code(),
                    }
                },
                output: String::from_utf8_lossy(&result.errors).into_owned(),
            });
        }
        self.fence.run_inside(inside).await
    }

    /// Keeps the index of the fence for this workspace. It saves Git from reading
    /// every file again. It has to be right, so it is checked.
    async fn adopt_index(&self, what: &'static str, commit: &str) -> Result<()> {
        let index = self.scratch.0.join("index");
        fs::rename(self.file("index"), &index)?;
        if !index.symlink_metadata()?.is_file() {
            return Err(problem(what, b"its index is not a file"));
        }
        // Compare the index with the commit, including gitlinks. This does not read the worktree.
        let args = [
            "diff-index",
            "--cached",
            "--ignore-submodules=none",
            "--quiet",
            commit,
        ];
        let mut check = Git::new(self.own).command(&args)?;
        check.env("GIT_INDEX_FILE", &index);
        let answer = git::run(check, Input::Nothing).await?;
        if !answer.status.success() {
            return Err(problem(what, &answer.errors));
        }
        mark_submodules(self.own, &index, commit, true).await?;
        Ok(fs::rename(index, self.own.join("index"))?)
    }

    async fn read(&self, what: &'static str, script: &str, args: &[&str]) -> Result<Vec<u8>> {
        let mut text = Vec::new();
        let mut output = self.run(what, script, args, false).await?;
        output.read_to_end(&mut text)?;
        Ok(text)
    }
}

async fn count_config(own: &Path, head: &str) -> Result<Vec<u8>> {
    const KEYS: &str = concat!(
        r"^core\.(attributesfile|autocrlf|checkstat|eol|excludesfile|filemode|",
        r"ignorecase|precomposeunicode|symlinks|trustctime)$",
    );
    let args = ["config", "--null", "--includes", "--get-regexp", KEYS];
    let settings = Git::local(own).ask(&args).await?.unwrap_or_default();
    let mut config = Vec::new();
    if head.len() == 64 {
        config
            .extend(b"[core]\nrepositoryformatversion = 1\n[extensions]\nobjectFormat = sha256\n");
    }
    config.extend(b"[core]\n");
    // Keep Git's order and the difference between a bare key and an empty value.
    // Git itself reads the booleans, paths and other values in the scratch repo.
    for setting in parts(&settings) {
        let mut fields = setting.splitn(2, |byte| *byte == b'\n');
        let name = fields.next().unwrap();
        config.extend(&name[b"core.".len()..]);
        if let Some(value) = fields.next() {
            config.extend(b" = \"");
            for byte in value {
                match *byte {
                    b'"' | b'\\' => config.extend([b'\\', *byte]),
                    b'\n' => config.extend(b"\\n"),
                    _ => config.push(*byte),
                }
            }
            config.push(b'"');
        }
        config.push(b'\n');
    }
    Ok(config)
}

fn alternate(from: &Path) -> Vec<u8> {
    let mut store = b"\"".to_vec();
    for byte in from.as_os_str().as_encoded_bytes() {
        match byte {
            b'"' | b'\\' => store.extend([b'\\', *byte]),
            b'\n' => store.extend(b"\\n"),
            _ => store.push(*byte),
        }
    }
    store.extend(b"\"\n");
    store
}

/// Filters are programs from the Git settings of the user. Their own words are
/// often of no help, because they do not know about the fence.
fn failed_filter(errors: &str) -> Option<String> {
    // "clean filter 'name' failed", or "smudge filter name failed".
    let name = ["clean filter ", "smudge filter "]
        .iter()
        .find_map(|start| {
            let rest = &errors[errors.find(start)? + start.len()..];
            Some(rest[..rest.find(" failed")?].trim_matches('\''))
        })?;
    let missing = ["not found", "is not a git command", "No such file"];
    let advice = if name == "lfs" && missing.iter().any(|words| errors.contains(words)) {
        "Git LFS is missing on this machine. Install it and try again"
    } else {
        "In the sandbox it has no internet and cannot change the project. Repair the filter or \
         take it out of your Git settings, and try again"
    };
    Some(format!(
        "the filter \"{name}\" of your Git settings failed. {advice}. Files that are in the \
         workspace stay there. Git says: {}",
        readable(errors)
    ))
}

/// Writes the files of a commit into a new workspace.
pub async fn check_out(project: &Project, folder: &Path, own: &Path, commit: &str) -> Result<()> {
    if is_sparse(own).await? && !project.submodules(commit).await?.is_empty() {
        // The marks of the submodules hold only when all files are there.
        let set = ["config", "--worktree", "core.sparseCheckout", "false"];
        if Git::new(own).ask(&set).await?.is_none() {
            return Err(problem(
                "keep the submodules closed",
                b"core.sparseCheckout is on for the whole project. Run git config \
                  extensions.worktreeConfig true in the project and try again",
            ));
        }
    }
    let git = Fenced::new(project, folder, own, &project.git_folder.join("objects"))?;
    let what = "write the files of the workspace";
    git.run(what, r#""$0" read-tree --reset -u "$1""#, &[commit], true)
        .await?;
    git.adopt_index(what, commit).await
}

/// With `skip`, Git looks at no submodule any more, and without it at all of them.
/// Reads and changes only the index, which has to be trusted. `start` is the first
/// commit of the workspace. Says if there is a submodule.
pub async fn mark_submodules(own: &Path, index: &Path, start: &str, skip: bool) -> Result<bool> {
    let git = Git::local(own);
    let what = "protect the submodules";
    let list = ["ls-files", "-t", "--stage", "-z"];
    let entries = ask_index(&git, index, what, &list, Input::Nothing).await?;
    let (mut found, mut to_skip, mut to_see) = (false, Vec::new(), Vec::new());
    let mut others = Vec::new();
    for entry in parts(&entries) {
        let is_skipped = entry.starts_with(b"S ");
        match entry.get(2..).and_then(git::gitlink_path) {
            Some(path) => {
                found = true;
                match (is_skipped, skip) {
                    (false, true) => to_skip.push(path),
                    (true, false) => to_see.push(path),
                    _ => {}
                }
            }
            None if is_skipped => others.extend(entry.splitn(2, |byte| *byte == b'\t').nth(1)),
            None => {}
        }
    }
    // When a later commit has a file in place of a submodule, Git keeps the mark for
    // the file. Then nobody would see what an agent changes in it. All other marks
    // on files are from the user.
    if !others.is_empty() {
        let tree = ["ls-tree", "-r", "-z", "--full-tree", start];
        let tree = git.run(what, &tree).await?;
        let submodules: HashSet<_> = parts(&tree).filter_map(git::gitlink_path).collect();
        to_see.extend(others.into_iter().filter(|path| submodules.contains(path)));
    }
    let mut commands = Vec::new();
    for (mark, paths) in [("--skip-worktree", to_skip), ("--no-skip-worktree", to_see)] {
        if !paths.is_empty() {
            let mut list = paths.join(&0);
            list.push(0);
            let args = vec!["update-index", mark, "-z", "--stdin"];
            commands.push((args, Input::Text(list)));
        }
    }
    if !commands.is_empty() {
        rewrite_index(&git, own, index, what, commands).await?;
    }
    Ok(found)
}

/// If Git leaves files out of this workspace, by the rules of the user. It then takes
/// the marks away from every submodule that is there.
pub async fn is_sparse(own: &Path) -> Result<bool> {
    let args = ["config", "--type=bool", "--get", "core.sparseCheckout"];
    let answer = Git::local(own).ask(&args).await?;
    Ok(answer.is_some_and(|answer| line(&answer) == "true"))
}

/// Git hosts such as GitHub refuse larger files.
const LARGEST: u64 = 100 * 1024 * 1024;

/// What is different in a workspace, from a look at names, sizes and times. No
/// content was read.
pub struct Look<'a> {
    git: Fenced<'a>,
    store: Git,
    parent: String,
    /// The lines of `git ls-tree` for the commit before, by path.
    before: HashMap<Vec<u8>, Vec<u8>>,
    /// Files that Git does not know.
    new: Vec<Vec<u8>>,
    /// Files that became something else, such as a link.
    replaced: Vec<Vec<u8>>,
    /// Tracked paths that are gone or became directories.
    removed: Vec<Vec<u8>>,
    /// Files with another time or size. The content can still be the same.
    touched: Vec<Vec<u8>>,
    /// Git projects inside of the workspace that nobody registered. Git would
    /// save only their number, and not their files. So they are left out. The same
    /// is true for everything at the place of a submodule.
    nested: Vec<Vec<u8>>,
    /// All large files in these lists, and those that are in the commit before.
    large: Large,
}

const READ: &str = "read the workspace";

/// Read files through the same fence as Look. All writes go into the scratch
/// index. Refresh compares content when timestamps differ and writes no blobs.
pub async fn changed_files(
    project: &Project,
    folder: &Path,
    own: &Path,
    start: &str,
    head: &str,
) -> Result<u32> {
    let git = Fenced::for_count(project, folder, own, head, true).await?;
    // The copied index is only a shortcut for the files whose stat data
    // already matches HEAD. A split index, for example, needs a fresh copy.
    let script = r#"{ "$0" read-tree -i --reset "$2" ||
            { /bin/rm -f -- "$GIT_INDEX_FILE" && "$0" read-tree -i --reset "$2"; }; } &&
        "$0" ls-files -v --stage -z &&
        printf '\0' &&
        "$0" diff-tree -r --no-commit-id --name-only --no-renames --ignore-submodules=all -z "$1" "$2""#;
    let output = git.read(READ, script, &[start, head]).await?;
    let mut rows = output.split(|byte| *byte == 0);
    let (mut skip, mut show, mut check) = (Vec::new(), Vec::new(), Vec::new());
    for row in rows.by_ref().take_while(|row| !row.is_empty()) {
        let Some(path) = row.splitn(2, |byte| *byte == b'\t').nth(1) else {
            continue;
        };
        let tag = row[0];
        if git::gitlink_path(&row[2..]).is_some() {
            skip.extend([path, b"\0"].concat());
            continue;
        }
        if tag.eq_ignore_ascii_case(&b'S') {
            show.extend([path, b"\0"].concat());
        }
        if tag.is_ascii_lowercase() {
            check.extend([path, b"\0"].concat());
        }
    }
    let mut names: HashSet<_> = rows
        .filter(|row| !row.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    for (name, paths) in [("skip", skip), ("show", show), ("check", check)] {
        git.scratch.ask(name, paths)?;
    }
    let script = r#"{ [ ! -s "$ASKED/skip" ] || "$0" update-index --skip-worktree -z --stdin < "$ASKED/skip"; } &&
        { [ ! -s "$ASKED/show" ] || "$0" update-index --no-skip-worktree -z --stdin < "$ASKED/show"; } &&
        { [ ! -s "$ASKED/check" ] || "$0" update-index --no-assume-unchanged -z --stdin < "$ASKED/check"; } &&
        "$0" update-index -q --refresh --ignore-submodules &&
        "$0" diff-files --name-only --no-renames --ignore-submodules=all -z &&
        "$0" ls-files -o --exclude-standard -z"#;
    let output = git.read(READ, script, &[]).await?;
    names.extend(
        parts(&output)
            .filter(|path| !path.ends_with(b"/"))
            .map(<[u8]>::to_vec),
    );
    Ok(u32::try_from(names.len()).unwrap_or(u32::MAX))
}

/// Reads the worktree against a fresh index for the saved commit.
pub async fn commit_file_differences(
    project: &Project,
    folder: &Path,
    own: &Path,
    commit: &str,
) -> Result<BTreeMap<PathBuf, &'static str>> {
    let git = Fenced::for_count(project, folder, own, commit, false).await?;
    let script = r#""$0" read-tree -i --reset "$1" &&
        "$0" update-index -q --refresh --ignore-submodules &&
        "$0" diff-files --name-status --no-renames --ignore-submodules=none -z &&
        printf '\0' &&
        "$0" ls-files -o --exclude-standard -z"#;
    let output = git.read(READ, script, &[commit]).await?;
    let mut rows = output.split(|byte| *byte == 0);
    let mut files = BTreeMap::new();
    let bad_format = || problem(READ, b"Git returned an incomplete list of changed files");
    loop {
        let status = rows.next().ok_or_else(bad_format)?;
        if status.is_empty() {
            break;
        }
        let path = rows
            .next()
            .filter(|path| !path.is_empty())
            .ok_or_else(bad_format)?;
        let kind = if status == b"D" { "deleted" } else { "changed" };
        files.insert(PathBuf::from(OsStr::from_bytes(path)), kind);
    }
    for path in rows.filter(|path| !path.is_empty()) {
        let (path, status) = match path.strip_suffix(b"/") {
            Some(path) => (path, "Git project"),
            None => (path, "new"),
        };
        files.insert(PathBuf::from(OsStr::from_bytes(path)), status);
    }
    Ok(files)
}

/// What is still in the workspace, but not in the commit of a run.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Changes from the setup or the check.
    pub by_commands: Vec<PathBuf>,
    /// Git projects that somebody made there, and what is at the place of a submodule.
    pub nested: Vec<PathBuf>,
}

pub async fn look<'a>(
    project: &Project,
    folder: &Path,
    own: &'a Path,
    start: &str,
    parent: &str,
) -> Result<Look<'a>> {
    let store = Git::new(&project.git_folder);
    look_with(project, folder, own, start, parent, store).await
}

pub async fn look_with<'a>(
    project: &Project,
    folder: &Path,
    own: &'a Path,
    start: &str,
    parent: &str,
    store: Git,
) -> Result<Look<'a>> {
    let before = entries(&store, parent).await?;
    let submodules: Vec<_> = before
        .values()
        .filter_map(|line| git::gitlink_path(line))
        .collect();
    let above_submodules: HashSet<_> = submodules.iter().flat_map(|path| parents(path)).collect();
    let git = Fenced::new(project, folder, own, store.objects())?;
    match File::open(own.join("index")) {
        Ok(index) => {
            copy_index(index, &git.file("index"))?;
            // Nothing ran in the fence yet. We look at submodules ourselves.
            mark_submodules(own, &git.file("index"), start, false).await?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // The old index only saves time. The commit before counts. An empty part
    // stands between the two answers.
    let script = r#""$0" read-tree -i --reset "$1" &&
        "$0" diff-files --name-status --no-renames --ignore-submodules=all -z && printf '\0' &&
        "$0" ls-files -o -z --exclude-standard"#;
    let answer = git.read(READ, script, &[parent]).await?;
    let mut answer = answer.split(|byte| *byte == 0);

    let copied = Copied::of(own, folder)?;
    let committed = load_large(own, parent);
    let mut large = Large::new();
    let (mut replaced, mut touched, mut removed) = (Vec::new(), Vec::new(), Vec::new());
    let mut protected: HashSet<_> = submodules.iter().map(|path| path.to_vec()).collect();
    while let Some(kind) = answer.next().filter(|kind| !kind.is_empty()) {
        let path = answer.next().unwrap_or_default().to_vec();
        match kind {
            _ if protected.contains(&path) => {}
            _ if copied.has(&path) => {
                protected.insert(path);
            }
            b"D" => removed.push(path),
            b"M" | b"T" => match stamp(folder, &path) {
                Some(stamp) => {
                    if committed.get(&path) != Some(&stamp) {
                        touched.push(path.clone());
                    }
                    large.insert(path, stamp);
                }
                None if kind == b"M" => touched.push(path),
                None => replaced.push(path),
            },
            _ => replaced.push(path),
        }
    }
    let (mut new, mut nested) = (Vec::new(), Vec::new());
    for path in answer.filter(|path| !path.is_empty()) {
        // A folder in this list is a Git project of its own.
        if let Some(path) = path.strip_suffix(b"/") {
            nested.push(path.to_vec());
            protected.insert(path.to_vec());
        } else if !copied.has(path) && !is_left_behind(folder, path) {
            new.push(path.to_vec());
        }
    }
    let protected =
        |path: &[u8]| protected.contains(path) || parents(path).any(|p| protected.contains(p));
    new.retain(|path| !protected(path));
    // Adding a file above a submodule would replace the directory and remove its gitlink.
    nested.extend(new.extract_if(.., |path| above_submodules.contains(path.as_slice())));
    let filled = submodules
        .iter()
        .filter(|path| is_filled(folder, path, &copied));
    nested.extend(filled.map(|path| path.to_vec()));
    removed.retain(|path| !protected(path));
    Ok(Look {
        git,
        store,
        parent: parent.to_owned(),
        before,
        new,
        replaced,
        removed,
        touched,
        nested,
        large,
    })
}

/// If something is at the place of a submodule, which is an empty folder at the start.
/// Git never says so. What the user let us copy there does not count.
fn is_filled(folder: &Path, submodule: &[u8], copied: &Copied) -> bool {
    let kind = |path: &[u8]| folder.join(OsStr::from_bytes(path)).symlink_metadata();
    // Git lists what stands in the way of a folder above. It could be a link.
    if parents(submodule).any(|path| !kind(path).is_ok_and(|data| data.is_dir())) {
        return false;
    }
    let mut waiting = vec![submodule.to_vec()];
    while let Some(path) = waiting.pop() {
        match kind(&path) {
            Ok(data) if data.is_dir() => {
                let Ok(entries) = fs::read_dir(folder.join(OsStr::from_bytes(&path))) else {
                    return true;
                };
                for entry in entries {
                    let Ok(entry) = entry else { return true };
                    waiting.push([&path, entry.file_name().as_bytes()].join(&b'/'));
                }
            }
            Ok(_) if copied.has(&path) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return true,
        }
    }
    false
}

fn parents(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.iter()
        .enumerate()
        .filter(|&(_, byte)| *byte == b'/')
        .map(|(at, _)| &path[..at])
}

async fn entries(git: &Git, tree: &str) -> Result<HashMap<Vec<u8>, Vec<u8>>> {
    let list = git
        .run(READ, &["ls-tree", "-r", "-z", "--full-tree", tree])
        .await?;
    Ok(parts(&list)
        .filter_map(|line| {
            let tab = line.iter().position(|byte| *byte == b'\t')?;
            Some((line[tab + 1..].to_vec(), line.to_vec()))
        })
        .collect())
}

impl<'a> Look<'a> {
    pub fn parent(&self) -> &str {
        &self.parent
    }

    pub async fn ignored(&self) -> Result<Ignored> {
        let script = r#""$0" ls-files -o -i --exclude-standard -z"#;
        let names = self.git.read(READ, script, &[]).await?;
        if names.is_empty() {
            return Ok(Ignored::new());
        }
        let folder = self.git.fence.workspace.clone();
        let mark = self.git.scratch.0.join("tick");
        crate::blocking(move || {
            let ignored = parts(&names)
                .filter_map(|path| Some((path.to_vec(), ignored_stamp(&folder, path)?)))
                .collect();
            wait_for_tick(&mark, &ignored)?;
            Ok(ignored)
        })
        .await
    }

    pub async fn command_ignored(
        &self,
        known: &Ignored,
        at_end: &Ignored,
        before: &Picture,
    ) -> Result<Ignored> {
        let mut ignored = self.ignored().await?;
        // An unchanged file from the previous round keeps its author.
        ignored.retain(|path, stamp| {
            at_end.get(path) != Some(stamp) || known.get(path) == Some(stamp)
        });
        if known.is_empty() {
            return Ok(ignored);
        }
        let before = entries(&self.store, &before.tree).await?;
        for path in &self.new {
            if known
                .get(path)
                .is_some_and(|stamp| at_end.get(path).is_none_or(|at_end| at_end == stamp))
                && !before.contains_key(path)
                && let Some(stamp) = ignored_stamp(&self.git.fence.workspace, path)
            {
                ignored.insert(path.clone(), stamp);
            }
        }
        let mark = self.git.scratch.0.join("tick");
        crate::blocking(move || {
            wait_for_tick(&mark, &ignored)?;
            Ok(ignored)
        })
        .await
    }

    async fn omit_ignored(&mut self, known: &Ignored, before: &Picture) -> Result<Vec<Vec<u8>>> {
        if known.is_empty() {
            return Ok(Vec::new());
        }
        let mut omitted: HashSet<_> = self
            .new
            .iter()
            .filter(|path| {
                known.get(*path).is_some_and(|old| {
                    ignored_stamp(&self.git.fence.workspace, path).as_ref() == Some(old)
                })
            })
            .cloned()
            .collect();
        if omitted.is_empty() {
            return Ok(Vec::new());
        }
        let before = entries(&self.store, &before.tree).await?;
        omitted.retain(|path| !before.contains_key(path));
        self.new.retain(|path| !omitted.contains(path));
        Ok(omitted.into_iter().collect())
    }

    /// How many files would be lost with the workspace. Reads only files that
    /// were touched and are not large.
    pub async fn count(self) -> Result<u32> {
        let sure = [&self.new, &self.replaced, &self.removed, &self.nested].map(Vec::len);
        let (large, small): (Vec<_>, Vec<_>) = self
            .touched
            .iter()
            .partition(|path| self.large.contains_key(*path));
        let mut all = sure.into_iter().sum::<usize>() + large.len();
        if !small.is_empty() {
            let mut paths = Vec::new();
            for path in small {
                paths.extend(b":(top,literal)");
                paths.extend(path);
                paths.push(0);
            }
            all += parts(&self.add(paths).await?).count();
        }
        Ok(u32::try_from(all).unwrap_or(u32::MAX))
    }

    /// Adds paths to the index that is thrown away. Returns what is different
    /// from the commit before.
    async fn add(&self, paths: Vec<u8>) -> Result<Vec<u8>> {
        self.git.scratch.ask("paths", paths)?;
        let script = r#""$0" add -A --pathspec-from-file="$ASKED/paths" --pathspec-file-nul &&
            "$0" diff-index --cached --name-only --no-renames --ignore-submodules=all -z "$1""#;
        self.git.read(READ, script, &[&self.parent]).await
    }

    async fn filtered(&self, path: &[u8]) -> Result<bool> {
        self.git.scratch.ask("large", [path, b"\0"].concat())?;
        let script = r#""$0" check-attr -z --stdin filter < "$ASKED/large""#;
        let answer = self.git.read(READ, script, &[]).await?;
        Ok(parts(&answer)
            .last()
            .is_some_and(|filter| !matches!(filter, b"unspecified" | b"unset" | b"set")))
    }

    async fn already_large(&self, path: &[u8]) -> Result<bool> {
        let Some(entry) = self.before.get(path) else {
            return Ok(false);
        };
        let number = entry.split(|byte| matches!(byte, b' ' | b'\t')).nth(2);
        let number = String::from_utf8_lossy(number.unwrap_or_default());
        let size = self.store.ask(&["cat-file", "-s", &number]).await?;
        Ok(size
            .and_then(|size| line_number(&size))
            .is_some_and(|size| size > LARGEST))
    }

    pub async fn stage(self) -> Result<Staged<'a>> {
        self.stage_with(None, false, false).await
    }

    pub async fn picture(
        mut self,
        project: &Project,
        previous: &Picture,
        from_command: bool,
        command_ignored: &Ignored,
        ignore_errors: bool,
    ) -> Result<Picture> {
        self.omit_ignored(command_ignored, previous).await?;
        let staged = self
            .stage_with(Some(previous), from_command, ignore_errors)
            .await?;
        staged.keep(project).await?;
        Ok(Picture {
            tree: staged.tree,
            large: staged.large,
        })
    }

    pub async fn left_out(
        mut self,
        previous: &Picture,
        work: &str,
        committed: &str,
        command_ignored: &Ignored,
    ) -> Result<LeftOut> {
        let mut left_out = self.only_nested();
        let omitted = self.omit_ignored(command_ignored, previous).await?;
        let staged = self.stage_with(Some(previous), true, false).await?;
        let script = r#"
            diff() { "$0" diff-tree -r --no-commit-id --name-only --no-renames --ignore-submodules=all -z "$1" "$2"; }
            diff "$1" "$2" && printf '\0' && diff "$1" "$3"
        "#;
        let names = staged
            .git
            .read(READ, script, &[&staged.tree, work, committed])
            .await?;
        let mut names = names.split(|byte| *byte == 0);
        let work: HashSet<_> = names.by_ref().take_while(|path| !path.is_empty()).collect();
        let opaque = staged
            .large
            .iter()
            .filter(|(_, stamp)| stamp.starts_with('!'));
        left_out.by_commands = names
            .filter(|path| work.contains(path))
            .chain(opaque.map(|(path, _)| path.as_slice()))
            .chain(omitted.iter().map(Vec::as_slice))
            .map(|path| PathBuf::from(OsStr::from_bytes(path)))
            .collect();
        left_out.by_commands.sort_unstable();
        left_out.by_commands.dedup();
        Ok(left_out)
    }

    pub fn only_nested(&self) -> LeftOut {
        let nested = self.nested.iter();
        let mut nested: Vec<_> = nested
            .map(|path| PathBuf::from(OsStr::from_bytes(path)))
            .collect();
        nested.sort_unstable();
        LeftOut {
            by_commands: Vec::new(),
            nested,
        }
    }

    async fn stage_with(
        mut self,
        previous: Option<&Picture>,
        from_command: bool,
        ignore_errors: bool,
    ) -> Result<Staged<'a>> {
        let mut reset = Vec::new();
        let mut cached = None;
        let mut skip = HashSet::new();
        self.large.extend(self.new.iter().filter_map(|path| {
            let stamp = stamp(&self.git.fence.workspace, path)?;
            Some((path.clone(), stamp))
        }));
        for path in self.new.iter().chain(&self.touched) {
            let Some(stamp) = self.large.get(path) else {
                continue;
            };
            if let Some(previous) = previous
                && let Some(old) = previous.large.get(path)
                && old.strip_prefix('!').unwrap_or(old) == stamp
            {
                if cached.is_none() {
                    cached = Some(entries(&self.store, &previous.tree).await?);
                }
                let entry = cached.as_ref().and_then(|files| files.get(path));
                reset_entry(&mut reset, path, entry, self.parent.len());
                skip.insert(path);
                self.large.insert(path.clone(), old.clone());
            } else if self.filtered(path).await? {
                // The filter keeps the content out of Git.
            } else if from_command {
                reset_entry(&mut reset, path, None, self.parent.len());
                skip.insert(path);
                self.large.insert(path.clone(), format!("!{stamp}"));
            } else if !self.already_large(path).await? {
                return Err(Error::TooLarge(PathBuf::from(OsStr::from_bytes(path))));
            }
        }

        // Git already gave us the paths. Matching a pathspec for every file against
        // every other path would make a large workspace take much longer.
        let mut paths = Vec::new();
        let mut add: Vec<_> = self
            .new
            .iter()
            .chain(&self.touched)
            .chain(&self.replaced)
            .collect();
        add.sort_unstable();
        for path in add.into_iter().filter(|path| !skip.contains(path)) {
            if ignore_errors {
                paths.extend(b":(top,literal)");
            }
            paths.extend(path);
            paths.push(0);
        }
        let removed = self.removed.iter().map(|path| path.len() + 1).sum();
        let mut removals = Vec::with_capacity(removed);
        for path in &self.removed {
            removals.extend(path);
            removals.push(0);
        }
        self.git.scratch.ask("paths", paths)?;
        self.git.scratch.ask("remove", removals)?;
        self.git.scratch.ask("reset", reset)?;
        let script = r#"
            test ! -s "$ASKED/remove" ||
                "$0" update-index --force-remove -z --stdin < "$ASKED/remove" || exit
            if test -s "$ASKED/paths"; then
                if test "$2" = partial; then
                    "$0" add --ignore-errors --pathspec-from-file="$ASKED/paths" --pathspec-file-nul
                    status=$?
                    test "$status" = 0 || test "$status" = 1 || exit "$status"
                else
                    "$0" update-index --add --remove --replace -z --stdin < "$ASKED/paths" || exit
                fi
            fi
            test ! -s "$ASKED/reset" ||
                "$0" update-index --replace -z --index-info < "$ASKED/reset" || exit
            "$0" write-tree &&
            "$0" diff-index --cached --name-only --no-renames --ignore-submodules=all -z "$1""#;
        let mode = if ignore_errors { "partial" } else { "" };
        let output = self.git.read(READ, script, &[&self.parent, mode]).await?;
        let end = output.iter().position(|byte| *byte == b'\n');
        let (tree, changed) = output.split_at(end.map_or(output.len(), |end| end + 1));
        let tree = line(tree);
        let is_number = tree.bytes().all(|byte| byte.is_ascii_hexdigit());
        if tree.len() != self.parent.len() || !is_number {
            return Err(problem(READ, b"it gave an answer that makes no sense"));
        }
        Ok(Staged {
            parent: self.parent,
            tree,
            changed: parts(changed).next().is_some(),
            large: self.large,
            git: self.git,
            store: self.store,
        })
    }
}

fn reset_entry(reset: &mut Vec<u8>, path: &[u8], entry: Option<&Vec<u8>>, hash_len: usize) {
    match entry {
        Some(entry) => reset.extend_from_slice(entry),
        None => {
            reset.extend(format!("0 {}\t", "0".repeat(hash_len)).bytes());
            reset.extend_from_slice(path);
        }
    }
    reset.push(0);
}

/// A filter can be a script of the project, which an agent can change. It could
/// write an index of its own in the fence. The settings of Git LFS are the same
/// on every machine, and start nothing from the project.
async fn only_known_filters(git: &Git) -> Result<bool> {
    const KNOWN: &[&str] = &[
        "true",
        "git-lfs clean -- %f",
        "git-lfs smudge -- %f",
        "git-lfs smudge --skip -- %f",
        "git-lfs filter-process",
        "git-lfs filter-process --skip",
    ];
    let filters = ["config", "-z", "--get-regexp", r"^filter\."];
    let filters = git.ask(&filters).await?.unwrap_or_default();
    // The name, a line break, and the value.
    Ok(parts(&filters).all(|filter| {
        let filter = String::from_utf8_lossy(filter);
        let value = filter.split_once('\n').map(|(_, value)| value);
        filter.starts_with("filter.lfs.") && value.is_some_and(|value| KNOWN.contains(&value))
    }))
}

/// Large files that are in the last commit, each with a stamp. Reading them only
/// to see that nothing changed takes too long. The list is in the Git folder of
/// the project, which agents cannot change.
pub type Large = HashMap<Vec<u8>, String>;

pub type Ignored = HashMap<Vec<u8>, String>;

fn ignored_stamp(folder: &Path, path: &[u8]) -> Option<String> {
    let data = folder
        .join(OsStr::from_bytes(path))
        .symlink_metadata()
        .ok()?;
    (!data.is_dir()).then(|| {
        format!(
            "{}\t{} {} {} {} {}",
            tick(&data),
            data.ino(),
            data.mode(),
            data.len(),
            data.mtime(),
            data.mtime_nsec()
        )
    })
}

fn tick(data: &Metadata) -> String {
    format!("{} {} {}", data.dev(), data.ctime(), data.ctime_nsec())
}

/// Wait out a shared timestamp tick on the same file system.
fn wait_for_tick(path: &Path, ignored: &Ignored) -> Result<()> {
    let mut mark = File::create(path)?;
    let end = Instant::now() + Duration::from_secs(2);
    let times: HashSet<_> = ignored
        .values()
        .filter_map(|stamp| stamp.split_once('\t').map(|(time, _)| time))
        .collect();
    let mut time = tick(&mark.metadata()?);
    while times.contains(time.as_str()) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
        mark.write_all(b"\0")?;
        time = tick(&mark.metadata()?);
    }
    Ok(())
}

pub struct Picture {
    pub tree: String,
    /// '!' marks a file too large to put in the tree.
    pub large: Large,
}

const LARGE_LIST: &str = "essorun-large";

/// For a large file, something that changes whenever somebody writes it. The last
/// time in it cannot be set to an older one.
fn stamp(folder: &Path, path: &[u8]) -> Option<String> {
    let path = folder.join(OsStr::from_bytes(path));
    let data = path.symlink_metadata().ok()?;
    large_stamp(&data)
}

pub(super) fn large_stamp(data: &Metadata) -> Option<String> {
    let (size, number) = (data.len(), data.ino());
    let time = (data.ctime(), data.ctime_nsec());
    (data.is_file() && size > LARGEST).then(|| format!("{size} {number} {} {}", time.0, time.1))
}

fn save_large(own: &Path, commit: &str, files: &Large) -> Result<()> {
    let mut list = format!("{commit}\0").into_bytes();
    for (path, stamp) in files {
        list.extend(format!("{stamp}\0").bytes());
        list.extend(path);
        list.push(0);
    }
    Ok(fs::write(own.join(LARGE_LIST), list)?)
}

/// Empty when the branch is at another commit now.
fn load_large(own: &Path, commit: &str) -> Large {
    let list = fs::read(own.join(LARGE_LIST)).unwrap_or_default();
    let mut list = parts(&list);
    let mut files = Large::new();
    if list.next() == Some(commit.as_bytes()) {
        while let (Some(stamp), Some(path)) = (list.next(), list.next()) {
            files.insert(path.to_vec(), String::from_utf8_lossy(stamp).into_owned());
        }
    }
    files
}

fn line_number(text: &[u8]) -> Option<u64> {
    line(text).parse().ok()
}

/// The files that were copied from the user's folder. The same file can also
/// have a second name: a hard link, or on the Mac one with other capital letters
/// or another way to write an umlaut.
pub(super) struct Copied {
    folder: PathBuf,
    names: HashSet<Vec<u8>>,
    places: HashSet<(u64, u64)>,
}

impl Copied {
    pub(super) fn of(own: &Path, folder: &Path) -> Result<Self> {
        let names: HashSet<Vec<u8>> = copied(own)?.into_iter().collect();
        let places = names.iter().filter_map(|path| Self::place(folder, path));
        Ok(Self {
            places: places.collect(),
            folder: folder.to_owned(),
            names,
        })
    }

    fn place(folder: &Path, path: &[u8]) -> Option<(u64, u64)> {
        let path = folder.join(OsStr::from_bytes(path));
        let data = path.symlink_metadata().ok()?;
        (!data.is_dir()).then(|| (data.dev(), data.ino()))
    }

    pub(super) fn has(&self, path: &[u8]) -> bool {
        let is_same = |place| self.places.contains(&place);
        self.names.contains(path)
            || (!self.places.is_empty() && Self::place(&self.folder, path).is_some_and(is_same))
    }
}

/// Everything in a workspace that belongs into a commit.
pub struct Staged<'a> {
    git: Fenced<'a>,
    store: Git,
    parent: String,
    pub tree: String,
    /// Something is different from the commit before.
    pub changed: bool,
    large: Large,
}

fn is_left_behind(folder: &Path, path: &[u8]) -> bool {
    let Ok(path) = std::str::from_utf8(path) else {
        return false;
    };
    if path != ALSO_LEFT_BEHIND && !LEFT_BEHIND.contains(&path) {
        return false;
    }
    let Ok(data) = folder.join(path).symlink_metadata() else {
        return false;
    };
    let empty = data.is_file() && data.len() == 0;
    let read_only = data.permissions().mode() & 0o777 == 0o444;
    empty && (path == ALSO_LEFT_BEHIND || read_only)
}

impl Staged<'_> {
    /// Everything in the workspace is in this commit now. Remembers that, so that
    /// the next look is fast, and also "git status" of people and agents.
    pub async fn finish(&self, project: &Project, commit: &str) -> Result<()> {
        save_large(self.git.own, commit, &self.large)?;
        if only_known_filters(&Git::new(&project.git_folder)).await? {
            return self.git.adopt_index(UPDATE, commit).await;
        }
        reset_index(self.git.own, commit).await
    }

    /// Brings the new objects into the project. Git checks each of them, and
    /// that none is missing.
    pub async fn keep(&self, project: &Project) -> Result<()> {
        let what = "save the changes";
        let git = &self.store;
        let there = format!("{}^{{tree}}", self.tree);
        if git.ask(&["cat-file", "-e", &there]).await?.is_none() {
            self.import(what, git).await?;
        }
        let (folder, store) = (&self.git.fence.workspace, self.git.file(LARGE));
        large::keep(project, git, folder, &store, &self.parent, &self.tree).await
    }

    async fn import(&self, what: &'static str, git: &Git) -> Result<()> {
        let wanted = format!("{}\n^{}\n", self.tree, self.parent);
        self.git.scratch.ask("wanted", wanted)?;
        let script = r#""$0" pack-objects --revs --stdout -q < "$ASKED/wanted""#;
        let pack = self.git.run(what, script, &[], false).await?;
        let args = ["index-pack", "--stdin", "--strict"];
        git.feed(what, &args, Input::File(pack)).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_orphaned_index_lock_can_be_taken_again() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("index.lock");
        let guard = folder.path().join("essorun-index-lock");
        fs::write(&guard, "Essorun index lock\n").unwrap();
        fs::hard_link(&guard, &path).unwrap();
        // A killed process leaves the link but releases its advisory lock.
        let lock = IndexLock::take(path.clone()).await.unwrap();
        assert!(path.exists());
        drop(lock);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn a_foreign_index_lock_is_reported_and_left_in_place() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("index.lock");
        fs::write(&path, "Essorun index lock\n").unwrap();
        let error = reset_index(folder.path(), "HEAD").await.unwrap_err();
        assert!(error.to_string().contains("index.lock"), "{error}");
        assert_eq!(fs::read_to_string(path).unwrap(), "Essorun index lock\n");
    }

    #[tokio::test]
    async fn another_rewrite_waits_for_the_live_index_lock() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("index.lock");
        let first = IndexLock::take(path.clone()).await.unwrap();
        recover_index_lock(folder.path()).unwrap();
        assert!(path.exists());
        let mut next = std::pin::pin!(IndexLock::take(path.clone()));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut next)
                .await
                .is_err()
        );
        assert!(path.exists());
        drop(first);
        let next = next.await.unwrap();
        assert!(path.exists());
        drop(next);
        assert!(!path.exists());
    }

    #[test]
    fn a_filter_that_fails_is_named() {
        let missing = "git: 'lfs' is not a git command. See 'git --help'.\n\
            error: external filter 'git-lfs filter-process' failed\n\
            fatal: a.bin: clean filter 'lfs' failed\n";
        assert!(failed_filter(missing).unwrap().contains("Install it"));
        let other = "fatal: a.bin: smudge filter own failed\n";
        let text = failed_filter(other).unwrap();
        assert!(text.contains("\"own\"") && text.contains("Repair the filter"));
        assert_eq!(failed_filter("fatal: no space left on device"), None);
    }
}
