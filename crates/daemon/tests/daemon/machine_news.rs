use std::collections::BTreeMap;

use essorun_core::{
    api::{
        ChangeProject, DeleteReview, Edit, JobInfo, Moment, News, Problem, ProjectSettings, Reply,
        Request, RunState, SessionInfo, SessionState, Status,
    },
    id::Id,
};
use serde_json::json;

use crate::{
    jobs::{Jobs, job},
    machine::{Device, Machine, git},
};

fn watch(machine: &Machine) -> Device {
    let mut device = machine.device();
    device.send(b"\"watch\"\n");
    device
}

fn next(device: &mut Device) -> News {
    match device.next() {
        Some(Reply::News(news)) => news,
        other => panic!("expected machine news, got {other:?}"),
    }
}

fn until(device: &mut Device, mut wanted: impl FnMut(&News) -> bool) {
    for _ in 0..1000 {
        if wanted(&next(device)) {
            return;
        }
    }
    panic!("the expected change did not arrive");
}

fn snapshot(device: &mut Device) -> Vec<News> {
    let first = next(device);
    assert!(matches!(first, News::Snapshot(_)), "{first:?}");
    let mut rows = vec![first];
    loop {
        let row = next(device);
        if row == News::SnapshotDone {
            return rows;
        }
        rows.push(row);
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Catalogue {
    projects: BTreeMap<String, ProjectSettings>,
    sessions: BTreeMap<Id, SessionInfo>,
    jobs: BTreeMap<Id, JobInfo>,
    status: Option<Status>,
}

impl Catalogue {
    fn apply(&mut self, row: &News) {
        match row {
            News::Project(p) => {
                self.projects.insert(p.name.clone(), p.clone());
            }
            News::Session(s) => {
                self.sessions.insert(s.info.id.clone(), s.info.clone());
            }
            News::Job(j) => {
                self.jobs.insert(j.job.id.clone(), j.clone());
            }
            News::ProjectDeleted(name) => {
                self.projects.remove(name);
            }
            News::SessionDeleted(id) => {
                self.sessions.remove(id);
            }
            News::JobDeleted(id) => {
                self.jobs.remove(id);
            }
            News::Snapshot(s) | News::Status(s) => self.status = Some(s.clone()),
            News::SnapshotDone => {}
        }
    }

    fn receive(&mut self, device: &mut Device, mut wanted: impl FnMut(&News) -> bool) {
        until(device, |news| {
            self.apply(news);
            wanted(news)
        });
    }
}

#[test]
fn both_open_watches_receive_the_changed_project() {
    let machine = Machine::running();
    let mut devices = [watch(&machine), watch(&machine)];
    for device in &mut devices {
        snapshot(device);
    }
    let reply = machine.ask(Request::ChangeProject(ChangeProject {
        project: "my-app".into(),
        setup: Edit::Set("make setup".into()),
        ..Default::default()
    }));
    let Reply::Project(project) = reply else {
        panic!("{reply:?}")
    };
    for device in &mut devices {
        until(device, |news| *news == News::Project(project.clone()));
    }
}

#[test]
fn the_machine_feed_catches_up_and_a_device_can_come_back() {
    let jobs = Jobs::new(None, json!({ "working": 1, "open": 2 }));
    let machine = &jobs.machine;
    let _silent = watch(machine);
    let mut feed = watch(machine);
    let mut view = Catalogue::default();
    for row in snapshot(&mut feed) {
        view.apply(&row);
    }

    let mut extra = machine.project_settings();
    extra.name = "extra".into();
    git(machine.home(), &["clone", "-q", "my-app", "extra"]);
    extra.folder = machine.home().join("extra");
    assert_eq!(machine.ask(Request::AddProject(extra)), Reply::Done);
    view.receive(
        &mut feed,
        |news| matches!(news, News::Project(p) if p.name == "extra"),
    );

    let first = machine.start_session("ask The first agent waits");
    let question = machine.wait_for_question(&first);
    let second = machine.start_session("write new.txt hello");
    machine.wait_for(&second, SessionState::Ready);
    view.receive(
        &mut feed,
        |news| matches!(news, News::Session(s) if s.info.id == second && s.changed_files == Some(1)),
    );
    assert_eq!(machine.answer(&first, question, "no"), Reply::Done);
    machine.wait_for(&first, SessionState::Ready);

    let file = Id::random();
    assert_eq!(
        machine.ask(Request::AddFile {
            id: file.clone(),
            name: "sample.txt".into(),
            size: 7,
            offset: 0,
            bytes: "c2FtcGxlCg==".into(),
        }),
        Reply::Done
    );
    assert_eq!(
        machine.ask(Request::Say {
            queue: false,
            id: Id::random(),
            session: second.clone(),
            text: "say received".into(),
            files: vec![file],
        }),
        Reply::Done
    );
    machine.wait_for(&second, SessionState::Ready);

    for request in [
        Request::Rename {
            session: second.clone(),
            title: "New title".into(),
        },
        Request::Set {
            session: second.clone(),
            setting: "model".into(),
            value: "small".into(),
        },
        Request::Archive {
            session: second.clone(),
        },
        Request::Unarchive {
            session: second.clone(),
        },
        Request::Archive {
            session: second.clone(),
        },
    ] {
        let reply = machine.ask(request);
        assert!(!matches!(reply, Reply::Problem(_)), "{reply:?}");
    }
    let final_session = machine.info(&second);
    view.receive(
        &mut feed,
        |news| matches!(news, News::Session(s) if s.info == final_session),
    );

    let mut job = job("write run.txt output");
    let initial = jobs.add(&job);
    job.name = "updated".into();
    assert!(matches!(
        machine.ask(Request::ChangeJob(job.clone())),
        Reply::Job(_)
    ));
    for paused in [true, false] {
        assert!(matches!(
            machine.ask(Request::PauseJob {
                job: job.id.clone(),
                paused
            }),
            Reply::Job(_)
        ));
    }
    let branch = "essorun/updated/2026-12-24-0715";
    jobs.git(&["branch", branch]);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(run.branch.as_deref(), Some(format!("{branch}-2").as_str()));
    let final_job = jobs.info(&job);
    assert_ne!(initial.next, final_job.next);
    let mut counted = false;
    let mut finished = false;
    view.receive(&mut feed, |news| {
        counted |=
            matches!(news, News::Session(s) if s.info.id == run.id && s.changed_files == Some(1));
        finished |= matches!(news, News::Job(j) if *j == final_job);
        counted && finished
    });

    assert_eq!(
        machine.ask(Request::Delete {
            session: first.clone(),
            anyway: true
        }),
        Reply::Done
    );
    assert!(matches!(
        machine.ask(Request::RemoveJob {
            job: job.id.clone(),
            delete_here: false,
            delete_pushed: false,
            anyway: false,
            agreed: Vec::new(),
        }),
        Reply::JobRemoved(_)
    ));
    assert_eq!(
        machine.ask(Request::RemoveProject {
            project: "extra".into()
        }),
        Reply::Done
    );

    let mut fresh = Catalogue::default();
    for row in snapshot(&mut watch(machine)) {
        fresh.apply(&row);
    }
    assert_eq!(
        fresh.sessions,
        BTreeMap::from([
            (second.clone(), final_session),
            (run.id.clone(), machine.info(&run.id)),
        ])
    );
    assert!(fresh.jobs.is_empty());
    assert!(!fresh.projects.contains_key("extra"));
    while view != fresh {
        view.apply(&next(&mut feed));
    }
}

#[test]
fn every_watch_hears_once_that_the_user_has_seen_a_run() {
    let jobs = Jobs::new(None, json!({}));
    let machine = &jobs.machine;
    let job = job("write run.txt output");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(jobs.info(&job).unseen, std::slice::from_ref(&run));
    let mut devices = [watch(machine), watch(machine)];
    for device in &mut devices {
        snapshot(device);
    }

    let see = |ended| {
        let run = run.id.clone();
        assert_eq!(machine.ask(Request::SeeRun { run, ended }), Reply::Done);
    };
    let ended = run.ended.unwrap();
    see(Moment(ended.0 - 1));
    assert_eq!(jobs.info(&job).unseen_count, 1);
    see(ended);
    let seen = jobs.info(&job);
    assert!(seen.last_runs[0].seen && seen.unseen.is_empty() && seen.unseen_count == 0);
    for device in &mut devices {
        until(device, |news| *news == News::Job(seen.clone()));
    }

    // Nothing changes any more, so there is no news before that of the project.
    see(ended);
    see(Moment(ended.0 - 1));
    machine.ask(Request::ChangeProject(ChangeProject {
        project: "my-app".into(),
        setup: Edit::Set("make setup".into()),
        ..Default::default()
    }));
    for device in &mut devices {
        until(device, |news| {
            assert!(!matches!(news, News::Job(_)), "{news:?}");
            matches!(news, News::Project(_))
        });
    }
}

fn delete(machine: &Machine, info: &SessionInfo, unmerged: Option<String>) -> Reply {
    machine.ask(Request::DeleteReviewed(DeleteReview {
        session: info.id.clone(),
        title: info.title.clone(),
        state: info.state,
        archived: info.archived,
        unmerged,
    }))
}

#[test]
fn reviewed_delete_compares_the_row_and_the_warning() {
    let machine = Machine::running();
    let id = machine.start_session("write one.txt work");
    let ready = machine.wait_for(&id, SessionState::Ready);
    assert_eq!(
        machine.ask(Request::Archive {
            session: id.clone()
        }),
        Reply::Done
    );
    assert!(matches!(
        delete(&machine, &ready, None),
        Reply::Problem(Problem::Other { .. })
    ));

    let archived = machine.info(&id);
    let Reply::Problem(Problem::UnmergedWork { what }) = delete(&machine, &archived, None) else {
        panic!("expected an unmerged work warning");
    };
    assert!(matches!(
        machine.ask(Request::Rename {
            session: id.clone(),
            title: "Reviewed title".into()
        }),
        Reply::Session(_)
    ));
    assert!(matches!(
        delete(&machine, &archived, Some(what.clone())),
        Reply::Problem(Problem::Other { .. })
    ));

    let reviewed = machine.info(&id);
    let extra = reviewed.workspace.join("two.txt");
    std::fs::write(&extra, "new work").unwrap();
    assert!(matches!(
        delete(&machine, &reviewed, Some(what.clone())),
        Reply::Problem(Problem::Other { .. })
    ));
    assert!(reviewed.workspace.exists());
    std::fs::remove_file(extra).unwrap();
    assert_eq!(delete(&machine, &reviewed, Some(what)), Reply::Done);
}

#[test]
fn reviewed_delete_closes_a_ready_agent_only_after_matching_the_review() {
    let machine = Machine::running();
    let id = machine.start_session("write one.txt work");
    let ready = machine.wait_for(&id, SessionState::Ready);
    let Reply::Problem(Problem::UnmergedWork { what }) = delete(&machine, &ready, None) else {
        panic!("expected an unmerged work warning");
    };
    let mut stale = ready.clone();
    stale.title = "Old title".into();
    assert!(matches!(
        delete(&machine, &stale, Some(what.clone())),
        Reply::Problem(Problem::Other { .. })
    ));
    assert!(matches!(machine.ask(Request::Status), Reply::Status(s) if s.sessions_open == 1));
    assert_eq!(delete(&machine, &ready, Some(what)), Reply::Done);
    assert!(!ready.workspace.exists());
}

#[test]
fn reviewed_delete_checks_the_work_again_after_the_agent_closes() {
    let mut machine = Machine::new();
    // The connector exits when its input closes. The wrapper then runs one
    // last program in the workspace. The signal file is ignored by Git.
    machine.set_agent_behind(
        r#""$@"; if [ -f .env ]; then /bin/sh -c 'printf "%s\n" final > shutdown.txt'; fi"#,
    );
    machine.start();
    machine.add_project();
    let id = machine.start_session("write .env finish on close\nsay ready");
    let ready = machine.wait_for(&id, SessionState::Ready);
    let answer = delete(&machine, &ready, None);
    assert!(
        matches!(answer, Reply::Problem(Problem::Other { ref text, .. }) if text.contains("session changed")),
        "{answer:?}"
    );
    assert_eq!(
        std::fs::read_to_string(ready.workspace.join("shutdown.txt")).unwrap(),
        "final\n"
    );
    assert!(matches!(machine.ask(Request::Status), Reply::Status(s) if s.sessions_open == 0));
    machine.say(&id, "say opened again");
    machine.wait_for_word(&id, "text: opened again");
    machine.wait_for(&id, SessionState::Ready);
}

#[test]
fn the_count_uses_the_start_commit_and_the_workspace_without_locking_its_index() {
    let machine = Machine::running();
    let mut new = machine.new_session("hello");
    new.new_worktree = false;
    let id = new.id.clone();
    assert!(matches!(
        machine.ask(Request::Start(new)),
        Reply::Session(_)
    ));
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(
        machine.ask(Request::Archive {
            session: id.clone()
        }),
        Reply::Done
    );

    let project = machine.project();
    std::fs::write(
        project.join("committed.txt"),
        "a commit made after the session began",
    )
    .unwrap();
    git(&project, &["add", "committed.txt"]);
    git(&project, &["commit", "-qm", "continue on the same branch"]);
    std::fs::write(project.join("new.txt"), "new").unwrap();
    std::fs::write(project.join(".env"), "ignored").unwrap();
    std::fs::remove_file(project.join("AGENTS.md")).unwrap();
    std::fs::write(project.join(".git/index.lock"), "held by another program").unwrap();
    let index = std::fs::read(project.join(".git/index")).unwrap();

    let mut feed = watch(&machine);
    let initial = snapshot(&mut feed);
    if !initial.iter().any(
        |news| matches!(news, News::Session(s) if s.info.id == id && s.changed_files == Some(3)),
    ) {
        until(
            &mut feed,
            |news| matches!(news, News::Session(s) if s.info.id == id && s.changed_files == Some(3)),
        );
    }
    assert_eq!(std::fs::read(project.join(".git/index")).unwrap(), index);
    assert_eq!(
        std::fs::read_to_string(project.join(".git/index.lock")).unwrap(),
        "held by another program"
    );
}

#[test]
fn a_large_snapshot_does_not_depend_on_a_silent_device() {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };

    let mut machine = Machine::running();
    assert!(machine.stop().0.success());
    let file = machine.folder().join("private/daemon.db");
    let mut database = rusqlite::Connection::open(file).unwrap();
    let transaction = database.transaction().unwrap();
    let settings = json!({ "model": "x".repeat(3600) }).to_string();
    for number in 1..=5000 {
        let id = format!("{number:016x}");
        transaction.execute(
            "INSERT INTO sessions (id, project, agent, title, state, archived, created, changed,
                branch, workspace, settings, project_settings)
             VALUES (?1, 'my-app', 'codex', 'test session', 'ready', 1, 0, 0, 'main', '/sample', ?2,
                 (SELECT settings FROM projects WHERE name = 'my-app'))",
            rusqlite::params![id, settings],
        ).unwrap();
    }
    transaction.commit().unwrap();
    drop(database);
    machine.start();

    let mut silent = watch(&machine);
    assert!(matches!(next(&mut silent), News::Snapshot(_)));
    let started = Instant::now();
    let mut reader =
        BufReader::new(UnixStream::connect(machine.folder().join("private/daemon.sock")).unwrap());
    reader
        .get_mut()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    reader.get_mut().write_all(b"\"watch\"\n").unwrap();
    let mut bytes = 0;
    let mut sessions = 0;
    let mut longest = 0;
    let mut line = Vec::new();
    let db_reader = machine.device();
    let db_reads = std::thread::spawn(move || {
        let mut reader = db_reader;
        (0..8)
            .map(|_| {
                let before = Instant::now();
                assert!(matches!(reader.ask(&Request::Projects), Reply::Projects(_)));
                before.elapsed()
            })
            .max()
            .unwrap()
    });
    let first = reader.read_until(b'\n', &mut line).unwrap();
    assert_ne!(first, 0);
    bytes += first;
    longest = longest.max(first);
    assert!(matches!(
        serde_json::from_slice::<Reply>(&line).unwrap(),
        Reply::News(News::Snapshot(_))
    ));
    let id = Id::try_from("0000000000000001".to_string()).unwrap();
    assert!(matches!(
        machine.ask(Request::Rename {
            session: id.clone(),
            title: "still working".into()
        }),
        Reply::Session(_)
    ));
    loop {
        line.clear();
        let size = reader.read_until(b'\n', &mut line).unwrap();
        assert_ne!(size, 0, "the snapshot ended early");
        bytes += size;
        longest = longest.max(size);
        match serde_json::from_slice::<Reply>(&line).unwrap() {
            Reply::News(News::SnapshotDone) => break,
            Reply::News(News::Session(row)) => {
                if row.info.id == id {
                    assert_eq!(row.info.title, "test session");
                }
                sessions += 1;
            }
            Reply::News(News::Project(_)) => {}
            other => panic!("unexpected reply: {other:?}"),
        }
    }
    assert_eq!(sessions, 5000);
    assert!(bytes > 16 * 1024 * 1024);
    assert!(longest <= 16 * 1024 * 1024);
    let elapsed = started.elapsed();
    let other_reader = db_reads.join().unwrap();
    eprintln!(
        "5,000 sessions, {bytes} bytes, longest line {longest} bytes, {elapsed:?}; concurrent Projects request max {other_reader:?}"
    );

    assert!(matches!(machine.ask(Request::Status), Reply::Status(_)));
    line.clear();
    assert_ne!(reader.read_until(b'\n', &mut line).unwrap(), 0);
    assert!(
        matches!(serde_json::from_slice::<Reply>(&line).unwrap(), Reply::News(News::Session(s)) if s.info.title == "still working")
    );
}

#[test]
fn the_feed_sees_waiting_cancellation_and_startup_recovery() {
    let mut machine = Machine::with_limits(json!({ "working": 1, "open": 2, "disk_percent": 0 }));
    let mut feed = watch(&machine);
    snapshot(&mut feed);
    let work = "say entered\nwait 60000";
    let first = machine.start_session(work);
    machine.wait_for_word(&first, "entered");
    let second = machine.start_session("say after");
    machine.wait_for(&second, SessionState::Waiting);
    let mut working = false;
    let mut waiting = false;
    until(&mut feed, |news| {
        working |= matches!(news, News::Status(s) if s.sessions_working == 1);
        waiting |= matches!(news, News::Session(s) if s.info.id == second && s.info.state == SessionState::Waiting);
        working && waiting
    });
    let working = machine.info(&first);
    assert_eq!(
        delete(&machine, &working, None),
        Reply::Problem(Problem::Busy)
    );

    assert_eq!(
        machine.ask(Request::Cancel {
            session: first.clone()
        }),
        Reply::Done
    );
    machine.wait_for(&first, SessionState::Ready);
    machine.wait_for(&second, SessionState::Ready);
    let cancelled = machine.info(&first);
    until(
        &mut feed,
        |news| matches!(news, News::Session(s) if s.info == cancelled),
    );

    machine.say(&second, "say this turn started\nwait 60000");
    machine.wait_for_word(&second, "this turn started");
    until(
        &mut feed,
        |news| matches!(news, News::Session(s) if s.info.id == second && s.info.state == SessionState::Working),
    );
    machine.kill();
    machine.start();
    let interrupted = machine.info(&second);
    assert_eq!(interrupted.state, SessionState::Interrupted);
    let recovered = snapshot(&mut watch(&machine));
    assert!(
        recovered
            .iter()
            .any(|news| matches!(news, News::Session(s) if s.info == interrupted))
    );
}

#[test]
fn the_feed_sees_a_run_by_hand_and_continue() {
    let jobs = Jobs::new(None, json!({}));
    let job = job("write new done\ncrash");
    let machine = &jobs.machine;
    let mut feed = watch(machine);
    snapshot(&mut feed);
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let interrupted = jobs.wait_for(&job, RunState::Interrupted);
    assert_eq!(interrupted.id, id);
    let before = jobs.info(&job);
    until(
        &mut feed,
        |news| matches!(news, News::Job(j) if *j == before),
    );
    jobs.git(&["config", "user.name", ""]);
    jobs.go_on(&id);
    let failed = jobs.wait_for(&job, RunState::Failed);
    let failing = jobs.info(&job);
    until(
        &mut feed,
        |news| matches!(news, News::Job(j) if *j == failing),
    );
    jobs.git(&["config", "user.name", "Test"]);
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    let after = jobs.info(&job);
    assert!(run.commit.is_some());
    until(
        &mut feed,
        |news| matches!(news, News::Job(j) if *j == after),
    );
    let current = snapshot(&mut watch(machine));
    assert!(
        current
            .iter()
            .any(|news| matches!(news, News::Job(j) if *j == after))
    );
}

#[test]
fn review_returns_the_diff_of_the_requested_session() {
    let jobs = Jobs::new(None, json!({}));
    let machine = &jobs.machine;
    let session = machine.start_session("write new.txt hello");
    machine.wait_for(&session, SessionState::Ready);
    let reply = machine.ask(Request::ChangedFiles { session });
    let Reply::ChangedFiles(files) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "new.txt");
    assert!(files[0].patch.as_ref().unwrap().contains("+hello"));
    assert!(matches!(
        machine.ask(Request::ChangedFiles {
            session: Id::random()
        }),
        Reply::Problem(Problem::NotFound { .. })
    ));
}
