//! Keeps the pictures of a job in the Git folder of its worktree.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use crate::{
    Project, Result, Workspace,
    git::{self, Git, Input, line, parts, problem},
    stage::{Picture, Scratch, look_with},
};

const STATE: &str = "essorun-run-state";
const OBJECTS: &str = "essorun-run-objects";
const WHAT: &str = "save the work of the run";

pub struct Work<'a> {
    pub project: &'a Project,
    pub workspace: &'a Workspace,
    pub own: &'a Path,
}

pub struct State {
    open: bool,
    before: Picture,
    pub tree: String,
}

impl Work<'_> {
    pub fn load(&self) -> Result<Option<State>> {
        let saved = match fs::read(self.own.join(STATE)) {
            Ok(saved) => saved,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let invalid = || problem(WHAT, b"the saved state is invalid");
        let mut fields = parts(&saved);
        let open = match fields.next() {
            Some(b"open") => true,
            Some(b"closed") => false,
            _ => return Err(invalid()),
        };
        let mut tree = || {
            fields
                .next()
                .filter(|field| {
                    field.len() == self.workspace.start.len()
                        && field.iter().all(u8::is_ascii_hexdigit)
                })
                .map(line)
                .ok_or_else(invalid)
        };
        let (before, tree) = (tree()?, tree()?);
        let files: Vec<_> = fields.collect();
        let (files, rest) = files.as_chunks::<2>();
        if !rest.is_empty() {
            return Err(invalid());
        }
        let large = files
            .iter()
            .map(|[path, stamp]| (path.to_vec(), line(stamp)))
            .collect();
        let before = Picture {
            tree: before,
            large,
        };
        Ok(Some(State { open, before, tree }))
    }

    fn save(&self, state: &State) -> Result<()> {
        let scratch = Scratch::new(self.own)?;
        let path = scratch.0.join(STATE);
        let mut file = File::create(&path)?;
        let mode = if state.open { "open" } else { "closed" };
        write!(file, "{mode}\0{}\0{}\0", state.before.tree, state.tree)?;
        for (path, stamp) in &state.before.large {
            file.write_all(path)?;
            write!(file, "\0{stamp}\0")?;
        }
        file.sync_all()?;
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
            open: true,
            before,
            tree,
        })
    }

    async fn picture(&self, before: &Picture, from_command: bool) -> Result<Picture> {
        self.make_store()?;
        let branch = format!("refs/heads/{}", self.workspace.branch);
        let git = self.git();
        let parent = git.commit_of(&branch).await?;
        let parent = parent.as_deref().unwrap_or(&self.workspace.start);
        look_with(self.project, &self.workspace.folder, self.own, parent, git)
            .await?
            .picture(self.project, Some(before), from_command)
            .await
    }

    pub async fn begin(&self, after_setup: bool) -> Result<()> {
        let mut state = match self.load()? {
            Some(state) if !state.open => state,
            None if after_setup => self.initial().await?,
            _ => return Ok(()),
        };
        state.before = self.picture(&state.before, true).await?;
        state.open = true;
        self.save(&state)
    }

    pub async fn end(&self, saved: Option<State>) -> Result<State> {
        let mut state = match saved {
            Some(state) => state,
            None => self.initial().await?,
        };
        if !state.open {
            return Ok(state);
        }
        let now = self.picture(&state.before, false).await?;
        state.tree = if state.tree == state.before.tree {
            now.tree.clone()
        } else {
            let mut edits = self.edits(&state.before.tree, &now.tree).await?;
            for (path, old) in &state.before.large {
                // An oversized file had no entry in the picture. Its deletion still counts.
                if old.starts_with('!') && !now.large.contains_key(path) {
                    edits.entry(path.clone()).or_insert(None);
                }
            }
            self.apply(&state.tree, &edits).await?
        };
        state.before = now;
        state.open = false;
        self.save(&state)?;
        Ok(state)
    }

    pub async fn left_out(&self, commit: &str) -> Result<Vec<PathBuf>> {
        let Some(state) = self.load()?.filter(|state| !state.open) else {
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
        .left_out(&state.before, &state.tree, commit)
        .await
    }

    pub async fn on_parent(&self, tree: &str, parent: &str) -> Result<String> {
        if parent == self.workspace.start {
            return Ok(tree.to_owned());
        }
        let edits = self.edits(&self.workspace.start, tree).await?;
        self.apply(&self.tree_of(parent).await?, &edits).await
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
