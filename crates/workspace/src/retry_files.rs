//! Fingerprints for files that stay in a run's workspace.

use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
};

use nix::{
    fcntl::{AtFlags, OFlag, open, openat, readlinkat},
    sys::stat::{Mode, SFlag, fstatat},
};
use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    stage::{Scratch, large_stamp},
};

const KEY: &str = "essorun-retry-key";
const MAX_FILES: usize = 1024;
const MAX_NAMES: usize = 256 * 1024;
const HASH_BUDGET: u64 = 128 * 1024 * 1024;
const FLAGS: OFlag = OFlag::O_NOFOLLOW.union(OFlag::O_CLOEXEC);
const OWNER_EXEC: u32 = 0o100;

type Files = BTreeMap<PathBuf, &'static str>;
// Kind, owner execute bit (all execute bits in older records), fingerprint.
// An absent path has an empty fingerprint.
type Fingerprint = (String, u32, Vec<u8>);
type Entry = (Vec<u8>, String, Fingerprint);
type Record = ([u8; 32], Vec<Entry>);

fn random() -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn save(own: &Path, name: &str, data: &[u8]) -> Result<()> {
    let scratch = Scratch::new(own)?;
    let path = scratch.0.join(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(data)?;
    file.sync_all()?;
    fs::rename(path, own.join(name))?;
    Ok(())
}

fn key(own: &Path, create: bool) -> Result<[u8; 32]> {
    match File::open(own.join(KEY)) {
        Ok(mut file) => {
            let mut key = [0; 32];
            file.read_exact(&mut key)?;
            Ok(key)
        }
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
            let key = random()?;
            save(own, KEY, &key)?;
            Ok(key)
        }
        Err(error) => Err(error.into()),
    }
}

fn unreadable() -> io::Error {
    io::Error::other("could not read a fingerprint of a workspace file")
}

fn same_file(one: &Metadata, other: &Metadata) -> bool {
    one.is_file()
        && other.is_file()
        && (
            one.dev(),
            one.ino(),
            one.len(),
            one.mode(),
            one.ctime(),
            one.ctime_nsec(),
        ) == (
            other.dev(),
            other.ino(),
            other.len(),
            other.mode(),
            other.ctime(),
            other.ctime_nsec(),
        )
}

#[allow(clippy::useless_conversion)] // stat uses different types on Linux and macOS.
fn fingerprint(
    folder: &Path,
    path: &Path,
    key: &[u8; 32],
    salt: &[u8; 32],
    budget: &mut u64,
) -> io::Result<Fingerprint> {
    let mut parts = path.components();
    let Some(Component::Normal(name)) = parts.next_back() else {
        return Err(unreadable());
    };
    let directory = FLAGS | OFlag::O_RDONLY | OFlag::O_DIRECTORY;
    let mut parent = open(folder, directory, Mode::empty())?;
    for part in parts {
        let Component::Normal(part) = part else {
            return Err(unreadable());
        };
        match openat(&parent, part, directory, Mode::empty()) {
            Ok(next) => parent = next,
            Err(nix::errno::Errno::ENOENT) => return Ok(("absent".into(), 0, vec![])),
            Err(error) => return Err(error.into()),
        }
    }
    let data = match fstatat(&parent, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(data) => data,
        Err(nix::errno::Errno::ENOENT) => return Ok(("absent".into(), 0, vec![])),
        Err(error) => return Err(error.into()),
    };
    let mut hash = Sha256::new();
    hash.update(salt);
    let (kind, mode) = match data.st_mode & SFlag::S_IFMT.bits() {
        kind if kind == SFlag::S_IFLNK.bits() => {
            hash.update(readlinkat(&parent, name)?.as_os_str().as_bytes());
            ("link", 0)
        }
        kind if kind == SFlag::S_IFREG.bits() => {
            #[cfg(target_os = "linux")]
            let file = {
                use std::os::fd::AsRawFd;
                let pinned =
                    File::from(openat(&parent, name, FLAGS | OFlag::O_PATH, Mode::empty())?);
                if !pinned.metadata()?.is_file() {
                    return Err(unreadable());
                }
                File::open(format!("/proc/self/fd/{}", pinned.as_raw_fd()))?
            };
            #[cfg(not(target_os = "linux"))]
            let file = File::from(openat(
                &parent,
                name,
                FLAGS | OFlag::O_NONBLOCK,
                Mode::empty(),
            )?);
            let before = file.metadata()?;
            let mode = u32::from(data.st_mode) & OWNER_EXEC;
            if !before.is_file()
                || before.ino() != data.st_ino
                || i128::from(before.dev()) != i128::from(data.st_dev)
                || before.mode() & OWNER_EXEC != mode
            {
                return Err(unreadable());
            }
            if let Some(stamp) = large_stamp(&before) {
                hash.update(stamp);
                ("large file", mode)
            } else {
                *budget = budget.checked_sub(before.len()).ok_or_else(unreadable)?;
                let mut input = (&file).take(before.len() + 1);
                let mut buffer = [0; 16384];
                let mut read = 0;
                loop {
                    let size = input.read(&mut buffer)?;
                    if size == 0 {
                        break;
                    }
                    hash.update(&buffer[..size]);
                    read += size as u64;
                }
                if read != before.len() || !same_file(&before, &file.metadata()?) {
                    return Err(unreadable());
                }
                ("file", mode)
            }
        }
        _ => return Err(unreadable()),
    };
    // The random salt goes in the record. The separate key stays in the worktree's
    // Git metadata, so a database copy alone cannot be used to guess a short secret.
    hash.update(key);
    Ok((kind.into(), mode, hash.finalize().to_vec()))
}

fn encode(record: &Record) -> Result<String> {
    serde_json::to_string(record).map_err(|_| unreadable().into())
}

fn check_size<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> Result<()> {
    let mut bytes = 0;
    for (number, name) in paths.enumerate() {
        bytes += name.as_os_str().as_bytes().len();
        if number >= MAX_FILES || bytes > MAX_NAMES {
            return Err(Error::TooManyRetryFiles);
        }
    }
    Ok(())
}

fn record(folder: &Path, own: &Path, files: &Files) -> Result<Record> {
    check_size(files.keys())?;
    let salt = random()?;
    let key = key(own, true)?;
    let mut budget = HASH_BUDGET;
    let entries = files
        .iter()
        .map(|(path, status)| {
            let stamp = fingerprint(folder, path, &key, &salt, &mut budget)?;
            if (stamp.0 == "absent") != (*status == "deleted") {
                return Err(unreadable().into());
            }
            Ok((
                path.as_os_str().as_bytes().to_vec(),
                (*status).into(),
                stamp,
            ))
        })
        .collect::<Result<_>>()?;
    Ok((salt, entries))
}

pub fn remember(folder: &Path, own: &Path, files: &Files) -> Result<String> {
    encode(&record(folder, own, files)?)
}

pub fn compare(folder: &Path, own: &Path, files: &mut Files, saved: &str) -> Result<()> {
    let (salt, entries): Record = serde_json::from_str(saved).map_err(|_| unreadable())?;
    let key = key(own, false)?;
    let mut budget = HASH_BUDGET;
    for (name, status, mut stamp) in entries {
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(&name));
        let current = files.get(&path).copied();
        if matches!(current, Some("staged" | "Git project")) {
            continue;
        }
        stamp.1 &= if stamp.0 == "link" { 0 } else { OWNER_EXEC };
        let now = fingerprint(folder, &path, &key, &salt, &mut budget).ok();
        // A new file may now be ignored by Git. The actual file still has to match.
        if (current == Some(status.as_str()) || current.is_none() && status == "new")
            && now.as_ref() == Some(&stamp)
        {
            files.remove(&path);
        } else {
            let kind = match now {
                Some((kind, _, _)) if kind == "absent" => "deleted",
                Some((kind, mode, hash))
                    if kind == stamp.0 && hash == stamp.2 && mode != stamp.1 =>
                {
                    "executable bit changed"
                }
                _ => "changed",
            };
            files.insert(path, kind);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, process::Command};

    #[test]
    fn retry_accepts_a_program_restored_under_another_umask() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let tool = folder.join("tool");
        fs::write(&tool, "sample").unwrap();
        for (original, restored) in [(0o700, 0o755), (0o755, 0o700)] {
            fs::set_permissions(&tool, fs::Permissions::from_mode(original)).unwrap();
            let mut files = Files::from([("tool".into(), "new")]);
            let mut saved = record(folder, folder, &files).unwrap();
            // Older records saved all three executable bits.
            saved.1[0].2.1 = original & 0o111;
            fs::remove_file(&tool).unwrap();
            fs::write(&tool, "sample").unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(restored)).unwrap();
            compare(folder, folder, &mut files, &encode(&saved).unwrap()).unwrap();
            assert!(files.is_empty(), "{files:?}");
        }
    }

    #[test]
    fn retry_ignores_the_mode_saved_for_a_link() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let link = folder.join("link");
        let make_link = |script| {
            assert!(
                Command::new("/bin/sh")
                    .args(["-c", script])
                    .current_dir(folder)
                    .status()
                    .unwrap()
                    .success()
            );
            link.symlink_metadata().unwrap().mode() & 0o111
        };
        let original_mode = make_link("umask 077; ln -s target link");
        let mut files = Files::from([("link".into(), "new")]);
        let mut saved = record(folder, folder, &files).unwrap();
        fs::remove_file(&link).unwrap();
        let restored_mode = make_link("umask 022; ln -s target link");
        // Linux reports the same mode for both links. Still test an old record
        // with a differing mode.
        saved.1[0].2.1 = if original_mode == restored_mode {
            restored_mode ^ 0o100
        } else {
            original_mode
        };
        compare(folder, folder, &mut files, &encode(&saved).unwrap()).unwrap();
        assert!(files.is_empty(), "{files:?}");
    }
}
