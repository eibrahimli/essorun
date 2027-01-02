//! The daemon and the program that it started are killed together, while Git writes
//! or after the other side took the work. A program in front of `git` and `gh`
//! chooses the moment.

use std::{os::unix::fs::PermissionsExt, path::Path};

use essorun_core::api::{JobSettings, RunInfo, RunState};
use essorun_store::daemon::DaemonStore;
use serde_json::json;

use crate::{
    jobs::{Jobs, PULL, pull_request},
    machine::{eventually, git},
};

/// Ends the daemon and the whole group of the program that calls this. Nobody can
/// clean up after that.
const CUT: &str = r#"#!/bin/sh
group=$(ps -o pgid= -p $$ | tr -d ' ')
echo cut > "HOME/was-cut"
kill -s KILL "$(cat "HOME/daemon-pid")"
kill -s KILL -- "-$group"
"#;

/// Stands in front of a program. `cut-at` holds words of the command that is cut,
/// and how: only the first one that fits.
const IN_FRONT: &str = r#"#!/bin/sh
if [ -e "HOME/cut-at" ]; then
  how=$(sed -n 1p "HOME/cut-at")
  words=$(sed -n 2p "HOME/cut-at")
  case "$*" in *"$words"*)
    rm "HOME/cut-at"
    case "$how" in
      locked) exec "REAL" -c core.hooksPath="HOME/hooks" "$@" ;;
      half)
        head -c 40 > "HOME/half"
        { cat "HOME/half"; sleep 30; } | "REAL" "$@" &
        sleep 0.5
        exec "HOME/cut" ;;
      no-answer) "REAL" "$@" > /dev/null; exec "HOME/cut" ;;
      late) cat > "HOME/late-input"; exec "HOME/cut" ;;
    esac ;;
  esac
fi
if [ "$1" = api ] && [ -e "HOME/late-input" ]; then
  mv "HOME/late-input" "HOME/input"
  "REAL" "$@" < "HOME/input" > /dev/null
fi
exec "REAL" "$@"
"#;

/// Git runs this while it holds the locks of a branch.
const WITH_LOCKS: &str = "#!/bin/sh\n[ \"$1\" = prepared ] && exec \"HOME/cut\"\nexit 0\n";

/// When the program ends.
#[derive(Debug, Clone, Copy)]
enum When {
    /// Git has written the new value next to the branch, but not moved it there.
    Locked,
    /// It has read only the beginning of its input.
    Half,
    /// It did everything, and nobody heard the answer.
    NoAnswer,
    /// The other side does it only after the next daemon has looked.
    Late,
    /// The remote runs this hook.
    Hook,
    /// The test has put it into a filter of Git.
    Filter,
}

/// What was there while everything was dead.
struct Left {
    /// The locks of Git in the project.
    locks: Vec<String>,
    /// What the daemon had saved.
    run: RunInfo,
    /// The branch of the run is on the remote.
    arrived: bool,
}

struct Cuts {
    jobs: Jobs,
    number: usize,
}

impl Cuts {
    fn new() -> Self {
        let jobs = Jobs::new(None, json!({}));
        let programs = jobs.machine.programs_first();
        let real = std::process::Command::new("which").arg("git").output();
        let real = String::from_utf8(real.unwrap().stdout).unwrap();
        std::fs::rename(programs.join("gh"), programs.join("real-gh")).unwrap();
        let gh = programs.join("real-gh").display().to_string();
        let cuts = Self { jobs, number: 0 };
        cuts.program("cut", CUT, "");
        cuts.program("bin/git", IN_FRONT, real.trim());
        cuts.program("bin/gh", IN_FRONT, &gh);
        std::fs::create_dir(cuts.home().join("hooks")).unwrap();
        cuts.program("hooks/reference-transaction", WITH_LOCKS, "");
        for hook in ["pre-receive", "post-receive"] {
            let text = format!(
                "#!/bin/sh\n[ \"$(sed -n 2p HOME/cut-at 2>/dev/null)\" = {hook} ] || exit 0\n\
                 rm HOME/cut-at\nexec HOME/cut\n"
            );
            cuts.program(&format!("remote.git/hooks/{hook}"), &text, "");
        }
        cuts
    }

    fn home(&self) -> &Path {
        self.jobs.machine.home()
    }

    fn program(&self, name: &str, text: &str, real: &str) {
        let home = self.home().display().to_string();
        let text = text.replace("HOME", &home).replace("REAL", real);
        let path = self.jobs.write(name, &text);
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// Everything ends at this command of a new run. Then the daemon starts again.
    fn cut(&mut self, when: When, words: &str) -> (JobSettings, Left) {
        let cut = self.end_at(when, words, "write new x");
        self.jobs.machine.start();
        cut
    }

    fn end_at(&mut self, when: When, words: &str, message: &str) -> (JobSettings, Left) {
        eprintln!("{when:?}: {words}");
        self.number += 1;
        let mut job = pull_request(message);
        job.name = format!("job {}", self.number);
        self.jobs.add(&job);
        self.jobs
            .write("daemon-pid", &self.jobs.machine.pid().to_string());
        let how = match when {
            When::Locked => "locked",
            When::Half => "half",
            When::NoAnswer => "no-answer",
            When::Late => "late",
            When::Hook => "hook",
            When::Filter => "filter",
        };
        if !matches!(when, When::Filter) {
            self.jobs.write("cut-at", &format!("{how}\n{words}\n"));
        }
        self.jobs.run_now(&job);
        self.jobs.machine.wait_until_dead();
        std::fs::remove_file(self.home().join("was-cut")).expect("the test ended it");
        let store =
            DaemonStore::open_to_read(&self.jobs.machine.folder().join("private/daemon.db"));
        let known = store.unwrap().job(&job.id).unwrap().unwrap();
        let run = known.last_runs.into_iter().next().unwrap();
        let left = Left {
            locks: self.locks(),
            arrived: self.jobs.pushed().contains(run.branch.as_ref().unwrap()),
            run,
        };
        assert!(!left.run.state.is_over(), "{:?}", left.run);
        (job, left)
    }

    fn locks(&self) -> Vec<String> {
        let mut found = Vec::new();
        find_locks(&self.jobs.machine.project().join(".git"), &mut found);
        found
    }

    /// One task, one commit, one branch and one pull request, and nothing is left.
    fn finished(&self, job: &JobSettings) -> RunInfo {
        let jobs = &self.jobs;
        let run = eventually("the run is over", || {
            jobs.last_run(job).filter(|run| run.state.is_over())
        });
        assert_eq!(run.state, RunState::FinishedNotChecked, "{run:?}");
        let branch = run.branch.as_deref().unwrap();
        assert_eq!(jobs.machine.messages().len(), self.number);
        let count = ["rev-list", "--count", &format!("main..{branch}")];
        assert_eq!(jobs.git(&count), "1");
        assert_eq!(jobs.files(&run), ["new"]);
        assert_eq!(jobs.git(&["show", &format!("{branch}:new")]), "x");
        let remote = self.home().join("remote.git");
        let there = git(&remote, &["rev-parse", branch]);
        assert_eq!(Some(&there), run.commit.as_ref());
        assert_eq!(jobs.pushed().len(), self.number);
        assert_eq!(run.pull_request.as_deref(), Some(PULL));
        let pulls = jobs.read("pulls.log");
        assert_eq!(pulls.lines().filter(|line| *line == branch).count(), 1);
        assert_eq!(pulls.lines().count(), self.number);

        assert_eq!(self.locks(), [] as [String; 0]);
        let info = jobs.machine.info(run.session.as_ref().unwrap());
        assert_eq!(git(&info.workspace, &["status", "--porcelain"]), "");
        let story = jobs.machine.story(&info.id).join("\n");
        assert!(story.contains("Essorun has started again"), "{story}");
        run
    }
}

fn find_locks(folder: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.symlink_metadata().unwrap().is_dir() {
            find_locks(&path, found);
        } else if path.extension().is_some_and(|end| end == "lock") {
            found.push(path.file_name().unwrap().display().to_string());
        }
    }
}

/// Git leaves its lock in the project. No later Git could fetch or make the branch.
#[test]
fn killed_while_git_makes_the_workspace_of_a_run() {
    let mut cuts = Cuts::new();
    for (words, lock) in [
        ("fetch --quiet", Some("main.lock")),
        ("worktree add", None),
        ("update-ref refs/heads/", Some("0700.lock")),
    ] {
        let (job, left) = cuts.cut(When::Locked, words);
        let locks: Vec<_> = left
            .locks
            .iter()
            .filter(|lock| *lock != "HEAD.lock")
            .collect();
        assert_eq!(locks.len(), usize::from(lock.is_some()), "{locks:?}");
        assert!(
            lock.is_none_or(|lock| locks[0].ends_with(lock)),
            "{locks:?}"
        );
        cuts.finished(&job);
    }
}

#[test]
fn killed_while_git_writes_the_files_of_a_new_workspace() {
    let mut cuts = Cuts::new();
    let home = cuts.home().display().to_string();
    let filter = format!("rm '{home}/cut-now' 2>/dev/null && exec '{home}/cut'; cat");
    cuts.jobs.git(&["config", "filter.cut.smudge", &filter]);
    let attributes = cuts.jobs.machine.project().join(".git/info/attributes");
    std::fs::write(attributes, "AGENTS.md filter=cut\n").unwrap();
    cuts.jobs.write("cut-now", "");
    let (job, left) = cuts.cut(When::Filter, "");
    assert_eq!(left.run.state, RunState::Preparing);
    cuts.finished(&job);
}

#[test]
fn killed_while_git_commits_the_work_of_a_run() {
    let mut cuts = Cuts::new();
    for (when, words) in [
        (When::Half, "index-pack"),
        (When::NoAnswer, "commit-tree"),
        (When::Locked, "update-ref -m commit"),
        // The commit is there, and the index does not know it yet.
        (When::NoAnswer, "update-ref -m commit"),
    ] {
        let (job, left) = cuts.cut(when, words);
        assert_eq!(
            (left.run.state, left.run.commit),
            (RunState::Committing, None)
        );
        let has_lock = matches!(when, When::Locked);
        assert_eq!(left.locks.len(), usize::from(has_lock), "{:?}", left.locks);
        cuts.finished(&job);
    }
}

/// The index does not know the commit yet, and somebody works there before the restart.
#[test]
fn what_somebody_staged_before_the_restart_stays() {
    let mut cuts = Cuts::new();
    let message = "write new x\nwrite other y";
    let (job, left) = cuts.end_at(When::NoAnswer, "update-ref -m commit", message);
    assert_eq!(
        (left.run.state, left.run.commit),
        (RunState::Committing, None)
    );
    let branch = left.run.branch.unwrap();
    let place = format!("refs/heads/{branch}");
    let place = ["for-each-ref", "--format=%(worktreepath)", &place];
    let folder = std::path::PathBuf::from(cuts.jobs.git(&place));
    let staged = ["diff", "--cached", "--name-status"];
    assert_eq!(git(&folder, &staged), "D\tnew\nD\tother");
    std::fs::write(folder.join("new"), "staged").unwrap();
    git(&folder, &["add", "new"]);
    std::fs::write(folder.join("new"), "on the disk").unwrap();

    cuts.jobs.machine.start();
    let run = cuts.jobs.over(&job);
    assert_eq!(run.state, RunState::FinishedNotChecked, "{run:?}");
    assert_eq!(cuts.jobs.git(&["show", &format!("{branch}:new")]), "x");
    assert_eq!(git(&folder, &["show", ":new"]), "staged");
    let disk = std::fs::read_to_string(folder.join("new")).unwrap();
    assert_eq!(disk, "on the disk");
    assert_eq!(git(&folder, &["status", "--porcelain"]), "MM new");
    assert_eq!(cuts.locks(), [] as [String; 0]);
}

/// The remote took nothing, or everything, and the daemon does not know which.
#[test]
fn killed_while_git_pushes() {
    let mut cuts = Cuts::new();
    for (when, words, arrived) in [
        (When::Hook, "pre-receive", false),
        (When::Hook, "post-receive", true),
        (When::NoAnswer, "push --porcelain", true),
    ] {
        let (job, left) = cuts.cut(when, words);
        assert_eq!(
            (left.run.state, left.run.pushed),
            (RunState::Pushing, false)
        );
        assert_eq!(left.arrived, arrived);
        cuts.finished(&job);
    }
}

#[test]
fn killed_before_the_answer_about_the_pull_request() {
    let mut cuts = Cuts::new();
    let (job, left) = cuts.cut(When::NoAnswer, "--method=POST");
    assert_eq!(
        (left.run.state, left.run.pull_request),
        (RunState::Pushing, None)
    );
    assert_eq!(cuts.jobs.read("pulls.log").trim(), left.run.branch.unwrap());
    cuts.finished(&job);
    assert_eq!(cuts.jobs.read("refused.log"), "", "it looked first");

    // GitHub makes the first one only after the new daemon has looked for it, and then
    // refuses the second one.
    let (job, _) = cuts.cut(When::Late, "--method=POST");
    let run = cuts.finished(&job);
    let refused = cuts.jobs.read("refused.log");
    assert_eq!(refused.trim(), run.branch.unwrap());
}
