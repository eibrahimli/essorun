//! Git LFS keeps the content of large files outside of Git: below the Git folder
//! of the project, and later on a server. A commit has only a small text that
//! names the content, a pointer.
//!
//! In the fence, the filter of Git LFS writes the content into the folder that is
//! thrown away. Before the commit, the content is checked and moved into the
//! project. Only content that the commit names gets there.

use std::{
    fs::{self, File, Permissions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::{
    Project, Result,
    git::{Git, Input, line, parts, problem},
};

const WHAT: &str = "save the changes";
/// A pointer is never longer.
pub const LONGEST: u64 = 1024;

pub fn is_pointer(text: &[u8]) -> bool {
    Pointer::parse(text).is_some()
}

struct Pointer {
    /// SHA-256 of the content.
    name: String,
    size: u64,
}

impl Pointer {
    fn parse(text: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(text).ok()?;
        let mut lines = text.lines();
        lines
            .next()?
            .strip_prefix("version https://git-lfs.github.com/spec/")?;
        let value = |start: &str| text.lines().find_map(|line| line.strip_prefix(start));
        let name = value("oid sha256:")?;
        let hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
        (name.len() == 64 && name.bytes().all(hex)).then_some(Self {
            name: name.to_owned(),
            size: value("size ")?.parse().ok()?,
        })
    }

    fn file(&self, store: &Path) -> PathBuf {
        let (first, second) = (&self.name[..2], &self.name[2..4]);
        store
            .join("objects")
            .join(first)
            .join(second)
            .join(&self.name)
    }
}

/// Brings the content of new large files into the project. `from` is the store
/// that the filter had in the fence, so nothing in it is trusted. `tree` is in
/// the project already.
pub async fn keep(
    project: &Project,
    git: &Git,
    folder: &Path,
    from: &Path,
    parent: &str,
    tree: &str,
) -> Result<()> {
    let pointers = pointers(git, folder, parent, tree).await?;
    if pointers.is_empty() {
        return Ok(());
    }
    let own = ["config", "--type=path", "--get", "lfs.storage"];
    let own = git.ask(&own).await?.map(|path| line(&path));
    let store = project.git_folder.join(own.as_deref().unwrap_or("lfs"));
    // The store gets the same rights as the folder of all objects.
    let mode = project.git_folder.join("objects").metadata()?.mode() & 0o2777;
    let from = from.to_owned();
    crate::blocking(move || {
        pointers
            .iter()
            .try_for_each(|one| one.keep(&from, &store, mode))
    })
    .await
}

/// The new pointers of a tree, without those that stand in the workspace as they
/// are. Their content was never on this machine, and it is not lost.
async fn pointers(git: &Git, folder: &Path, parent: &str, tree: &str) -> Result<Vec<Pointer>> {
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--no-renames",
        "--diff-filter=AMT",
        parent,
        tree,
    ];
    let changes = git.run(WHAT, &args).await?;
    // ":<mode> <mode> <number> <number> <kind>", then the path.
    let changes: Vec<&[u8]> = parts(&changes).collect();
    let files: Vec<(String, &[u8])> = changes
        .as_chunks::<2>()
        .0
        .iter()
        .filter(|change| !change[0].windows(8).any(|mode| mode == b" 160000 "))
        .filter_map(|change| {
            let number = change[0].split(|byte| *byte == b' ').nth(3)?;
            Some((String::from_utf8_lossy(number).into_owned(), change[1]))
        })
        .collect();
    let question = |files: &[&(String, &[u8])]| {
        let lines = files.iter().map(|(number, _)| format!("{number}\n"));
        Input::Text(lines.collect::<String>().into_bytes())
    };

    let all: Vec<_> = files.iter().collect();
    let args = ["cat-file", "--batch-check=%(objectsize)"];
    let sizes = git.feed(WHAT, &args, question(&all)).await?;
    let sizes = String::from_utf8_lossy(&sizes).into_owned();
    let small = |size: &str| size.parse().is_ok_and(|size: u64| size <= LONGEST);
    let small: Vec<_> = all
        .into_iter()
        .zip(sizes.lines())
        .filter_map(|(file, size)| small(size).then_some(file))
        .collect();

    let args = ["cat-file", "--batch=%(objectsize)"];
    let texts = git.feed(WHAT, &args, question(&small)).await?;
    let mut rest = &texts[..];
    let mut found = Vec::new();
    for (_, path) in small {
        // "<size>", a line break, the text, and a line break.
        let end = rest.iter().position(|byte| *byte == b'\n');
        let size = end.and_then(|end| std::str::from_utf8(&rest[..end]).ok()?.parse().ok());
        let (Some(end), Some(size)) = (end, size) else {
            return Err(problem(WHAT, b"the answer of Git was not complete"));
        };
        let after: &[u8] = &rest[end + 1..];
        let size: usize = size;
        let Some(text) = after.get(..size) else {
            return Err(problem(WHAT, b"the answer of Git was not complete"));
        };
        rest = after.get(size + 1..).unwrap_or_default();
        if let Some(pointer) = Pointer::parse(text)
            && !holds(folder, path, text)
        {
            found.push(pointer);
        }
    }
    Ok(found)
}

/// Whether a file of the workspace has exactly this short text.
fn holds(folder: &Path, path: &[u8], text: &[u8]) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let path = folder.join(std::ffi::OsStr::from_bytes(path));
    let same = |data: fs::Metadata| data.is_file() && data.len() == text.len() as u64;
    path.symlink_metadata().is_ok_and(same) && fs::read(path).is_ok_and(|now| now == text)
}

impl Pointer {
    fn keep(&self, from: &Path, store: &Path, mode: u32) -> Result<()> {
        let to = self.file(store);
        if to.symlink_metadata().is_ok_and(|data| data.is_file()) {
            return Ok(());
        }
        let missing = || {
            let why =
                "a large file was not saved by its filter. The work is still in the workspace";
            problem(WHAT, why.as_bytes())
        };
        // Its own folder must not be left through a link.
        let source = self.file(from).canonicalize().map_err(|_| missing())?;
        if !source.starts_with(from.canonicalize()?) || !source.metadata()?.is_file() {
            return Err(missing());
        }
        let half = store.join("tmp");
        make_folder(&half, mode)?;
        let half = half.join(format!("essorun-{}-{}", std::process::id(), self.name));
        let copied = copy(&source, &half);
        if !copied
            .as_ref()
            .is_ok_and(|copied| *copied == (self.size, self.name.clone()))
        {
            let _ = fs::remove_file(&half);
            copied?;
            return Err(missing());
        }
        if let Some(folder) = to.parent() {
            make_folder(folder, mode)?;
        }
        fs::set_permissions(&half, Permissions::from_mode(mode & 0o666))?;
        Ok(fs::rename(half, to)?)
    }
}

/// Makes a folder and those above it that are missing.
fn make_folder(folder: &Path, mode: u32) -> io::Result<()> {
    if folder.is_dir() {
        return Ok(());
    }
    if let Some(above) = folder.parent() {
        make_folder(above, mode)?;
    }
    match fs::create_dir(folder) {
        // Another session was faster.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        done => done?,
    }
    fs::set_permissions(folder, Permissions::from_mode(mode))
}

/// Returns the size and the SHA-256 of what was written.
fn copy(from: &Path, to: &Path) -> io::Result<(u64, String)> {
    let (mut from, mut to) = (File::open(from)?, File::create(to)?);
    let (mut size, mut hash) = (0, Sha256::new());
    let mut piece = vec![0; 256 * 1024];
    loop {
        let length = from.read(&mut piece)?;
        if length == 0 {
            break;
        }
        hash.update(&piece[..length]);
        to.write_all(&piece[..length])?;
        size += length as u64;
    }
    to.sync_all()?;
    let name = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((size, name))
}
