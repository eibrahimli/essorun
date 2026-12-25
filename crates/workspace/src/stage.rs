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
    fs::{self, File, Permissions},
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
    delete,
    fence::{Ended, Fence, Inside},
    git::{self, Git, Input, line, parts, problem, readable},
    large,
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
                let _ = delete(&entry.path());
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
        let _ = delete(&self.0);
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
            .open(path)?;
        let inside = Inside {
            program: "/bin/sh".into(),
            args: all,
            env,
            may_write,
            output: Some(output.try_clone()?),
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
    // The index saves Git from reading every file again. It has to be right.
    let index = git.scratch.0.join("index");
    fs::rename(git.file("index"), &index)?;
    if !index.symlink_metadata()?.is_file() {
        return Err(problem(what, b"its index is not a file"));
    }
    let mut check = Git::new(own).command(&["diff-index", "--cached", "--quiet", commit])?;
    check.env("GIT_INDEX_FILE", &index);
    let answer = git::run(check, Input::Nothing).await?;
    if !answer.status.success() {
        return Err(problem(what, &answer.errors));
    }
    fs::set_permissions(&index, Permissions::from_mode(0o644))?;
    Ok(fs::rename(index, own.join("index"))?)
}

/// Everything in a workspace that belongs into a commit.
pub struct Staged<'a> {
    git: Fenced<'a>,
    parent: String,
    pub tree: String,
    /// Files that are different from the commit before.
    pub changed: u32,
    /// Git projects inside of the workspace that nobody registered. Git would
    /// save only their number, and not their files. So they are left out.
    pub nested: u32,
}

pub async fn stage<'a>(
    project: &Project,
    folder: &Path,
    own: &'a Path,
    parent: &str,
) -> Result<Staged<'a>> {
    let what = "read the workspace";
    let before = Git::new(&project.git_folder)
        .run(what, &["ls-tree", "-r", "-z", "--full-tree", parent])
        .await?;
    let before: HashMap<&[u8], &[u8]> = parts(&before)
        .filter_map(|line| {
            let tab = line.iter().position(|byte| *byte == b'\t')?;
            Some((&line[tab + 1..], line))
        })
        .collect();

    let git = Fenced::new(project, folder, own)?;
    match fs::copy(own.join("index"), git.file("index")) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    // The old index only saves time. The commit before counts.
    let script = r#""$0" read-tree -i --reset "$1" && "$0" ls-files -o -z --exclude-standard"#;
    let new = git.read(what, script, &[parent]).await?;

    // A folder in this list is a Git project of its own.
    let nested: Vec<&[u8]> = parts(&new).filter(|path| path.ends_with(b"/")).collect();
    let modules = before
        .iter()
        .filter(|(_, line)| line.starts_with(b"160000 "));
    let left_behind: Vec<&[u8]> = parts(&new)
        .filter(|path| !before.contains_key(path) && is_left_behind(folder, path))
        .collect();
    let mut paths = b".\0".to_vec();
    let without = modules
        .map(|(path, _)| *path)
        .chain(nested.iter().map(|path| &path[..path.len() - 1]))
        .chain(left_behind);
    for path in without {
        paths.extend(b":(top,exclude,literal)");
        paths.extend(path);
        paths.push(0);
    }
    git.scratch.ask("paths", paths)?;

    let script = r#""$0" add -A --pathspec-from-file="$ASKED/paths" --pathspec-file-nul &&
        "$0" diff-index --cached --name-only --no-renames --ignore-submodules=all -z "$1""#;
    let added = git.read(what, script, &[parent]).await?;

    // Copied files are put back to what they were in the commit before, or
    // taken out again. The rules in `.gitignore` do not count here. The same
    // file can also have a second name: a hard link, or on the Mac one with
    // other capital letters or another way to write an umlaut.
    let place = |path: &[u8]| {
        let data = folder
            .join(OsStr::from_bytes(path))
            .symlink_metadata()
            .ok()?;
        (!data.is_dir()).then(|| (data.dev(), data.ino()))
    };
    let copied: HashSet<Vec<u8>> = copied(own)?.into_iter().collect();
    let places: HashSet<(u64, u64)> = copied.iter().filter_map(|path| place(path)).collect();
    let mut reset = Vec::new();
    for path in parts(&added) {
        if !copied.contains(path) && !place(path).is_some_and(|place| places.contains(&place)) {
            continue;
        }
        match before.get(path) {
            Some(line) => reset.extend_from_slice(line),
            None => {
                reset.extend(format!("0 {}\t", "0".repeat(parent.len())).bytes());
                reset.extend_from_slice(path);
            }
        }
        reset.push(0);
    }
    git.scratch.ask("reset", reset)?;

    let script = r#""$0" update-index --replace -z --index-info < "$ASKED/reset" &&
        "$0" write-tree &&
        "$0" diff-index --cached --name-only --no-renames --ignore-submodules=all -z "$1""#;
    let output = git.read(what, script, &[parent]).await?;
    let end = output.iter().position(|byte| *byte == b'\n');
    let (tree, changed) = output.split_at(end.map_or(output.len(), |end| end + 1));
    let tree = line(tree);
    if tree.len() != parent.len() || !tree.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(problem(what, b"it gave an answer that makes no sense"));
    }
    Ok(Staged {
        parent: parent.to_owned(),
        tree,
        changed: count(parts(changed)),
        nested: count(nested.iter()),
        git,
    })
}

fn count(all: impl Iterator) -> u32 {
    u32::try_from(all.count()).unwrap_or(u32::MAX)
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
