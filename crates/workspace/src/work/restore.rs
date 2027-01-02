//! Puts the work of the agent back when Essorun ended during a check. Otherwise the
//! next check would see what the first one left behind.
//!
//! What the check left and what the user changed in the meantime look the same. So
//! nothing is deleted: whatever is different goes to a folder outside of the workspace.
//!
//! Each move is one `rename`, and every try first looks what is still different. So
//! after a kill at any moment, the next try does only the rest. The files that come
//! back are written in full, outside of the workspace, before the first move.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::OsStr,
    fs::{self, DirBuilder, File},
    io::{self, ErrorKind, Write},
    os::{
        fd::OwnedFd,
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt},
        },
    },
    path::{Component, Path, PathBuf},
};

use nix::{
    errno::Errno,
    fcntl::{AtFlags, OFlag, open, openat, renameat},
    sys::stat::{Mode, fstatat, mkdirat},
    unistd::{UnlinkatFlags, unlinkat},
};

use super::{Phase, State, WHAT, Work};
use crate::{
    Result,
    git::{self, Input, parts, problem},
    large,
    place::must_be_settled,
    remove_tree,
    stage::{self, Scratch, entries, parents},
    testing_point as point,
};

/// All folders of the workspace when the work was closed. Git does not record them.
const FOLDERS: &str = "essorun-run-folders";
/// The files that come back wait here.
const READY: &str = "ready";

/// What is different from the work of the agent after a check was cut off.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Leftovers {
    /// Something has to leave the workspace.
    pub moves: bool,
    /// Nobody has the old content of these, so they stay as they are.
    pub stay: Vec<PathBuf>,
}

#[derive(Default)]
struct Plan {
    /// Files and whole folders that leave the workspace.
    away: BTreeSet<Vec<u8>>,
    /// Files that come back.
    back: BTreeSet<Vec<u8>>,
    /// Folders that come back.
    folders: BTreeSet<Vec<u8>>,
    stay: BTreeSet<Vec<u8>>,
}

impl Work<'_> {
    /// Remembers the folders. Those with ignored files are in the other list.
    pub(super) async fn save_folders(&self, state: &State) -> Result<()> {
        let known: HashSet<_> = state
            .ignored_at_end
            .keys()
            .flat_map(|path| parents(path))
            .collect();
        let mut list = Vec::new();
        for path in self.folders().await? {
            if !known.contains(path.as_slice()) {
                list.extend(path);
                list.push(0);
            }
        }
        let scratch = Scratch::new(self.own)?;
        let path = scratch.0.join(FOLDERS);
        let mut file = File::create(&path)?;
        file.write_all(&list)?;
        file.sync_all()?;
        Ok(fs::rename(path, self.own.join(FOLDERS))?)
    }

    /// Every folder in the workspace, the upper ones first. Other Git projects and
    /// submodules are in the list, but not what is in them.
    async fn folders(&self) -> Result<Vec<Vec<u8>>> {
        let submodules = self.project.submodules(&self.workspace.start).await?;
        let top = self.workspace.folder.clone();
        crate::blocking(move || {
            let (mut found, mut waiting) = (Vec::new(), vec![PathBuf::new()]);
            while let Some(folder) = waiting.pop() {
                // What nobody can read now, nobody could read before.
                let Ok(all) = fs::read_dir(top.join(&folder)) else {
                    continue;
                };
                for entry in all {
                    let entry = entry?;
                    if !entry.file_type()?.is_dir() || entry.file_name() == ".git" {
                        continue;
                    }
                    let path = folder.join(entry.file_name());
                    let is_other = top.join(&path).join(".git").symlink_metadata().is_ok();
                    found.push(path.as_os_str().as_bytes().to_vec());
                    if !is_other && !submodules.contains(&path) {
                        waiting.push(path);
                    }
                }
            }
            found.sort_unstable();
            Ok(found)
        })
        .await
    }

    /// Looks what an interrupted check left behind. `None` when there was no such check,
    /// or nothing is different. `check_has_ended` is false when it may still run.
    pub async fn leftovers(&self, check_has_ended: bool) -> Result<Option<Leftovers>> {
        let Some(mut state) = self.load()? else {
            return Ok(None);
        };
        match state.phase {
            Phase::Closed => {
                // After a problem, "try again" has to come back here.
                state.phase = Phase::MustRestore;
                self.save(&state)?;
            }
            Phase::MustRestore => {}
            Phase::Open | Phase::ReopenFailed => return Ok(None),
        }
        if !check_has_ended {
            return Err(problem(
                "put the agent's work back",
                b"programs from before the last start of Essorun may still run in the workspace. \
                  End them, start Essorun again, and try again",
            ));
        }
        must_be_settled(self.own, self.workspace)?;
        let plan = self.plan(&state).await?;
        if plan.away.is_empty() && plan.back.is_empty() && plan.folders.is_empty() {
            state.phase = Phase::Closed;
            self.save(&state)?;
            if plan.stay.is_empty() {
                return Ok(None);
            }
        }
        Ok(Some(Leftovers {
            moves: !plan.away.is_empty(),
            stay: plan.stay.iter().map(|path| path_of(path)).collect(),
        }))
    }

    /// Moves everything that is different to a new folder in `place`, and puts the work
    /// back. Tell the user before. After an error, the workspace is as it was.
    pub async fn restore(&self, place: &Path) -> Result<()> {
        let Some(mut state) = self
            .load()?
            .filter(|state| state.phase == Phase::MustRestore)
        else {
            return Ok(());
        };
        point("restore-begins");
        must_be_settled(self.own, self.workspace)?;
        let plan = self.plan(&state).await?;
        make(place)?;
        let moved = self.exchange(&state, plan, place).await;
        // Works only when nothing was ever moved.
        let _ = fs::remove_dir(place);
        moved?;
        point("restore-ends");
        state.phase = Phase::Closed;
        self.save(&state)
    }

    async fn exchange(&self, state: &State, plan: Plan, place: &Path) -> Result<()> {
        let top = self.workspace.folder.clone();
        let (place, ready) = (place.to_owned(), place.join(READY));
        // Left from a try that was cut off. These files are only copies.
        remove_tree(&ready)?;
        if top.metadata()?.dev() != place.metadata()?.dev() {
            return Err(cannot(&place, "it is on another disk than the workspace"));
        }
        make(&ready)?;
        let moved = match self.write_ready(&state.before.tree, &plan, &ready).await {
            Ok(()) => {
                let ready = ready.clone();
                crate::blocking(move || carry_out(&top, &place, &ready, &plan)).await
            }
            Err(error) => Err(cannot(&place, &error.to_string())),
        };
        let _ = remove_tree(&ready);
        moved
    }

    async fn write_ready(&self, tree: &str, plan: &Plan, ready: &Path) -> Result<()> {
        if plan.back.is_empty() {
            return Ok(());
        }
        stage::write_files(self.project, ready, self.own, &self.git(), tree, &plan.back).await?;
        for path in &plan.back {
            ready.join(path_of(path)).symlink_metadata()?;
        }
        Ok(())
    }

    async fn plan(&self, state: &State) -> Result<Plan> {
        let look = self.look().await?;
        let parent = look.parent().to_owned();
        let ignored = look.ignored().await?;
        let old = &state.before;
        let now = look
            .picture(self.project, old, true, &state.command_ignored, false)
            .await?;
        let before = entries(&self.git(), &old.tree).await?;
        // These are certainly from the user.
        let by_hand = self.edits(&state.parent, &parent).await?;
        // Git ignored it then, or it was there already and did not count.
        let was_ignored = |path: &Vec<u8>| {
            state.ignored_at_end.contains_key(path) || state.command_ignored.contains_key(path)
        };

        let mut changed: BTreeSet<_> = self
            .edits(&old.tree, &now.tree)
            .await?
            .into_keys()
            .collect();
        // Files that are too large for the picture.
        for (one, other) in [(&now.large, &old.large), (&old.large, &now.large)] {
            let different = one
                .iter()
                .filter(|(path, stamp)| stamp.starts_with('!') && other.get(*path) != Some(stamp));
            changed.extend(different.map(|(path, _)| path.clone()));
        }
        changed.extend(ignored.into_keys().filter(|path| !was_ignored(path)));
        changed.retain(|path| !by_hand.contains_key(path));

        let mut plan = Plan::default();
        for path in changed {
            let large = old.large.get(&path).and_then(|old| old.strip_prefix('!'));
            if let Some(large) = large {
                if stage::stamp(&self.workspace.folder, &path).as_deref() != Some(large) {
                    plan.stay.insert(path);
                }
            } else if before.contains_key(&path) {
                plan.back.insert(path.clone());
                plan.away.insert(path);
            } else if !was_ignored(&path) {
                plan.away.insert(path);
            }
        }
        // Nobody has the old content of an ignored file.
        let differs = |path: &[u8], old: &String| {
            stage::ignored_stamp(&self.workspace.folder, path).as_ref() != Some(old)
        };
        let ignored = state.ignored_at_end.iter();
        let ignored = ignored.filter(|(path, old)| differs(path, old));
        plan.stay.extend(ignored.map(|(path, _)| path.clone()));
        for path in self.lfs_content(&before, &plan.back).await? {
            plan.back.remove(&path);
            plan.away.remove(&path);
            plan.stay.insert(path);
        }

        // After a try that was cut off, some are gone already.
        plan.away.retain(|path| {
            let path = self.workspace.folder.join(path_of(path));
            path.symlink_metadata().is_ok()
        });

        // An older Essorun did not save the folders. Then only files move.
        let saved = match fs::read(self.own.join(FOLDERS)) {
            Ok(saved) => saved,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(plan),
            Err(error) => return Err(error.into()),
        };
        let saved: HashSet<&[u8]> = parts(&saved).collect();
        let others: HashSet<_> = state
            .ignored_at_end
            .keys()
            .chain(by_hand.keys())
            .flat_map(|path| parents(path))
            .collect();
        let (mut new, mut there) = (HashSet::new(), HashSet::new());
        for path in self.folders().await? {
            let was_there = saved.contains(path.as_slice()) || others.contains(path.as_slice());
            if !was_there && !parents(&path).any(|above| new.contains(above)) {
                new.insert(path.clone());
            }
            there.insert(path);
        }
        // A new folder leaves as a whole, with everything in it.
        plan.away
            .retain(|path| !parents(path).any(|above| new.contains(above)));
        plan.away.extend(new);
        plan.folders = saved
            .into_iter()
            .filter(|path| !there.contains(*path) && !by_hand.contains_key(*path))
            .filter(|path| !parents(path).any(|above| by_hand.contains_key(above)))
            .map(<[u8]>::to_vec)
            .collect();
        Ok(plan)
    }

    /// Git has only a small text in place of these files, and it is not what the agent
    /// left. At the start of a workspace all of them are such texts.
    async fn lfs_content(
        &self,
        before: &HashMap<Vec<u8>, Vec<u8>>,
        back: &BTreeSet<Vec<u8>>,
    ) -> Result<Vec<Vec<u8>>> {
        let git = self.git();
        let start = entries(&git, &self.workspace.start).await?;
        let mut wanted = Vec::new();
        for path in back {
            let entry = &before[path];
            if start.get(path) != Some(entry) && entry.starts_with(b"100") {
                let number = entry.split(|byte| matches!(byte, b' ' | b'\t')).nth(2);
                wanted.push((path, git::line(number.unwrap_or_default())));
            }
        }
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let numbers: String = wanted.iter().flat_map(|(_, one)| [one, "\n"]).collect();
        let sizes = ["cat-file", "--batch-check=%(objectsize)"];
        let sizes = git
            .feed(WHAT, &sizes, Input::Text(numbers.into_bytes()))
            .await?;
        let mut found = Vec::new();
        for ((path, number), size) in wanted.into_iter().zip(git::line(&sizes).lines()) {
            if size.parse().is_ok_and(|size: u64| size <= large::LONGEST)
                && large::is_pointer(&git.run(WHAT, &["cat-file", "blob", &number]).await?)
            {
                found.push(path.clone());
            }
        }
        Ok(found)
    }
}

fn path_of(path: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(path))
}

fn make(folder: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => {
            return Err(cannot(folder, &error.to_string()));
        }
        _ => {}
    }
    if !folder.symlink_metadata()?.is_dir() {
        return Err(cannot(folder, "it is not a folder"));
    }
    Ok(())
}

fn cannot(place: &Path, why: &str) -> crate::Error {
    crate::Error::Io(io::Error::other(format!(
        "what the check left behind could not be moved to {}: {why}. Nothing in the workspace was \
         changed",
        place.display()
    )))
}

fn carry_out(top: &Path, place: &Path, ready: &Path, plan: &Plan) -> Result<()> {
    let folder = match plan.away.is_empty() {
        true => None,
        false => Some(new_folder(place).map_err(|error| cannot(place, &error.to_string()))?),
    };
    let moved = (|| {
        let (top, ready) = (open_folder(top)?, open_folder(ready)?);
        let away = folder.as_deref().map(open_folder).transpose()?;
        let mut done = Done::default();
        let Err(error) = done.all(&top, away.as_ref(), &ready, plan) else {
            return Ok(());
        };
        done.take_back().map_err(|second| {
            io::Error::other(format!(
                "{error}. Some of it could not be put back either: {second}"
            ))
        })?;
        Err(error)
    })();
    match (moved, folder) {
        (Ok(()), _) => Ok(()),
        // When something could not be taken back, the folder is not empty.
        (Err(error), Some(folder)) if fs::remove_dir(&folder).is_err() => {
            Err(crate::Error::Io(io::Error::other(format!(
                "what the check left behind could not be moved: {error}. A part of it is in {}",
                folder.display()
            ))))
        }
        (Err(error), _) => Err(cannot(place, &error.to_string())),
    }
}

/// Each try gets its own number, so a name can never be there already.
fn new_folder(place: &Path) -> io::Result<PathBuf> {
    let mut last = 0;
    for entry in fs::read_dir(place)? {
        let name = entry?.file_name();
        last = last.max(
            name.to_str()
                .and_then(|name| name.parse().ok())
                .unwrap_or(0),
        );
    }
    let folder = place.join((last + 1_u32).to_string());
    DirBuilder::new().mode(0o700).create(&folder)?;
    Ok(folder)
}

const FOLDER: OFlag = OFlag::O_DIRECTORY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

fn open_folder(path: &Path) -> io::Result<OwnedFd> {
    Ok(open(path, FOLDER, Mode::empty())?)
}

/// Everything that was done, so that it can be taken back after a problem.
#[derive(Default)]
struct Done<'a>(Vec<Step<'a>>);

enum Step<'a> {
    Moved {
        from: &'a OwnedFd,
        to: &'a OwnedFd,
        path: PathBuf,
    },
    Made {
        at: &'a OwnedFd,
        path: PathBuf,
    },
}

impl<'a> Done<'a> {
    fn all(
        &mut self,
        top: &'a OwnedFd,
        away: Option<&'a OwnedFd>,
        ready: &'a OwnedFd,
        plan: &Plan,
    ) -> io::Result<()> {
        if let Some(away) = away {
            for path in &plan.away {
                self.rename(top, away, &path_of(path))?;
                point("moved-away");
            }
        }
        for path in &plan.back {
            self.rename(ready, top, &path_of(path))?;
            point("put-back");
        }
        for path in &plan.folders {
            self.parent(top, &path_of(path).join("x"), true)?;
        }
        Ok(())
    }

    /// Does nothing when it is not there. Never replaces anything.
    fn rename(&mut self, from: &'a OwnedFd, to: &'a OwnedFd, path: &Path) -> io::Result<()> {
        let Some((old, name)) = self.parent(from, path, false)? else {
            return Ok(());
        };
        if !exists(&old, name)? {
            return Ok(());
        }
        let Some((new, name)) = self.parent(to, path, true)? else {
            return Err(Errno::ENOENT.into());
        };
        if exists(&new, name)? {
            return Err(Errno::EEXIST.into());
        }
        renameat(&old, name, &new, name)?;
        let path = path.to_owned();
        self.0.push(Step::Moved { from, to, path });
        Ok(())
    }

    /// Opens the folder above a path, step by step, and never goes through a link. With
    /// `makes`, folders that are missing are made.
    fn parent<'p>(
        &mut self,
        top: &'a OwnedFd,
        path: &'p Path,
        makes: bool,
    ) -> io::Result<Option<(OwnedFd, &'p OsStr)>> {
        let mut folder = top.try_clone()?;
        let mut so_far = PathBuf::new();
        let mut names = path.components();
        let Some(Component::Normal(last)) = names.next_back() else {
            return Err(Errno::EINVAL.into());
        };
        for name in names {
            let Component::Normal(name) = name else {
                return Err(Errno::EINVAL.into());
            };
            so_far.push(name);
            folder = match openat(&folder, name, FOLDER, Mode::empty()) {
                Ok(next) => next,
                Err(Errno::ENOENT) if makes => {
                    mkdirat(&folder, name, Mode::S_IRWXU)?;
                    let path = so_far.clone();
                    self.0.push(Step::Made { at: top, path });
                    openat(&folder, name, FOLDER, Mode::empty())?
                }
                Err(Errno::ENOENT | Errno::ENOTDIR | Errno::ELOOP) if !makes => return Ok(None),
                Err(error) => return Err(error.into()),
            };
        }
        Ok(Some((folder, last)))
    }

    fn take_back(mut self) -> io::Result<()> {
        while let Some(step) = self.0.pop() {
            let mut look = Done::default();
            match step {
                Step::Moved { from, to, path } => {
                    let old = look.parent(from, &path, false)?;
                    let new = look.parent(to, &path, false)?;
                    let (Some((old, name)), Some((new, _))) = (old, new) else {
                        return Err(Errno::ENOENT.into());
                    };
                    renameat(&new, name, &old, name)?;
                }
                Step::Made { at, path } => {
                    if let Some((folder, name)) = look.parent(at, &path, false)? {
                        unlinkat(&folder, name, UnlinkatFlags::RemoveDir)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn exists(folder: &OwnedFd, name: &OsStr) -> io::Result<bool> {
    match fstatat(folder, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::ENOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
