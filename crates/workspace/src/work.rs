//! Keeps the pictures of a job in the Git folder of its worktree.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::{self, File},
    io::{BufWriter, ErrorKind, Write},
    path::{Path, PathBuf},
};

use crate::{
    Project, Result, Workspace,
    git::{self, Git, Input, line, parts, problem},
    stage::{Ignored, Look, Picture, Scratch, look_with},
};

const STATE: &str = "essorun-run-state";
const OBJECTS: &str = "essorun-run-objects";
const WHAT: &str = "save the work of the run";
const LAST_PICTURE: &str =
    "Essorun used the last saved picture, so files changed by the check can be in the commit.";

pub struct Work<'a> {
    pub project: &'a Project,
    pub workspace: &'a Workspace,
    pub own: &'a Path,
}

pub struct State {
    phase: Phase,
    before: Picture,
    /// The branch at the time of this picture.
    parent: String,
    pub tree: String,
    /// Edits back to the start that still differ from the branch in the picture.
    taken_back: BTreeSet<Vec<u8>>,
    command_ignored: Ignored,
    ignored_at_end: Ignored,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Open,
    Closed,
    ReopenFailed,
}

impl Work<'_> {
    pub fn load(&self) -> Result<Option<State>> {
        let saved = match fs::read(self.own.join(STATE)) {
            Ok(saved) => saved,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let invalid = || {
            problem(
                "read the saved work",
                b"the saved picture is damaged. Your work is still in the workspace",
            )
        };
        let saved = saved.strip_suffix(b"\0").ok_or_else(invalid)?;
        let mut fields = saved.split(|byte| *byte == 0);
        let phase = match fields.next() {
            Some(b"open") => Phase::Open,
            Some(b"closed") => Phase::Closed,
            Some(b"reopen-failed") => Phase::ReopenFailed,
            _ => return Err(invalid()),
        };
        let object = |field: &[u8]| {
            (field.len() == self.workspace.start.len() && field.iter().all(u8::is_ascii_hexdigit))
                .then(|| line(field))
        };
        let mut tree = || fields.next().and_then(object).ok_or_else(invalid);
        let (before, tree) = (tree()?, tree()?);
        let mut read_list = || -> Result<Ignored> {
            let mut list = Ignored::new();
            loop {
                let path = fields.next().ok_or_else(invalid)?;
                if path.is_empty() {
                    return Ok(list);
                }
                let stamp = fields
                    .next()
                    .filter(|stamp| !stamp.is_empty())
                    .ok_or_else(invalid)?;
                list.insert(path.to_vec(), line(stamp));
            }
        };
        let large = read_list()?;
        let command_ignored = read_list()?;
        let ignored_at_end = read_list()?;
        let parent = match fields.next() {
            Some(parent) => object(parent).ok_or_else(invalid)?,
            None => self.workspace.start.clone(),
        };
        let taken_back = fields.map(<[u8]>::to_vec).collect();
        let before = Picture {
            tree: before,
            large,
        };
        Ok(Some(State {
            phase,
            before,
            parent,
            tree,
            taken_back,
            command_ignored,
            ignored_at_end,
        }))
    }

    fn save(&self, state: &State) -> Result<()> {
        let scratch = Scratch::new(self.own)?;
        let path = scratch.0.join(STATE);
        let mut file = BufWriter::new(File::create(&path)?);
        let mode = match state.phase {
            Phase::Open => "open",
            Phase::Closed => "closed",
            Phase::ReopenFailed => "reopen-failed",
        };
        write!(file, "{mode}\0{}\0{}\0", state.before.tree, state.tree)?;
        for list in [
            &state.before.large,
            &state.command_ignored,
            &state.ignored_at_end,
        ] {
            for (path, stamp) in list {
                file.write_all(path)?;
                write!(file, "\0{stamp}\0")?;
            }
            file.write_all(b"\0")?;
        }
        write!(file, "{}\0", state.parent)?;
        for path in &state.taken_back {
            file.write_all(path)?;
            file.write_all(b"\0")?;
        }
        file.flush()?;
        file.get_ref().sync_all()?;
        fs::rename(path, self.own.join(STATE))?;
        Ok(())
    }

    fn git(&self) -> Git {
        let git = Git::new(self.own);
        let objects = self.own.join(OBJECTS);
        if objects.is_dir() {
            git.with_objects(objects)
        } else {
            git
        }
    }

    fn make_store(&self) -> Result<()> {
        let info = self.own.join(OBJECTS).join("info");
        let alternates = info.join("alternates");
        if !alternates.is_file() {
            fs::create_dir_all(&info)?;
            let scratch = Scratch::new(self.own)?;
            let file = scratch.0.join("alternates");
            // Relative to our object store, even when the user moves the project.
            fs::write(&file, "../../../objects\n")?;
            fs::rename(file, alternates)?;
        }
        Ok(())
    }

    pub async fn keep_tree(&self, tree: &str, parent: &str) -> Result<()> {
        let common = Git::new(&self.project.git_folder);
        if common.ask(&["cat-file", "-e", tree]).await?.is_some() {
            return Ok(());
        }
        let scratch = Scratch::new(self.own)?;
        let base = scratch.0.join("work");
        let wanted = format!("{tree}\n^{parent}\n");
        let args = [
            OsStr::new("pack-objects"),
            OsStr::new("--revs"),
            OsStr::new("--quiet"),
            base.as_os_str(),
        ];
        let number = self
            .git()
            .feed(WHAT, &args, Input::Text(wanted.into_bytes()))
            .await?;
        let pack = File::open(scratch.0.join(format!("work-{}.pack", line(&number))))?;
        common
            .feed(
                WHAT,
                &["index-pack", "--stdin", "--strict"],
                Input::File(pack),
            )
            .await?;
        Ok(())
    }

    pub async fn start_tree(&self) -> Result<String> {
        self.tree_of(&self.workspace.start).await
    }

    pub async fn tree_of(&self, commit: &str) -> Result<String> {
        let tree = format!("{commit}^{{tree}}");
        let tree = Git::new(self.own)
            .run(WHAT, &["rev-parse", "--verify", &tree])
            .await?;
        Ok(line(&tree))
    }

    async fn initial(&self) -> Result<State> {
        let tree = self.start_tree().await?;
        let before = Picture {
            tree: tree.clone(),
            large: Default::default(),
        };
        Ok(State {
            phase: Phase::Open,
            before,
            parent: self.workspace.start.clone(),
            tree,
            taken_back: BTreeSet::new(),
            command_ignored: Ignored::new(),
            ignored_at_end: Ignored::new(),
        })
    }

    async fn look(&self) -> Result<Look<'_>> {
        self.make_store()?;
        let branch = format!("refs/heads/{}", self.workspace.branch);
        let git = self.git();
        let parent = git.commit_of(&branch).await?;
        let parent = parent.as_deref().unwrap_or(&self.workspace.start);
        look_with(self.project, &self.workspace.folder, self.own, parent, git).await
    }

    pub async fn begin(&self, after_setup: bool) -> Result<()> {
        let mut state = match self.load()? {
            Some(state) if state.phase != Phase::Open => state,
            None if after_setup => self.initial().await?,
            _ => return Ok(()),
        };
        if state.phase == Phase::ReopenFailed {
            return Err(problem(WHAT, LAST_PICTURE.as_bytes()));
        }
        let picture = async |ignore_errors| {
            let look = self.look().await?;
            let parent = look.parent().to_owned();
            let ignored = look
                .command_ignored(&state.command_ignored, &state.ignored_at_end, &state.before)
                .await?;
            let now = look
                .picture(self.project, &state.before, true, &ignored, ignore_errors)
                .await?;
            Ok::<_, crate::Error>((now, parent, ignored))
        };
        let ((now, parent, ignored), incomplete) = match picture(false).await {
            Ok(picture) => (picture, None),
            Err(error) => match picture(true).await {
                Ok(picture) => (picture, Some(error)),
                Err(_) => {
                    if state.phase != Phase::Closed {
                        return Err(error);
                    }
                    state.phase = Phase::ReopenFailed;
                    self.save(&state)?;
                    return Err(problem(WHAT, format!("{error}. {LAST_PICTURE}").as_bytes()));
                }
            },
        };
        let by_hand = self.edits(&state.parent, &parent).await?;
        self.keep_hand_changes(&mut state, &by_hand).await?;
        state.parent = parent;
        state.before = now;
        state.command_ignored = ignored;
        state.ignored_at_end.clear();
        state.phase = Phase::Open;
        self.save(&state)?;
        incomplete.map_or(Ok(()), Err)
    }

    pub async fn resume(&self) -> Result<bool> {
        let Some(mut state) = self.load()? else {
            return Ok(false);
        };
        if state.phase == Phase::Closed {
            let opened = self.begin(false).await;
            state = self.load()?.unwrap_or(state);
            if state.phase == Phase::Closed {
                opened?;
            }
        }
        if state.phase != Phase::ReopenFailed {
            return Ok(false);
        }
        // Keep the last picture so that edits since it was taken still count.
        state.phase = Phase::Open;
        self.save(&state)?;
        Ok(true)
    }

    pub async fn end(&self, saved: Option<State>) -> Result<State> {
        let mut state = match saved {
            Some(state) => state,
            None => self.initial().await?,
        };
        if state.phase != Phase::Open {
            return Ok(state);
        }
        let look = self.look().await?;
        let parent = look.parent().to_owned();
        state.ignored_at_end = look.ignored().await?;
        let now = look
            .picture(
                self.project,
                &state.before,
                false,
                &state.command_ignored,
                false,
            )
            .await?;
        let by_hand = self.edits(&state.parent, &parent).await?;
        self.keep_hand_changes(&mut state, &by_hand).await?;
        let mut edits = self.edits(&state.before.tree, &now.tree).await?;
        for (path, old) in &state.before.large {
            // An oversized file had no entry in the picture. Its deletion still counts.
            if old.starts_with('!') && !now.large.contains_key(path) {
                edits.entry(path.clone()).or_insert(None);
            }
        }
        state.tree = if state.tree == state.before.tree {
            now.tree.clone()
        } else {
            self.apply(&state.tree, &edits).await?
        };
        if parent != self.workspace.start {
            // A file can be back at its starting point after a commit by hand.
            // Remember that only when the change was seen during this round.
            let left_out = self.edits(&state.tree, &now.tree).await?;
            let undone = self.edits(&parent, &state.tree).await?;
            state.taken_back.extend(undone.into_keys().filter(|path| {
                (edits.contains_key(path) || by_hand.contains_key(path))
                    && !left_out.contains_key(path)
                    && !now
                        .large
                        .get(path)
                        .is_some_and(|stamp| stamp.starts_with('!'))
            }));
        }
        state.parent = parent;
        state.before = now;
        state.phase = Phase::Closed;
        self.save(&state)?;
        Ok(state)
    }

    pub async fn left_out(&self, commit: &str) -> Result<Vec<PathBuf>> {
        let Some(state) = self.load()?.filter(|state| state.phase != Phase::Open) else {
            return Ok(Vec::new());
        };
        look_with(
            self.project,
            &self.workspace.folder,
            self.own,
            commit,
            self.git(),
        )
        .await?
        .left_out(&state.before, &state.tree, commit, &state.command_ignored)
        .await
    }

    pub async fn on_parent(&self, state: &State, parent: &str) -> Result<String> {
        if parent == self.workspace.start && parent == state.parent {
            return Ok(state.tree.clone());
        }
        let mut edits = self.edits(&self.workspace.start, &state.tree).await?;
        if !state.taken_back.is_empty() {
            let undone = self.edits(&state.parent, &state.tree).await?;
            edits.extend(
                undone
                    .into_iter()
                    .filter(|(path, _)| state.taken_back.contains(path)),
            );
        }
        let newer = self.edits(&state.parent, parent).await?;
        edits.retain(|path, _| !newer.contains_key(path));
        self.apply(&self.tree_of(parent).await?, &edits).await
    }

    async fn keep_hand_changes(&self, state: &mut State, by_hand: &Edits) -> Result<()> {
        if !by_hand.is_empty() {
            let mut reset = self.edits(&state.tree, &self.workspace.start).await?;
            reset.retain(|path, _| by_hand.contains_key(path));
            state.tree = self.apply(&state.tree, &reset).await?;
            state.taken_back.retain(|path| !by_hand.contains_key(path));
        }
        Ok(())
    }

    async fn edits(&self, before: &str, now: &str) -> Result<Edits> {
        if before == now {
            return Ok(Edits::new());
        }
        let changes = self
            .git()
            .run(
                WHAT,
                &[
                    "diff-tree",
                    "-r",
                    "--raw",
                    "--no-commit-id",
                    "--no-abbrev",
                    "--no-renames",
                    "--ignore-submodules=none",
                    "-z",
                    before,
                    now,
                ],
            )
            .await?;
        let changes: Vec<_> = parts(&changes).collect();
        changes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[change, path]| {
                let fields: Vec<_> = change.split(|byte| *byte == b' ').collect();
                let [_, mode, _, object, _] = fields.as_slice() else {
                    return Err(problem(WHAT, b"the list of changes is invalid"));
                };
                let entry = (*mode != b"000000").then(|| [*mode, b" ", *object].concat());
                Ok((path.to_vec(), entry))
            })
            .collect()
    }

    async fn apply(&self, base: &str, edits: &Edits) -> Result<String> {
        if edits.is_empty() {
            return Ok(base.to_owned());
        }
        let git = self.git();
        let scratch = Scratch::new(self.own)?;
        let index = scratch.0.join("index");
        let command = |args: &[&str]| {
            let mut command = git.command(args)?;
            command.env("GIT_INDEX_FILE", &index);
            Ok::<_, crate::Error>(command)
        };
        let run = async |args: &[&str], input| {
            let answer = git::run(command(args)?, input).await?;
            if !answer.status.success() {
                return Err(problem(WHAT, &answer.errors));
            }
            Ok(answer.output)
        };
        run(&["read-tree", "-i", "--reset", base], Input::Nothing).await?;
        let mut input = Vec::new();
        let remove = format!("0 {}", "0".repeat(self.workspace.start.len()));
        for (path, entry) in edits
            .iter()
            .filter(|(_, entry)| entry.is_none())
            .chain(edits.iter().filter(|(_, entry)| entry.is_some()))
        {
            input.extend(entry.as_deref().unwrap_or(remove.as_bytes()));
            input.push(b'\t');
            input.extend(path);
            input.push(0);
        }
        run(&["update-index", "-z", "--index-info"], Input::Text(input)).await?;
        let tree = line(&run(&["write-tree"], Input::Nothing).await?);
        // Git removes an existing file when a new path needs it to be a directory.
        if self
            .edits(base, &tree)
            .await?
            .keys()
            .any(|path| !edits.contains_key(path))
        {
            return Err(problem(WHAT, b"a file and a folder need the same path"));
        }
        Ok(tree)
    }
}

type Edits = BTreeMap<Vec<u8>, Option<Vec<u8>>>;
