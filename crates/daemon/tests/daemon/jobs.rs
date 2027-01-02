//! Jobs with the real program. The clock of the jobs stands still, and only the
//! test moves it. A second repository on this machine is the remote, and a small
//! script stands in for GitHub's `gh`.

use std::path::PathBuf;

use essorun_core::{
    api::{
        ChangeProject, Edit, Item, JobInfo, JobResult, JobSettings, Moment, Problem,
        ProjectSettings, Reply, Request, RunInfo, RunState, SessionState,
    },
    id::Id,
    schedule::{Repeat, Schedule},
};
use serde_json::{Value, json};

use crate::machine::{Machine, eventually, git};

/// 24 December 2026, 07:00 in Berlin.
const MORNING: i64 = 1_798_092_000_000;
/// In minutes, as the clock of the tests counts.
pub const DAY: i64 = 24 * 60;
/// Git turns this address into the folder of the second repository.
const ADDRESS: &str = "https://github.com/ada/my-app.git";
pub const PULL: &str = "https://github.com/ada/my-app/pull/1";

/// It remembers every pull request in `pulls.log`, and refuses a second one for
/// the same branch, as GitHub does. With a file `gh-says` it only writes that
/// text and fails. With `gh-is-out` it has no login.
const GH: &str = r#"#!/bin/sh
cd "$(dirname "$0")/.."
echo "$@" >> gh.log
[ "$1" = auth ] && { [ ! -e gh-is-out ]; exit; }
[ -e gh-says ] && { cat gh-says >&2; exit 1; }
for arg; do case "$arg" in --head=*) head=${arg#--head=};; esac; done
case "$1" in
  pr) case "$*" in
      *headRefOid*)
        if grep -qxF "$head" pulls.log 2>/dev/null; then
          oid=$(git --git-dir=remote.git rev-parse "refs/heads/$head")
          printf '[{"url":"https://github.com/ada/my-app/pull/1","state":"%s","headRefOid":"%s"}]\n' "${GH_PULL_STATE:-OPEN}" "$oid"
        else echo '[]'; fi
        exit 0 ;;
    esac
    grep -qxF "$head" pulls.log 2>/dev/null && echo "https://github.com/ada/my-app/pull/1" ;;
  api) case "$2" in
      */compare/*)
        range=${2##*/}
        if git --git-dir=remote.git merge-base --is-ancestor "${range##*...}" "${range%%...*}"; then
          echo behind
        else echo ahead; fi
        exit 0 ;;
    esac
    all=$(cat); printf '%s\n' "$all" > pull-text
    head=$(printf '%s\n' "$all" | sed -n 's/.*"head":"\([^"]*\)".*/\1/p')
    if grep -qxF "$head" pulls.log 2>/dev/null; then
      echo "$head" >> refused.log; echo "a pull request already exists" >&2; exit 1
    fi
    echo "$head" >> pulls.log; printf '%s\n' "$all" >> pull-texts
    [ -e gh-forgets ] || echo "https://github.com/ada/my-app/pull/1" ;;
esac
exit 0
"#;

pub struct Jobs {
    pub machine: Machine,
}

impl Jobs {
    pub fn new(check: Option<&str>, limits: Value) -> Self {
        Self::on(Machine::new(), check, limits)
    }

    pub fn on(machine: Machine, check: Option<&str>, limits: Value) -> Self {
        let project = ProjectSettings {
            check: check.map(Into::into),
            ..machine.project_settings()
        };
        Self::with_project(machine, project, limits)
    }

    pub fn with_project(mut machine: Machine, settings: ProjectSettings, limits: Value) -> Self {
        for (name, value) in limits.as_object().unwrap() {
            machine.settings["limits"][name] = value.clone();
        }
        machine.settings["limits"]["clock"] = json!(20);
        let home = machine.home().to_owned();
        machine.settings["clock"] = json!(home.join("clock"));
        let project = machine.project();
        git(&home, &["clone", "-q", "--bare", "my-app", "remote.git"]);
        git(&project, &["remote", "add", "origin", ADDRESS]);
        let instead = format!("url.{}.insteadOf", home.join("remote.git").display());
        git(&project, &["config", &instead, ADDRESS]);
        std::fs::create_dir(machine.programs_first()).unwrap();
        let gh = machine.programs_first().join("gh");
        std::fs::write(&gh, GH).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&gh, mode).unwrap();

        let mut jobs = Self { machine };
        jobs.set_clock(0);
        jobs.machine.start();
        let added = jobs.machine.ask(Request::AddProject(settings));
        assert_eq!(added, Reply::Done);
        jobs
    }

    /// Minutes after 07:00.
    pub fn set_clock(&self, minutes: i64) {
        let new = self.machine.home().join("new-clock");
        std::fs::write(&new, at(minutes).0.to_string()).unwrap();
        std::fs::rename(new, self.machine.home().join("clock")).unwrap();
    }

    pub fn try_to_add(&self, job: &JobSettings) -> Reply {
        self.machine.ask(Request::AddJob(job.clone()))
    }

    pub fn add(&self, job: &JobSettings) -> JobInfo {
        match self.try_to_add(job) {
            Reply::Job(info) => info,
            other => panic!("{other:?}"),
        }
    }

    pub fn info(&self, job: &JobSettings) -> JobInfo {
        let Reply::Jobs(all) = self.machine.ask(Request::Jobs) else {
            panic!("no list of jobs")
        };
        all.into_iter().find(|one| one.job.id == job.id).unwrap()
    }

    pub fn last_run(&self, job: &JobSettings) -> Option<RunInfo> {
        self.info(job).last_runs.into_iter().next()
    }

    /// Waits until the newest run of the job is in this state.
    pub fn wait_for(&self, job: &JobSettings, state: RunState) -> RunInfo {
        let mut last = None;
        eventually(&format!("the run is {state:?}"), || {
            let run = self.last_run(job)?;
            if last.as_ref() != Some(&run.state) {
                eprintln!("the run is {:?}: {:?}", run.state, run.reason);
                last = Some(run.state);
            }
            (run.state == state).then_some(run)
        })
    }

    pub fn run_now(&self, job: &JobSettings) -> Id {
        let (id, job) = (Id::random(), job.id.clone());
        let request = Request::RunJob {
            id: id.clone(),
            job,
        };
        let reply = self.machine.ask(request);
        assert!(matches!(reply, Reply::Run(_)), "{reply:?}");
        id
    }

    pub fn git(&self, args: &[&str]) -> String {
        git(&self.machine.project(), args)
    }

    /// The files that the last commit of the branch changed.
    pub fn files(&self, run: &RunInfo) -> Vec<String> {
        let branch = run.branch.as_deref().unwrap();
        let args = ["diff", "--name-only", "main", branch];
        self.git(&args).lines().map(Into::into).collect()
    }

    /// The branches of the runs on the remote.
    pub fn pushed(&self) -> Vec<String> {
        let list = [
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads/essorun",
        ];
        let all = git(&self.machine.home().join("remote.git"), &list);
        all.lines().map(Into::into).collect()
    }

    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.machine.home().join(name)).unwrap_or_default()
    }

    pub fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.machine.home().join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    pub fn pause(&self, job: &JobSettings, paused: bool) -> JobInfo {
        let request = Request::PauseJob {
            job: job.id.clone(),
            paused,
        };
        match self.machine.ask(request) {
            Reply::Job(info) => info,
            other => panic!("{other:?}"),
        }
    }

    pub fn retry(&self, run: &RunInfo) -> Reply {
        let run = run.id.clone();
        self.machine.ask(Request::RetryRun { run })
    }

    pub fn cancel(&self, session: &Id) {
        let session = session.clone();
        assert_eq!(self.machine.ask(Request::Cancel { session }), Reply::Done);
    }

    pub fn go_on(&self, session: &Id) {
        let session = session.clone();
        assert_eq!(self.machine.ask(Request::Continue { session }), Reply::Done);
    }

    pub fn delete(&self, session: &Id) {
        let delete = Request::Delete {
            session: session.clone(),
            anyway: true,
        };
        assert_eq!(self.machine.ask(delete), Reply::Done);
    }

    /// The run is at its end, or waits for the user.
    pub fn over_or_stopped(&self, job: &JobSettings) -> RunInfo {
        eventually("the run is over or stopped", || {
            self.last_run(job)
                .filter(|run| run.state.is_over() || run.state == RunState::Interrupted)
        })
    }

    /// Waits until nothing more happens in the newest run.
    pub fn over(&self, job: &JobSettings) -> RunInfo {
        eventually("the run is over", || {
            self.last_run(job).filter(|run| run.state.is_over())
        })
    }
}

pub fn at(minutes: i64) -> Moment {
    Moment(MORNING + minutes * 60_000)
}

/// Every day at 07:15.
pub fn job(message: &str) -> JobSettings {
    JobSettings {
        id: Id::random(),
        name: "nightly".into(),
        project: "my-app".into(),
        agent: "codex".into(),
        message: message.into(),
        settings: Default::default(),
        schedule: Schedule {
            repeat: Repeat::Daily {
                time: "07:15".parse().unwrap(),
            },
            zone: "Europe/Berlin".into(),
        },
        result: JobResult::Commit,
        check: false,
        permission: None,
    }
}

pub fn pull_request(message: &str) -> JobSettings {
    JobSettings {
        result: JobResult::PullRequest,
        ..job(message)
    }
}

pub fn reason(run: &RunInfo) -> &str {
    run.reason.as_deref().unwrap_or_default()
}

#[test]
fn a_job_preserves_submodules_and_leaves_new_nested_repositories_out() {
    let machine = Machine::new();
    let project = machine.project();
    let commit = git(&project, &["rev-parse", "HEAD"]);
    for path in ["module", "vendor/library"] {
        let entry = format!("160000,{commit},{path}");
        git(&project, &["update-index", "--add", "--cacheinfo", &entry]);
    }
    git(&project, &["commit", "-qm", "add submodules"]);
    let before = git(
        &project,
        &["ls-tree", "-r", "HEAD", "--", "module", "vendor"],
    );
    let jobs = Jobs::on(machine, None, json!({}));
    let job = job(
        "run for path in module x; do git init -q \"$path\" && echo inner > \"$path/file\" && \
         git -C \"$path\" add file && git -C \"$path\" -c user.name=Test -c user.email=test@example.com \
         commit -qm inner || exit; done; rm -r vendor; echo replacement > vendor\nwrite new hello",
    );
    jobs.add(&job);
    jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    let folder = jobs.machine.info(run.session.as_ref().unwrap()).workspace;
    assert_eq!(jobs.files(&run), ["new"]);
    assert_eq!(
        git(
            &folder,
            &["ls-tree", "-r", "HEAD", "--", "module", "vendor"]
        ),
        before
    );
    assert_eq!(
        git(&folder, &["ls-files", "-v", "--", "module", "vendor", "x"]),
        "S module\nS vendor/library"
    );
    assert!(folder.join("x/.git").is_dir());
    assert!(folder.join("module/.git").is_dir());
    jobs.machine.wait_for_word(
        run.session.as_ref().unwrap(),
        "stayed in the workspace (\"module\", \"vendor\", \"x\").",
    );
}

/// "Try it" of step 3, with the real workspaces.
#[test]
fn a_job_starts_at_its_time_and_commits_on_its_own_branch() {
    let jobs = Jobs::on(
        Machine::with_real_workspaces(true),
        Some("test -s new"),
        json!({}),
    );
    // None of these may run, not even with the login of the user.
    let hooks = jobs.machine.project().join(".git/hooks");
    let ran = jobs.machine.home().join("hooks-ran");
    for name in [
        "pre-commit",
        "prepare-commit-msg",
        "commit-msg",
        "post-commit",
        "pre-push",
        "post-checkout",
        "reference-transaction",
    ] {
        let hook = hooks.join(name);
        let text = format!("#!/bin/sh\necho {name} >> '{}'\n", ran.display());
        std::fs::write(&hook, text).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&hook, mode).unwrap();
    }
    let home = std::env::home_dir().unwrap().display().to_string();
    let mut job = job(&format!(
        "write new hello\nsay I wrote it for @ada, see {home}/x"
    ));
    job.check = true;
    job.result = JobResult::PullRequest;
    assert_eq!(jobs.add(&job).next, Some(at(15)));
    jobs.set_clock(14);
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(jobs.last_run(&job), None);

    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(run.planned, Some(at(15)));
    let branch = "essorun/nightly/2026-12-24-0715";
    assert_eq!(run.branch.as_deref(), Some(branch));
    assert_eq!(jobs.info(&job).next, Some(at(15 + DAY)));
    assert_eq!(jobs.files(&run), ["new"]);
    // The author is the Git user of this machine, and nobody else is named.
    let shown = jobs.git(&["log", "-1", "--format=%an <%ae>, %cn%n%B", branch]);
    let expected = format!(
        "Test <test@example.com>, Test\nnightly\n\nwrite new hello\n\nEssorun-Run: {}",
        run.id
    );
    assert_eq!(shown, expected);
    assert_eq!(run.commit, Some(jobs.git(&["rev-parse", branch])));

    assert_eq!(jobs.pushed(), [branch]);
    assert_eq!(run.pull_request.as_deref(), Some(PULL));
    assert_eq!(jobs.read("pulls.log"), format!("{branch}\n"));
    // In a block of code, "@ada" tells nobody anything.
    let payload: Value = serde_json::from_str(&jobs.read("pull-text")).unwrap();
    let block = "```text\nI wrote it for @ada, see ~/x\n```\n";
    assert_eq!(
        payload["body"],
        format!("The last answer of the agent:\n\n{block}")
    );
    assert_eq!(payload["head"], branch);
    assert_eq!(payload["base"], "main");
    assert_eq!(payload["title"], "nightly: write new hello");
    let asked = jobs.read("gh.log");
    let create = asked.lines().last().unwrap();
    for part in [
        "api repos/ada/my-app/pulls",
        "--hostname=github.com",
        "--input=-",
    ] {
        assert!(create.contains(part), "{part} is not in {create}");
    }
    assert!(!ran.exists(), "{}", jobs.read("hooks-ran"));

    // Its session is a normal one now.
    let session = run.session.clone().unwrap();
    assert_eq!(jobs.machine.info(&session).run, Some(run.id.clone()));
    jobs.machine.wait_for(&session, SessionState::Ready);
    jobs.machine.say(&session, "write more x\nsay done");
    jobs.machine.wait_for_word(&session, "done");
    jobs.machine.wait_for(&session, SessionState::Ready);
    let same = jobs.last_run(&job).unwrap();
    assert_eq!(same, run);
    assert_eq!(jobs.files(&run), ["new"]);
}

#[test]
fn a_late_job_starts_only_within_ten_minutes() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = job("say hello");
    jobs.add(&job);
    jobs.machine.stop();
    jobs.set_clock(20);
    jobs.machine.start();
    jobs.wait_for(&job, RunState::NothingChanged);
    assert_eq!(jobs.machine.messages().len(), 1);

    jobs.machine.stop();
    jobs.set_clock(DAY + 26);
    jobs.machine.start();
    let run = jobs.wait_for(&job, RunState::Skipped);
    assert!(reason(&run).contains("more than 10 minutes late"));
    assert_eq!((run.planned, run.session), (Some(at(DAY + 15)), None));

    // Off for a week. That is one line in the list, and then it goes on.
    jobs.machine.stop();
    jobs.set_clock(8 * DAY);
    jobs.machine.start();
    eventually("it is skipped", || {
        (jobs.info(&job).last_runs.len() == 3).then_some(())
    });
    assert_eq!(jobs.info(&job).next, Some(at(8 * DAY + 15)));
    jobs.set_clock(8 * DAY + 15);
    jobs.wait_for(&job, RunState::NothingChanged);
    assert_eq!(jobs.machine.messages().len(), 2);
}

/// The machine dies before the agent got the task, and comes back too late. Nothing
/// is left of the workspace.
#[test]
fn a_run_that_never_began_is_skipped_when_it_is_too_late() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = job("write new x");
    jobs.add(&job);
    jobs.machine.stop();
    jobs.set_clock(15);
    jobs.machine.start_and_die_at("prepared");
    jobs.machine.wait_until_dead();
    assert_ne!(jobs.git(&["branch", "--list", "essorun/*"]), "");
    jobs.set_clock(26);
    jobs.machine.start();
    let run = jobs.wait_for(&job, RunState::Skipped);
    assert!(
        reason(&run).contains("more than 10 minutes late"),
        "{run:?}"
    );
    assert_eq!((run.planned, run.session), (Some(at(15)), None));
    assert_eq!(jobs.info(&job).next, Some(at(15 + DAY)));
    let workspaces = jobs.machine.folder().join("workspaces");
    eventually("the workspace is gone", || {
        let empty = std::fs::read_dir(&workspaces).unwrap().next().is_none();
        (empty && jobs.git(&["branch", "--list", "essorun/*"]).is_empty()).then_some(())
    });
    assert!(jobs.machine.messages().is_empty());
}

/// A job that runs once stays in the list, and the user can still start it.
#[test]
fn a_missed_single_job_can_be_started_by_hand() {
    let mut jobs = Jobs::new(None, json!({}));
    let mut job = job("write new x");
    job.schedule.repeat = Repeat::Once {
        date: "2026-12-24".into(),
        time: "07:15".parse().unwrap(),
    };
    jobs.add(&job);
    jobs.machine.stop();
    jobs.set_clock(60);
    jobs.machine.start();
    jobs.wait_for(&job, RunState::Skipped);
    assert_eq!(jobs.info(&job).next, None);
    jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    // The name shows when it really ran.
    assert_eq!(
        run.branch.as_deref(),
        Some("essorun/nightly/2026-12-24-0800")
    );
}

#[test]
fn a_run_is_skipped_while_the_last_one_still_works() {
    let jobs = Jobs::new(None, json!({}));
    let job = job("wait 1000\nwrite new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let first = jobs.wait_for(&job, RunState::Working);
    jobs.set_clock(DAY + 15);
    let second = jobs.wait_for(&job, RunState::Skipped);
    assert!(reason(&second).contains("was not over yet"), "{second:?}");
    // The first one is not disturbed, and after it the next time counts again.
    let session = first.session.clone().unwrap();
    jobs.machine.wait_for(&session, SessionState::Ready);
    assert_eq!(jobs.files(&first), ["new"]);
    assert_eq!(jobs.machine.messages().len(), 1);
    jobs.set_clock(2 * DAY + 15);
    let third = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(third.planned, Some(at(2 * DAY + 15)));
    assert_eq!(jobs.machine.messages().len(), 2);
}

#[test]
fn a_run_that_needs_the_user_waits_without_a_limit() {
    let jobs = Jobs::new(None, json!({ "work": 500, "cancel": 300 }));
    let job = job("ask Delete everything\nwrite new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let first = jobs.wait_for(&job, RunState::NeedsYou);
    // The limit is for work only.
    std::thread::sleep(std::time::Duration::from_millis(700));
    jobs.set_clock(DAY + 15);
    let second = jobs.wait_for(&job, RunState::Skipped);
    assert!(reason(&second).contains("was not over yet"), "{second:?}");
    let busy = Request::RunJob {
        id: Id::random(),
        job: job.id.clone(),
    };
    assert_eq!(jobs.machine.ask(busy), Reply::Problem(Problem::JobBusy));

    let session = first.session.unwrap();
    let question = jobs.machine.wait_for_question(&session);
    let answered = jobs.machine.answer(&session, question, "yes");
    assert_eq!(answered, Reply::Done);
    let first = eventually("it goes on", || {
        let runs = jobs.info(&job).last_runs;
        let first = runs.into_iter().find(|run| run.id == session)?;
        (first.state == RunState::FinishedNotChecked).then_some(first)
    });
    assert_eq!(jobs.files(&first), ["new"]);
}

#[test]
fn two_jobs_start_at_the_same_moment() {
    let jobs = Jobs::new(None, json!({}));
    let first = job("write new one");
    let mut second = job("write new two");
    // In the name of a branch, both are the same.
    second.name = "nightly?".into();
    jobs.add(&first);
    jobs.add(&second);
    jobs.set_clock(15);
    let first = jobs.wait_for(&first, RunState::FinishedNotChecked);
    let second = jobs.wait_for(&second, RunState::FinishedNotChecked);
    let mut branches = [first.branch.unwrap(), second.branch.unwrap()];
    branches.sort();
    let name = "essorun/nightly/2026-12-24-0715";
    assert_eq!(branches, [name.to_owned(), format!("{name}-2")]);
    assert_eq!(jobs.machine.messages().len(), 2);
}

#[test]
fn a_paused_or_removed_job_starts_nothing() {
    let jobs = Jobs::new(None, json!({}));
    let paused = job("say paused");
    jobs.add(&paused);
    assert_eq!(jobs.pause(&paused, true).next, None);
    let mut removed = job("write new x\nwait 60000");
    removed.name = "removed".into();
    jobs.add(&removed);
    jobs.set_clock(15);
    let run = jobs.wait_for(&removed, RunState::Working);
    eventually("the run wrote its work", || {
        let session = run.session.as_ref().unwrap();
        jobs.machine
            .info(session)
            .workspace
            .join("new")
            .exists()
            .then_some(())
    });
    let remove = || {
        jobs.machine.ask(Request::RemoveJob {
            job: removed.id.clone(),
            delete_here: false,
            delete_pushed: false,
            anyway: false,
            agreed: vec![],
        })
    };
    let Reply::JobRemoved(result) = remove() else {
        panic!("could not remove the job")
    };
    let session = run.session.clone().unwrap();
    assert_eq!(result.stopped.as_ref(), Some(&session));
    assert!(matches!(remove(), Reply::JobRemoved(_)));
    assert!(matches!(
        jobs.try_to_add(&removed),
        Reply::Problem(Problem::NotFound { .. })
    ));
    jobs.machine.wait_for(&session, SessionState::Ready);
    assert!(jobs.files(&run).is_empty());
    assert!(jobs.machine.info(&session).workspace.exists());
    assert_eq!(jobs.last_run(&paused), None);

    jobs.set_clock(DAY);
    assert_eq!(jobs.pause(&paused, false).next, Some(at(DAY + 15)));
    jobs.set_clock(DAY + 15);
    jobs.wait_for(&paused, RunState::NothingChanged);
    assert_eq!(jobs.machine.messages().len(), 2);
    jobs.go_on(&session);
    jobs.machine
        .wait_for_word(&session, "The work is committed on the branch");
    assert_eq!(jobs.files(&run), ["new"]);
}

/// The check asks the fake agent to do something, so that the next one passes.
#[test]
fn the_agent_gets_two_chances_to_correct_a_failed_check() {
    let check = "echo x >> checks; [ $(wc -l < checks) -ge 3 ] && exit 0; \
         echo 'write corrected yes'; exit 7";
    let jobs = Jobs::new(Some(check), json!({}));
    let mut job = job("write new x");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(jobs.files(&run), ["corrected", "new"]);
    let messages = jobs.machine.messages();
    assert_eq!(messages.len(), 3, "{messages:#?}");
    let told = &messages[1];
    assert!(told.contains("ended with the code 7") && told.contains("write corrected"));
    // The user sees that Essorun wrote this, and not they.
    let session = run.session.unwrap();
    let story = jobs.machine.story(&session);
    let ours = |line: &&String| line.starts_with("notice: Essorun wrote to the agent:");
    assert_eq!(story.iter().filter(ours).count(), 2, "{story:#?}");
}

#[test]
fn after_the_third_failed_check_the_work_is_kept_but_not_sent() {
    let jobs = Jobs::new(Some("echo no; false"), json!({}));
    let mut job = job("write new x");
    job.check = true;
    job.result = JobResult::PullRequest;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert_eq!(reason(&run), "The check failed 3 times.");
    assert_eq!(jobs.files(&run), ["new"]);
    assert_eq!(jobs.machine.messages().len(), 3);
    assert_eq!((jobs.pushed().len(), run.pull_request.as_ref()), (0, None));
    let id = run.session.as_ref().unwrap();
    let workspace = jobs.machine.info(id).workspace;
    let change = |check| {
        assert!(matches!(
            jobs.machine.ask(Request::ChangeProject(ChangeProject {
                project: job.project.clone(),
                check,
                ..Default::default()
            })),
            Reply::Project(_)
        ));
    };
    // The same command gets one more try, with no more help from the agent.
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let failed = jobs.wait_for(&job, RunState::Failed);
    assert_eq!(failed.commit, run.commit);
    let story = jobs.machine.story(id).join("\n");
    assert!(story.contains("The repeated check failed"), "{story}");
    assert!(story.contains("Its output:\nno"), "{story}");
    assert_eq!(jobs.machine.messages().len(), 3);

    let check = "echo changed > new; echo check > check-output";
    change(Edit::Set(check.into()));
    std::fs::write(workspace.join("local-work"), "keep this").unwrap();
    let refused = jobs.retry(&failed);
    assert!(matches!(refused, Reply::Problem(problem)
        if problem.to_string().contains("save your changes elsewhere")));
    assert_eq!(
        std::fs::read_to_string(workspace.join("local-work")).unwrap(),
        "keep this"
    );
    std::fs::remove_file(workspace.join("local-work")).unwrap();

    let commit = run.commit.as_deref().unwrap();
    let tracked = workspace.join("new");
    let original = std::fs::read(&tracked).unwrap();
    std::fs::write(&tracked, "staged work").unwrap();
    git(&workspace, &["add", "new"]);
    std::fs::write(&tracked, original).unwrap();
    assert!(matches!(jobs.retry(&failed), Reply::Problem(problem)
        if problem.to_string().contains("staged \"new\"")));
    git(&workspace, &["reset", "--hard", commit]);
    git(
        &workspace,
        &["commit", "--allow-empty", "-m", "sample work"],
    );
    assert!(matches!(jobs.retry(&failed), Reply::Problem(problem)
        if problem.to_string().contains("another commit")));
    git(&workspace, &["reset", "--hard", commit]);
    std::fs::write(workspace.join(".env"), "sample").unwrap();
    assert_eq!(
        jobs.machine.ask(Request::Archive {
            session: id.clone()
        }),
        Reply::Done
    );
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    let finished = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(finished.commit, run.commit);
    assert_eq!(finished.pull_request.as_deref(), Some(PULL));
    assert_eq!(jobs.files(&finished), ["new"]);
    assert_eq!(
        std::fs::read_to_string(workspace.join("new")).unwrap(),
        "changed\n"
    );
    assert_eq!(jobs.machine.messages().len(), 3);
    let story = jobs.machine.story(id).join("\n");
    assert!(
        story.contains(check) && story.contains("The repeated check passed"),
        "{story}"
    );
}

#[test]
fn retry_names_only_changes_to_the_files_left_by_the_check() {
    let check = r#"touch "a$(printf '\033')report" b c d e f g; false"#;
    let jobs = Jobs::new(Some(check), json!({}));
    let mut job = job("write one x\nwrite two y");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::Failed);
    let workspace = jobs.machine.info(&id).workspace;
    for path in ["a\u{1b}report", "b", "c", "d", "e", "f"] {
        std::fs::write(workspace.join(path), "later").unwrap();
    }
    let Reply::Problem(problem) = jobs.retry(&run) else {
        panic!("retry accepted a dirty workspace");
    };
    let text = problem.to_string();
    for path in ["areport", "b", "c", "d", "e"] {
        assert!(text.contains(&format!("changed \"{path}\"")), "{text:?}");
    }
    assert!(text.contains("and 1 more"), "{text:?}");
    assert!(
        !text.contains("\"f\"") && !text.contains("\"g\"") && !text.contains('\u{1b}'),
        "{text:?}"
    );
    assert!(
        text.contains("workspace saved when the run ended"),
        "{text}"
    );

    for path in ["a\u{1b}report", "b", "c", "d", "e", "f", "g"] {
        std::fs::write(workspace.join(path), "").unwrap();
    }
    std::fs::write(workspace.join("one"), "later").unwrap();
    std::fs::remove_file(workspace.join("two")).unwrap();
    std::fs::remove_file(workspace.join("b")).unwrap();
    std::fs::write(workspace.join("new-after-run"), "").unwrap();
    let Reply::Problem(problem) = jobs.retry(&run) else {
        panic!("retry accepted changed and deleted files");
    };
    let text = problem.to_string();
    assert!(
        text.contains("changed \"one\"") && text.contains("deleted \"two\""),
        "{text}"
    );
    assert!(
        text.contains("deleted \"b\"") && text.contains("new \"new-after-run\""),
        "{text}"
    );

    std::fs::write(workspace.join("b"), "").unwrap();
    std::fs::remove_file(workspace.join("new-after-run")).unwrap();
    git(&workspace, &["restore", "one", "two"]);
    git(&workspace, &["switch", "-c", "another"]);
    assert!(matches!(jobs.retry(&run), Reply::Problem(problem)
        if problem.to_string().contains("Another branch is checked out")));
    git(&workspace, &["switch", run.branch.as_deref().unwrap()]);
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check: Edit::Set("true".into()),
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    assert_eq!(jobs.wait_for(&job, RunState::Finished).commit, run.commit);
}

#[test]
fn retry_of_an_older_run_needs_files_to_match_the_saved_commit() {
    let mut jobs = Jobs::new(Some("touch generated; false"), json!({}));
    let mut job = job("write work x");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::Failed);
    jobs.machine.stop();
    let db = rusqlite::Connection::open(jobs.machine.folder().join("private/daemon.db")).unwrap();
    db.execute(
        "UPDATE runs SET retry_files = NULL WHERE id = ?",
        [id.as_str()],
    )
    .unwrap();
    drop(db);
    jobs.machine.start();
    let Reply::Problem(problem) = jobs.retry(&run) else {
        panic!("retry accepted a workspace without a record");
    };
    let text = problem.to_string();
    assert!(
        text.contains("saved run commit") && text.contains("\"generated\""),
        "{text}"
    );
}

#[test]
fn retry_accepts_a_racy_tracked_setup_change() {
    let machine = Machine::new();
    let project = machine.project();
    std::fs::write(project.join("lock"), "version 1\n").unwrap();
    git(&project, &["add", "lock"]);
    git(&project, &["commit", "-qm", "lock"]);
    git(&project, &["config", "core.trustctime", "false"]);
    git(&project, &["config", "core.checkStat", "minimal"]);
    let mut settings = machine.project_settings();
    // The test setup runs without the fence so it can set the index's time.
    settings.setup = Some(
        "touch -t 200001010000 lock && git update-index --refresh &&
         touch -r lock \"$(git rev-parse --git-path index)\" &&
         echo 'version 2' > lock && touch -t 200001010000 lock"
            .into(),
    );
    settings.check = Some("false".into());
    let jobs = Jobs::with_project(machine, settings, json!({}));
    let mut job = job("write note.txt work");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    eventually("history names the setup change", || {
        jobs.machine
            .story(&id)
            .iter()
            .any(|entry| {
                entry.contains("Changes from setup or checks stayed in the workspace (\"lock\")")
            })
            .then_some(())
    });
    let workspace = jobs.machine.info(&id).workspace;
    assert_eq!(
        git(&workspace, &["--no-optional-locks", "status", "--short"]),
        "M lock"
    );
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check: Edit::Set("grep -qx 'version 2' lock && echo repeated > .env".into()),
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    let finished = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(finished.commit, failed.commit);
    assert_eq!(jobs.files(&finished), ["note.txt"]);
    assert_eq!(
        std::fs::read_to_string(workspace.join(".env")).unwrap(),
        "repeated\n",
    );
    assert!(
        jobs.machine
            .story(&id)
            .iter()
            .any(|entry| entry.contains("The repeated check passed."))
    );
}

#[test]
fn retry_reports_an_owner_executable_bit_change() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let machine = Machine::new();
    let mut settings = machine.project_settings();
    settings.setup = Some("echo sample > tool && chmod 700 tool".into());
    settings.check = Some("false".into());
    let jobs = Jobs::with_project(machine, settings, json!({}));
    let mut job = job("write work x");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let tool = jobs.machine.info(&id).workspace.join("tool");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o600)).unwrap();
    let Reply::Problem(problem) = jobs.retry(&failed) else {
        panic!("retry accepted a change to the owner's executable bit");
    };
    let text = problem.to_string();
    assert!(text.contains("executable bit changed \"tool\""), "{text}");

    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check: Edit::Set("test -x tool".into()),
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    let finished = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(finished.commit, failed.commit);
}

#[test]
fn retry_preserves_setup_and_copied_files_but_refuses_later_edits() {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    for (setup, copy, path) in [
        (
            "echo setup > AGENTS.md; touch generated",
            false,
            "AGENTS.md",
        ),
        ("echo setup > generated", false, "generated"),
        ("echo setup > generated", true, "sample-copy"),
        (":", true, "sample-copy"),
    ] {
        let machine = Machine::new();
        let secret = "sample-secret-from-copy";
        fs::write(machine.project().join("sample-copy"), secret).unwrap();
        let mut settings = machine.project_settings();
        settings.setup = Some(setup.into());
        settings.check = Some("false".into());
        if copy {
            settings.copy.push("sample-copy".into());
            if setup == ":" {
                fs::write(machine.project().join("generated"), "sample").unwrap();
                settings.copy.push("generated".into());
            }
        }
        let mut jobs = Jobs::with_project(machine, settings, json!({}));
        let mut job = pull_request("write work x");
        job.check = true;
        jobs.add(&job);
        let id = jobs.run_now(&job);
        let failed = jobs.wait_for(&job, RunState::Failed);
        let workspace = jobs.machine.info(&id).workspace;
        let file = workspace.join(path);
        let original = fs::read(&file).unwrap();
        let time = file.metadata().unwrap().modified().unwrap();
        let check = if copy || path == "generated" {
            "test -f generated && echo checked > .env"
        } else {
            "test -f generated && grep -qx setup AGENTS.md && echo checked > .env"
        };
        assert!(matches!(
            jobs.machine.ask(Request::ChangeProject(ChangeProject {
                project: job.project.clone(),
                check: Edit::Set(check.into()),
                ..Default::default()
            })),
            Reply::Project(_)
        ));
        jobs.machine.restart();
        let refused = |name: &str| {
            for _ in 0..2 {
                let Reply::Problem(problem) = jobs.retry(&failed) else {
                    panic!("retry accepted a later change");
                };
                let text = problem.to_string();
                assert!(text.contains(&format!("\"{name}\"")), "{text}");
                if path != "generated" {
                    assert!(!text.contains("\"generated\""), "{text}");
                }
            }
        };
        fs::write(&file, vec![b'x'; original.len()]).unwrap();
        fs::File::open(&file).unwrap().set_modified(time).unwrap();
        refused(path);
        fs::remove_file(&file).unwrap();
        refused(path);
        if path == "AGENTS.md" {
            git(&workspace, &["restore", "AGENTS.md"]);
            refused(path);
            fs::remove_file(&file).unwrap();
        }
        symlink("work", &file).unwrap();
        refused(path);
        fs::remove_file(&file).unwrap();
        fs::write(&file, &original).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        refused(path);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(workspace.join("later"), "user work").unwrap();
        refused("later");
        fs::remove_file(workspace.join("later")).unwrap();
        assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
        let finished = jobs.wait_for(&job, RunState::Finished);
        assert_eq!(finished.commit, failed.commit);
        assert_eq!(finished.pull_request.as_deref(), Some(PULL));
        assert_eq!(jobs.files(&finished), ["work"]);
        assert_eq!(
            fs::read_to_string(workspace.join(".env")).unwrap(),
            "checked\n"
        );
        if copy {
            let private = jobs.machine.folder().join("private");
            for file in ["daemon.db", "daemon.db-wal"] {
                if let Ok(bytes) = fs::read(private.join(file)) {
                    assert!(
                        !bytes
                            .windows(secret.len())
                            .any(|part| part == secret.as_bytes())
                    );
                }
            }
            assert!(!jobs.machine.log().contains(secret));
            let hash = std::process::Command::new("git")
                .args(["hash-object", "sample-copy"])
                .current_dir(jobs.machine.project())
                .output()
                .unwrap();
            let hash = String::from_utf8(hash.stdout).unwrap();
            let absent = std::process::Command::new("git")
                .args(["cat-file", "-e", hash.trim()])
                .current_dir(jobs.machine.project())
                .status()
                .unwrap();
            assert!(!absent.success());
        }
    }
}

#[test]
fn repeated_checks_can_update_their_outputs_until_the_daemon_dies() {
    let mut jobs = Jobs::new(Some("echo old > generated; false"), json!({}));
    let mut job = job("write work x");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let workspace = jobs.machine.info(&id).workspace;
    let change = |jobs: &Jobs, check: &str| {
        assert!(matches!(
            jobs.machine.ask(Request::ChangeProject(ChangeProject {
                project: job.project.clone(),
                check: Edit::Set(check.into()),
                ..Default::default()
            })),
            Reply::Project(_)
        ));
    };
    change(&jobs, "echo again >> generated; false");
    for _ in 0..3 {
        assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
        jobs.wait_for(&job, RunState::Failed);
    }
    assert_eq!(
        std::fs::read_to_string(workspace.join("generated")).unwrap(),
        "old\nagain\nagain\nagain\n"
    );
    change(&jobs, "echo stopped > generated; sleep 300");
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    eventually("the check wrote a file", || {
        (std::fs::read_to_string(workspace.join("generated"))
            .ok()?
            .trim()
            == "stopped")
            .then_some(())
    });
    jobs.cancel(&id);
    jobs.wait_for(&job, RunState::Failed);
    change(&jobs, "echo interrupted > generated; sleep 300");
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    eventually("the check wrote a file", || {
        (std::fs::read_to_string(workspace.join("generated"))
            .ok()?
            .trim()
            == "interrupted")
            .then_some(())
    });
    jobs.machine.kill();
    jobs.machine.start();
    jobs.wait_for(&job, RunState::Failed);
    assert!(matches!(jobs.retry(&failed), Reply::Problem(problem)
        if problem.to_string().contains("\"generated\"")));
}

#[test]
fn retry_accepts_a_copy_as_the_agent_left_it() {
    let machine = Machine::new();
    std::fs::write(machine.project().join("sample-copy"), "sample").unwrap();
    let mut settings = machine.project_settings();
    settings.check = Some("false".into());
    settings.copy.push("sample-copy".into());
    let jobs = Jobs::with_project(machine, settings, json!({}));
    let mut job = job("write work x\nwrite sample-copy changed");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    assert_eq!(jobs.files(&failed), ["work"]);
    let copy = jobs.machine.info(&id).workspace.join("sample-copy");
    let saved = std::fs::read(&copy).unwrap();
    assert!(String::from_utf8_lossy(&saved).contains("changed"));
    std::fs::write(&copy, "later").unwrap();
    assert!(matches!(jobs.retry(&failed), Reply::Problem(problem)
        if problem.to_string().contains("changed \"sample-copy\"")));
    std::fs::write(&copy, saved).unwrap();
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check: Edit::Set("grep -qx changed sample-copy".into()),
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    let finished = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(finished.commit, failed.commit);
    assert_eq!(jobs.files(&finished), ["work"]);
}

#[test]
fn retry_explains_why_a_nested_git_project_cannot_be_compared() {
    let jobs = Jobs::new(Some("false"), json!({}));
    let mut job = job("write work x");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let workspace = jobs.machine.info(&id).workspace;
    let nested = workspace.join("sample-repo");
    std::fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    git(
        &nested,
        &[
            "-c",
            "user.name=Sample",
            "-c",
            "user.email=sample@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "sample",
        ],
    );
    let Reply::Problem(problem) = jobs.retry(&failed) else {
        panic!("retry accepted a nested Git project");
    };
    let text = problem.to_string();
    assert!(
        text.contains("cannot compare a Git project") && text.contains("\"sample-repo\""),
        "{text}"
    );
    assert!(
        text.contains("move it elsewhere or ignore it in Git"),
        "{text}"
    );
    assert!(
        !text.contains("workspace saved when the run ended"),
        "{text}"
    );
    std::fs::rename(nested, jobs.machine.home().join("moved-repo")).unwrap();
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    assert_eq!(
        jobs.wait_for(&job, RunState::Failed).reason.as_deref(),
        Some("The repeated check failed.")
    );
}

#[test]
fn a_passed_retry_keeps_its_file_record_when_publishing_fails() {
    let jobs = Jobs::new(Some("echo old > generated; false"), json!({}));
    let mut job = pull_request("write work x");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::Failed);
    let workspace = jobs.machine.info(&id).workspace;
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check: Edit::Set("test -f generated && echo checked >> generated".into()),
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    let remote = jobs.machine.home().join("remote.git");
    let away = remote.with_extension("away");
    std::fs::rename(&remote, &away).unwrap();
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let failed = jobs.wait_for(&job, RunState::Failed);
    assert_eq!(failed.commit, run.commit);
    assert!(
        reason(&failed).contains("could not be pushed"),
        "{failed:?}"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("generated")).unwrap(),
        "old\nchecked\n"
    );
    let db = essorun_store::daemon::DaemonStore::open_to_read(
        &jobs.machine.folder().join("private/daemon.db"),
    )
    .unwrap();
    assert!(
        db.run(&id)
            .unwrap()
            .unwrap()
            .retry_files
            .is_some_and(|files| !files.is_empty())
    );
    std::fs::rename(away, remote).unwrap();
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    assert_eq!(jobs.wait_for(&job, RunState::Finished).commit, run.commit);
    assert_eq!(
        std::fs::read_to_string(workspace.join("generated")).unwrap(),
        "old\nchecked\n"
    );
}

#[test]
fn retry_reports_when_there_are_too_many_files_to_remember() {
    let check = "i=0; while [ \"$i\" -lt 1025 ]; do : > \"sample-$i\"; i=$((i + 1)); done; false";
    let jobs = Jobs::new(Some(check), json!({}));
    let mut job = job("write work x");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    assert_eq!(jobs.files(&failed), ["work"]);
    assert!(
        jobs.machine
            .story(&id)
            .join("\n")
            .contains("too many files to remember")
    );
    assert!(matches!(jobs.retry(&failed), Reply::Problem(problem)
        if problem.to_string().contains("could not keep a record")));
}

#[test]
fn retry_of_an_exhausted_check_can_finish_unchecked_after_job_removal() {
    let jobs = Jobs::new(Some("false"), json!({}));
    let mut job = job("write new x");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    assert!(matches!(
        jobs.machine.ask(Request::RemoveJob {
            job: job.id,
            delete_here: false,
            delete_pushed: false,
            anyway: true,
            agreed: vec![]
        }),
        Reply::JobRemoved(_)
    ));
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project,
            check: Edit::Remove,
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    jobs.machine.wait_for(&id, SessionState::Ready);
    let story = jobs.machine.story(&id).join("\n");
    assert!(story.contains("It was not checked"), "{story}");
    assert_eq!(jobs.machine.messages().len(), 3);
}

#[test]
fn a_stopped_or_interrupted_repeated_check_waits_for_another_retry() {
    let mut jobs = Jobs::new(Some("false"), json!({}));
    let mut job = job("write new x");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let workspace = jobs.machine.info(&id).workspace;
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check: Edit::Set("echo started >> .env; sleep 300".into()),
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    let started = |count| {
        eventually("the repeated check is running", || {
            let text = std::fs::read_to_string(workspace.join(".env")).ok()?;
            (text.lines().filter(|line| *line == "started").count() == count).then_some(())
        });
    };
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    started(1);
    assert_eq!(jobs.retry(&failed), Reply::Problem(Problem::Busy));
    jobs.cancel(&id);
    jobs.wait_for(&job, RunState::Failed);

    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    started(2);
    jobs.machine.kill();
    jobs.machine.start();
    let recovered = jobs.wait_for(&job, RunState::Failed);
    assert!(reason(&recovered).contains("restarted during the repeated check"));
    assert_eq!(recovered.commit, failed.commit);
    assert_eq!(jobs.machine.messages().len(), 3);
    std::fs::remove_dir_all(workspace).unwrap();
    assert!(matches!(jobs.retry(&recovered), Reply::Problem(problem)
        if problem.to_string().contains("restore the workspace")));
}

#[test]
fn a_check_that_never_ends_is_stopped() {
    let jobs = Jobs::new(Some("sleep 300"), json!({ "check": 200 }));
    let mut job = job("write new x");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert_eq!(reason(&run), "The check failed 3 times.");
    let told = jobs.machine.messages().pop().unwrap();
    assert!(told.contains("took longer than"), "{told}");
}

#[test]
fn an_agent_that_works_too_long_is_stopped_and_its_work_is_kept() {
    let jobs = Jobs::new(None, json!({ "work": 400 }));
    let mut job = job("write new x\nwait 60000");
    job.result = JobResult::PullRequest;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert!(reason(&run).contains("longest time for a run"), "{run:?}");
    assert_eq!(jobs.files(&run), ["new"]);
    assert!(jobs.pushed().is_empty());
}

/// A message is only a talk. "Continue" lets the run go on.
#[test]
fn an_interrupted_run_goes_on_only_after_continue() {
    let jobs = Jobs::new(
        Some("echo check > check-report.txt; test -e checked || sleep 2; test -e checked"),
        json!({}),
    );
    let mut job = job("write new x\nwait 60000");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Working);
    let session = run.session.unwrap();
    jobs.machine.wait_for_word(&session, "new");
    jobs.cancel(&session);
    let run = jobs.wait_for(&job, RunState::Interrupted);
    assert_eq!(reason(&run), "You stopped it.");
    jobs.machine.wait_for(&session, SessionState::Ready);

    jobs.machine.say(&session, "write more x");
    jobs.machine.wait_for_word(&session, "more");
    jobs.machine.wait_for(&session, SessionState::Ready);
    let paused = jobs.last_run(&job).unwrap();
    assert_eq!(paused.state, RunState::Interrupted);
    assert!(paused.commit.is_none());
    jobs.go_on(&session);
    jobs.wait_for(&job, RunState::Checking);
    let busy = jobs.machine.try_to_say(&session, "say no");
    assert_eq!(busy, Reply::Problem(Problem::Busy));
    let folder = jobs.machine.info(&session).workspace;
    eventually("the check wrote its report", || {
        folder.join("check-report.txt").exists().then_some(())
    });
    jobs.cancel(&session);
    // Only the check runs again, and the agent is not asked.
    std::fs::write(folder.join("checked"), "").unwrap();
    jobs.go_on(&session);
    let run = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(jobs.files(&run), ["checked", "more", "new"]);
    // The task, the talk, and once the message of Essorun to finish.
    let messages = jobs.machine.messages();
    assert_eq!(messages.len(), 3, "{messages:#?}");
    assert!(messages[2].contains("Do not repeat what is done"));
}

/// The agent does not react yet when the machine dies. The user stopped it, so
/// nothing may go on by itself.
#[test]
fn a_stopped_run_stays_stopped_after_a_crash() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = job("write new x\nrun sleep 20");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Working);
    let session = run.session.unwrap();
    jobs.machine.wait_for_word(&session, "sleep 20");
    let cancel = Request::Cancel { session };
    assert_eq!(jobs.machine.ask(cancel), Reply::Done);
    jobs.machine.kill();
    jobs.machine.start();
    jobs.wait_for(&job, RunState::Interrupted);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(jobs.machine.messages().len(), 1);
}

/// An agent that ends in the middle: `continue` asks it to finish.
#[test]
fn continue_asks_the_agent_to_finish() {
    let jobs = Jobs::new(None, json!({}));
    let job = job("write new x\ncrash");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Interrupted);
    assert!(reason(&run).contains("stopped unexpectedly"), "{run:?}");
    let session = run.session.unwrap();
    assert_eq!(jobs.machine.ask(Request::Continue { session }), Reply::Done);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(jobs.files(&run), ["new"]);
    let messages = jobs.machine.messages();
    assert_eq!(messages.len(), 2);
    assert!(messages[1].contains("Do not repeat what is done"));
}

/// The normal end of the daemon is no reason to leave a run behind.
#[test]
fn a_run_goes_on_after_a_restart() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = job("write new x\nwait 60000");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Working);
    let session = run.session.unwrap();
    jobs.machine.wait_for_word(&session, "new");
    assert!(jobs.machine.stop().0.success());
    // Much later. It has begun, so it is not skipped.
    jobs.set_clock(300);
    jobs.machine.start();
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(jobs.files(&run), ["new"]);
    let messages = jobs.machine.messages();
    assert_eq!(messages.len(), 2, "{messages:#?}");
    assert!(messages[1].contains("Do not repeat what is done"));
}

/// A stopped commit leaves the branch alone and takes hand edits on retry.
#[test]
fn a_stopped_commit_includes_hand_edits_on_retry() {
    let jobs = Jobs::new(None, json!({}));
    let job = job("write .gitattributes new filter=slow\nwrite new first");
    let begun = jobs.machine.folder().join("commit-begun");
    let slow = format!("touch '{}'; sleep 2; cat", begun.display());
    jobs.git(&["config", "filter.slow.clean", &slow]);
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Committing);
    let session = run.session.clone().unwrap();
    let folder = jobs.machine.info(&session).workspace;
    eventually("the commit has begun", || begun.exists().then_some(()));
    jobs.cancel(&session);
    std::fs::write(folder.join("new"), "second\n").unwrap();
    let run = jobs.wait_for(&job, RunState::Failed);
    assert_eq!(reason(&run), "You stopped it.");
    assert!(jobs.files(&run).is_empty());
    let branch = run.branch.as_deref().unwrap();
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.commit, Some(jobs.git(&["rev-parse", branch])));
    assert_eq!(jobs.git(&["show", &format!("{branch}:new")]), "second");
    let new = format!("main..{branch}");
    assert_eq!(jobs.git(&["rev-list", "--count", &new]), "1");
}

/// Git would leave its locks in the project of the user when it is killed. So the
/// daemon ends only after the commit.
#[test]
fn a_normal_stop_waits_for_a_commit() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = job("write .gitattributes new filter=slow\nwrite new x");
    let begun = jobs.machine.folder().join("commit-begun");
    let slow = format!("touch '{}'; sleep 1; cat", begun.display());
    jobs.git(&["config", "filter.slow.clean", &slow]);
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Committing);
    // On a busy machine, the commit begins later than the step.
    eventually("the commit has begun", || begun.exists().then_some(()));
    assert!(jobs.machine.stop().0.success());
    assert_eq!(jobs.files(&run), [".gitattributes", "new"]);
    let commit = jobs.git(&["rev-parse", run.branch.as_deref().unwrap()]);
    jobs.machine.start();
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.commit, Some(commit));
}

/// The daemon dies just before the task leaves it. Nobody can know that, so the
/// task is not sent again by itself. The user can do it.
#[test]
fn a_task_that_got_lost_can_be_given_by_hand() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = job("write new x");
    jobs.add(&job);
    jobs.machine.stop();
    jobs.set_clock(15);
    jobs.machine.start_and_die_at("sending-saved");
    jobs.machine.wait_until_dead();
    jobs.machine.start();
    let run = jobs.wait_for(&job, RunState::Interrupted);
    let session = run.session.unwrap();
    // "Finish the task" makes no sense for an agent that has none.
    let go_on = Request::Continue {
        session: session.clone(),
    };
    assert_eq!(jobs.machine.ask(go_on), Reply::Done);
    jobs.machine.wait_for(&session, SessionState::Failed);
    jobs.wait_for(&job, RunState::Interrupted);
    assert!(jobs.machine.messages().is_empty());

    // The user gives the task, and then goes on with the run.
    jobs.machine.say(&session, "write by-hand x");
    jobs.machine
        .wait_for_word(&session, "this is a new conversation");
    jobs.machine.wait_for_word(&session, "by-hand");
    jobs.machine.wait_for(&session, SessionState::Ready);
    assert_eq!(jobs.last_run(&job).unwrap().state, RunState::Interrupted);
    jobs.go_on(&session);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(jobs.files(&run), ["by-hand"]);
    let messages = jobs.machine.messages();
    assert_eq!(messages.len(), 2, "{messages:#?}");
    assert_eq!(messages[0], "write by-hand x");
}

/// The agent does not know the conversation any more.
#[test]
fn a_run_that_cannot_go_on_waits_for_the_user() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = job("write new x\nwait 60000");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Working);
    jobs.machine.wait_for_word(&run.session.unwrap(), "new");
    jobs.machine.kill();
    jobs.machine.set_agent(&["--forgetful"]);
    jobs.machine.start();
    let run = jobs.wait_for(&job, RunState::Interrupted);
    assert_eq!(jobs.machine.messages().len(), 1);
    // Nothing is lost.
    let workspace = jobs.machine.info(&run.session.unwrap()).workspace;
    assert!(workspace.join("new").exists());
}

/// A run that could not begin says why, and waits for the user.
#[test]
fn a_setup_that_fails_stops_the_run() {
    let jobs = Jobs::new(None, json!({}));
    let project = ProjectSettings {
        name: "broken".into(),
        setup: Some("echo nothing works; exit 3".into()),
        ..jobs.machine.project_settings()
    };
    jobs.machine.ask(Request::AddProject(project));
    let mut job = job("say never");
    job.project = "broken".into();
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Interrupted);
    assert_eq!(reason(&run), "The setup command failed with the code 3.");
    assert!(jobs.machine.messages().is_empty());
}

#[test]
fn nothing_starts_when_the_disk_is_almost_full() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = job("say hello");
    jobs.add(&job);
    jobs.machine.settings["limits"]["disk"] = json!(u64::MAX);
    jobs.machine.restart();
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Skipped);
    assert!(reason(&run).contains("almost full"), "{run:?}");
    let by_hand = Request::RunJob {
        id: Id::random(),
        job: job.id.clone(),
    };
    assert!(matches!(jobs.machine.ask(by_hand), Reply::Problem(_)));
    let Reply::Status(status) = jobs.machine.ask(Request::Status) else {
        panic!("no status")
    };
    assert!(status.warnings[0].contains("almost full"));
    assert!(jobs.machine.messages().is_empty());
}

/// The clock of a machine can be wrong for a moment.
#[test]
fn a_clock_that_jumps_starts_nothing_twice() {
    let jobs = Jobs::new(None, json!({}));
    let job = job("say hello");
    jobs.add(&job);
    jobs.set_clock(15);
    jobs.wait_for(&job, RunState::NothingChanged);
    // An hour back, and again over the same time.
    for minutes in [-45, 14, 15, 16] {
        jobs.set_clock(minutes);
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    assert_eq!(jobs.info(&job).last_runs.len(), 1);
    let warnings = |jobs: &Jobs| match jobs.machine.ask(Request::Status) {
        Reply::Status(status) => status.warnings,
        other => panic!("{other:?}"),
    };
    assert_eq!(warnings(&jobs), [] as [String; 0]);

    // A year ahead for a moment. Nothing runs, and the user is told.
    jobs.set_clock(365 * DAY);
    jobs.wait_for(&job, RunState::Skipped);
    jobs.set_clock(16);
    std::thread::sleep(std::time::Duration::from_millis(60));
    let warnings = warnings(&jobs);
    assert!(warnings[0].contains("went back"), "{warnings:?}");
    assert_eq!(jobs.machine.messages().len(), 1);
}

/// What would go wrong at night is refused at once.
#[test]
fn a_job_that_cannot_work_is_refused() {
    let jobs = Jobs::new(None, json!({}));
    let refused = |change: &dyn Fn(&mut JobSettings), expected: &str| {
        let mut job = job("say hello");
        change(&mut job);
        let Reply::Problem(problem) = jobs.try_to_add(&job) else {
            panic!("{expected}: it was added")
        };
        let problem = problem.to_string();
        assert!(problem.contains(expected), "{problem}");
    };
    refused(&|job| job.name = " ".into(), "1 to 64 letters");
    refused(&|job| job.name = "a\nb".into(), "one line");
    refused(&|job| job.message = " ".into(), "empty");
    refused(&|job| job.agent = "nobody".into(), "nobody");
    refused(&|job| job.project = "nothing".into(), "nothing");
    // The user can follow this advice, also when the project has sessions already.
    refused(&|job| job.check = true, "essorun schedule without --check");
    refused(&|job| job.schedule.zone = "Moon".into(), "Moon");
    refused(
        &|job| {
            job.settings.insert("mode".into(), "x".into());
        },
        "mode",
    );
    let once = |job: &mut JobSettings| {
        job.schedule.repeat = Repeat::Once {
            date: "2026-12-23".into(),
            time: "07:15".parse().unwrap(),
        }
    };
    refused(&once, "already over");
    // Without a login there is no pull request in the night.
    let pull = |job: &mut JobSettings| job.result = JobResult::PullRequest;
    let is_out = jobs.write("gh-is-out", "");
    refused(&pull, "gh auth login --hostname github.com");
    std::fs::remove_file(is_out).unwrap();
    // The user pushes to a copy of their own.
    jobs.git(&["config", "remote.pushDefault", "copy"]);
    refused(&pull, "remote.pushDefault");
    jobs.git(&["config", "--unset", "remote.pushDefault"]);
    // The remote is no place where a pull request can be made.
    jobs.git(&["remote", "set-url", "origin", "../remote.git"]);
    refused(&pull, "GitHub");
    jobs.git(&["remote", "remove", "origin"]);
    refused(&pull, "no remote");
    assert_eq!(jobs.machine.ask(Request::Jobs), Reply::Jobs(Vec::new()));
}

#[test]
fn a_job_can_be_changed_and_its_project_stays() {
    let jobs = Jobs::new(None, json!({}));
    let old = job("say old");
    jobs.add(&old);
    let same = jobs.add(&old);
    assert_eq!(same.job, old);
    let mut new = old.clone();
    new.message = "say new".into();
    new.schedule.repeat = Repeat::Daily {
        time: "07:30".parse().unwrap(),
    };
    let changed = jobs.machine.ask(Request::ChangeJob(new.clone()));
    assert!(matches!(changed, Reply::Job(info) if info.next == Some(at(30))));
    let project = "my-app".into();
    let remove = jobs.machine.ask(Request::RemoveProject { project });
    assert_eq!(remove, Reply::Problem(Problem::ProjectInUse));
    jobs.set_clock(30);
    jobs.wait_for(&new, RunState::NothingChanged);
    assert_eq!(jobs.machine.messages(), ["say new"]);
}

/// The session of a run is deleted like any other. The run stays in the list.
#[test]
fn the_session_of_a_run_can_be_deleted_while_it_works() {
    let jobs = Jobs::new(None, json!({}));
    let job = job("wait 60000");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Working);
    let session = run.session.unwrap();
    let delete = |anyway| Request::Delete {
        session: session.clone(),
        anyway,
    };
    assert_eq!(
        jobs.machine.ask(delete(false)),
        Reply::Problem(Problem::Busy)
    );
    assert_eq!(jobs.machine.ask(delete(true)), Reply::Done);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert_eq!((run.session.as_ref(), run.branch.as_ref()), (None, None));
    assert_eq!(jobs.git(&["branch", "--list", "essorun/*"]), "");
    // The job goes on.
    jobs.set_clock(DAY + 15);
    jobs.wait_for(&job, RunState::Working);
}

/// The history says in words what happened.
#[test]
fn the_history_of_a_run_explains_every_step() {
    let jobs = Jobs::new(Some("true"), json!({}));
    let mut job = job("write new x");
    job.check = true;
    jobs.add(&job);
    let run = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::Finished);
    let history = jobs.machine.history(&run);
    let states = history.iter().filter_map(|entry| match &entry.item {
        Item::State { reason, .. } => reason.clone(),
        _ => None,
    });
    let states: Vec<String> = states.collect();
    let [checking, committing, end] = &states[..] else {
        panic!("{states:#?}")
    };
    assert!(checking.contains("check of the project runs now"));
    assert!(committing.contains("The check passed"));
    assert!(end.contains("essorun/nightly/2026-12-24-0700"), "{end}");
}

/// The check passed, but the commit did not work. Then the agent changes something
/// else, and the last step is tried again.
#[test]
fn retry_can_take_up_a_new_check_or_leave_out_a_removed_one() {
    let check = "echo checked >> checks";
    let jobs = Jobs::new(Some(check), json!({}));
    let mut job = job("write new x\nask Ready?");
    job.check = true;
    jobs.add(&job);
    let change = |check| {
        let reply = jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check,
            ..Default::default()
        }));
        assert!(matches!(reply, Reply::Project(_)), "{reply:?}");
    };
    change(Edit::Remove);
    for (edit, end, output) in [
        (Edit::Set(check.into()), RunState::Finished, "checked\n"),
        (Edit::Remove, RunState::FinishedNotChecked, "checked\n"),
    ] {
        let id = jobs.run_now(&job);
        let question = jobs.machine.wait_for_question(&id);
        let info = jobs.machine.info(&id);
        let lock = jobs
            .machine
            .project()
            .join(format!(".git/refs/heads/{}.lock", info.branch));
        std::fs::write(&lock, "").unwrap();
        assert_eq!(jobs.machine.answer(&id, question, "yes"), Reply::Done);
        let failed = jobs.wait_for(&job, RunState::Failed);
        assert!(failed.commit.is_none(), "{failed:?}");
        change(edit);
        std::fs::remove_file(lock).unwrap();
        assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
        let finished = jobs.wait_for(&job, end);
        assert!(finished.commit.is_some(), "{finished:?}");
        assert_eq!(
            std::fs::read_to_string(info.workspace.join("checks")).unwrap(),
            output
        );
    }
}

#[test]
fn a_run_that_says_checked_was_checked() {
    let jobs = Jobs::new(Some("! test -e broken"), json!({}));
    let mut job = job("write new x\nask Ready to check?");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::NeedsYou);
    let session = run.session.clone().unwrap();
    let question = jobs.machine.wait_for_question(&session);
    // Another program of Git holds the branch for too long.
    let branch = run.branch.clone().unwrap();
    let lock = jobs.machine.project().join(".git/refs/heads");
    let lock = lock.join(format!("{branch}.lock"));
    std::fs::write(&lock, "").unwrap();
    assert_eq!(jobs.machine.answer(&session, question, "yes"), Reply::Done);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert_eq!(run.commit, None);
    jobs.machine.say(&session, "write broken x");
    jobs.machine.wait_for_word(&session, "broken");
    jobs.machine.wait_for(&session, SessionState::Ready);
    std::fs::remove_file(lock).unwrap();
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    // Now the check fails, and the agent cannot repair that.
    let run = eventually("it is over", || {
        let run = jobs.last_run(&job)?;
        (run.commit.is_some() && run.state.is_over()).then_some(run)
    });
    assert_eq!(reason(&run), "The check failed 3 times.");
}

/// The user stops a run, because something is wrong, and asks the agent about it.
/// Only "continue" lets the run go on and publish its work.
#[test]
fn a_question_about_a_stopped_run_publishes_nothing() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new wrong\nwait 60000");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Working);
    let session = run.session.unwrap();
    jobs.machine.wait_for_word(&session, "new");
    jobs.cancel(&session);
    jobs.wait_for(&job, RunState::Interrupted);
    jobs.machine.wait_for(&session, SessionState::Ready);
    let told = jobs.machine.story(&session).join("\n");
    jobs.machine.say(&session, "say I do not know why");
    // The message itself holds these words too.
    jobs.machine
        .wait_for_word(&session, "text: I do not know why");
    eventually("everything rests", || {
        let over = jobs.last_run(&job)?.state.is_over();
        let rests = jobs.machine.info(&session).state == SessionState::Ready;
        (over && rests).then_some(())
    });
    let pulls = jobs.read("pulls.log");
    assert!(pulls.is_empty() && jobs.pushed().is_empty(), "{pulls}");
    assert!(told.contains("essorun continue"), "{told}");
    jobs.go_on(&session);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
}

/// The setup did not work in the night, for example because the network was gone. The
/// history says "Continue to send it now", and the user does that. Then the run is
/// carried out like any other.
#[test]
fn a_run_that_could_not_begin_is_carried_out_when_the_user_goes_on() {
    let jobs = Jobs::on(Machine::with_real_workspaces(false), None, json!({}));
    let network = jobs.machine.home().join("network");
    let project = ProjectSettings {
        name: "other".into(),
        setup: Some(format!("test -e '{}'", network.display())),
        ..jobs.machine.project_settings()
    };
    jobs.machine.ask(Request::AddProject(project));
    let mut job = pull_request("write new x");
    job.project = "other".into();
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Interrupted);
    let session = run.session.unwrap();
    let told = jobs.machine.story(&session).join("\n");
    assert!(told.contains("Continue to send it now"), "{told}");
    assert!(
        told.contains(&format!("essorun continue {}", session.short())),
        "{told}"
    );
    std::fs::write(network, "").unwrap();
    jobs.go_on(&session);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert!(
        run.commit.is_some() && run.pull_request.is_some(),
        "{run:?}"
    );
}

/// The user stops the agent while it repairs its work. Then it needs the output of
/// the check once more.
#[test]
fn the_agent_gets_the_output_of_the_check_again() {
    let jobs = Jobs::new(Some("echo 'wait 60000'; exit 1"), json!({}));
    let mut job = job("write new x");
    job.check = true;
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let message = |number: usize| {
        eventually("the agent got it", || {
            jobs.machine.messages().into_iter().nth(number)
        })
    };
    assert!(message(1).contains("wait 60000"));
    jobs.cancel(&session);
    jobs.wait_for(&job, RunState::Interrupted);
    jobs.go_on(&session);
    let told = message(2);
    assert!(told.contains("Do not repeat what is done"), "{told}");
    assert!(told.contains("wait 60000"), "{told}");
}

/// The task is dropped, so there is nothing with which the run could go on.
#[test]
fn a_run_ends_when_the_user_drops_its_task() {
    let jobs = Jobs::new(None, json!({}));
    let project = ProjectSettings {
        name: "broken".into(),
        setup: Some("exit 3".into()),
        ..jobs.machine.project_settings()
    };
    jobs.machine.ask(Request::AddProject(project));
    let mut job = job("say never");
    job.project = "broken".into();
    jobs.add(&job);
    jobs.set_clock(15);
    let session = jobs.wait_for(&job, RunState::Interrupted).session.unwrap();
    jobs.cancel(&session);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert!(
        reason(&run).contains("before the agent got its task"),
        "{run:?}"
    );
    let go_on = Request::Continue { session };
    assert!(matches!(jobs.machine.ask(go_on), Reply::Problem(_)));
    assert!(jobs.machine.messages().is_empty());
}

#[test]
fn a_branch_of_the_user_with_the_same_name_is_not_touched() {
    let jobs = Jobs::new(None, json!({}));
    let name = "essorun/nightly/2026-12-24-0715";
    jobs.git(&["branch", name]);
    let before = jobs.git(&["rev-parse", name]);
    let job = job("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.branch, Some(format!("{name}-2")));
    jobs.delete(&run.session.unwrap());
    assert_eq!(jobs.git(&["rev-parse", name]), before);
}
