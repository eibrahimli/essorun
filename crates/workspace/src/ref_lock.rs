//! Changes branches, also after an earlier Git was killed while it did this.
//!
//! Git writes the new commit into `<branch>.lock` first. When it is killed there,
//! the file stays in the Git folder of the project, and no later Git touches the
//! branch again. Nobody may remove such a file of somebody else. So we leave a note
//! before our Git starts, and only this note shows that the file is ours.

use std::{
    fs::{self, File, Metadata},
    io::{self, ErrorKind, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};

use sha2::{Digest, Sha256};

use crate::{
    Project, Result,
    git::{Git, Input, line},
};

/// Holds the new commit. It is in the folder that Git has for the workspace.
const CHANGE: &str = "essorun-branch-change";
/// The beginning of the name of a note about a fetch. The branch in which Git keeps what
/// it fetches follows, and a number. They are in the Git folder of the project.
const FETCH: &str = "essorun-fetch-";
/// Also the user's own Git can hold the lock, but normally only for a moment.
const TOO_OLD: Duration = Duration::from_secs(5);

/// Changes the branch of a workspace. `args` are for `git update-ref`. Nobody else may
/// do this for the same workspace at the same time.
pub async fn change(
    project: &Project,
    own: &Path,
    branch: &str,
    what: &'static str,
    new: &str,
    args: &[&str],
) -> Result<()> {
    clear(project, own, branch)?;
    let note = own.join(CHANGE);
    fs::write(&note, new)?;
    let args = [&["update-ref"], args].concat();
    let done = Git::new(&project.git_folder).run(what, &args).await;
    let _ = fs::remove_file(note);
    done.map(drop)
}

/// Removes the lock of this branch that a killed Git of ours left behind. It is empty
/// or holds the commit of our note.
pub fn clear(project: &Project, own: &Path, branch: &str) -> Result<()> {
    let note = own.join(CHANGE);
    let read = |path: &Path| match fs::read(path) {
        Ok(text) => Ok(Some(line(&text))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    let Some(new) = read(&note)? else {
        return Ok(());
    };
    let lock = project.git_folder.join(format!("refs/heads/{branch}.lock"));
    if read(&lock)?.is_some_and(|text| new.starts_with(&text)) {
        fs::remove_file(lock)?;
    }
    Ok(fs::remove_file(note)?)
}

/// A fetch of one branch of the remote. All of this is only a help, so an error does not
/// stop the fetch.
pub struct Fetch {
    note: Option<Note>,
    /// Those of earlier fetches of this branch that never came to their end.
    cut_off: Vec<Note>,
    /// Another fetch of this branch works, so the lock can belong to that one.
    others_work: bool,
    lock: PathBuf,
    /// The lock of Git that was there at the beginning.
    first: Option<Mark>,
}

/// Each fetch has its own one. The daemon and its Git lock the file together, so somebody
/// else can lock it only when both have ended.
struct Note {
    file: File,
    path: PathBuf,
}

impl Fetch {
    pub fn begin(git_folder: &Path, name: &str) -> Self {
        let lock = git_folder.join(format!("{name}.lock"));
        // Before the look at the notes. So the note of its owner was there already.
        let first = Mark::of(&lock);
        let hash = Sha256::digest(name);
        let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        let start = format!("{FETCH}{hash}-");
        let (mut cut_off, mut others_work) = (Vec::new(), false);
        for entry in fs::read_dir(git_folder).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with(&start) {
                match Note::take(entry.path()) {
                    Ok(note) => cut_off.extend(note),
                    Err(_) => others_work = true,
                }
            }
        }
        Self {
            note: Note::new(git_folder, &start, name).ok(),
            cut_off,
            others_work,
            lock,
            first,
        }
    }

    /// What our Git has to read. It reads nothing, but it keeps the note locked with this.
    pub fn input(&self) -> Input {
        let file = self.note.as_ref().map(|note| note.file.try_clone());
        file.and_then(Result::ok)
            .map_or(Input::Nothing, Input::File)
    }

    /// Call this when Git says that somebody holds the lock. Removes it only when it can be
    /// from a fetch that was cut off.
    pub fn clear(&self) {
        let age = |data: Metadata| data.modified().ok()?.elapsed().ok();
        let age = self.lock.symlink_metadata().ok().and_then(age);
        if !self.cut_off.is_empty()
            && !self.others_work
            && age.is_some_and(|age| age >= TOO_OLD)
            && Mark::of(&self.lock) == self.first
        {
            let _ = fs::remove_file(&self.lock);
        }
    }

    /// Git has answered. The old notes stay as long as the old lock is there.
    pub fn end(self) {
        let mut done: Vec<_> = self.note.into_iter().collect();
        if self.first.is_none() || Mark::of(&self.lock) != self.first {
            done.extend(self.cut_off);
        }
        for note in done {
            let _ = fs::remove_file(note.path);
        }
    }
}

impl Note {
    /// It has a text before Git starts.
    fn new(git_folder: &Path, start: &str, name: &str) -> io::Result<Self> {
        let mut number = 0;
        loop {
            let path = git_folder.join(format!("{start}{number}"));
            let mut options = File::options();
            match options.read(true).write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    file.lock()?;
                    file.write_all(name.as_bytes())?;
                    return Ok(Self { file, path });
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => number += 1,
                Err(error) => return Err(error),
            }
        }
    }

    /// Fails when its fetch still works. `None` when that has ended well, or has not
    /// started Git yet.
    fn take(path: PathBuf) -> io::Result<Option<Self>> {
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        file.try_lock()?;
        let data = file.metadata()?;
        Ok((data.nlink() > 0 && data.len() > 0).then_some(Self { file, path }))
    }
}

/// Another file in the same place has another one.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Mark(u64, u64, i64, i64);

impl Mark {
    fn of(path: &Path) -> Option<Self> {
        let data = path.symlink_metadata().ok()?;
        Some(Self(
            data.dev(),
            data.ino(),
            data.ctime(),
            data.ctime_nsec(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_lock_of_our_own_git_is_removed() {
        let folder = tempfile::tempdir().unwrap();
        let project = Project {
            folder: folder.path().into(),
            git_folder: folder.path().into(),
            main_branch: "main".into(),
            hidden: Vec::new(),
        };
        let own = folder.path();
        let lock = own.join("refs/heads/a/b.lock");
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        for (note, text, stays) in [
            (None, "", true),
            (None, "1234\n", true),
            (Some("1234"), "1234\n", false),
            (Some("1234"), "", false),
            (Some("1234"), "5678\n", true),
        ] {
            fs::write(&lock, text).unwrap();
            if let Some(note) = note {
                fs::write(own.join(CHANGE), note).unwrap();
            }
            clear(&project, own, "a/b").unwrap();
            assert_eq!(lock.exists(), stays, "{note:?} {text:?}");
            assert!(!own.join(CHANGE).exists());
        }
    }

    const NAME: &str = "refs/remotes/origin/main";

    /// An old lock that came during the last fetch.
    fn lock_after(common: &Path, last_ended: bool) -> PathBuf {
        let lock = common.join(format!("{NAME}.lock"));
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let last = Fetch::begin(common, NAME);
        make(&lock, TOO_OLD * 2);
        if last_ended {
            last.end();
        }
        lock
    }

    fn make(lock: &Path, age: Duration) {
        // The clock of the disk moves in small steps.
        std::thread::sleep(Duration::from_millis(20));
        let since = std::time::SystemTime::now() - age;
        File::create(lock).unwrap().set_modified(since).unwrap();
    }

    fn notes(common: &Path) -> usize {
        let all = fs::read_dir(common).unwrap().flatten();
        let names = all.map(|entry| entry.file_name().into_string().unwrap());
        names.filter(|name| name.starts_with(FETCH)).count()
    }

    #[test]
    fn only_the_lock_of_a_fetch_without_an_end_is_removed() {
        for last_ended in [true, false] {
            let folder = tempfile::tempdir().unwrap();
            let lock = lock_after(folder.path(), last_ended);
            let other = Fetch::begin(folder.path(), "refs/remotes/origin/other");
            other.clear();
            other.end();
            assert!(lock.exists());
            let fetch = Fetch::begin(folder.path(), NAME);
            fetch.clear();
            assert_eq!(lock.exists(), last_ended);
            fetch.end();
            assert_eq!(notes(folder.path()), 0);
        }
    }

    #[test]
    fn a_young_or_another_lock_stays() {
        let folder = tempfile::tempdir().unwrap();
        let lock = lock_after(folder.path(), false);
        make(&lock, Duration::ZERO);
        let fetch = Fetch::begin(folder.path(), NAME);
        fetch.clear();
        assert!(lock.exists(), "it is young");
        fetch.end();
        assert_eq!(notes(folder.path()), 1, "a later fetch can remove the lock");

        let fetch = Fetch::begin(folder.path(), NAME);
        fs::remove_file(&lock).unwrap();
        make(&lock, TOO_OLD * 2);
        fetch.clear();
        assert!(lock.exists(), "it came after the beginning");
        fetch.end();
        assert_eq!(notes(folder.path()), 0);
    }

    /// Its daemon can be dead already, and another fetch can have been cut off.
    #[test]
    fn the_lock_stays_while_any_git_of_ours_works() {
        let folder = tempfile::tempdir().unwrap();
        let lock = lock_after(folder.path(), false);
        let working = Fetch::begin(folder.path(), NAME);
        let Input::File(held_by_git) = working.input() else {
            panic!("Git gets the note")
        };
        drop(working);
        let next = Fetch::begin(folder.path(), NAME);
        next.clear();
        assert!(lock.exists());
        next.end();
        assert_eq!(notes(folder.path()), 2);

        drop(held_by_git);
        let next = Fetch::begin(folder.path(), NAME);
        next.clear();
        assert!(!lock.exists());
        next.end();
        assert_eq!(notes(folder.path()), 0);
    }
}
