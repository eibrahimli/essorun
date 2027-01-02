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
    mem,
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
    sys::stat::{Mode, SFlag, fstatat, mkdirat},
    unistd::{UnlinkatFlags, unlinkat},
};

use super::{Phase, State, WHAT, Work};
use crate::{
    Result,
    copy::copied,
    git::{self, Input, problem},
    large,
    place::must_be_settled,
    remove_tree,
    stage::{self, Scratch, entries, parents},
    testing_point as point,
};

/// What Git does not tell about the workspace when the work was closed: see
/// [`Work::save_unseen`].
const UNSEEN: &str = "essorun-run-unseen";
/// The files that come back wait here.
const READY: &str = "ready";

/// What is different from the work of the agent after a check was cut off.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Leftovers {
    /// Something has to leave the workspace.
    pub moves: bool,
    /// These cannot be put back, so they stay as they are.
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
    /// Remembers what [`Self::unseen`] finds. Folders with ignored files are in the other
    /// list. After an empty part come the copied files that Git does not ignore, each with
    /// a stamp.
    pub(super) async fn save_unseen(&self, state: &State) -> Result<()> {
        let known: HashSet<_> = state
            .ignored_at_end
            .keys()
            .flat_map(|path| parents(path))
            .collect();
        let mut list = Vec::new();
        for entry in self.unseen().await? {
            if !entry
                .strip_suffix(b"/")
                .is_some_and(|folder| known.contains(folder))
            {
                list.extend(entry);
                list.push(0);
            }
        }
        list.push(0);
        for path in copied(self.own)? {
            if !state.ignored_at_end.contains_key(&path) {
                let stamp = self.stamp(&path);
                list.extend(path);
                list.extend(format!("\0{stamp}\0").bytes());
            }
        }
        let scratch = Scratch::new(self.own)?;
        let path = scratch.0.join(UNSEEN);
        let mut file = File::create(&path)?;
        file.write_all(&list)?;
        file.sync_all()?;
        Ok(fs::rename(path, self.own.join(UNSEEN))?)
    }

    fn stamp(&self, path: &[u8]) -> String {
        stage::ignored_stamp(&self.workspace.folder, path).unwrap_or_else(|| "-".into())
    }

    /// What Git never lists. Folders have a slash at the end, and come before what is in
    /// them. Then there are named pipes and the like, and every ".git" that is not ours.
    /// What is in other Git projects and submodules is not in the list.
    async fn unseen(&self) -> Result<Vec<Vec<u8>>> {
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
                    let kind = entry.file_type()?;
                    let path = folder.join(entry.file_name());
                    let name = path.as_os_str().as_bytes();
                    if entry.file_name() == ".git" {
                        if !folder.as_os_str().is_empty() {
                            found.push(name.to_vec());
                        }
                    } else if kind.is_dir() {
                        found.push([name, b"/"].concat());
                        let is_other = top.join(&path).join(".git").symlink_metadata().is_ok();
                        if is_other {
                            found.push([name, b"/.git"].concat());
                        } else if !submodules.contains(&path) {
                            waiting.push(path);
                        }
                    } else if !kind.is_file() && !kind.is_symlink() {
                        found.push(name.to_vec());
                    }
                }
            }
            found.sort_unstable();
            Ok(found)
        })
        .await
    }

    /// A check begins. Save this before it starts: when Essorun ends now, the work has to
    /// come back first, whatever fails then. Take it back when the check has ended.
    pub async fn mark_check(&self, runs: bool) -> Result<()> {
        let (from, to) = match runs {
            true => (Phase::Closed, Phase::MustRestore),
            false => (Phase::MustRestore, Phase::Closed),
        };
        if let Some(mut state) = self.load()?.filter(|state| state.phase == from) {
            state.phase = to;
            self.save(&state)?;
        }
        Ok(())
    }

    /// Looks what an interrupted check left behind. `None` when there was no such check,
    /// or nothing is different. `check_has_ended` is false when it may still run.
    pub async fn leftovers(&self, check_has_ended: bool) -> Result<Option<Leftovers>> {
        let Some(mut state) = self.load()? else {
            return Ok(None);
        };
        match state.phase {
            Phase::Closed => {
                // The check has ended, but Essorun ended before it could save that.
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
        let new_ignored: Vec<_> = ignored
            .into_keys()
            .filter(|path| !was_ignored(path))
            .collect();
        changed.extend(new_ignored.iter().cloned());
        changed.retain(|path| !by_hand.contains_key(path));

        let is_new_ignored: HashSet<_> = new_ignored.into_iter().collect();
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
        let ignored = state.ignored_at_end.iter();
        let ignored: HashSet<_> = ignored
            .filter(|(path, old)| self.stamp(path) != **old)
            .map(|(path, _)| path.as_slice())
            .collect();
        // The journal of a database belongs to it. Without it, the database is damaged.
        let belongs = |path: &Vec<u8>| {
            let name = path
                .iter()
                .rposition(|byte| *byte == b'/')
                .map_or(0, |at| at + 1);
            if is_new_ignored.contains(path) {
                return (name + 1..path.len()).any(|end| ignored.contains(&path[..end]));
            }
            // With "*.db" in .gitignore, Git does not ignore the journal.
            let database = ["-journal", "-wal", "-shm"]
                .iter()
                .find_map(|end| path.strip_suffix(end.as_bytes()));
            !plan.back.contains(path) && database.is_some_and(|path| ignored.contains(path))
        };
        let (belong, away) = mem::take(&mut plan.away).into_iter().partition(belongs);
        plan.away = away;
        plan.stay.extend::<BTreeSet<_>>(belong);
        plan.stay.extend(ignored.iter().map(|path| path.to_vec()));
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

        let saved = match fs::read(self.own.join(UNSEEN)) {
            Ok(saved) => saved,
            // The check began with an older Essorun. Then only files move.
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(plan),
            Err(error) => return Err(error.into()),
        };
        let mut saved = saved.split(|byte| *byte == 0);
        let unseen: HashSet<&[u8]> = saved
            .by_ref()
            .take_while(|entry| !entry.is_empty())
            .collect();
        while let (Some(path), Some(stamp)) = (saved.next(), saved.next()) {
            if self.stamp(path).as_bytes() != stamp && !by_hand.contains_key(path) {
                plan.stay.insert(path.to_vec());
            }
        }
        let others: HashSet<_> = state
            .ignored_at_end
            .keys()
            .chain(by_hand.keys())
            .flat_map(|path| parents(path))
            .collect();
        let (mut new, mut there) = (HashSet::new(), HashSet::new());
        for entry in self.unseen().await? {
            let folder = entry.strip_suffix(b"/");
            let path = folder.unwrap_or(&entry);
            if !unseen.contains(entry.as_slice())
                && !folder.is_some_and(|folder| others.contains(folder))
                && !parents(path).any(|above| new.contains(above))
            {
                if path.ends_with(b"/.git") {
                    plan.stay.insert(path.to_vec());
                } else {
                    new.insert(path.to_vec());
                }
            }
            there.insert(entry);
        }
        // A new folder leaves as a whole, with everything in it.
        plan.away
            .retain(|path| !parents(path).any(|above| new.contains(above)));
        plan.away.extend(new);
        for entry in unseen.into_iter().filter(|entry| !there.contains(*entry)) {
            let folder = entry.strip_suffix(b"/");
            let path = folder.unwrap_or(entry);
            if by_hand.contains_key(path) || parents(path).any(|above| by_hand.contains_key(above))
            {
                continue;
            }
            match folder {
                Some(folder) => plan.folders.insert(folder.to_vec()),
                None => plan.stay.insert(path.to_vec()),
            };
        }
        Ok(plan)
    }

    /// Git has only a small text in place of these files. The setup or the agent can have
    /// loaded the content, and nobody knows that any more.
    async fn lfs_content(
        &self,
        before: &HashMap<Vec<u8>, Vec<u8>>,
        back: &BTreeSet<Vec<u8>>,
    ) -> Result<Vec<Vec<u8>>> {
        let git = self.git();
        let mut wanted = Vec::new();
        for path in back {
            let entry = &before[path];
            if entry.starts_with(b"100") {
                let number = entry.split(|byte| matches!(byte, b' ' | b'\t')).nth(2);
                wanted.push((path, git::line(number.unwrap_or_default())));
            }
        }
        let ask = async |how: &str, files: &[(&Vec<u8>, String)]| {
            if files.is_empty() {
                return Ok(Vec::new());
            }
            let numbers: String = files.iter().flat_map(|(_, one)| [one, "\n"]).collect();
            let input = Input::Text(numbers.into_bytes());
            git.feed(WHAT, &["cat-file", how], input).await
        };
        let sizes = ask("--batch-check=%(objectsize)", &wanted).await?;
        let sizes = git::line(&sizes);
        let mut sizes = sizes.lines();
        wanted.retain(|_| {
            let size = sizes.next().and_then(|size| size.parse::<u64>().ok());
            size.is_some_and(|size| size <= large::LONGEST)
        });
        // Each answer is its size, the content, and the end of a line.
        let texts = ask("--batch=%(objectsize)", &wanted).await?;
        let (mut texts, mut found) = (texts.as_slice(), Vec::new());
        for (path, _) in wanted {
            let text = texts
                .iter()
                .position(|byte| *byte == b'\n')
                .and_then(|end| {
                    let size: usize = git::line(&texts[..end]).parse().ok()?;
                    texts = &texts[end + 1..];
                    let text = texts.get(..size)?;
                    texts = texts.get(size + 1..)?;
                    Some(text)
                });
            let text =
                text.ok_or_else(|| problem(WHAT, b"Git gave an answer that makes no sense"))?;
            if large::is_pointer(text) {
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
    let cannot = |error: io::Error| cannot(place, &error.to_string());
    let folder = match plan.away.is_empty() {
        true => None,
        false => Some(next_folder(place).map_err(cannot)?),
    };
    if let Some(folder) = &folder {
        let made = DirBuilder::new().mode(0o700).create(folder);
        made.map_err(cannot)?;
    }
    let opened = (|| {
        let away = folder.as_deref().map(open_folder).transpose()?;
        io::Result::Ok((open_folder(top)?, open_folder(ready)?, away))
    })();
    let (error, is_undone) = match &opened {
        Ok((top, ready, away)) => {
            let mut done = Done::default();
            match done.all(top, away.as_ref(), ready, plan) {
                Ok(()) => return Ok(()),
                Err(error) => (error, done.take_back()),
            }
        }
        Err(error) => (io::Error::other(error.to_string()), true),
    };
    if is_undone {
        if let Some(folder) = folder {
            let _ = fs::remove_dir(folder);
        }
        return Err(cannot(error));
    }
    // Somebody can have changed a file in there just now. So it is not deleted.
    if let Ok(next) = next_folder(place) {
        let _ = fs::rename(ready, next);
    }
    Err(crate::Error::Io(io::Error::other(format!(
        "Essorun had to stop in the middle: {error}. Not everything could be taken back, because \
         something has changed since. Nothing was deleted. What was moved is in {}. The next try \
         does the rest",
        place.display()
    ))))
}

/// Each one gets its own number, so a name can never be there already.
fn next_folder(place: &Path) -> io::Result<PathBuf> {
    let mut last = 0;
    for entry in fs::read_dir(place)? {
        let name = entry?.file_name();
        let number = name.to_str().and_then(|name| name.parse().ok());
        last = last.max(number.unwrap_or(0));
    }
    Ok(place.join((last + 1_u32).to_string()))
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
        stamp: String,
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
        let stamp = stamp(&old, name)?;
        rename_new(&old, &new, name)?;
        let path = path.to_owned();
        self.0.push(Step::Moved {
            from,
            to,
            path,
            stamp,
        });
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

    /// Says whether everything is as it was. What somebody saved in the meantime is never
    /// replaced and never moved.
    fn take_back(mut self) -> bool {
        let mut is_undone = true;
        while let Some(step) = self.0.pop() {
            is_undone &= step.take_back().unwrap_or(false);
        }
        is_undone
    }
}

impl Step<'_> {
    fn take_back(self) -> io::Result<bool> {
        let mut look = Done::default();
        match self {
            Step::Moved {
                from,
                to,
                path,
                stamp: was,
            } => {
                let old = look.parent(from, &path, false)?;
                let new = look.parent(to, &path, false)?;
                let (Some((old, name)), Some((new, _))) = (old, new) else {
                    return Ok(false);
                };
                if stamp(&new, name)? != was {
                    return Ok(false);
                }
                rename_new(&new, &old, name)?;
                // Somebody could have saved it just before the move.
                let is_same = stamp(&old, name)? == was;
                if !is_same {
                    rename_new(&old, &new, name)?;
                }
                Ok(is_same)
            }
            Step::Made { at, path } => {
                if let Some((folder, name)) = look.parent(at, &path, false)? {
                    unlinkat(&folder, name, UnlinkatFlags::RemoveDir)?;
                }
                Ok(true)
            }
        }
    }
}

/// Changes when somebody saves the file, but not when it moves.
fn stamp(folder: &OwnedFd, name: &OsStr) -> io::Result<String> {
    let data = fstatat(folder, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
    if data.st_mode & SFlag::S_IFMT.bits() == SFlag::S_IFDIR.bits() {
        return Ok(data.st_ino.to_string());
    }
    Ok(format!(
        "{} {} {} {}",
        data.st_ino, data.st_size, data.st_mtime, data.st_mtime_nsec
    ))
}

/// Moves it to the same name in another folder, and never replaces what is there.
fn rename_new(from: &OwnedFd, to: &OwnedFd, name: &OsStr) -> io::Result<()> {
    match rename_exclusive(from, to, name) {
        // This disk cannot do it in one step.
        Err(Errno::EINVAL | Errno::ENOSYS | Errno::ENOTSUP) => {
            if exists(to, name)? {
                return Err(Errno::EEXIST.into());
            }
            Ok(renameat(from, name, to, name)?)
        }
        done => Ok(done?),
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn rename_exclusive(from: &OwnedFd, to: &OwnedFd, name: &OsStr) -> nix::Result<()> {
    use nix::fcntl::{RenameFlags, renameat2};
    renameat2(from, name, to, name, RenameFlags::RENAME_NOREPLACE)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn rename_exclusive(from: &OwnedFd, to: &OwnedFd, name: &OsStr) -> nix::Result<()> {
    use nix::{NixPath, libc};
    use std::os::fd::AsRawFd;
    let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
    // The folders stay open during the call, and the name ends with a zero byte.
    let done = name.with_nix_path(|name| unsafe {
        libc::renameatx_np(from, name.as_ptr(), to, name.as_ptr(), libc::RENAME_EXCL)
    })?;
    Errno::result(done).map(drop)
}

#[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos")))]
fn rename_exclusive(_: &OwnedFd, _: &OwnedFd, _: &OsStr) -> nix::Result<()> {
    Err(Errno::ENOSYS)
}

fn exists(folder: &OwnedFd, name: &OsStr) -> io::Result<bool> {
    match fstatat(folder, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::ENOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
