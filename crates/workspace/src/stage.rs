//! Reads the workspace with Git, to see or to commit what changed.
//!
//! This is the only place where Git opens files that an agent wrote. It runs in
//! the fence, and there it can write only in a folder that is thrown away: with
//! its own index and its own store of objects. So even a program that Git
//! starts there, such as a filter from the user's settings that uses a script of
//! the project, changes nothing. What comes out is one number, the tree, and the
//! objects of it, which are checked before they get into the project.

use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{Read, Seek},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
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
struct Scratch(PathBuf);

impl Scratch {
    const NAME: &str = "essorun-work-";

    fn new(own: &Path) -> Result<Self> {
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

/// Git in the fence, for one workspace.
struct Fenced<'a> {
    fence: Fence,
    own: &'a Path,
    scratch: Scratch,
}

impl<'a> Fenced<'a> {
    fn new(project: &Project, folder: &Path, own: &'a Path) -> Result<Self> {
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
        // Objects that the project has are found here. A path in quotes may
        // hold any sign.
        let mut store = b"\"".to_vec();
        for byte in project
            .git_folder
            .join("objects")
            .as_os_str()
            .as_encoded_bytes()
        {
            match byte {
                b'"' | b'\\' => store.extend([b'\\', *byte]),
                b'\n' => store.extend(b"\\n"),
                _ => store.push(*byte),
            }
        }
        store.extend(b"\"\n");
        fs::write(scratch.inside().join("objects/info/alternates"), store)?;
        Ok(Self {
            fence,
            own,
            scratch,
        })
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
        let mut env = git::environment(self.own, &[("lfs.storage", large.as_os_str())]);
        let mut set = |name: &str, value: OsString| env.push((name.into(), value));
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
        };
        let outcome = self.fence.run_inside(&inside).await?;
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

    /// Keeps the index of the fence for this workspace. It saves Git from reading
    /// every file again. It has to be right, so it is checked.
    async fn adopt_index(&self, what: &'static str, commit: &str) -> Result<()> {
        let index = self.scratch.0.join("index");
        fs::rename(self.file("index"), &index)?;
        if !index.symlink_metadata()?.is_file() {
            return Err(problem(what, b"its index is not a file"));
        }
        let args = ["diff-index", "--cached", "--quiet", commit];
        let mut check = Git::new(self.own).command(&args)?;
        check.env("GIT_INDEX_FILE", &index);
        let answer = git::run(check, Input::Nothing).await?;
        if !answer.status.success() {
            return Err(problem(what, &answer.errors));
        }
        Ok(fs::rename(index, self.own.join("index"))?)
    }

    async fn read(&self, what: &'static str, script: &str, args: &[&str]) -> Result<Vec<u8>> {
        let mut text = Vec::new();
        let mut output = self.run(what, script, args, false).await?;
        output.read_to_end(&mut text)?;
        Ok(text)
    }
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
    let git = Fenced::new(project, folder, own)?;
    let what = "write the files of the workspace";
    git.run(what, r#""$0" read-tree --reset -u "$1""#, &[commit], true)
        .await?;
    git.adopt_index(what, commit).await
}

/// Git hosts such as GitHub refuse larger files.
const LARGEST: u64 = 100 * 1024 * 1024;

/// What is different in a workspace, from a look at names, sizes and times. No
/// content was read.
pub struct Look<'a> {
    git: Fenced<'a>,
    parent: String,
    /// The lines of `git ls-tree` for the commit before, by path.
    before: HashMap<Vec<u8>, Vec<u8>>,
    /// Files that Git does not know.
    new: Vec<Vec<u8>>,
    /// Files that are gone, or became something else, such as a link.
    replaced: Vec<Vec<u8>>,
    /// Files with another time or size. The content can still be the same.
    touched: Vec<Vec<u8>>,
    /// Git projects inside of the workspace that nobody registered. Git would
    /// save only their number, and not their files. So they are left out.
    nested: Vec<Vec<u8>>,
    /// Paths that Git must not add.
    without: Vec<Vec<u8>>,
    copied: Copied,
    /// All large files in these lists, and those that are in the commit before.
    large: Large,
}

const READ: &str = "read the workspace";

pub async fn look<'a>(
    project: &Project,
    folder: &Path,
    own: &'a Path,
    parent: &str,
) -> Result<Look<'a>> {
    let list = Git::new(&project.git_folder)
        .run(READ, &["ls-tree", "-r", "-z", "--full-tree", parent])
        .await?;
    let before: HashMap<Vec<u8>, Vec<u8>> = parts(&list)
        .filter_map(|line| {
            let tab = line.iter().position(|byte| *byte == b'\t')?;
            Some((line[tab + 1..].to_vec(), line.to_vec()))
        })
        .collect();

    let git = Fenced::new(project, folder, own)?;
    match fs::copy(own.join("index"), git.file("index")) {
        Ok(_) => {
            // Git looks closer at files that are as new as the index.
            let time = own.join("index").metadata()?.modified()?;
            let copy = File::options().write(true).open(git.file("index"))?;
            copy.set_modified(time)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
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
    let (mut large, mut same) = (Large::new(), Vec::new());
    let (mut replaced, mut touched) = (Vec::new(), Vec::new());
    while let Some(kind) = answer.next().filter(|kind| !kind.is_empty()) {
        let path = answer.next().unwrap_or_default().to_vec();
        match kind {
            _ if copied.has(&path) => {}
            b"M" => match stamp(folder, &path) {
                Some(stamp) => {
                    let list = match committed.get(&path) == Some(&stamp) {
                        true => &mut same,
                        false => &mut touched,
                    };
                    list.push(path.clone());
                    large.insert(path, stamp);
                }
                None => touched.push(path),
            },
            _ => replaced.push(path),
        }
    }
    let modules = before
        .iter()
        .filter(|(_, line)| line.starts_with(b"160000 "));
    let mut without: Vec<Vec<u8>> = modules.map(|(path, _)| path.clone()).collect();
    without.extend(same);
    let (mut new, mut nested) = (Vec::new(), Vec::new());
    for path in answer.filter(|path| !path.is_empty()) {
        // A folder in this list is a Git project of its own.
        if let Some(path) = path.strip_suffix(b"/") {
            nested.push(path.to_vec());
            without.push(path.to_vec());
        } else if copied.has(path) || is_left_behind(folder, path) {
            without.push(path.to_vec());
        } else {
            large.extend(stamp(folder, path).map(|stamp| (path.to_vec(), stamp)));
            new.push(path.to_vec());
        }
    }
    Ok(Look {
        git,
        parent: parent.to_owned(),
        before,
        new,
        replaced,
        touched,
        nested,
        without,
        copied,
        large,
    })
}

impl<'a> Look<'a> {
    /// How many files would be lost with the workspace. Reads only files that
    /// were touched and are not large.
    pub async fn count(self) -> Result<u32> {
        let sure = [&self.new, &self.replaced, &self.nested].map(Vec::len);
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

    /// Refuses files that are too large for Git, before anything reads them.
    async fn refuse_large(&self, project: &Project) -> Result<()> {
        let changed = self.new.iter().chain(&self.touched);
        for path in changed.filter(|path| self.large.contains_key(*path)) {
            // A filter such as the one of Git LFS keeps the content out of Git.
            self.git.scratch.ask("large", [&path[..], b"\0"].concat())?;
            let script = r#""$0" check-attr -z --stdin filter < "$ASKED/large""#;
            let answer = self.git.read(READ, script, &[]).await?;
            let filter = parts(&answer).last();
            if filter.is_some_and(|filter| !matches!(filter, b"unspecified" | b"unset" | b"set")) {
                continue;
            }
            // The project has it already, so its Git host takes it.
            if let Some(line) = self.before.get(path) {
                let number = line.split(|byte| matches!(byte, b' ' | b'\t')).nth(2);
                let number = String::from_utf8_lossy(number.unwrap_or_default());
                let size = Git::new(&project.git_folder)
                    .ask(&["cat-file", "-s", &number])
                    .await?;
                let size = size.and_then(|size| line_number(&size));
                if size.is_some_and(|size| size > LARGEST) {
                    continue;
                }
            }
            return Err(Error::TooLarge(PathBuf::from(OsStr::from_bytes(path))));
        }
        Ok(())
    }

    pub async fn stage(self, project: &Project) -> Result<Staged<'a>> {
        self.refuse_large(project).await?;
        let mut paths = b".\0".to_vec();
        // Too many of them would make Git slow, so not all copied files are here.
        // The others are taken out again below.
        let (copied, others): (Vec<_>, Vec<_>) =
            self.without.iter().partition(|path| self.copied.has(path));
        for path in others.into_iter().chain(copied.into_iter().take(500)) {
            paths.extend(b":(top,exclude,literal)");
            paths.extend(path);
            paths.push(0);
        }
        let added = self.add(paths).await?;

        // Copied files are put back to what they were in the commit before, or
        // taken out again. The rules in `.gitignore` do not count here.
        let mut reset = Vec::new();
        for path in parts(&added).filter(|path| self.copied.has(path)) {
            match self.before.get(path) {
                Some(line) => reset.extend_from_slice(line),
                None => {
                    reset.extend(format!("0 {}\t", "0".repeat(self.parent.len())).bytes());
                    reset.extend_from_slice(path);
                }
            }
            reset.push(0);
        }
        self.git.scratch.ask("reset", reset)?;
        let script = r#""$0" update-index --replace -z --index-info < "$ASKED/reset" &&
            "$0" write-tree &&
            "$0" diff-index --cached --name-only --no-renames --ignore-submodules=all -z "$1""#;
        let output = self.git.read(READ, script, &[&self.parent]).await?;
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
        })
    }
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
type Large = HashMap<Vec<u8>, String>;

const LARGE_LIST: &str = "essorun-large";

/// For a large file, something that changes whenever somebody writes it. The last
/// time in it cannot be set to an older one.
fn stamp(folder: &Path, path: &[u8]) -> Option<String> {
    let path = folder.join(OsStr::from_bytes(path));
    let data = path.symlink_metadata().ok()?;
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
struct Copied {
    folder: PathBuf,
    names: HashSet<Vec<u8>>,
    places: HashSet<(u64, u64)>,
}

impl Copied {
    fn of(own: &Path, folder: &Path) -> Result<Self> {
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

    fn has(&self, path: &[u8]) -> bool {
        let is_same = |place| self.places.contains(&place);
        self.names.contains(path)
            || (!self.places.is_empty() && Self::place(&self.folder, path).is_some_and(is_same))
    }
}

/// Everything in a workspace that belongs into a commit.
pub struct Staged<'a> {
    git: Fenced<'a>,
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
    let Ok(data) = folder.join(path).symlink_metadata() else {
        return false;
    };
    let empty = data.is_file() && data.len() == 0;
    let read_only = data.permissions().mode() & 0o777 == 0o444;
    empty && (path == ALSO_LEFT_BEHIND || (read_only && LEFT_BEHIND.contains(&path)))
}

impl Staged<'_> {
    /// Everything in the workspace is in this commit now. Remembers that, so that
    /// the next look is fast, and also "git status" of people and agents.
    pub async fn finish(&self, project: &Project, commit: &str) -> Result<()> {
        save_large(self.git.own, commit, &self.large)?;
        let what = "update the index";
        if only_known_filters(&Git::new(&project.git_folder)).await? {
            return self.git.adopt_index(what, commit).await;
        }
        let args = ["read-tree", "-i", "--reset", commit];
        Git::new(self.git.own).run(what, &args).await?;
        Ok(())
    }

    /// Brings the new objects into the project. Git checks each of them, and
    /// that none is missing.
    pub async fn keep(&self, project: &Project) -> Result<()> {
        let what = "save the changes";
        let git = Git::new(&project.git_folder);
        let there = format!("{}^{{tree}}", self.tree);
        if git.ask(&["cat-file", "-e", &there]).await?.is_none() {
            self.import(what, &git).await?;
        }
        let (folder, store) = (&self.git.fence.workspace, self.git.file(LARGE));
        large::keep(project, folder, &store, &self.parent, &self.tree).await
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
