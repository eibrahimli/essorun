//! Changing files in a folder that an agent can change too.
//!
//! The agent may put a link in the place of every file and folder there, also
//! while we work. So a folder is opened once, without following a link, and
//! everything in it is reached through the open folder and never by its path.

use std::{
    fs::{File, Metadata},
    io::{self, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
};

use nix::{
    errno::Errno,
    fcntl::{AT_FDCWD, OFlag, openat},
    sys::stat::{Mode, mkdirat},
    unistd::{UnlinkatFlags, symlinkat, unlinkat},
};

use crate::{Error, Result};

#[derive(Debug)]
pub(crate) struct Folder {
    handle: OwnedFd,
    /// Where it was when we opened it.
    pub path: PathBuf,
    /// It was not there before.
    pub is_new: bool,
}

impl Folder {
    /// No agent may be able to change what is above `path`.
    pub fn open(path: &Path) -> Result<Self> {
        Self::at(AT_FDCWD, path, path.to_owned())
    }

    /// Opens a folder in this one, and makes it when it is not there.
    pub fn inside(&self, name: &str) -> Result<Self> {
        let is_new = match mkdirat(&self.handle, name, Mode::S_IRWXU) {
            Ok(()) => true,
            Err(Errno::EEXIST) => false,
            Err(error) => return Err(Error::Start(error.into())),
        };
        let found = self.existing(name)?;
        Ok(Self { is_new, ..found })
    }

    /// Opens a folder in this one.
    pub fn existing(&self, name: &str) -> Result<Self> {
        Self::at(&self.handle, Path::new(name), self.path.join(name))
    }

    pub fn data(&self) -> io::Result<Metadata> {
        File::from(self.handle.try_clone()?).metadata()
    }

    fn at(above: impl AsFd, name: &Path, path: PathBuf) -> Result<Self> {
        // The agent must not get it at its start, so it is closed then.
        let how = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        match openat(above, name, how, Mode::empty()) {
            Ok(handle) => Ok(Self {
                handle,
                path,
                is_new: false,
            }),
            Err(Errno::ENOTDIR | Errno::ELOOP) => Err(no_folder(&path)),
            Err(error) => Err(Error::Start(error.into())),
        }
    }

    /// Writes a new file. The old one could be a link, or a second name of a file
    /// of the user, so it is removed and not written to.
    pub fn write(&self, name: &str, text: &str) -> Result<()> {
        self.write_with(name, text, Mode::S_IRUSR | Mode::S_IWUSR)
    }

    #[cfg(target_os = "linux")]
    pub fn write_program(&self, name: &str, text: &str) -> Result<()> {
        self.write_with(name, text, Mode::S_IRWXU)
    }

    fn write_with(&self, name: &str, text: &str, mode: Mode) -> Result<()> {
        self.remove(name)?;
        let how = OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_CLOEXEC;
        let file = openat(&self.handle, name, how, mode).map_err(io::Error::from);
        file.and_then(|file| File::from(file).write_all(text.as_bytes()))
            .map_err(Error::Start)
    }

    /// Makes a link to `target` in the place of what is there.
    pub fn link(&self, name: &str, target: &Path) -> Result<()> {
        self.remove(name)?;
        symlinkat(target, &self.handle, name).map_err(|error| Error::Start(error.into()))
    }

    /// Removes a file or a link, and not what the link leads to.
    pub fn remove(&self, name: &str) -> Result<()> {
        match unlinkat(&self.handle, name, UnlinkatFlags::NoRemoveDir) {
            Ok(()) | Err(Errno::ENOENT) => Ok(()),
            // Linux and the Mac say it in different words.
            Err(Errno::EISDIR | Errno::EPERM) => Err(Error::Limits(format!(
                "this has to be a file and not a folder: {}",
                self.path.join(name).display()
            ))),
            Err(error) => Err(Error::Start(error.into())),
        }
    }

    /// Removes a folder in this one when it is empty.
    pub fn remove_empty(&self, name: &str) -> io::Result<()> {
        Ok(unlinkat(&self.handle, name, UnlinkatFlags::RemoveDir)?)
    }
}

/// The real path of a folder that an agent may have replaced. Only what is above it
/// may be a link. Otherwise the link would choose what the next agent can change.
pub fn real_folder(path: &Path) -> Result<PathBuf> {
    let (Some(above), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(no_folder(path));
    };
    let look = || -> io::Result<(bool, PathBuf)> {
        let path = above.join(name);
        let (this, real) = (path.symlink_metadata()?, path.canonicalize()?);
        let other = real.symlink_metadata()?;
        let same = (this.dev(), this.ino()) == (other.dev(), other.ino());
        Ok((this.is_dir() && same, real))
    };
    match look() {
        Ok((true, real)) => Ok(real),
        Ok((false, _)) => Err(no_folder(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(Error::Limits(format!(
            "this folder does not exist: {}",
            path.display()
        ))),
        Err(error) => Err(Error::Start(error)),
    }
}

pub(crate) fn no_folder(path: &Path) -> Error {
    Error::Limits(format!(
        "this has to be a folder without a link: {}",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn nothing_is_changed_through_a_link() {
        let base = tempfile::tempdir().unwrap();
        let theirs = base.path().join("theirs");
        fs::create_dir(&theirs).unwrap();
        fs::write(theirs.join("file"), "original").unwrap();
        let ours = base.path().join("ours");
        fs::create_dir(&ours).unwrap();
        let folder = Folder::open(&ours).unwrap();

        symlink(theirs.join("file"), ours.join("link")).unwrap();
        fs::hard_link(theirs.join("file"), ours.join("second")).unwrap();
        symlink(theirs.join("new"), ours.join("nothing")).unwrap();
        for name in ["link", "second", "nothing"] {
            folder.write(name, "ours").unwrap();
            assert!(ours.join(name).symlink_metadata().unwrap().is_file());
            assert_eq!(fs::read_to_string(ours.join(name)).unwrap(), "ours");
        }
        folder.link("second", &theirs.join("file")).unwrap();
        folder.remove("second").unwrap();
        folder.remove("second").unwrap();

        symlink(&theirs, ours.join("folder")).unwrap();
        for result in [folder.inside("folder"), Folder::open(&ours.join("folder"))] {
            assert!(matches!(result, Err(Error::Limits(_))), "{result:?}");
        }
        fs::create_dir(ours.join("real")).unwrap();
        assert!(matches!(folder.write("real", "x"), Err(Error::Limits(_))));
        assert_eq!(fs::read_dir(&theirs).unwrap().count(), 1);
        assert_eq!(fs::read_to_string(theirs.join("file")).unwrap(), "original");
    }

    #[test]
    fn an_open_folder_stays_the_same_when_it_is_replaced() {
        let base = tempfile::tempdir().unwrap();
        let (ours, moved) = (base.path().join("ours"), base.path().join("moved"));
        let theirs = base.path().join("theirs");
        for folder in [&ours, &theirs] {
            fs::create_dir(folder).unwrap();
            fs::write(folder.join("login"), "original").unwrap();
        }
        let folder = Folder::open(&ours).unwrap();
        fs::rename(&ours, &moved).unwrap();
        symlink(&theirs, &ours).unwrap();
        folder.remove("login").unwrap();
        folder.write("rules", "ours").unwrap();
        assert!(folder.inside("new").unwrap().is_new);
        assert!(!moved.join("login").exists());
        assert!(moved.join("rules").exists() && moved.join("new").is_dir());
        assert_eq!(moved.join("new").metadata().unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::read_dir(&theirs).unwrap().count(), 1);
        assert!(real_folder(&ours).is_err());
        let real = real_folder(&moved).unwrap();
        assert_eq!(real, moved.canonicalize().unwrap());
    }
}
