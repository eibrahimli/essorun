//! Run this executable in three roles so Cargo builds the daemon and the fake
//! agent along with the test. Each daemon gets its own process and folder.

use std::{
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, ExitStatus, Stdio},
    time::{Duration, Instant},
};

use essorun_client::{Error, Failure, Line, Update};
use essorun_core::{
    api::{DeleteReview, NewSession, ProjectSettings, Reply, Request, SessionState},
    id::Id,
};
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use serde_json::json;
use tokio::time::{sleep, timeout};

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("--daemon") => {
            assert!(std::env::var_os("ESSORUN_TEST").is_some());
            assert!(std::env::var_os("ESSORUN_FOLDER").is_some());
            return essorun_daemon::run_until_stopped();
        }

        Some("--state") => essorun_fake_agent::run(),
        _ => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(check()),
    }
    ExitCode::SUCCESS
}

struct Daemon(Child);

impl Daemon {
    fn stop(&mut self) -> Option<ExitStatus> {
        if let Ok(Some(status)) = self.0.try_wait() {
            return Some(status);
        }
        let _ = kill(Pid::from_raw(self.0.id().cast_signed()), Signal::SIGTERM);
        let until = Instant::now() + Duration::from_secs(8);
        while Instant::now() < until {
            if let Ok(Some(status)) = self.0.try_wait() {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
        None
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn git(project: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(project)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn check() {
    // Unix socket paths have a low limit on macOS.
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let project = folder.path().canonicalize().unwrap().join("project");
    let agent = folder.path().join("agent");
    let data = folder.path().join("data");
    for path in [&project, &agent, &data] {
        std::fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    }
    git(&project, &["init", "-q", "-b", "main"]);
    git(
        &project,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "first",
            "--allow-empty",
        ],
    );

    let binary = std::env::current_exe().unwrap();
    let mut daemon = Daemon(
        Command::new(&binary)
            .arg("--daemon")
            .stdin(Stdio::null())
            .env("ESSORUN_FOLDER", &data)
            .env(
                "ESSORUN_TEST",
                json!({
                    "plain_workspaces": true,
                    "agent": [binary.to_str().unwrap(), "--state", agent.to_str().unwrap()],
                    "limits": { "disk_percent": 0 },
                })
                .to_string(),
            )
            .spawn()
            .unwrap(),
    );
    let line = Line::new(data.join("private/daemon.sock"));
    timeout(Duration::from_secs(20), async {
        loop {
            assert!(
                daemon.0.try_wait().unwrap().is_none(),
                "daemon exited early"
            );
            match line.ask(&Request::Status).await {
                Ok(Reply::Status(_)) => break,
                Err(Error::NotSent(Failure::Offline(_))) => sleep(Duration::from_millis(20)).await,
                other => panic!("unexpected status reply: {other:?}"),
            }
        }
        round_trip(&line, project, &agent).await;
    })
    .await
    .expect("real daemon test timed out");
    assert!(daemon.stop().is_some_and(|status| status.success()));
}

async fn round_trip(line: &Line, project: PathBuf, agent: &Path) {
    assert_eq!(
        line.ask(&Request::AddProject(ProjectSettings {
            name: "example".into(),
            folder: project,
            main_branch: None,
            copy: Vec::new(),
            setup: None,
            check: None,
        }))
        .await
        .unwrap(),
        Reply::Done,
    );

    let id = Id::random();
    assert!(matches!(
        line.ask(&Request::Start(NewSession {
            id: id.clone(),
            project: "example".into(),
            agent: "codex".into(),
            message: "say first".into(),
            files: Vec::new(),
            new_worktree: false,
            settings: Default::default(),
            permission: None,
        }))
        .await
        .unwrap(),
        Reply::Session(_)
    ));

    let mut follow = line.follow(&id, 0).await.unwrap();
    let session = loop {
        let batch = follow.next().await.unwrap().unwrap();
        assert_eq!(batch.session.id, id);
        if batch.session.state == SessionState::Ready {
            break batch.session;
        }
    };
    drop(follow);

    let mut watch = line.watch().await.unwrap();
    let Update::Snapshot(snapshot) = watch.next().await.unwrap().unwrap() else {
        panic!("watch did not start with a snapshot");
    };
    assert_eq!(snapshot.projects[0].name, "example");
    assert_eq!(snapshot.sessions[0].info, session);

    let mut follow = line.follow(&id, session.newest).await.unwrap();
    assert!(follow.next().await.unwrap().unwrap().entries.is_empty());
    assert!(matches!(
        line.ask(&Request::Say {
            queue: false,
            id: Id::random(),
            session: id.clone(),
            text: "say second".into(),
            files: Vec::new()
        })
        .await
        .unwrap(),
        Reply::Done
    ));
    let last = loop {
        let batch = follow.next().await.unwrap().unwrap();
        assert!(
            batch
                .entries
                .iter()
                .all(|entry| entry.number > session.newest)
        );
        if batch.session.state == SessionState::Ready {
            break batch.session;
        }
    };
    assert!(last.newest > session.newest);
    assert_eq!(
        essorun_fake_agent::messages(agent),
        ["say first", "say second"]
    );
    drop(follow);

    assert_eq!(
        line.ask(&Request::DeleteReviewed(DeleteReview {
            session: id.clone(),
            title: last.title,
            state: last.state,
            archived: last.archived,
            unmerged: None,
        }))
        .await
        .unwrap(),
        Reply::Done
    );
    loop {
        if let Update::SessionDeleted(deleted) = watch.next().await.unwrap().unwrap() {
            assert_eq!(deleted, id);
            break;
        }
    }
    drop(watch);
}
