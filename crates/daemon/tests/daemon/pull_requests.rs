//! What a run publishes, and where. A second repository on this machine is the
//! remote, and a small script stands in for GitHub's `gh`.

use std::os::unix::fs::PermissionsExt;

use essorun_core::api::{ChangeProject, Edit, Problem, Reply, Request, RunState, SessionState};
use serde_json::json;

use crate::{
    jobs::{DAY, Jobs, PULL, pull_request, reason},
    machine::{Machine, alive, eventually, git},
};

#[test]
fn a_retry_uses_the_new_check_and_keeps_the_publish_target() {
    let check = "echo old >> checks; test -f fixed || { echo 'write fixed yes'; exit 7; }";
    let mut jobs = Jobs::new(Some(check), json!({}));
    let mut job = pull_request("write new x\nask Ready?");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let question = jobs.machine.wait_for_question(&id);
    let info = jobs.machine.info(&id);
    let lock = jobs
        .machine
        .project()
        .join(format!(".git/refs/heads/{}.lock", info.branch));
    std::fs::write(&lock, "").unwrap();

    // The new branch would send a run to another remote if it were used here.
    jobs.git(&["branch", "next"]);
    jobs.git(&["remote", "add", "other", "."]);
    jobs.git(&["config", "branch.next.remote", "other"]);
    let changed = jobs.machine.ask(Request::ChangeProject(ChangeProject {
        project: "my-app".into(),
        check: Edit::Set("echo new > checks".into()),
        main_branch: Edit::Set("next".into()),
        ..Default::default()
    }));
    assert!(matches!(changed, Reply::Project(_)), "{changed:?}");

    assert_eq!(jobs.machine.answer(&id, question, "yes"), Reply::Done);
    let failed = jobs.wait_for(&job, RunState::Failed);
    assert!(failed.commit.is_none(), "{failed:?}");
    let checks = info.workspace.join("checks");
    assert_eq!(std::fs::read_to_string(&checks).unwrap(), "old\nold\n");
    assert!(info.workspace.join("fixed").exists());
    std::fs::remove_file(lock).unwrap();
    jobs.machine.stop();
    jobs.machine.start_and_die_at("checking");
    jobs.machine.wait_until_answers();
    drop(send(&jobs, &Request::RetryRun { run: failed.id }));
    jobs.machine.wait_until_dead();
    jobs.machine.start();
    let finished = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(finished.pull_request.as_deref(), Some(PULL));
    assert_eq!(std::fs::read_to_string(&checks).unwrap(), "new\n");
    let pull: serde_json::Value = serde_json::from_str(&jobs.read("pull-text")).unwrap();
    assert_eq!(pull["base"], "main");

    let reply = remove_job(&jobs, &job, false, true, false).unwrap();
    let Reply::JobRemoved(removal) = reply else {
        panic!("{reply:?}");
    };
    assert!(removal.deleted_pushed.is_empty());
    assert_eq!(removal.unverified_pushed.len(), 1);
    assert_eq!(
        removal.unverified_pushed[0].branch.as_deref(),
        Some(info.branch.as_str())
    );
    assert_eq!(jobs.pushed(), [info.branch]);

    let mut later = crate::jobs::job("write new x");
    later.name = "later".into();
    later.check = true;
    jobs.add(&later);
    let id = jobs.run_now(&later);
    jobs.wait_for(&later, RunState::Finished);
    let workspace = jobs.machine.info(&id).workspace;
    assert_eq!(
        std::fs::read_to_string(workspace.join("checks")).unwrap(),
        "new\n"
    );
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: "my-app".into(),
            check: Edit::Remove,
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    let id = jobs.run_now(&later);
    let unchecked = jobs.wait_for(&later, RunState::FinishedNotChecked);
    assert_eq!(unchecked.session.as_ref(), Some(&id));
    assert!(!jobs.machine.info(&id).workspace.join("checks").exists());
}

fn remove_job(
    jobs: &Jobs,
    job: &essorun_core::api::JobSettings,
    here: bool,
    github: bool,
    anyway: bool,
) -> Option<Reply> {
    let request = Request::RemoveJob {
        job: job.id.clone(),
        delete_here: here,
        delete_pushed: github,
        anyway,
        agreed: vec![],
    };
    let request = serde_json::to_string(&request).unwrap();
    let mut device = jobs.machine.device();
    device.send(format!("{request}\n").as_bytes());
    device.next()
}

#[test]
fn removing_a_job_warns_before_changing_anything() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    // Keep an active run open while an earlier run has work on both machines.
    let mut changed = job.clone();
    changed.message = "write other x\nask Shall I go on?".into();
    assert!(matches!(
        jobs.machine.ask(Request::ChangeJob(changed)),
        Reply::Job(_)
    ));
    let active = jobs.run_now(&job);
    let question = jobs.machine.wait_for_question(&active);
    let before = jobs.info(&job);
    let warning = remove_job(&jobs, &job, true, true, false).unwrap();
    let Reply::Problem(problem) = warning else {
        panic!("{warning:?}")
    };
    let text = problem.to_string();
    for word in [PULL, "not merged", "will stop", session.short()] {
        assert!(text.contains(word), "{text}");
    }
    assert_eq!(jobs.info(&job), before);
    assert_eq!(jobs.pushed(), [run.branch.unwrap()]);
    assert!(jobs.machine.info(&session).workspace.join("new").exists());
    assert_eq!(jobs.machine.answer(&active, question, "yes"), Reply::Done);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
}

#[test]
fn removing_a_job_only_deletes_its_unchanged_pushed_branches() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    let other = super::jobs::pull_request("write other x");
    let other = essorun_core::api::JobSettings {
        name: "other".into(),
        ..other
    };
    jobs.add(&job);
    jobs.add(&other);
    let session = jobs.run_now(&job);
    let first = jobs
        .wait_for(&job, RunState::FinishedNotChecked)
        .branch
        .unwrap();
    jobs.run_now(&job);
    let second = jobs
        .wait_for(&job, RunState::FinishedNotChecked)
        .branch
        .unwrap();
    jobs.run_now(&other);
    let unrelated = jobs
        .wait_for(&other, RunState::FinishedNotChecked)
        .branch
        .unwrap();
    let remote = jobs.machine.home().join("remote.git");
    let main = git(&remote, &["rev-parse", "main"]);
    let outside = format!("{first}-another-machine");
    git(&remote, &["branch", &outside, &first]);
    let second_ref = format!("refs/heads/{second}");
    let more = git(
        &remote,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit-tree",
            &format!("{second}^{{tree}}"),
            "-p",
            &second,
            "-m",
            "Someone else's work",
        ],
    );
    git(&remote, &["update-ref", &second_ref, &more]);

    let reply = remove_job(&jobs, &job, false, true, true).unwrap();
    let text = serde_json::to_string(&reply).unwrap();
    assert!(!matches!(reply, Reply::Problem(_)), "{reply:?}");
    assert!(text.contains(&second), "{text}");
    let mut kept = vec![second, outside, unrelated];
    kept.sort();
    assert_eq!(jobs.pushed(), kept);
    assert_eq!(git(&remote, &["rev-parse", "main"]), main);
    assert_eq!(git(&remote, &["rev-parse", &second_ref]), more);
    assert!(jobs.machine.info(&session).workspace.exists());
}

#[test]
fn the_lease_keeps_a_branch_that_changes_during_job_removal() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    let branch = run.branch.unwrap();
    let real_git = std::process::Command::new("which")
        .arg("git")
        .output()
        .unwrap();
    let real_git = String::from_utf8(real_git.stdout).unwrap();
    let home = jobs.machine.home();
    let script = format!(
        r#"#!/bin/sh
home=$(dirname "$0")/..
for arg; do
    case "$arg" in
      --force-with-lease=refs/heads/{branch}:*)
        "{real_git}" --git-dir="$home/remote.git" update-ref refs/heads/{branch} refs/heads/main
        ;;
    esac
done
exec "{real_git}" "$@"
"#,
        real_git = real_git.trim(),
    );
    let shim = jobs.machine.programs_first().join("git");
    std::fs::write(&shim, script).unwrap();
    std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700)).unwrap();

    let line = serde_json::to_string(&Request::RemoveJob {
        job: job.id,
        delete_here: false,
        delete_pushed: true,
        anyway: true,
        agreed: vec![],
    })
    .unwrap()
        + "\n";
    let mut first = jobs.machine.device();
    let mut second = jobs.machine.device();
    first.send(line.as_bytes());
    second.send(line.as_bytes());
    let replies = [first.next(), second.next()];
    let mut kept = Vec::new();
    for reply in replies {
        let Some(Reply::JobRemoved(result)) = reply else {
            panic!("{reply:?}")
        };
        kept.extend(result.kept_pushed);
    }
    assert_eq!(kept, [branch.as_str()]);
    let remote = home.join("remote.git");
    assert_eq!(
        git(&remote, &["rev-parse", &branch]),
        git(&remote, &["rev-parse", "main"])
    );
}

#[test]
fn removing_a_job_can_retry_when_the_remote_is_unavailable() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let workspace = jobs.machine.info(&session).workspace;
    let remote = jobs.machine.home().join("remote.git");
    let away = remote.with_extension("away");
    std::fs::rename(&remote, &away).unwrap();
    let warning = remove_job(&jobs, &job, true, true, false).unwrap();
    assert!(matches!(warning, Reply::Problem(_)), "{warning:?}");
    assert!(!jobs.info(&job).paused);
    let failed = remove_job(&jobs, &job, true, true, true).unwrap();
    let Reply::Problem(problem) = failed else {
        panic!("{failed:?}")
    };
    assert!(
        problem.to_string().contains("Repeat the same command"),
        "{problem}"
    );
    assert!(jobs.info(&job).paused);
    assert!(workspace.exists());

    std::fs::rename(&away, &remote).unwrap();
    let reply = remove_job(&jobs, &job, true, true, true).unwrap();
    assert!(!matches!(reply, Reply::Problem(_)), "{reply:?}");
    assert!(!workspace.exists());
    assert!(jobs.pushed().is_empty());
}

#[test]
fn removal_does_not_name_branches_it_already_deleted() {
    removal_after_one_branch_was_refused(false);
}

#[test]
fn removal_does_not_name_a_branch_somebody_else_deleted() {
    removal_after_one_branch_was_refused(true);
}

fn removal_after_one_branch_was_refused(already_gone: bool) {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    let mut branches = Vec::new();
    for _ in 0..3 {
        jobs.run_now(&job);
        let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
        branches.push(run.branch.unwrap());
    }
    let remote = jobs.machine.home().join("remote.git");
    if already_gone {
        git(&remote, &["branch", "-D", &branches[0]]);
    }
    let refused = &branches[2];
    let hook = remote.join("hooks/update");
    std::fs::write(
        &hook,
        format!("#!/bin/sh\ntest \"$1\" != 'refs/heads/{refused}'\n"),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();

    let first = remove_job(&jobs, &job, true, true, true).unwrap();
    let Reply::Problem(Problem::JobRemovalIncomplete { removal, remaining }) = first else {
        panic!("{first:?}");
    };
    assert!(remaining.iter().any(|reason| reason.contains(refused)));
    assert_eq!((removal.deleted_here, removal.kept_here), (2, 1));
    assert_eq!(
        removal.deleted_pushed,
        if already_gone {
            vec![branches[1].clone()]
        } else {
            vec![branches[1].clone(), branches[0].clone()]
        }
    );
    assert_eq!(jobs.pushed(), std::slice::from_ref(refused));

    std::fs::remove_file(hook).unwrap();
    let second = remove_job(&jobs, &job, true, true, true).unwrap();
    let Reply::JobRemoved(removal) = second else {
        panic!("{second:?}");
    };
    assert_eq!((removal.deleted_here, removal.kept_here), (1, 0));
    assert_eq!(removal.deleted_pushed, std::slice::from_ref(refused));
    assert!(jobs.pushed().is_empty());
    assert!(removal.unverified_pushed.is_empty(), "{removal:?}");
}

#[test]
fn removing_a_job_can_be_repeated_after_each_saved_step() {
    for point in [
        "job-removal-paused",
        "job-removal-stopped",
        "job-removal-remote",
        "deleting-saved",
        "job-removal-local",
        "job-removal-done",
    ] {
        let mut jobs = Jobs::new(None, json!({}));
        let job = pull_request("write new x");
        jobs.add(&job);
        let session = jobs.run_now(&job);
        jobs.wait_for(&job, RunState::FinishedNotChecked);
        let workspace = jobs.machine.info(&session).workspace;
        jobs.machine.stop();
        jobs.machine.start_and_die_at(point);
        jobs.machine.wait_until_answers();
        assert_eq!(remove_job(&jobs, &job, true, true, true), None, "{point}");
        jobs.machine.wait_until_dead();
        jobs.machine.start();
        let reply = remove_job(&jobs, &job, true, true, true).unwrap();
        assert!(!matches!(reply, Reply::Problem(_)), "{point}: {reply:?}");
        assert!(!workspace.exists(), "{point}");
        assert!(jobs.pushed().is_empty(), "{point}");
    }
}

#[test]
fn removing_a_job_here_keeps_its_pushed_branch_and_accepts_a_missing_session() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    let old = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    jobs.delete(&old);
    let session = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let workspace = jobs.machine.info(&session).workspace;
    let branches = jobs.pushed();
    let reply = remove_job(&jobs, &job, true, false, true).unwrap();
    assert!(!matches!(reply, Reply::Problem(_)), "{reply:?}");
    assert!(!workspace.exists());
    assert_eq!(jobs.pushed(), branches);
}

#[test]
fn removing_a_job_waits_for_a_push_to_stop() {
    let jobs = Jobs::new(None, json!({}));
    silent_gh(&jobs);
    let job = pull_request("write new x");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let gh = gh_pid(&jobs);
    let before = jobs.pushed();
    let reply = remove_job(&jobs, &job, false, false, false).unwrap();
    let Reply::JobRemoved(result) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(result.stopped.as_ref(), Some(&session));
    assert_eq!(result.kept_pushed, before);
    assert!(result.unverified_pushed.is_empty());
    eventually("gh has ended", || (!alive(gh)).then_some(()));
    assert_eq!(jobs.pushed(), before);
    assert!(jobs.machine.info(&session).workspace.join("new").exists());
    assert!(jobs.read("pulls.log").is_empty());
}

#[test]
fn removing_a_job_stops_preparing_checking_and_a_question() {
    for state in [RunState::Preparing, RunState::Checking, RunState::NeedsYou] {
        let machine = Machine::new();
        let mut project = machine.project_settings();
        let mut job = pull_request("write new x");
        match state {
            RunState::Preparing => project.setup = Some("touch preparing; sleep 60".into()),
            RunState::Checking => {
                job.check = true;
                project.check = Some("touch checking; sleep 60".into());
            }
            RunState::NeedsYou => job.message.push_str("\nask Go on?"),
            _ => unreachable!(),
        }
        let jobs = Jobs::with_project(machine, project, json!({}));
        jobs.add(&job);
        let id = jobs.run_now(&job);
        let run = jobs.wait_for(&job, state);
        let folder = jobs.machine.info(&id).workspace;
        match state {
            RunState::Preparing => eventually("setup is running", || {
                folder.join("preparing").exists().then_some(())
            }),
            RunState::Checking => eventually("the check is running", || {
                folder.join("checking").exists().then_some(())
            }),
            RunState::NeedsYou => {
                jobs.machine.wait_for_question(&id);
            }
            _ => unreachable!(),
        }
        let reply = remove_job(&jobs, &job, false, false, false).unwrap();
        let Reply::JobRemoved(result) = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(result.stopped.as_ref(), Some(&id));
        assert_eq!(jobs.machine.info(&id).state, SessionState::Ready);
        assert!(jobs.files(&run).is_empty());
        assert!(jobs.pushed().is_empty());
        assert!(jobs.read("pulls.log").is_empty());
    }
}

#[test]
fn removing_a_job_waits_for_git_in_the_commit_step() {
    let jobs = Jobs::new(None, json!({}));
    let real_git = std::process::Command::new("which")
        .arg("git")
        .output()
        .unwrap();
    let real_git = String::from_utf8(real_git.stdout).unwrap();
    let shim = jobs.machine.programs_first().join("git");
    let script = format!(
        r#"#!/bin/sh
for arg; do
    if test "$arg" = GIT_AUTHOR_IDENT; then
        home=$(dirname "$0")/..
        touch "$home/committing"
        while test ! -e "$home/finish-commit"; do sleep 0.05; done
    fi
done
exec "{}" "$@"
"#,
        real_git.trim()
    );
    std::fs::write(&shim, script).unwrap();
    std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700)).unwrap();
    let job = pull_request("write new x");
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let started = jobs.machine.home().join("committing");
    eventually("Git is about to commit", || started.exists().then_some(()));
    let run = jobs.wait_for(&job, RunState::Committing);

    let mut device = send(
        &jobs,
        &Request::RemoveJob {
            job: job.id.clone(),
            delete_here: false,
            delete_pushed: false,
            anyway: false,
            agreed: vec![],
        },
    );
    jobs.wait_for(&job, RunState::Failed);
    jobs.write("finish-commit", "");
    let reply = device.next().unwrap();
    let Reply::JobRemoved(result) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(result.stopped.as_ref(), Some(&id));
    assert!(jobs.files(&run).is_empty());
    assert!(jobs.pushed().is_empty());
    assert!(jobs.read("pulls.log").is_empty());
    assert!(jobs.machine.info(&id).workspace.join("new").exists());
}

#[test]
fn removing_a_job_does_not_delete_a_branch_pushed_by_hand() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x\nask Ready?");
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let question = jobs.machine.wait_for_question(&id);
    let remote = jobs.machine.home().join("remote.git");
    let away = remote.with_extension("away");
    std::fs::rename(&remote, &away).unwrap();
    assert_eq!(jobs.machine.answer(&id, question, "yes"), Reply::Done);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let branch = failed.branch.as_deref().unwrap();
    std::fs::rename(&away, &remote).unwrap();
    jobs.git(&["push", "origin", branch]);
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    jobs.wait_for(&job, RunState::FinishedNotChecked);

    let reply = remove_job(&jobs, &job, false, true, true).unwrap();
    let Reply::JobRemoved(result) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(result.unverified_pushed.len(), 1);
    assert_eq!(result.unverified_pushed[0].branch.as_deref(), Some(branch));
    assert_eq!(
        result.unverified_pushed[0].pull_request.as_deref(),
        Some(PULL)
    );
    assert_eq!(jobs.pushed(), [branch]);
}

#[test]
fn a_push_that_fails_is_tried_again_by_the_user() {
    let jobs = Jobs::new(Some("true"), json!({}));
    let mut job = pull_request("write new x");
    job.check = true;
    jobs.add(&job);
    jobs.git(&["fetch", "--quiet", "origin"]);
    let remote = jobs.machine.home().join("remote.git");
    let away = jobs.machine.home().join("away.git");
    std::fs::rename(&remote, &away).unwrap();
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert!(reason(&run).contains("could not be pushed"), "{run:?}");
    // It could not fetch either, so it started from what Git knew.
    let story = jobs.machine.story(run.session.as_ref().unwrap()).join("\n");
    assert!(
        story.contains("last version of \"main\" that Git has"),
        "{story}"
    );
    // The commit stays.
    assert_eq!(jobs.files(&run), ["new"]);

    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check: Edit::Set("false".into()),
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    std::fs::rename(&away, &remote).unwrap();
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let finished = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(finished.commit, run.commit);
    assert_eq!(finished.pull_request.as_deref(), Some(PULL));
    assert_eq!(jobs.pushed().len(), 1);
    assert_eq!(
        jobs.retry(&finished),
        Reply::Problem(Problem::NothingToRetry)
    );
    assert_eq!(jobs.machine.messages().len(), 1);
}

#[test]
fn there_is_only_one_pull_request_after_a_failure() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    let says = jobs.write("gh-says", "To get started, please run:  gh auth login\n");
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert!(reason(&run).contains("not signed in"), "{run:?}");
    assert_eq!(jobs.pushed().len(), 1);

    // This time it makes one, but the answer gets lost.
    std::fs::remove_file(says).unwrap();
    jobs.write("gh-forgets", "");
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.pull_request.as_deref(), Some(PULL));
    assert_eq!(jobs.read("pulls.log").lines().count(), 1);
    assert_eq!(jobs.read("refused.log"), "");
}

/// The user changes the remote while the agent works. Nobody knows then which place
/// is meant, so nothing goes to either.
#[test]
fn a_changed_remote_stops_the_push() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x\nask Ready to publish?");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let question = jobs.machine.wait_for_question(&session);
    let change = |address: &str| jobs.git(&["remote", "set-url", "origin", address]);
    let old = jobs.git(&["config", "remote.origin.url"]);
    change("https://github.com/another-owner/other.git");
    let answered = jobs.machine.answer(&session, question, "yes");
    assert_eq!(answered, Reply::Done);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert!(reason(&run).contains("git remote set-url"), "{run:?}");
    assert_eq!(jobs.pushed(), [] as [String; 0]);
    assert_eq!(jobs.read("pulls.log"), "");
    assert!(!jobs.read("gh.log").contains("another-owner"));

    change(&old);
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(jobs.pushed(), [run.branch.unwrap()]);
}

/// The same, when only the address for a push is another one.
#[test]
fn a_changed_push_url_stops_publication() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x\nask Ready to publish?");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let question = jobs.machine.wait_for_question(&session);
    let home = jobs.machine.home();
    git(home, &["clone", "-q", "--bare", "remote.git", "copy.git"]);
    let copy = home.join("copy.git");
    jobs.git(&[
        "remote",
        "set-url",
        "--push",
        "origin",
        copy.to_str().unwrap(),
    ]);
    assert_eq!(jobs.machine.answer(&session, question, "yes"), Reply::Done);

    let run = jobs.over(&job);
    assert_eq!(run.state, RunState::Failed, "{run:?}");
    assert!(jobs.pushed().is_empty());
    assert!(jobs.read("pulls.log").is_empty());
}

/// Essorun sends the work to one place, and Git of the user sends it to two.
#[test]
fn a_remote_with_two_push_destinations_is_refused() {
    let jobs = Jobs::new(None, json!({}));
    let home = jobs.machine.home();
    let remote = home.join("remote.git");
    let copy = home.join("copy.git");
    git(home, &["clone", "-q", "--bare", "remote.git", "copy.git"]);
    for path in [&remote, &copy] {
        jobs.git(&[
            "config",
            "--add",
            "remote.origin.pushurl",
            path.to_str().unwrap(),
        ]);
    }

    let job = pull_request("write new x");
    let Reply::Problem(problem) = jobs.try_to_add(&job) else {
        panic!("it was added")
    };
    let problem = problem.to_string();
    assert!(problem.contains("2 places at once"), "{problem}");

    // It becomes so after the job was added.
    let add_or_remove = |how: &str| {
        jobs.git(&["config", how, "remote.origin.pushurl", "copy.git"]);
    };
    jobs.git(&["config", "--unset", "remote.origin.pushurl", "copy.git"]);
    jobs.add(&job);
    let mut later = job.clone();
    later.message = "write new x\nask Ready to publish?".into();
    later.name = "later".into();
    later.id = essorun_core::id::Id::random();
    jobs.add(&later);
    let session = jobs.run_now(&later);
    let question = jobs.machine.wait_for_question(&session);
    add_or_remove("--add");
    let answered = jobs.machine.answer(&session, question, "yes");
    assert_eq!(answered, Reply::Done);
    let run = jobs.wait_for(&later, RunState::Failed);
    assert!(reason(&run).contains("2 places at once"), "{run:?}");
    assert_eq!(jobs.pushed(), [] as [String; 0]);
}

/// Git would push to both of two remotes with the same name.
#[test]
fn an_existing_remote_with_the_temporary_name_receives_nothing() {
    let jobs = Jobs::new(None, json!({}));
    let home = jobs.machine.home();
    git(home, &["clone", "-q", "--bare", "remote.git", "copy.git"]);
    let copy = home.join("copy.git");
    let address = copy.to_str().unwrap();
    jobs.git(&["remote", "add", "essorun-target", address]);
    jobs.git(&["remote", "set-url", "--push", "essorun-target", address]);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.run_now(&job);

    let run = jobs.over(&job);
    assert_eq!(run.state, RunState::FinishedNotChecked, "{run:?}");
    let copied = git(&copy, &["for-each-ref", "refs/heads/essorun"]);
    assert!(copied.is_empty(), "the other remote received {copied}");
}

/// Without an answer of the remote, Git still knows some of its branches.
#[test]
fn an_offline_run_avoids_a_branch_git_already_knows_about() {
    let jobs = Jobs::new(None, json!({}));
    let taken = "essorun/nightly/2026-12-24-0715";
    jobs.git(&["push", "-q", "origin", &format!("HEAD:refs/heads/{taken}")]);
    jobs.git(&["fetch", "-q", "origin"]);
    assert!(
        !jobs
            .git(&["rev-parse", &format!("refs/remotes/origin/{taken}")])
            .is_empty()
    );
    let job = pull_request("write new x");
    jobs.add(&job);
    let remote = jobs.machine.home().join("remote.git");
    let away = remote.with_extension("away");
    std::fs::rename(&remote, &away).unwrap();
    jobs.set_clock(15);
    let failed = jobs.wait_for(&job, RunState::Failed);
    std::fs::rename(away, remote).unwrap();
    assert!(
        reason(&failed).contains("could not be pushed"),
        "{failed:?}"
    );

    let alternate = format!("{taken}-2");
    assert_eq!(failed.branch.as_deref(), Some(alternate.as_str()));
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    jobs.wait_for(&job, RunState::FinishedNotChecked);
}

/// The user writes to the agent, and the message cannot be sent. Then they try the
/// failed commit again, and the agent has to repair its work. The message is no part
/// of the run, so it waits until the run is over.
#[test]
fn a_pending_talk_after_a_failed_commit_stays_private_during_retry() {
    let check = "test ! -e retry-needed || test -e private-reply";
    let mut jobs = Jobs::new(Some(check), json!({}));
    let mut job = pull_request("write new x\nsay I made the requested change");
    job.check = true;
    job.message.push_str("\nwait 300");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let working = jobs.wait_for(&job, RunState::Working);
    let branch = working.branch.as_deref().unwrap();
    let lock = jobs
        .machine
        .project()
        .join(format!(".git/refs/heads/{branch}.lock"));
    std::fs::write(&lock, "").unwrap();
    let failed = jobs.wait_for(&job, RunState::Failed);
    assert!(failed.commit.is_none());

    jobs.machine.settings["agent_problem"] = json!("The agent is temporarily unavailable");
    jobs.machine.restart();
    let talk = "write private-reply x\nsay this was only a private conversation";
    jobs.machine.say(&session, talk);
    jobs.machine.wait_for(&session, SessionState::Failed);
    assert_eq!(jobs.machine.messages().len(), 1);

    let workspace = jobs.machine.info(&session).workspace;
    std::fs::write(workspace.join("retry-needed"), "").unwrap();
    std::fs::remove_file(lock).unwrap();
    jobs.machine.settings["agent_problem"] = json!(null);
    // A check repair can finish quietly. Keep the text of the user's talk.
    jobs.machine
        .set_agent_behind(r#""$@" | sed -u '/you said: /d'"#);
    jobs.machine.stop();
    jobs.machine.start_and_die_at("check-saved");
    jobs.machine.wait_until_answers();
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    jobs.machine.wait_until_dead();
    jobs.machine.start_and_die_at("done-saved");
    jobs.machine.wait_until_dead();
    jobs.machine.start();

    let run = jobs.over(&job);
    let text = jobs.read("pull-text");
    assert!(
        !text.contains("only a private conversation"),
        "{run:?} {text}"
    );
    assert!(
        !jobs.machine.messages().contains(&talk.replace('\n', " | ")),
        "job retry sent the waiting talk: {run:?} {text}"
    );

    // The conversation says so, and now it is sent, once.
    let story = jobs.machine.story(&session);
    let end = story.last().unwrap();
    assert!(
        end.contains("private-reply") && end.contains("still waits"),
        "{end}"
    );
    jobs.go_on(&session);
    jobs.machine.wait_for_word(&session, "text: this was only");
    jobs.machine.wait_for(&session, SessionState::Ready);
    let talks = jobs.machine.messages().into_iter();
    let talks = talks.filter(|text| *text == talk.replace('\n', " | "));
    assert_eq!(talks.count(), 1);
    assert_eq!(jobs.last_run(&job).unwrap(), run);
}

/// Many people fetch from the project of somebody else and push to a copy of their
/// own. The user can begin with that after the job was added.
#[test]
fn nothing_goes_to_a_project_to_which_the_user_does_not_push() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x\nwait 60000");
    jobs.add(&job);
    jobs.set_clock(15);
    let session = jobs.wait_for(&job, RunState::Working).session.unwrap();
    jobs.machine.wait_for_word(&session, "new");
    jobs.git(&["config", "remote.pushDefault", "copy"]);
    jobs.cancel(&session);
    jobs.wait_for(&job, RunState::Interrupted);
    jobs.go_on(&session);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert!(reason(&run).contains("remote.pushDefault"), "{run:?}");
    assert_eq!(jobs.pushed(), [] as [String; 0]);

    // The next run does not even begin.
    jobs.set_clock(DAY + 15);
    let next = eventually("the next run", || {
        let next = jobs.over(&job);
        (next.id != run.id).then_some(next)
    });
    assert!(reason(&next).contains("remote.pushDefault"), "{next:?}");
    let tasks = jobs.machine.messages().into_iter();
    let tasks = tasks.filter(|text| text.starts_with("write new x"));
    assert_eq!(tasks.count(), 1);

    jobs.git(&["config", "--unset", "remote.pushDefault"]);
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    eventually("it is published", || {
        (jobs.pushed().len() == 1).then_some(())
    });
}

/// The user has commits on the main branch of this machine that nobody else has. The
/// branch of the run does not start from them.
#[test]
fn a_pull_request_does_not_publish_commits_of_the_user() {
    let jobs = Jobs::on(Machine::with_real_workspaces(true), None, json!({}));
    let project = jobs.machine.project();
    std::fs::write(project.join("private-notes"), "not for others\n").unwrap();
    jobs.git(&["add", "private-notes"]);
    jobs.git(&["commit", "-q", "-m", "not ready for others"]);
    let private = jobs.git(&["rev-parse", "HEAD"]);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.over(&job);
    let remote = jobs.machine.home().join("remote.git");
    let there = git(&remote, &["log", "--all", "--format=%H %s"]);
    assert_eq!(run.state, RunState::FinishedNotChecked, "{run:?}");
    assert!(!there.contains(&private), "{run:?}\n{there}");
}

/// The user writes a commit into the workspace, and the last step failed before. This
/// commit was not made by the run, so only the user can publish it.
#[test]
fn a_commit_by_hand_is_not_published() {
    let jobs = Jobs::on(Machine::with_real_workspaces(true), None, json!({}));
    let job = pull_request("write new x\nwait 60000");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    jobs.machine.wait_for_word(&session, "new");
    jobs.cancel(&session);
    jobs.wait_for(&job, RunState::Interrupted);
    jobs.machine.wait_for(&session, SessionState::Ready);
    let workspace = jobs.machine.info(&session).workspace;
    git(
        &workspace,
        &["commit", "-q", "--allow-empty", "-m", "by hand"],
    );
    jobs.go_on(&session);
    let run = jobs.wait_for(&job, RunState::Failed);
    assert!(reason(&run).contains("this run did not make"), "{run:?}");
    assert_eq!(jobs.pushed(), [] as [String; 0]);

    // As the text says, the user can do it, and then try again.
    let branch = run.branch.clone().unwrap();
    let remote = jobs.machine.home().join("remote.git");
    jobs.git(&["push", "-q", remote.to_str().unwrap(), &branch]);
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.pull_request.as_deref(), Some(PULL));
}

/// A pull request fails, the user talks with the agent about something else, and then the
/// last step is tried again. The talk is private.
#[test]
fn a_pull_request_holds_nothing_that_was_said_after_the_run() {
    let jobs = Jobs::new(Some("true"), json!({}));
    let mut job = pull_request("write new x\nsay I wrote new");
    job.check = true;
    jobs.add(&job);
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check: Edit::Remove,
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    let says = jobs.write("gh-says", "To get started, please run:  gh auth login\n");
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::Failed);
    let session = run.session.clone().unwrap();
    jobs.machine.say(&session, "say the password is hunter2");
    jobs.machine.wait_for_word(&session, "hunter2");
    jobs.machine.wait_for(&session, SessionState::Ready);
    assert!(matches!(
        jobs.machine.ask(Request::ChangeProject(ChangeProject {
            project: job.project.clone(),
            check: Edit::Set("echo ran > late-check; false".into()),
            ..Default::default()
        })),
        Reply::Project(_)
    ));
    std::fs::remove_file(says).unwrap();
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let finished = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(finished.commit, run.commit);
    assert!(
        !jobs
            .machine
            .info(&session)
            .workspace
            .join("late-check")
            .exists()
    );
    let text = jobs.read("pull-text");
    assert!(!text.contains("hunter2"), "{text}");
    assert!(text.contains("I wrote new"), "{text}");
}

/// A successful push does not prove that the branch still points to the run.
#[test]
fn a_retried_pull_request_uses_only_the_pushed_run_commit() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    let unavailable = jobs.write("gh-says", "GitHub is temporarily unavailable\n");
    jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let branch = failed.branch.as_deref().unwrap();
    assert_eq!(jobs.pushed(), [branch]);
    let remote = jobs.machine.home().join("remote.git");
    let other = jobs.git(&[
        "commit-tree",
        "main^{tree}",
        "-p",
        "main",
        "-m",
        "someone else's work",
    ]);
    jobs.git(&[
        "push",
        "-q",
        "--force",
        remote.to_str().unwrap(),
        &format!("{other}:refs/heads/{branch}"),
    ]);
    std::fs::remove_file(unavailable).unwrap();

    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    let run = jobs.over(&job);
    assert!(run.pull_request.is_none(), "{run:?}");
    assert!(reason(&run).contains("another commit"), "{run:?}");
    assert!(jobs.read("pulls.log").is_empty());

    git(
        &remote,
        &["update-ref", "-d", &format!("refs/heads/{branch}")],
    );
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let run = jobs.over(&job);
    assert!(reason(&run).contains("is gone"), "{run:?}");
    assert!(jobs.pushed().is_empty());
    assert!(jobs.read("pulls.log").is_empty());
}

/// A lost acknowledgement and a changed configuration do not undo a push.
#[test]
fn a_changed_remote_after_a_crash_does_not_claim_the_work_is_local_only() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.machine.stop();
    jobs.set_clock(15);
    jobs.machine.start_and_die_at("pushed");
    jobs.machine.wait_until_dead();
    assert_eq!(jobs.pushed().len(), 1);

    jobs.git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/ada/other.git",
    ]);
    jobs.machine.start();
    let failed = jobs.wait_for(&job, RunState::Failed);
    let why = reason(&failed);
    assert!(
        why.contains("This try sent nothing") && why.contains("may already be"),
        "{why}"
    );
}

/// Preparing the workspace again must keep the destination that was saved before
/// the daemon died.
#[test]
fn a_restart_during_preparation_keeps_the_original_push_destination() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.machine.stop();
    jobs.set_clock(15);
    jobs.machine.start_and_die_at("workspace-made");
    jobs.machine.wait_until_dead();

    let home = jobs.machine.home();
    git(home, &["clone", "-q", "--bare", "remote.git", "other.git"]);
    let other = home.join("other.git");
    let address = "https://github.com/ada/other.git";
    jobs.git(&[
        "config",
        &format!("url.{}.insteadOf", other.display()),
        address,
    ]);
    jobs.git(&["remote", "set-url", "origin", address]);
    jobs.machine.start();
    let run = jobs.over(&job);

    let branches = git(&other, &["for-each-ref", "refs/heads/essorun"]);
    assert!(branches.is_empty(), "{run:?}\n{branches}");
    assert_eq!(run.state, RunState::Interrupted);
    assert!(reason(&run).contains("git remote set-url"), "{run:?}");
    assert!(jobs.machine.messages().is_empty());

    let session = run.session.unwrap();
    let story = jobs.machine.story(&session).join("\n");
    assert!(
        story.contains(&format!("essorun continue {}", session.short())),
        "{story}"
    );
    jobs.git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/ada/my-app.git",
    ]);
    jobs.go_on(&session);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.pull_request.as_deref(), Some(PULL));
    assert_eq!(jobs.pushed(), [run.branch.unwrap()]);
}

/// Every user of a machine can see the arguments of all programs.
#[test]
fn the_task_is_in_no_argument_of_a_program() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x for-my-secret-customer");
    jobs.add(&job);
    jobs.set_clock(15);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let asked = jobs.read("gh.log");
    assert!(!asked.contains("secret-customer"), "{asked}");
}

/// The agent changed nothing, and the check leaves a file behind, as many tests do.
/// Otherwise there would be a pull request every night.
#[test]
fn what_the_check_leaves_behind_is_not_the_work_of_the_agent() {
    let jobs = Jobs::new(Some("echo x > report"), json!({}));
    let mut job = pull_request("say there is nothing to do");
    job.check = true;
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::NothingChanged);
    let workspace = jobs.machine.info(run.session.as_ref().unwrap()).workspace;
    assert!(!workspace.join("report").exists());
    assert_eq!((run.commit, jobs.pushed().len()), (None, 0));
}

#[test]
fn setup_output_alone_makes_no_pull_request() {
    let machine = Machine::new();
    let mut project = machine.project_settings();
    project.setup = Some("echo x > setup-report.txt".into());
    let jobs = Jobs::with_project(machine, project, json!({}));
    let job = pull_request("say there is nothing to do");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::NothingChanged);
    assert_eq!(run.commit, None);
    assert!(jobs.pushed().is_empty());
    assert!(jobs.read("pulls.log").is_empty());
    let workspace = jobs.machine.info(&session).workspace;
    assert!(workspace.join("setup-report.txt").exists());
    jobs.machine.wait_for_word(&session, "setup-report.txt");
}

#[test]
fn newly_visible_setup_files_stay_out_of_the_pull_request() {
    let machine = Machine::new();
    let folder = machine.project();
    std::fs::write(folder.join(".gitignore"), ".env\ndata/\n").unwrap();
    git(&folder, &["add", ".gitignore"]);
    git(&folder, &["commit", "-m", "Ignore setup data"]);
    let mut project = machine.project_settings();
    project.setup = Some("mkdir data; echo setup > data/from-setup".into());
    let jobs = Jobs::with_project(machine, project, json!({}));

    let job = pull_request("write .gitignore .env");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.pull_request.as_deref(), Some(PULL));
    let remote = jobs.machine.home().join("remote.git");
    let commit = run.commit.as_deref().unwrap();
    assert_eq!(
        git(
            &remote,
            &["diff-tree", "--no-commit-id", "--name-only", "-r", commit]
        ),
        ".gitignore"
    );
    jobs.machine.wait_for_word(
        &session,
        "Changes from setup or checks stayed in the workspace (\"data/from-setup\").",
    );
}

/// With a file `slow`, Git needs five seconds more to read a changed file.
fn slow_git(jobs: &Jobs) {
    let slow = jobs.machine.home().join("slow");
    let started = jobs.machine.home().join("slow-git-started");
    let clean = format!(
        "if test -e '{}'; then touch '{}'; sleep 5; fi; cat",
        slow.display(),
        started.display()
    );
    jobs.git(&["config", "filter.slow.clean", &clean]);
    let info = jobs.machine.project().join(".git/info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("attributes"), "* filter=slow\n").unwrap();
}

#[test]
fn a_hand_edit_right_after_cancel_is_in_the_commit() {
    let check = "echo x > check-report; test -e checked || sleep 60";
    let jobs = Jobs::new(Some(check), json!({}));
    slow_git(&jobs);
    let mut job = pull_request("write new x");
    job.check = true;
    jobs.add(&job);
    let session = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::Checking);
    let folder = jobs.machine.info(&session).workspace;
    eventually("the check wrote its report", || {
        folder.join("check-report").exists().then_some(())
    });
    let slow = jobs.write("slow", "");

    jobs.cancel(&session);
    std::fs::write(folder.join("checked"), "by hand\n").unwrap();
    std::fs::remove_file(slow).unwrap();
    jobs.go_on(&session);

    let run = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(jobs.files(&run), ["checked", "new"]);
}

/// The user stops the check, and the daemon dies before the answer. The work of
/// Git after the stop can take minutes in a large project.
#[test]
fn a_stopped_check_never_publishes_when_the_daemon_dies_during_the_stop() {
    for crash in [true, false] {
        let machine = Machine::new();
        let home = machine.home().to_owned();
        let check = format!(
            "echo x > check-report; test -e {}/passes || sleep 60",
            home.display()
        );
        let mut jobs = Jobs::on(machine, Some(&check), json!({"stop": 1000}));
        slow_git(&jobs);

        let mut job = pull_request("write new x");
        job.check = true;
        jobs.add(&job);
        let session = jobs.run_now(&job);
        jobs.wait_for(&job, RunState::Checking);
        let folder = jobs.machine.info(&session).workspace;
        eventually("the check runs", || {
            folder.join("check-report").exists().then_some(())
        });
        jobs.write("slow", "");
        let mut device = jobs.machine.device();
        let cancel = serde_json::to_string(&Request::Cancel { session }).unwrap();
        device.send(format!("{cancel}\n").as_bytes());
        eventually("Git reads the workspace", || {
            home.join("slow-git-started").exists().then_some(())
        });
        assert_eq!(jobs.last_run(&job).unwrap().state, RunState::Interrupted);
        if crash {
            jobs.machine.kill();
        } else {
            let (ended, time) = jobs.machine.stop();
            assert!(
                ended.success() && time < std::time::Duration::from_secs(4),
                "{ended} after {time:?}"
            );
        }
        std::fs::remove_file(home.join("slow")).unwrap();
        jobs.write("passes", "");
        jobs.machine.start();
        let run = jobs.over_or_stopped(&job);
        assert_eq!((run.state, jobs.pushed().len()), (RunState::Interrupted, 0));
        assert!(jobs.files(&run).is_empty());
        assert!(jobs.read("pulls.log").is_empty());
        jobs.go_on(&run.session.unwrap());
        let run = jobs.wait_for(&job, RunState::Finished);
        assert_eq!(jobs.files(&run), ["new"]);
    }
}

#[test]
fn the_daemon_answers_while_it_opens_the_work_of_old_runs() {
    let check = "echo x > locked; chmod 000 locked; exit 1";
    let mut jobs = Jobs::new(Some(check), json!({}));
    slow_git(&jobs);
    let mut job = pull_request("write new x");
    job.check = true;
    jobs.add(&job);
    let session = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::Failed);
    let folder = jobs.machine.info(&session).workspace;
    std::fs::remove_file(folder.join("locked")).unwrap();
    jobs.machine.stop();
    jobs.write("slow", "");
    let began = std::time::Instant::now();
    jobs.machine.start();
    let time = began.elapsed();
    assert!(time < std::time::Duration::from_secs(4), "{time:?}");
}

/// The check leaves a file that Git cannot read, so the work cannot be opened
/// again at once. The user removes it, repairs the rest by hand, and tries again.
#[test]
fn what_the_user_repairs_before_a_retry_is_in_the_commit() {
    let check = "test -e fixed || { echo x > locked; chmod 000 locked; exit 1; }";
    let jobs = Jobs::new(Some(check), json!({}));
    let mut job = pull_request("write new x");
    job.check = true;
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let folder = jobs.machine.info(&session).workspace;
    std::fs::remove_file(folder.join("locked")).unwrap();
    std::fs::write(folder.join("fixed"), "by hand\n").unwrap();
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    let run = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(jobs.files(&run), ["fixed", "new"]);
}

#[test]
fn continue_counts_hand_repairs_when_the_stopped_check_left_work_closed() {
    for still_locked in [false, true] {
        let check = "test -e fixed || { echo x > locked; chmod 000 locked; sleep 60; }";
        let jobs = Jobs::new(Some(check), json!({}));
        let mut job = pull_request("write new x");
        job.check = true;
        jobs.add(&job);
        let session = jobs.run_now(&job);
        jobs.wait_for(&job, RunState::Checking);
        let folder = jobs.machine.info(&session).workspace;
        eventually("the check made an unreadable file", || {
            use std::os::unix::fs::PermissionsExt;
            let mode = folder.join("locked").metadata().ok()?.permissions().mode();
            (mode & 0o777 == 0).then_some(())
        });
        jobs.cancel(&session);
        jobs.wait_for(&job, RunState::Interrupted);
        jobs.machine
            .wait_for_word(&session, "could not reopen the work");

        // A retry of the step must fail before the check runs while Git cannot read it.
        std::fs::write(folder.join("fixed"), "by hand\n").unwrap();
        if still_locked {
            jobs.go_on(&session);
            let failed = jobs.wait_for(&job, RunState::Failed);
            assert!(reason(&failed).contains("locked"), "{failed:?}");
            assert!(jobs.pushed().is_empty());
            assert!(failed.commit.is_none());
            std::fs::remove_file(folder.join("locked")).unwrap();
            assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
        } else {
            std::fs::remove_file(folder.join("locked")).unwrap();
            jobs.go_on(&session);
        }
        let run = jobs.wait_for(&job, RunState::Finished);
        assert_eq!(jobs.files(&run), ["fixed", "new"]);
    }
}

#[test]
fn check_output_is_left_out_of_the_pushed_commit() {
    let jobs = Jobs::new(
        Some("echo x > check-report.txt; test -e good.txt && echo checked > good.txt"),
        json!({}),
    );
    let mut job = pull_request("write good.txt agent\nsay I fixed it");
    job.check = true;
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(run.pull_request.as_deref(), Some(PULL));
    let remote = jobs.machine.home().join("remote.git");
    let commit = run.commit.as_deref().unwrap();
    assert_eq!(
        git(
            &remote,
            &["diff-tree", "--no-commit-id", "--name-only", "-r", commit]
        ),
        "good.txt"
    );
    assert_eq!(
        git(&remote, &["show", &format!("{commit}:good.txt")]),
        "agent"
    );
    let refs = git(&remote, &["for-each-ref", "--format=%(refname)"]);
    let branch = run.branch.as_deref().unwrap();
    assert_eq!(refs, format!("refs/heads/{branch}\nrefs/heads/main"));
    let workspace = jobs.machine.info(&session).workspace;
    assert!(workspace.join("check-report.txt").exists());
    jobs.machine.wait_for_word(&session, "check-report.txt");
    assert!(!jobs.read("pull-text").contains("check-report.txt"));
}

/// The same project with a job of the same name is on two machines. Both start at
/// the same time, and the other one was faster. So this one takes another name.
#[test]
fn the_same_job_on_another_machine_does_not_stop_a_run() {
    let jobs = Jobs::new(None, json!({}));
    let home = jobs.machine.home().to_owned();
    git(&home, &["clone", "-q", "remote.git", "elsewhere"]);
    let elsewhere = home.join("elsewhere");
    let who = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
    let commit = ["commit", "-q", "--allow-empty", "-m", "of the Mac"];
    git(&elsewhere, &[&who[..], &commit].concat());
    let there = "HEAD:refs/heads/essorun/nightly/2026-12-24-0715";
    git(&elsewhere, &["push", "-q", "origin", there]);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    let name = "essorun/nightly/2026-12-24-0715-2";
    assert_eq!(run.branch.as_deref(), Some(name));
}

/// It never answers. It writes its number into `gh-pid`.
const SILENT_GH: &str = r#"#!/bin/sh
[ "$1" = auth ] && exit 0
cd "$(dirname "$0")/.."
echo $$ > new-pid
mv new-pid gh-pid
exec sleep 45
"#;

pub fn silent_gh(jobs: &Jobs) {
    let gh = jobs.machine.programs_first().join("gh");
    let new = jobs.write("new-gh", SILENT_GH);
    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::rename(new, gh).unwrap();
}

pub fn gh_pid(jobs: &Jobs) -> i32 {
    eventually("gh runs", || jobs.read("gh-pid").trim().parse().ok())
}

/// The pull request may be there already, and the user has to know that.
#[test]
fn a_stopped_push_leaves_nothing_running_and_says_what_may_be_there() {
    let jobs = Jobs::new(None, json!({}));
    let real = jobs.machine.programs_first().join("gh");
    let kept = jobs.machine.home().join("real-gh");
    std::fs::copy(&real, &kept).unwrap();
    silent_gh(&jobs);
    let job = pull_request("write new x");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let gh = gh_pid(&jobs);
    assert!(alive(gh));
    jobs.cancel(&session);
    let run = jobs.wait_for(&job, RunState::Failed);
    eventually("gh has ended", || (!alive(gh)).then_some(()));
    let story = jobs.machine.story(&session).join("\n");
    assert!(story.contains("may already be on the remote"), "{story}");
    let command = format!("essorun job retry {}", session.short());
    assert!(story.contains(&command), "{story}");

    std::fs::rename(kept, real).unwrap();
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(jobs.pushed().len(), 1);
}

fn send(jobs: &Jobs, request: &Request) -> crate::machine::Device {
    let mut device = jobs.machine.device();
    let line = serde_json::to_string(request).unwrap();
    device.send(format!("{line}\n").as_bytes());
    std::thread::sleep(std::time::Duration::from_millis(300));
    device
}

/// The first cancel still waits for Git when the user continues and then stops
/// the run again.
#[test]
fn a_cancel_after_continue_stops_the_run_again() {
    let machine = Machine::new();
    let home = machine.home().to_owned();
    let check = format!(
        "echo x > check-report; test -e {}/passes || sleep 60",
        home.display()
    );
    let jobs = Jobs::on(machine, Some(&check), json!({}));
    slow_git(&jobs);
    std::fs::write(
        jobs.machine.project().join(".git/info/attributes"),
        "check-report filter=slow\n",
    )
    .unwrap();
    let mut job = pull_request("write new x");
    job.check = true;
    jobs.add(&job);
    let session = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::Checking);
    let folder = jobs.machine.info(&session).workspace;
    eventually("the check runs", || {
        folder.join("check-report").exists().then_some(())
    });
    jobs.write("slow", "");
    let cancel = Request::Cancel {
        session: session.clone(),
    };
    let mut first = send(&jobs, &cancel);
    eventually("Git reads the workspace", || {
        home.join("slow-git-started").exists().then_some(())
    });
    let mut second = send(&jobs, &Request::Continue { session });
    let mut third = send(&jobs, &cancel);
    jobs.write("passes", "");
    std::fs::remove_file(home.join("slow")).unwrap();
    for device in [&mut first, &mut second, &mut third] {
        assert_eq!(device.next(), Some(Reply::Done));
    }
    let run = jobs.over_or_stopped(&job);
    assert_eq!((run.state, jobs.pushed().len()), (RunState::Interrupted, 0));
    assert!(run.commit.is_none());
    assert!(jobs.read("pulls.log").is_empty());
}

/// The commit is there, and Git still looks for the files that are not in it.
#[test]
fn a_late_cancel_says_the_commit_is_already_there() {
    let machine = Machine::new();
    let mut project = machine.project_settings();
    project.setup = Some("echo x > setup-report".into());
    let jobs = Jobs::with_project(machine, project, json!({}));
    let started = jobs.machine.home().join("listing-left-out");
    let clean = format!(
        "if test \"$(git rev-parse HEAD)\" != \"$(git rev-parse main)\"; then touch '{}'; sleep 5; fi; cat",
        started.display()
    );
    jobs.git(&["config", "filter.slow.clean", &clean]);
    std::fs::write(
        jobs.machine.project().join(".git/info/attributes"),
        "setup-report filter=slow\n",
    )
    .unwrap();
    let job = pull_request("write new x");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    eventually("Git lists the files left out after the commit", || {
        started.exists().then_some(())
    });
    assert_eq!(jobs.last_run(&job).unwrap().state, RunState::Pushing);
    let folder = jobs.machine.info(&session).workspace;
    jobs.cancel(&session);
    std::fs::write(folder.join("by-hand"), "user\n").unwrap();
    let run = jobs.wait_for(&job, RunState::Failed);
    jobs.machine.wait_for_word(
        &session,
        "The work was already committed, and later changes are not in that commit.",
    );
    assert!(jobs.pushed().is_empty());
    assert!(jobs.read("pulls.log").is_empty());
    let branch = run.branch.as_deref().unwrap();
    let commit = jobs.git(&["rev-parse", branch]);
    assert!(matches!(jobs.retry(&run), Reply::Run(_)));
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.commit.as_deref(), Some(commit.as_str()));
    assert_eq!(jobs.files(&run), ["new"]);
    assert_eq!(
        std::fs::read_to_string(folder.join("by-hand")).unwrap(),
        "user\n"
    );
    assert_eq!(jobs.pushed().len(), 1);
    assert_eq!(jobs.read("pulls.log").lines().count(), 1);
}

#[test]
fn check_files_stay_out_when_the_work_could_not_be_reopened() {
    let check =
        "echo x > check-report; test -e fixed || { echo x > locked; chmod 000 locked; exit 1; }";
    let jobs = Jobs::new(Some(check), json!({}));
    let mut job = pull_request("write new x");
    job.check = true;
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let folder = jobs.machine.info(&session).workspace;
    std::fs::remove_file(folder.join("locked")).unwrap();
    std::fs::write(folder.join("fixed"), "by hand\n").unwrap();
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    let run = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(jobs.files(&run), ["fixed", "new"]);
}

#[test]
fn a_failed_partial_picture_warns_that_check_files_can_be_committed() {
    let check = "echo check > check-report; test -e fixed || { echo x > broken; exit 1; }";
    let mut jobs = Jobs::new(Some(check), json!({}));
    jobs.git(&["config", "filter.broken.clean", "false"]);
    jobs.git(&["config", "filter.broken.required", "true"]);
    std::fs::write(
        jobs.machine.project().join(".git/info/attributes"),
        "broken filter=broken\n",
    )
    .unwrap();
    let mut job = pull_request("write new x");
    job.check = true;
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let folder = jobs.machine.info(&session).workspace;
    jobs.machine
        .wait_for_word(&session, "files changed by the check can be in the commit");
    std::fs::remove_file(folder.join("broken")).unwrap();
    std::fs::write(folder.join("fixed"), "by hand\n").unwrap();
    jobs.machine.stop();
    jobs.machine.start();
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    let run = jobs.wait_for(&job, RunState::Finished);
    assert_eq!(jobs.files(&run), ["check-report", "fixed", "new"]);
}

/// The picture failed two times. The user removes the cause, and can talk to the
/// agent again before the run goes on.
#[test]
fn the_user_can_talk_to_the_agent_after_a_failed_picture() {
    let check = "test -e fixed || { echo x > broken; exit 1; }";
    let jobs = Jobs::new(Some(check), json!({}));
    jobs.git(&["config", "filter.broken.clean", "false"]);
    jobs.git(&["config", "filter.broken.required", "true"]);
    std::fs::write(
        jobs.machine.project().join(".git/info/attributes"),
        "broken filter=broken\n",
    )
    .unwrap();
    let mut job = pull_request("write new x");
    job.check = true;
    jobs.add(&job);
    let session = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::Failed);
    let folder = jobs.machine.info(&session).workspace;
    std::fs::remove_file(folder.join("broken")).unwrap();
    jobs.machine.say(&session, "write fixed by-agent");
    let info = eventually("the message is over", || {
        let info = jobs.machine.info(&session);
        matches!(info.state, SessionState::Ready | SessionState::Failed).then_some(info)
    });
    assert_eq!(info.state, SessionState::Ready);
    assert!(folder.join("fixed").exists());
}

/// Git waits before a command with these words, until the file `go` is there.
fn git_waits_at(jobs: &Jobs, word: &str) {
    let real = std::process::Command::new("which").arg("git").output();
    let real = String::from_utf8(real.unwrap().stdout).unwrap();
    let script = format!(
        r#"#!/bin/sh
case "$*" in *"{word}"*)
    home=$(dirname "$0")/..
    echo wait >> "$home/git-waits"
    while test ! -e "$home/go"; do sleep 0.05; done ;;
esac
exec "{}" "$@"
"#,
        real.trim()
    );
    let shim = jobs.machine.programs_first().join("git");
    std::fs::write(&shim, script).unwrap();
    std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn removal_request(
    job: &essorun_core::api::JobSettings,
    agreed: Vec<String>,
    anyway: bool,
) -> Request {
    Request::RemoveJob {
        job: job.id.clone(),
        delete_here: true,
        delete_pushed: true,
        anyway,
        agreed,
    }
}

/// The user reads the warning, and the run goes on in the meantime.
#[test]
fn a_pull_request_made_after_the_warning_is_not_closed_without_naming_it() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("ask Ready?\nwrite new x");
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let question = jobs.machine.wait_for_question(&id);
    let warning = remove_job(&jobs, &job, true, true, false).unwrap();
    let Reply::Problem(Problem::JobRemovalWarning { warnings }) = warning else {
        panic!("{warning:?}")
    };
    let text = warnings.join("\n");
    for words in [id.short(), "work here", "branch on GitHub", "pull request"] {
        assert!(text.contains(words), "{text}");
    }
    assert_eq!(jobs.machine.answer(&id, question, "yes"), Reply::Done);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.pull_request.as_deref(), Some(PULL));

    // The user says yes to "Remove it anyway?".
    let reply = jobs.machine.ask(removal_request(&job, warnings, false));
    let Reply::Problem(Problem::JobRemovalWarning { warnings }) = reply else {
        panic!("{reply:?}");
    };
    assert!(
        warnings.iter().any(|text| text.contains(PULL)),
        "{warnings:?}"
    );
    assert_eq!(jobs.pushed(), [run.branch.unwrap()]);
    assert!(matches!(
        jobs.machine.ask(removal_request(&job, warnings, false)),
        Reply::JobRemoved(_)
    ));
    assert!(jobs.pushed().is_empty());
}

/// Nothing had to be warned about, and then the user talks to the agent.
#[test]
fn work_made_while_a_job_is_removed_is_not_deleted_without_a_warning() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    let branch = run.branch.unwrap();
    let remote = jobs.machine.home().join("remote.git");
    git(&remote, &["update-ref", "refs/heads/main", &branch]);
    jobs.git(&["merge", "-q", &branch]);
    jobs.write("pulls.log", "");
    let folder = jobs.machine.info(&id).workspace;

    git_waits_at(&jobs, "HEAD refs/heads/essorun/");
    let mut device = send(&jobs, &removal_request(&job, vec![], false));
    eventually("the branch is being removed", || {
        jobs.machine.home().join("git-waits").exists().then_some(())
    });
    jobs.machine.say(&id, "write more y");
    eventually("the agent wrote more", || {
        folder.join("more").exists().then_some(())
    });
    jobs.machine.wait_for(&id, SessionState::Ready);
    jobs.write("go", "");
    let reply = device.next().unwrap();
    assert!(matches!(
        reply,
        Reply::Problem(Problem::JobRemovalIncomplete { .. })
    ));
    assert!(jobs.info(&job).paused);
    assert!(folder.join("more").exists(), "{reply:?}");
}

#[test]
fn only_the_session_whose_work_the_user_agreed_to_lose_is_deleted() {
    let jobs = Jobs::new(None, json!({}));
    let mut job = pull_request("write new x");
    jobs.add(&job);
    let kept = jobs.run_now(&job);
    let first = jobs.wait_for(&job, RunState::FinishedNotChecked);
    let branch = first.branch.unwrap();
    let remote = jobs.machine.home().join("remote.git");
    git(&remote, &["update-ref", "refs/heads/main", &branch]);
    jobs.git(&["merge", "-q", &branch]);
    jobs.write("pulls.log", "");
    let kept_workspace = jobs.machine.info(&kept).workspace;

    job.message = "write second x".into();
    assert!(matches!(
        jobs.machine.ask(Request::ChangeJob(job.clone())),
        Reply::Job(_)
    ));
    let deleted = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let deleted_workspace = jobs.machine.info(&deleted).workspace;
    let Some(Reply::Problem(Problem::JobRemovalWarning { warnings })) =
        remove_job(&jobs, &job, true, true, false)
    else {
        panic!("expected a warning");
    };
    assert!(warnings.iter().any(|text| text.contains(deleted.short())));
    assert!(!warnings.iter().any(|text| text.contains(kept.short())));

    git_waits_at(&jobs, "HEAD refs/heads/essorun/");
    let mut device = send(&jobs, &removal_request(&job, warnings, false));
    eventually("the branch is being removed", || {
        jobs.machine.home().join("git-waits").exists().then_some(())
    });
    jobs.machine.say(&kept, "write more y");
    eventually("the agent wrote more", || {
        kept_workspace.join("more").exists().then_some(())
    });
    jobs.machine.wait_for(&kept, SessionState::Ready);
    jobs.write("go", "");
    let reply = device.next().unwrap();
    let Reply::Problem(Problem::JobRemovalIncomplete { remaining, removal }) = reply else {
        panic!("{reply:?}");
    };
    assert_eq!((removal.deleted_here, removal.kept_here), (1, 1));
    assert!(remaining.iter().any(|text| text.contains(kept.short())));
    assert!(!deleted_workspace.exists());
    assert!(kept_workspace.join("more").exists());
    assert!(jobs.info(&job).paused);
    let next = remove_job(&jobs, &job, true, true, false).unwrap();
    assert!(
        matches!(next, Reply::Problem(Problem::JobRemovalWarning { warnings })
        if warnings.iter().any(|text| text.contains(kept.short())))
    );
}

#[test]
fn a_job_can_be_removed_when_the_agent_keeps_its_copy() {
    let mut machine = Machine::new();
    machine.set_agent_behind(
        r#""$@" | while IFS= read -r line; do printf '%s\n' "$line" | sed 's/"delete":{},//'; done"#,
    );
    let jobs = Jobs::on(machine, None, json!({}));
    let job = super::jobs::job("write new x");
    jobs.add(&job);
    let id = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let folder = jobs.machine.info(&id).workspace;
    let first = remove_job(&jobs, &job, true, false, true).unwrap();
    let Reply::JobRemoved(result) = first else {
        panic!("{first:?}");
    };
    assert!(!folder.exists());
    assert_eq!(result.deleted_here, 1);
    assert_eq!(result.kept_agent_copy, [id]);
}

#[test]
fn removal_finishes_a_started_session_deletion_without_delete_here() {
    let jobs = Jobs::new(None, json!({}));
    let job = super::jobs::job("write new x");
    jobs.add(&job);
    let stuck = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let stuck_workspace = jobs.machine.info(&stuck).workspace;
    // Deletion can fix permissions inside the workspace, but cannot enter it
    // without search permission on its parent.
    let parent = stuck_workspace.parent().unwrap();
    let permissions = parent.metadata().unwrap().permissions();
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o600)).unwrap();
    let first = remove_job(&jobs, &job, true, false, true);
    std::fs::set_permissions(parent, permissions).unwrap();

    let first = first.unwrap();
    let Reply::Problem(Problem::JobRemovalIncomplete { removal, remaining }) = first else {
        panic!("{first:?}");
    };
    assert!(remaining.iter().any(|reason| {
        reason.contains("Could not finish deleting session") && reason.contains(stuck.short())
    }));
    assert_eq!((removal.deleted_here, removal.kept_here), (0, 1));
    assert!(stuck_workspace.join("new").exists());
    assert!(jobs.info(&job).paused);
    assert!(jobs.last_run(&job).unwrap().session.is_none());

    let kept = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let kept_workspace = jobs.machine.info(&kept).workspace;
    let second = remove_job(&jobs, &job, false, false, false).unwrap();
    let Reply::JobRemoved(removal) = second else {
        panic!("{second:?}");
    };
    assert_eq!((removal.deleted_here, removal.kept_here), (1, 1));
    assert!(!stuck_workspace.exists());
    assert!(matches!(
        jobs.machine.ask(Request::Read {
            session: stuck,
            after: 0,
            most: 1,
        }),
        Reply::Problem(Problem::NotFound { .. })
    ));
    assert!(kept_workspace.exists());
    assert_eq!(jobs.machine.info(&kept).workspace, kept_workspace);
    assert_eq!(jobs.machine.ask(Request::Jobs), Reply::Jobs(vec![]));
}

#[test]
fn removal_leaves_a_stuck_session_deletion_for_restart() {
    removal_with_a_stuck_session_deletion(false);
}

#[test]
fn removal_anyway_leaves_a_stuck_session_deletion_for_restart() {
    removal_with_a_stuck_session_deletion(true);
}

fn removal_with_a_stuck_session_deletion(anyway: bool) {
    let mut jobs = Jobs::new(None, json!({}));
    let job = super::jobs::job("write new x");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    let folder = jobs.machine.info(&session).workspace;
    let parent = folder.parent().unwrap();
    let permissions = parent.metadata().unwrap().permissions();
    let db = jobs.machine.folder().join("private/daemon.db");
    let details = || {
        essorun_store::daemon::DaemonStore::open_to_read(&db)
            .unwrap()
            .details(&session)
            .unwrap()
    };

    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o600)).unwrap();
    let first = remove_job(&jobs, &job, true, false, true);
    let still_deleting = details().is_some_and(|details| details.deleting);
    let job_stayed =
        matches!(jobs.machine.ask(Request::Jobs), Reply::Jobs(jobs) if jobs.len() == 1);
    let second = remove_job(&jobs, &job, false, false, anyway);
    std::fs::set_permissions(parent, permissions).unwrap();

    assert!(matches!(
        first,
        Some(Reply::Problem(Problem::JobRemovalIncomplete { .. }))
    ));
    assert!(job_stayed && still_deleting);
    let Some(Reply::JobRemoved(removal)) = second else {
        panic!("{second:?}");
    };
    assert_eq!((removal.deleted_here, removal.kept_here), (0, 0));
    let answer = serde_json::to_value(removal).unwrap();
    let pending = answer["pending-here"].as_array().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["session"], json!(session));
    assert_eq!(pending[0]["folder"], json!(folder));
    assert!(!pending[0]["reason"].as_str().unwrap().is_empty());
    assert_eq!(jobs.machine.ask(Request::Jobs), Reply::Jobs(vec![]));
    assert!(folder.exists());
    assert!(details().is_some_and(|details| details.deleting));
    assert!(!jobs.machine.log().contains(&*folder.to_string_lossy()));

    jobs.machine.restart();
    eventually("the started deletion finishes after restart", || {
        (!folder.exists() && details().is_none()).then_some(())
    });
}

/// Only the warnings are looked for, so the job stays as it was.
#[test]
fn a_job_does_not_miss_its_time_while_the_remote_is_asked_for_warnings() {
    let jobs = Jobs::new(None, json!({ "removal_look": 2500 }));
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    git_waits_at(&jobs, "ls-remote --symref");
    let mut device = send(&jobs, &removal_request(&job, vec![], false));
    eventually("the remote is asked", || {
        jobs.machine.home().join("git-waits").exists().then_some(())
    });
    jobs.set_clock(15);
    // The remote never answers, but the look has an end.
    let reply = device.next().unwrap();
    assert!(matches!(reply, Reply::Problem(_)), "{reply:?}");
    jobs.write("go", "");
    let run = eventually("the planned time is decided", || {
        jobs.last_run(&job).filter(|run| run.planned.is_some())
    });
    assert_ne!(run.state, RunState::Skipped, "{:?}", run.reason);
}

#[test]
fn a_remote_that_does_not_answer_costs_its_time_only_once() {
    let mut jobs = Jobs::new(None, json!({ "removal_look": 2500 }));
    let job = pull_request("write new x");
    jobs.add(&job);
    for _ in 0..4 {
        jobs.run_now(&job);
        jobs.wait_for(&job, RunState::FinishedNotChecked);
    }
    // The short push limit is for removal, after publication has finished.
    jobs.machine.settings["limits"]["push"] = json!(4000);
    jobs.machine.restart();
    git_waits_at(&jobs, "ls-remote --symref");
    let reply = jobs.machine.ask(removal_request(&job, vec![], false));
    let Reply::Problem(Problem::JobRemovalWarning { warnings }) = reply else {
        panic!("{reply:?}");
    };
    assert_eq!(jobs.read("git-waits").lines().count(), 1);
    let unchecked: Vec<_> = warnings
        .iter()
        .filter(|text| text.contains("Could not check"))
        .collect();
    assert_eq!(unchecked.len(), 1, "{warnings:?}");
    let pushed = jobs.pushed();
    let names = unchecked[0]
        .strip_prefix("Could not check 4 branches on GitHub. ")
        .and_then(|names| names.split_once(". ").map(|(names, _)| names))
        .unwrap()
        .split(", ")
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 3, "{unchecked:?}");
    assert!(
        names
            .iter()
            .all(|name| pushed.iter().any(|branch| branch == name))
    );
    assert!(!jobs.info(&job).paused);

    jobs.write("git-waits", "");
    git_waits_at(&jobs, "ls-remote --symref");
    let reply = jobs.machine.ask(removal_request(&job, vec![], true));
    let Reply::Problem(Problem::JobRemovalIncomplete { remaining, removal }) = reply else {
        panic!("{reply:?}");
    };
    assert_eq!(jobs.read("git-waits").lines().count(), 1);
    assert!(pushed.iter().all(|branch| {
        remaining
            .iter()
            .any(|text| text.contains(&format!("{branch} on GitHub")))
    }));
    assert_eq!(jobs.pushed(), pushed);
    assert_eq!((removal.deleted_here, removal.kept_here), (0, 4));
    jobs.write("go", "");
    assert!(matches!(
        jobs.machine.ask(removal_request(&job, vec![], true)),
        Reply::JobRemoved(_)
    ));
    assert!(jobs.pushed().is_empty());
}

/// The daemon is killed right after the push, and then nobody can make the pull
/// request.
#[test]
fn a_branch_that_stays_on_github_is_named() {
    let mut jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.machine.stop();
    jobs.machine.start_and_die_at("pushed");
    jobs.machine.wait_until_answers();
    jobs.write("gh-says", "HTTP 500");
    jobs.run_now(&job);
    jobs.machine.wait_until_dead();
    jobs.machine.start();
    jobs.wait_for(&job, RunState::Failed);
    let pushed = jobs.pushed();
    assert_eq!(pushed.len(), 1);
    let reply = remove_job(&jobs, &job, true, true, true).unwrap();
    let Reply::JobRemoved(result) = reply else {
        panic!("{reply:?}");
    };
    assert_eq!(result.unverified_pushed.len(), 1);
    assert_eq!(result.unverified_pushed[0].branch.as_ref(), pushed.first());
    assert_eq!(jobs.pushed(), pushed);
}

#[test]
fn removal_skips_gone_branches_in_one_remote_look() {
    let jobs = Jobs::new(None, json!({ "removal_look": 5000 }));
    let job = pull_request("write new x");
    jobs.add(&job);
    let mut branches = Vec::new();
    for _ in 0..13 {
        jobs.run_now(&job);
        branches.push(
            jobs.wait_for(&job, RunState::FinishedNotChecked)
                .branch
                .unwrap(),
        );
    }
    let remote = jobs.machine.home().join("remote.git");
    for branch in &branches[5..] {
        git(&remote, &["branch", "-D", branch]);
    }
    let real = std::process::Command::new("which")
        .arg("git")
        .output()
        .unwrap();
    let real = String::from_utf8(real.stdout).unwrap();
    let shim = jobs.machine.programs_first().join("git");
    std::fs::write(
        &shim,
        format!(
            r#"#!/bin/sh
home=$(dirname "$0")/..
case "$*" in *"ls-remote --get-url "*) ;;
  *"ls-remote "*)
    printf '%s\n' "$*" >> "$home/looks"
    case "$*" in *"refs/heads/essorun/*"*) ;;
        *) for arg; do
               case "$arg" in refs/heads/essorun/*)
                   if ! "{}" --git-dir="$home/remote.git" show-ref --verify --quiet "$arg"; then
                       sleep 30
                   fi ;;
               esac
           done ;;
    esac ;;
esac
exec "{}" "$@"
"#,
            real.trim(),
            real.trim()
        ),
    )
    .unwrap();
    std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700)).unwrap();
    jobs.write("gh-says", "Run gh auth login");
    let mut request = Request::RemoveJob {
        job: job.id.clone(),
        delete_here: false,
        delete_pushed: true,
        anyway: false,
        agreed: vec![],
    };
    for (before, deleted) in [(5, 3), (2, 2)] {
        jobs.write("looks", "");
        jobs.write("gh.log", "");
        let reply = jobs.machine.ask(request.clone());
        let Reply::Problem(Problem::JobRemovalWarning { warnings }) = reply else {
            panic!("{reply:?}");
        };
        let looks = jobs.read("looks");
        assert_eq!(looks.lines().count(), 1, "{looks}\n{warnings:?}");
        assert!(
            looks.contains("HEAD") && looks.contains("refs/heads/essorun/*"),
            "{looks}"
        );
        assert!(
            warnings[0].starts_with(&format!("Could not check {before} branches")),
            "{warnings:?}"
        );
        assert_eq!(jobs.read("gh.log").lines().count(), before);
        if let Request::RemoveJob { agreed, .. } = &mut request {
            *agreed = warnings;
        }
        jobs.write("looks", "");
        let reply = jobs.machine.ask(request.clone());
        let result = match reply {
            Reply::JobRemoved(result) if before == deleted => result,
            Reply::Problem(Problem::JobRemovalIncomplete { removal, .. }) if before > deleted => {
                *removal
            }
            _ => panic!("{reply:?}"),
        };
        assert_eq!(result.kept_here, 13);
        assert_eq!(result.deleted_pushed.len(), deleted);
        assert_eq!(jobs.pushed().len(), before - deleted);
        let looks = jobs.read("looks");
        assert_eq!(looks.lines().count(), deleted + 2, "{looks}");
        assert_eq!(looks.matches("refs/heads/essorun/*").count(), 2, "{looks}");
    }
    assert!(jobs.pushed().is_empty());
}

#[test]
fn removal_leaves_the_old_remote_alone() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    let old = jobs.run_now(&job);
    let first = jobs
        .wait_for(&job, RunState::FinishedNotChecked)
        .branch
        .unwrap();

    let home = jobs.machine.home();
    git(home, &["clone", "-q", "--bare", "my-app", "other.git"]);
    let url = "https://github.com/ada/other.git";
    jobs.git(&["remote", "set-url", "origin", url]);
    let instead = format!("url.{}.insteadOf", home.join("other.git").display());
    jobs.git(&["config", &instead, url]);
    let current = jobs.run_now(&job);
    let second = jobs
        .wait_for(&job, RunState::FinishedNotChecked)
        .branch
        .unwrap();

    jobs.write("go", "");
    git_waits_at(&jobs, "ls-remote --symref");
    let reply = remove_job(&jobs, &job, true, true, true).unwrap();
    let Reply::JobRemoved(result) = reply else {
        panic!("{reply:?}");
    };
    // One listing and one fresh look at the current remote.
    assert_eq!(jobs.read("git-waits").lines().count(), 2, "{result:?}");
    assert_eq!(result.deleted_pushed, std::slice::from_ref(&second));
    assert_eq!(result.unverified_pushed.len(), 1);
    let unverified = &result.unverified_pushed[0];
    assert_eq!(unverified.run, old);
    assert_eq!(unverified.branch.as_deref(), Some(first.as_str()));
    assert_eq!(unverified.pull_request.as_deref(), Some(PULL));
    assert_eq!((result.deleted_here, result.kept_here), (2, 0));
    assert!(matches!(jobs.machine.ask(Request::Jobs), Reply::Jobs(all) if all.is_empty()));
    for session in [old, current] {
        assert!(matches!(
            jobs.machine.ask(Request::Read {
                session,
                after: 0,
                most: 1,
            }),
            Reply::Problem(Problem::NotFound { .. })
        ));
    }
    assert_eq!(jobs.pushed(), std::slice::from_ref(&first));
    assert!(git(&home.join("other.git"), &["branch", "--list", &second]).is_empty());
    assert_eq!(
        git(&home.join("other.git"), &["branch", "--list", &first]),
        first
    );
}

#[test]
fn removal_names_the_run_and_pull_request_of_a_deleted_session() {
    for (here, github) in [(false, false), (true, false), (true, true), (false, true)] {
        let jobs = Jobs::new(None, json!({}));
        let job = pull_request("write new x");
        jobs.add(&job);
        let id = jobs.run_now(&job);
        let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
        let branch = run.branch.unwrap();
        jobs.delete(&id);
        // A run that never pushed should not be named.
        let mut local = job.clone();
        local.result = essorun_core::api::JobResult::Commit;
        assert!(matches!(
            jobs.machine.ask(Request::ChangeJob(local)),
            Reply::Job(_)
        ));
        jobs.run_now(&job);
        let local = jobs
            .wait_for(&job, RunState::FinishedNotChecked)
            .branch
            .unwrap();
        let reply = remove_job(&jobs, &job, here, github, true).unwrap();
        let Reply::JobRemoved(result) = reply else {
            panic!("{reply:?}");
        };
        assert_eq!(result.unverified_pushed.len(), 1, "{local}");
        let unverified = &result.unverified_pushed[0];
        assert_eq!(unverified.run, id);
        assert_eq!(unverified.branch, None);
        assert_eq!(unverified.pull_request.as_deref(), Some(PULL));
        assert_eq!(result.kept_here, usize::from(!here));
        assert_eq!(jobs.pushed(), [branch]);
    }
}

#[test]
fn removal_names_a_push_that_stopped_before_it_was_saved() {
    for cancel_first in [true, false] {
        let jobs = Jobs::new(None, json!({}));
        let job = pull_request("write new x");
        jobs.add(&job);
        let real = std::process::Command::new("which")
            .arg("git")
            .output()
            .unwrap();
        let real = String::from_utf8(real.stdout).unwrap();
        let shim = jobs.machine.programs_first().join("git");
        std::fs::write(
            &shim,
            format!(
                r#"#!/bin/sh
case "$*" in *"push --porcelain"*)
    "{}" "$@" || exit
    while :; do sleep 0.05; done ;;
esac
exec "{}" "$@"
"#,
                real.trim(),
                real.trim()
            ),
        )
        .unwrap();
        std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700)).unwrap();
        let id = jobs.run_now(&job);
        let branch = jobs.wait_for(&job, RunState::Pushing).branch.unwrap();
        eventually("the branch has arrived", || {
            (jobs.pushed() == [branch.clone()]).then_some(())
        });
        if cancel_first {
            jobs.cancel(&id);
            jobs.wait_for(&job, RunState::Failed);
        }
        let reply = remove_job(&jobs, &job, false, true, true).unwrap();
        let Reply::JobRemoved(result) = reply else {
            panic!("{reply:?}");
        };
        assert_eq!(result.unverified_pushed.len(), 1);
        assert_eq!(result.unverified_pushed[0].branch.as_ref(), Some(&branch));
        assert_eq!(jobs.pushed(), [branch]);
    }
}

#[test]
fn removal_names_a_stopped_push_only_once_when_the_branch_is_deleted() {
    let jobs = Jobs::new(None, json!({}));
    silent_gh(&jobs);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.run_now(&job);
    gh_pid(&jobs);
    let pushed = jobs.pushed();
    let reply = remove_job(&jobs, &job, false, true, true).unwrap();
    let Reply::JobRemoved(result) = reply else {
        panic!("{reply:?}");
    };
    assert_eq!(result.deleted_pushed, pushed);
    assert!(result.unverified_pushed.is_empty());
    let result = serde_json::to_value(result).unwrap();
    assert!(result.get("push-may-have-finished").is_none(), "{result}");
}

#[test]
fn removal_warning_explains_why_github_could_not_be_checked() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.run_now(&job);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    for (error, reason) in [
        (
            "Run gh auth login for https://me:secret@example.com/x",
            "not signed in",
        ),
        ("HTTP 500 for https://me:secret@example.com/x", "HTTP 500"),
    ] {
        jobs.write("gh-says", error);
        let reply = remove_job(&jobs, &job, false, true, false).unwrap();
        let Reply::Problem(Problem::JobRemovalWarning { warnings }) = reply else {
            panic!("{reply:?}");
        };
        let warning = warnings.join("\n");
        assert!(warning.contains(reason), "{warning}");
        assert!(
            !warning.contains("example.com") && !warning.contains("secret"),
            "{warning}"
        );
    }
}

#[test]
fn cancel_does_not_wait_for_a_fetch_but_removal_does() {
    use std::{sync::mpsc, time::Duration};

    for removing in [false, true] {
        let jobs = Jobs::new(None, json!({}));
        let job = pull_request("write new x");
        jobs.add(&job);
        git_waits_at(&jobs, "fetch --quiet");
        let id = jobs.run_now(&job);
        eventually("fetch is running", || {
            (!jobs.read("git-waits").is_empty()).then_some(())
        });
        let request = if removing {
            Request::RemoveJob {
                job: job.id.clone(),
                delete_here: false,
                delete_pushed: false,
                anyway: false,
                agreed: vec![],
            }
        } else {
            Request::Cancel { session: id }
        };
        std::thread::scope(|scope| {
            let (done, answer) = mpsc::channel();
            let jobs = &jobs;
            scope.spawn(move || {
                let _ = done.send(jobs.machine.ask(request));
            });
            let early = answer.recv_timeout(Duration::from_secs(2));
            jobs.write("go", "");
            if removing {
                assert_eq!(early, Err(mpsc::RecvTimeoutError::Timeout));
                assert!(matches!(
                    answer.recv_timeout(Duration::from_secs(8)),
                    Ok(Reply::JobRemoved(_))
                ));
            } else {
                assert_eq!(early, Ok(Reply::Done));
            }
        });
    }
}

#[test]
fn renaming_job_sessions_changes_neither_the_commit_nor_the_pull_request() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x\nask Go on?");
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let question = jobs.machine.wait_for_question(&id);
    let before = jobs.machine.info(&id);
    assert!(before.new_worktree);
    let rename = json!({ "rename": { "session": id, "title": "Private session name" } });
    let mut device = jobs.machine.device();
    device.send(format!("{rename}\n").as_bytes());
    assert!(
        matches!(device.next(), Some(Reply::Session(info)) if info.branch == before.branch
        && info.workspace == before.workspace && info.title == "Private session name")
    );
    assert_eq!(jobs.machine.answer(&id, question, "yes"), Reply::Done);
    let finished = jobs.wait_for(&job, RunState::FinishedNotChecked);
    let message = jobs.git(&[
        "log",
        "-1",
        "--format=%B",
        finished.commit.as_deref().unwrap(),
    ]);
    assert!(
        message.contains("write new x") && !message.contains("Private session name"),
        "{message}"
    );
    let pull = jobs.read("pull-text");
    assert!(
        pull.contains("write new x") && !pull.contains("Private session name"),
        "{pull}"
    );
    assert!(matches!(
        remove_job(&jobs, &job, true, false, true),
        Some(Reply::JobRemoved(_))
    ));
    assert!(!before.workspace.exists());
    assert!(jobs.machine.project().join(".git").is_dir());
}
