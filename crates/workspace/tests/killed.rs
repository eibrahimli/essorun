//! The program that uses this library is killed while its Git works, alone or
//! together with Git. This test program starts itself again to be the one that dies.

#![cfg(debug_assertions)]

mod common;

use std::{
    fs,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime},
};

use common::sh;
use essorun_workspace::{Project, Remote, Source, Workspace, testing};
use tempfile::TempDir;

/// Stands in front of Git in the program that dies. `CUT` says what happens at the
/// command with the words `CUT_AT`.
const GIT: &str = r#"#!/bin/sh
case "$*" in *"$CUT_AT"*)
  export DAEMON=$PPID GROUP=$$
  case "$CUT" in
    held | killed) exec "$REAL_GIT" -c core.hooksPath="$TOOLS" "$@" ;;
    after) "$REAL_GIT" "$@" ;;
  esac
  kill -s KILL "$DAEMON" "$GROUP" ;;
esac
exec "$REAL_GIT" "$@"
"#;

/// Git runs this while it holds the lock of a branch. A newer Git also runs it before.
const HOOK: &str = r#"#!/bin/sh
[ "$1" = preparing ] && exit 0
echo "$1" >> "$TOOLS/states"
[ "$1" = prepared ] || exit 0
[ "$CUT" = killed ] && kill -s KILL -- "$DAEMON" "-$GROUP"
touch "$TOOLS/held"
for turn in $(seq 1500); do [ -e "$TOOLS/go" ] && exit 0; sleep 0.02; done
exit 1
"#;

struct Sample {
    _temp: TempDir,
    folder: PathBuf,
    project: PathBuf,
}

impl Sample {
    fn new(script: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        for name in ["project", "tools"] {
            fs::create_dir(folder.join(name)).unwrap();
        }
        for (name, text) in [("git", GIT), ("reference-transaction", HOOK)] {
            let file = folder.join("tools").join(name);
            fs::write(&file, text).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let project = folder.join("project");
        sh(
            &project,
            "git init -q -b main . && git config user.name Ada &&
             git config user.email ada@example.org",
        );
        sh(&project, script);
        Self {
            _temp: temp,
            folder,
            project,
        }
    }

    /// The remote has a newer commit on `main` and on `other`.
    fn with_remote() -> Self {
        Self::new(
            "git commit -q --allow-empty -m one && git branch other &&
             git clone -q --bare . ../remote.git && git remote add origin ../remote.git &&
             git fetch -q && git clone -q ../remote.git ../colleague && cd ../colleague &&
             git config user.name Bob && git config user.email bob@example.org &&
             git commit -q --allow-empty -m two && git push -q origin main main:other",
        )
    }

    /// Another program does this `part`, and `cut` happens to it at one Git command.
    fn start(&self, part: &str, cut: &str, at: &str) -> Other {
        let tools = self.folder.join("tools");
        let path = std::env::var_os("PATH").unwrap();
        let all = [tools.clone()]
            .into_iter()
            .chain(std::env::split_paths(&path));
        let started = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "one_part_in_a_program_of_its_own", "--nocapture"])
            .env("PART", part)
            .env("PART_FOLDER", &self.folder)
            .env("PATH", std::env::join_paths(all).unwrap())
            .env("REAL_GIT", sh(&self.folder, "command -v git"))
            .env("TOOLS", tools)
            .envs([("CUT", cut), ("CUT_AT", at)])
            .stdout(Stdio::null())
            .spawn();
        Other(started.unwrap())
    }

    fn dies(&self, part: &str, cut: &str, at: &str) {
        let ended = self.start(part, cut, at).0.wait().unwrap();
        assert_eq!(ended.signal(), Some(9), "{part}: the test ended it");
    }

    async fn open(&self) -> Project {
        Project::open(&self.project, None, &[]).await.unwrap()
    }

    async fn fetch(&self, branch: &str) -> (String, Source) {
        let project = self.open().await;
        let remote = Remote {
            main_branch: branch.into(),
            ..project.remote().await.unwrap().unwrap()
        };
        project.run_start(&remote).await.unwrap()
    }

    fn lock(&self) -> PathBuf {
        self.project.join(".git/refs/remotes/origin/main.lock")
    }

    /// As if Git had made it some time ago.
    fn make_lock_old(&self) {
        let file = fs::File::options().write(true).open(self.lock()).unwrap();
        let old = SystemTime::now() - Duration::from_secs(60);
        file.set_modified(old).unwrap();
    }

    fn workspace(&self) -> Workspace {
        Workspace {
            folder: self.folder.join("work"),
            branch: "work".into(),
            start: sh(&self.project, "git rev-parse main"),
        }
    }

    /// Everything that the locks and notes of a fetch could leave behind.
    fn left(&self) -> String {
        sh(
            &self.project.join(".git"),
            "find . -name '*.lock' -o -name 'essorun-*' -not -name '*.sample'",
        )
    }
}

/// The program that dies. A test that fails leaves nothing behind.
struct Other(Child);

impl Drop for Other {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    for _ in 0..1000 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never: {what}");
}

#[tokio::test]
async fn one_part_in_a_program_of_its_own() {
    let Some(folder) = std::env::var_os("PART_FOLDER") else {
        return; // Only the tests below start it with a part.
    };
    let folder = PathBuf::from(folder);
    let sample = Sample {
        _temp: tempfile::tempdir().unwrap(),
        project: folder.join("project"),
        folder,
    };
    let (project, workspace) = (sample.open().await, sample.workspace());
    match std::env::var("PART").unwrap().as_str() {
        "fetch" => assert_eq!(sample.fetch("main").await.1, Source::Remote),
        "commit" => {
            let commit = testing::without_fence(project.commit(&workspace, "work")).await;
            panic!("it is still there: {commit:?}");
        }
        "take over" => {
            let commit = sh(&workspace.folder, "git rev-parse work");
            let done = project.take_over_commit(&workspace, &commit).await;
            panic!("it is still there: {done:?}");
        }
        other => panic!("{other}"),
    }
}

/// How old a lock is does not show that its owner is dead.
#[tokio::test]
async fn a_lock_of_a_git_that_still_works_stays() {
    for only_git_is_left in [false, true] {
        let sample = Sample::with_remote();
        let mut first = sample.start("fetch", "held", "fetch --quiet");
        let tools = sample.folder.join("tools");
        eventually("Git holds the lock", || tools.join("held").exists()).await;
        if only_git_is_left {
            first.0.kill().unwrap();
            first.0.wait().unwrap();
        }
        sample.make_lock_old();
        let second = async {
            let fetch = sample.fetch("main");
            let look = async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let stays = sample.lock().exists();
                fs::write(tools.join("go"), "").unwrap();
                stays
            };
            tokio::join!(fetch, look)
        };
        let ((commit, source), stays) = second.await;
        assert!(stays, "only Git is left: {only_git_is_left}");
        let states = || fs::read_to_string(tools.join("states")).unwrap();
        eventually("Git ends", || states() != "prepared\n").await;
        assert_eq!(states(), "prepared\ncommitted\n");
        if !only_git_is_left {
            assert!(first.0.wait().unwrap().success());
        }
        let newest = sh(&sample.folder.join("colleague"), "git rev-parse main");
        assert_eq!((commit, source), (newest, Source::Remote));
        assert!(!sample.lock().exists());
        // A Git without its daemon cannot take its note back. The next fetch does.
        sample.fetch("main").await;
        assert_eq!(sample.left(), "");
    }
}

#[tokio::test]
async fn a_fetch_of_another_branch_does_not_forget_a_lock() {
    let sample = Sample::with_remote();
    sample.dies("fetch", "killed", "fetch --quiet");
    sample.make_lock_old();
    let newest = sh(&sample.folder.join("colleague"), "git rev-parse main");
    let expected = (newest, Source::Remote);
    assert_eq!(sample.fetch("other").await, expected);
    assert!(sample.lock().exists(), "nobody knows yet that it is dead");
    assert_eq!(sample.fetch("main").await, expected);
    assert_eq!(sample.left(), "");
}

/// A workspace in which the branch has the commit, and the index does not know it.
/// Everything was killed.
async fn cut_off_commit() -> (Sample, Project, Workspace, String) {
    let sample = Sample::new(
        "for file in changed gone hidden same both; do echo 1 > $file; done &&
         git add . && git commit -q -m one",
    );
    let (project, workspace) = (sample.open().await, sample.workspace());
    let folder = &workspace.folder;
    testing::create(&project, folder, &workspace.branch, &[], None)
        .await
        .unwrap();
    sh(
        folder,
        "echo 2 > hidden && git add hidden && git update-index --skip-worktree hidden &&
         echo 1 > early && git add early && git add -N . &&
         for file in changed both new new-too hint early place; do echo 2 > $file; done &&
         git add -N hint && rm gone",
    );
    sample.dies("commit", "after", "update-ref -m commit");
    let commit = sh(folder, "git rev-parse work");
    assert_ne!(commit, workspace.start);
    let committed = format!("git diff --name-only {} work", workspace.start);
    assert_eq!(
        sh(folder, &committed).replace('\n', " "),
        "both changed early gone hint new new-too place"
    );
    assert_ne!(staged(folder), "", "the index is old");
    (sample, project, workspace, commit)
}

/// What is in the index and not in the commit.
fn staged(folder: &Path) -> String {
    let list = sh(folder, "git diff --cached --no-renames --name-status");
    list.replace('\t', " ").replace('\n', ", ")
}

fn index(folder: &Path) -> PathBuf {
    sh(
        folder,
        "git rev-parse --path-format=absolute --git-path index",
    )
    .into()
}

/// A second end in the middle of the repair changes nothing of this.
#[tokio::test]
async fn what_somebody_staged_after_the_commit_stays() {
    for second_end in [None, Some("before"), Some("after")] {
        let (sample, project, workspace, commit) = cut_off_commit().await;
        let folder = &workspace.folder;
        sh(
            folder,
            "for file in both new extra; do echo staged > $file; git add $file || exit; done &&
             echo disk > both && echo disk > new && git rm -q --cached same &&
             rm place && mkdir place && echo staged > place/file && git add place/file &&
             git status > /dev/null",
        );
        if let Some(cut) = second_end {
            sample.dies("take over", cut, "--index-info");
        }
        project.take_over_commit(&workspace, &commit).await.unwrap();
        assert_eq!(
            staged(folder),
            "M both, A extra, M new, D place, A place/file, D same",
            "{second_end:?}"
        );
        for file in ["both", "new"] {
            assert_eq!(sh(folder, &format!("git show :{file}")), "staged");
            assert_eq!(sh(folder, &format!("cat {file}")), "disk");
        }
        assert_eq!(sh(folder, "git diff --name-only"), "both\nnew");
        assert_eq!(sh(folder, "git ls-files -v hidden"), "S hidden");
        assert_eq!(sh(folder, "git show :hidden; cat hidden"), "1\n2");

        // It is done. From now on, everything in the index is from somebody else.
        sh(folder, "git rm -q --cached new-too");
        let before = fs::read(index(folder)).unwrap();
        project.take_over_commit(&workspace, &commit).await.unwrap();
        assert!(fs::read(index(folder)).unwrap() == before, "it changed");
    }
}

#[tokio::test]
async fn an_index_in_the_middle_of_a_merge_stays() {
    let (_sample, project, workspace, commit) = cut_off_commit().await;
    let folder = &workspace.folder;
    let conflict = "one=$(git rev-parse :same) && two=$(git rev-parse work:both) &&
         printf '0 %s\\tboth\\n100644 %s 1\\tboth\\n100644 %s 2\\tboth\\n100644 %s 3\\tboth\\n' \
             $one $one $one $two | git update-index --index-info";
    sh(folder, conflict);
    let own = index(folder);
    let (merge, before) = (own.with_file_name("MERGE_HEAD"), fs::read(&own).unwrap());
    fs::write(&merge, format!("{commit}\n")).unwrap();
    let _ = project.take_over_commit(&workspace, &commit).await;
    assert!(fs::read(&own).unwrap() == before, "it changed");

    // A conflict can also come without a merge. Everything else is completed.
    fs::remove_file(merge).unwrap();
    project.take_over_commit(&workspace, &commit).await.unwrap();
    assert_eq!(staged(folder), "U both");
    assert_eq!(sh(folder, "git ls-files -u | wc -l").trim(), "3");
}

#[tokio::test]
async fn the_record_ends_with_the_index() {
    let (_sample, project, workspace, commit) = cut_off_commit().await;
    let folder = &workspace.folder;
    project.take_over_commit(&workspace, &commit).await.unwrap();
    assert_eq!(staged(folder), "");
    fs::write(folder.join("new"), "more\n").unwrap();
    let next = testing::without_fence(project.commit(&workspace, "more")).await;
    let next = next.unwrap().unwrap();
    assert_eq!(staged(folder), "");
    let own = index(folder);
    let list = sh(own.parent().unwrap(), "ls");
    assert!(!list.contains("essorun-index-before"), "{list}");

    // Without a record there is nothing of ours to complete.
    sh(folder, "echo staged > new && git add new");
    let before = fs::read(&own).unwrap();
    project.take_over_commit(&workspace, &next).await.unwrap();
    assert!(fs::read(&own).unwrap() == before, "it changed");
}
