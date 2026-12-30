//! Read a single snapshot. Git emits NUL-delimited names and then the patches
//! in the same order. No client-supplied path is ever opened.
use super::{Fenced, READ};
use crate::{Error, Project, Result};
use std::{io::Read, path::Path};

#[derive(Debug)]
pub struct FileDiff {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    pub patch: Option<String>,
}

// Leave room for JSON escaping and framing on both lines to the daemon.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_FILES: usize = 2_000;

fn problem(reason: &str) -> Error {
    Error::Git {
        what: "show changed files",
        reason: reason.into(),
    }
}

pub(crate) async fn review(
    project: &Project,
    folder: &Path,
    own: &Path,
    start: &str,
    head: &str,
) -> Result<Vec<FileDiff>> {
    // Start from HEAD in an empty private index. This ignores assume-unchanged
    // and leaves the user's staged changes and object store alone.
    let git = Fenced::for_count(project, folder, own, head, false).await?;
    let script = r#"
        "$0" read-tree -i --reset "$1" &&
        "$0" ls-files --others --exclude-standard -z"#;
    let mut new = Vec::new();
    git.run(READ, script, &[head], false)
        .await?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut new)?;
    if new.len() as u64 > MAX_BYTES {
        return Err(problem("the list of new files is too large"));
    }
    let mut names = Vec::new();
    for path in crate::git::parts(&new).filter(|path| !path.ends_with(b"/")) {
        names.extend_from_slice(path);
        names.push(0);
    }
    if names.iter().filter(|&&b| b == 0).count() > MAX_FILES {
        return Err(problem("more than 2,000 new files"));
    }
    git.scratch.ask("new", names)?;
    let script = r#"
        { [ ! -s "$ASKED/new" ] ||
          "$0" --literal-pathspecs add -N --pathspec-from-file="$ASKED/new" --pathspec-file-nul; } &&
        "$0" -c core.bigFileThreshold=2m diff --no-color --no-ext-diff --no-textconv \
          --no-renames --ignore-submodules=all --numstat -z --patch --unified=3 "$1" --"#;
    let mut bytes = Vec::new();
    git.run(READ, script, &[start], false)
        .await?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(problem("the diff is larger than 2 MB"));
    }
    parse(&bytes)
}

fn parse(bytes: &[u8]) -> Result<Vec<FileDiff>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let invalid = || problem("unexpected diff format");
    let end = bytes
        .windows(2)
        .position(|w| w == [0, 0])
        .ok_or_else(invalid)?;
    let mut patches = &bytes[end + 2..];
    let mut files = Vec::new();
    for stat in bytes[..end].split(|b| *b == 0) {
        if files.len() == MAX_FILES {
            return Err(problem("more than 2,000 files changed"));
        }
        let stat = std::str::from_utf8(stat).map_err(|_| problem("a file name is not UTF-8"))?;
        let mut fields = stat.splitn(3, '\t');
        let added = fields.next().ok_or_else(invalid)?;
        let removed = fields.next().ok_or_else(invalid)?;
        let path = fields.next().ok_or_else(invalid)?;
        let binary = added == "-" && removed == "-";
        let (added, removed) = if binary {
            (0, 0)
        } else {
            (
                added.parse().map_err(|_| invalid())?,
                removed.parse().map_err(|_| invalid())?,
            )
        };
        let patch = take_patch(&mut patches).ok_or_else(invalid)?;
        // A type change (for example file to symbolic link) has one
        // numstat record but two patches with the same header.
        let header = patch
            .split_inclusive(|&b| b == b'\n')
            .next()
            .ok_or_else(invalid)?;
        let replacement = if patches.starts_with(header) {
            take_patch(&mut patches).ok_or_else(invalid)?
        } else {
            &[]
        };
        let patch = if binary {
            None
        } else {
            hunks(patch)
                .zip(hunks(replacement))
                .map(|(old, new)| [old, new].concat())
        };
        files.push(FileDiff {
            path: path.to_owned(),
            added,
            removed,
            patch,
        });
    }
    if !patches.is_empty() {
        return Err(invalid());
    }
    Ok(files)
}

fn hunks(patch: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(patch).ok()?;
    Some(text.find("\n@@ ").map_or("", |i| &text[i + 1..]))
}

// Inside a hunk even a line which says "diff --git" has a prefix.
fn take_patch<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    rest.strip_prefix(b"diff --git ")?;
    let end = rest
        .windows(12)
        .position(|w| w == b"\ndiff --git ")
        .map_or(rest.len(), |i| i + 1);
    let (one, next) = rest.split_at(end);
    *rest = next;
    Some(one)
}
