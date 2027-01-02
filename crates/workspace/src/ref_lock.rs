//! Changes branches, also after an earlier Git was killed while it did this.
//!
//! Git writes the new commit into `<branch>.lock` first. When it is killed there,
//! the file stays in the Git folder of the project, and no later Git touches the
//! branch again. Nobody may remove such a file of somebody else. So we leave a note
//! before our Git starts, and only this note shows that the file is ours.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    Project, Result,
    git::{Git, line},
};

/// Holds the new commit. It is in the folder that Git has for the workspace.
const CHANGE: &str = "essorun-branch-change";
/// Holds the name of the branch in which Git keeps what it fetches. It is in the Git
/// folder of the project.
const FETCH: &str = "essorun-fetch";
/// After a fetch, Git holds the lock only for a moment.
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

/// The branch of the remote that Git fetches now. All of this is only a help, so an
/// error does not stop the fetch.
pub struct Fetch {
    note: PathBuf,
    lock: PathBuf,
    /// An earlier fetch never came to its end, or another one works now.
    may_be_cut_off: bool,
}

impl Fetch {
    pub fn begin(git_folder: &Path, name: &str) -> Self {
        let note = git_folder.join(FETCH);
        let may_be_cut_off = fs::read_to_string(&note).is_ok_and(|last| last == name);
        let _ = fs::write(&note, name);
        Self {
            note,
            lock: git_folder.join(format!("{name}.lock")),
            may_be_cut_off,
        }
    }

    /// Call this when Git says that somebody holds the lock. We do not know which
    /// commit the killed Git wanted to write, so the age has to show that it is dead.
    pub fn clear(&self) {
        let held = self.lock.metadata().and_then(|data| data.modified());
        let age = held.ok().and_then(|since| since.elapsed().ok());
        if self.may_be_cut_off && age.is_some_and(|age| age >= TOO_OLD) {
            let _ = fs::remove_file(&self.lock);
        }
    }

    /// Git has answered. The note stays as long as the old lock is there.
    pub fn end(self) {
        if !(self.may_be_cut_off && self.lock.exists()) {
            let _ = fs::remove_file(self.note);
        }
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

    #[test]
    fn only_an_old_lock_after_a_cut_off_fetch_is_removed() {
        let folder = tempfile::tempdir().unwrap();
        let common = folder.path();
        let name = "refs/remotes/origin/main";
        let lock = common.join("refs/remotes/origin/main.lock");
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let old = std::time::SystemTime::now() - TOO_OLD * 2;
        for (last, is_old, stays) in [
            (None, true, true),
            (Some("refs/remotes/origin/other"), true, true),
            (Some(name), false, true),
            (Some(name), true, false),
        ] {
            let file = fs::File::create(&lock).unwrap();
            if is_old {
                file.set_modified(old).unwrap();
            }
            if let Some(last) = last {
                fs::write(common.join(FETCH), last).unwrap();
            }
            let fetch = Fetch::begin(common, name);
            fetch.clear();
            assert_eq!(lock.exists(), stays, "{last:?} {is_old}");
            fetch.end();
            // The next fetch can still remove it.
            let is_ours = last == Some(name) && stays;
            assert_eq!(common.join(FETCH).exists(), is_ours, "{last:?} {is_old}");
        }
    }
}
