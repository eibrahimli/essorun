//! Copies ignored files, such as `.env`, from the user's folder into a new
//! workspace. Nothing from outside of the project gets in, and nothing is
//! written outside of the workspace, wherever a link leads.

use std::{
    fs::{self, File, OpenOptions, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
    path::{Component, Path, PathBuf},
};

use nix::{
    fcntl::{OFlag, open, openat},
    sys::stat::Mode,
};

use crate::{Error, Project, Result, git::parts};

/// The list is in the Git folder of the project, which agents cannot change.
const LIST: &str = "essorun-copied";

struct Copy<'a> {
    project: &'a Project,
    /// The new workspace.
    to: &'a Path,
    /// Everything that was copied, as paths in the workspace.
    done: Vec<PathBuf>,
}

/// Copies the files and folders, and remembers each file in `own`, the folder
/// that Git has for this workspace.
pub fn copy(project: &Project, workspace: &Path, own: &Path, wanted: &[PathBuf]) -> Result<()> {
    let mut copy = Copy {
        project,
        to: workspace,
        done: Vec::new(),
    };
    let result = wanted.iter().try_for_each(|path| copy.named(path));
    remember(own, &copy.done)?;
    result
}

fn remember(own: &Path, files: &[PathBuf]) -> Result<()> {
    let mut list = Vec::new();
    for file in files {
        list.extend_from_slice(file.as_os_str().as_encoded_bytes());
        list.push(0);
    }
    Ok(fs::write(own.join(LIST), list)?)
}

/// The files that were copied, as Git writes their paths.
pub fn copied(own: &Path) -> Result<Vec<Vec<u8>>> {
    match fs::read(own.join(LIST)) {
        Ok(list) => Ok(parts(&list).map(<[u8]>::to_vec).collect()),
        // The workspace was not finished, or it belongs to the user.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

impl Copy<'_> {
    /// One path that the user named. It may be a link to another place in the
    /// project.
    fn named(&mut self, path: &Path) -> Result<()> {
        let outside = || Error::NotInProject(path.to_owned());
        let inside = path.strip_prefix(&self.project.folder).unwrap_or(path);
        let plain =
            |part| matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git"));
        let inside: PathBuf = inside
            .components()
            .filter(|part| *part != Component::CurDir)
            .collect();
        if inside.as_os_str().is_empty() || !inside.components().all(plain) {
            return Err(outside());
        }
        let from = self.project.folder.join(&inside);
        let from = self.real(&from).ok_or_else(outside)?;
        if self.to.starts_with(&from) {
            return Err(problem(path, "it holds the workspace itself"));
        }
        self.parents(&inside)?;
        self.one(&from, &inside)
    }

    /// Where a path really is, when that is inside the project.
    fn real(&self, path: &Path) -> Option<PathBuf> {
        let real = path.canonicalize().ok()?;
        let ours = real.starts_with(&self.project.folder);
        (ours && !real.starts_with(&self.project.git_folder)).then_some(real)
    }

    /// Makes the folders above a file. None of them may be a link.
    fn parents(&self, inside: &Path) -> Result<()> {
        let mut folder = self.to.to_owned();
        for part in inside.parent().into_iter().flat_map(Path::components) {
            folder.push(part);
            self.folder(&folder, inside)?;
        }
        Ok(())
    }

    /// Makes a folder, or takes the one that is there.
    fn folder(&self, folder: &Path, inside: &Path) -> Result<()> {
        match folder.symlink_metadata() {
            Ok(data) if data.is_dir() => Ok(()),
            Ok(_) => Err(problem(
                inside,
                "a link or a file of the project is in its way",
            )),
            Err(_) => Ok(fs::DirBuilder::new().mode(0o700).create(folder)?),
        }
    }

    /// `from` is no link, except for one inside of a copied folder.
    fn one(&mut self, from: &Path, inside: &Path) -> Result<()> {
        let to = self.to.join(inside);
        let data = from.symlink_metadata()?;
        if data.is_dir() {
            let mode = data.permissions().mode() & 0o777;
            let existed = to.symlink_metadata().is_ok();
            self.folder(&to, inside)?;
            for entry in fs::read_dir(from)? {
                let entry = entry?;
                self.one(&entry.path(), &inside.join(entry.file_name()))?;
            }
            // At the end, because the folder may be read-only.
            if !existed {
                fs::set_permissions(&to, Permissions::from_mode(mode))?;
            }
            return Ok(());
        }
        match to.symlink_metadata() {
            Ok(old) if old.is_file() => fs::remove_file(&to)?,
            Ok(_) => {
                let why = "a link or a folder of the project is in its way";
                return Err(problem(inside, why));
            }
            Err(_) => {}
        }
        if data.is_symlink() {
            self.link(from, inside, &to)?;
        } else if data.is_file() {
            let (mut file, mode) = self.open_file(from)?;
            // "New" also means that no link is followed.
            let mut new = OpenOptions::new();
            let mut new = new.write(true).create_new(true).mode(0o600).open(&to)?;
            io::copy(&mut file, &mut new)?;
            new.set_permissions(Permissions::from_mode(mode))?;
        } else {
            return Err(Error::NotInProject(inside.to_owned()));
        }
        self.done.push(inside.to_owned());
        Ok(())
    }

    fn open_file(&self, path: &Path) -> Result<(File, u32)> {
        let outside = || Error::NotInProject(path.to_owned());
        let relative = path
            .strip_prefix(&self.project.folder)
            .map_err(|_| outside())?;
        let mut parts = relative.components();
        let Some(Component::Normal(name)) = parts.next_back() else {
            return Err(outside());
        };
        let flags = OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        // A directory only needs to let us look up the next name.
        #[cfg(target_os = "linux")]
        let search = OFlag::O_PATH;
        #[cfg(target_os = "macos")]
        let search = OFlag::O_SEARCH;
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let search = OFlag::O_RDONLY;
        let directory = flags | search | OFlag::O_DIRECTORY;
        let mut parent =
            open(&self.project.folder, directory, Mode::empty()).map_err(io::Error::from)?;
        for part in parts {
            let Component::Normal(part) = part else {
                return Err(outside());
            };
            parent = openat(&parent, part, directory, Mode::empty()).map_err(io::Error::from)?;
        }
        let file = openat(&parent, name, flags | OFlag::O_NONBLOCK, Mode::empty())
            .map(File::from)
            .map_err(io::Error::from)?;
        let data = file.metadata()?;
        if !data.is_file() {
            return Err(outside());
        }
        Ok((file, data.permissions().mode() & 0o777))
    }

    /// A link inside of a copied folder stays a link, when it leads to the same
    /// place in the workspace.
    fn link(&self, from: &Path, inside: &Path, to: &Path) -> Result<()> {
        let outside = || Error::NotInProject(inside.to_owned());
        self.real(from).ok_or_else(outside)?;
        let target = fs::read_link(from)?;
        let mut depth = inside.components().count() - 1;
        for part in target.components() {
            match part {
                Component::Normal(_) => depth += 1,
                Component::ParentDir if depth > 0 => depth -= 1,
                Component::CurDir => {}
                _ => return Err(outside()),
            }
        }
        Ok(symlink(target, to)?)
    }
}

fn problem(path: &Path, why: &str) -> Error {
    let text = format!(
        "{} cannot be copied into the workspace: {why}",
        path.display()
    );
    Error::Io(io::Error::other(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_copy_source_refuses_links_in_the_resolved_path() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let data = folder.join("data");
        fs::create_dir(&data).unwrap();
        fs::write(data.join("notes"), "a note").unwrap();
        let project = Project {
            git_folder: folder.join(".git"),
            main_branch: "main".into(),
            folder: folder.clone(),
            hidden: vec![],
        };
        let copy = Copy {
            project: &project,
            to: &folder,
            done: vec![],
        };
        assert!(copy.open_file(&data.join("notes")).is_ok());
        symlink("notes", data.join("file-link")).unwrap();
        symlink("data", folder.join("folder-link")).unwrap();
        assert!(copy.open_file(&data.join("file-link")).is_err());
        assert!(copy.open_file(&folder.join("folder-link/notes")).is_err());
        assert!(copy.open_file(&data).is_err());
    }
}
