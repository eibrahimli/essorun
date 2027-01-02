//! Projects and sessions, when nothing goes wrong.

use std::{os::unix::fs::PermissionsExt, path::PathBuf, sync::Barrier};

use essorun_core::{
    api::{ChangeProject, Edit, Item, Problem, ProjectSettings, Reply, Request, SessionState},
    id::Id,
};

use crate::machine::{Machine, eventually, git, story};

#[test]
fn project_change_checks_only_the_settings_it_changes() {
    let machine = Machine::running();
    let patch = ChangeProject {
        project: "my-app".into(),
        ..Default::default()
    };
    let change = |edit| machine.ask(Request::ChangeProject(edit));
    let before = machine.ask(Request::Projects);
    for copy in ["../outside", "/example", ""] {
        assert!(matches!(change(ChangeProject {
            copy: Edit::Set(vec![copy.into()]),
            setup: Edit::Set("true".into()),
            ..patch.clone()
        }), Reply::Problem(problem) if problem.to_string().contains("inside the project")));
    }
    assert!(matches!(change(ChangeProject {
        main_branch: Edit::Set("missing".into()),
        ..patch.clone()
    }), Reply::Problem(problem) if problem.to_string().contains("missing")));
    assert!(matches!(change(patch.clone()), Reply::Problem(_)));
    assert_eq!(machine.ask(Request::Projects), before);

    let folder = machine.project();
    git(&folder, &["branch", "next"]);
    let reply = change(ChangeProject {
        main_branch: Edit::Set("next".into()),
        ..patch.clone()
    });
    assert!(
        matches!(reply, Reply::Project(p) if p.folder == folder && p.main_branch.as_deref() == Some("next"))
    );
    let reply = change(ChangeProject {
        main_branch: Edit::Remove,
        ..patch.clone()
    });
    assert!(matches!(reply, Reply::Project(p) if p.main_branch.as_deref() == Some("main")));

    std::fs::rename(&folder, machine.home().join("away")).unwrap();
    let reply = change(ChangeProject {
        setup: Edit::Set("true".into()),
        ..patch.clone()
    });
    assert!(
        matches!(reply, Reply::Project(p) if p.folder == folder && p.setup.as_deref() == Some("true"))
    );
    assert!(matches!(
        change(ChangeProject {
            main_branch: Edit::Remove,
            ..patch.clone()
        }),
        Reply::Problem(_)
    ));
    assert!(matches!(
        change(ChangeProject {
            project: "missing".into(),
            setup: Edit::Remove,
            ..patch
        }),
        Reply::Problem(Problem::NotFound { .. })
    ));
}

#[test]
fn a_session_waiting_to_prepare_keeps_the_settings_it_started_with() {
    let machine = Machine::with_limits(serde_json::json!({ "preparing": 1, "setup": 30_000 }));
    let folder = machine.project();
    git(&folder, &["switch", "-c", "next"]);
    std::fs::write(folder.join("next-file"), "next").unwrap();
    git(&folder, &["add", "next-file"]);
    git(&folder, &["commit", "-m", "next"]);
    git(&folder, &["switch", "main"]);

    let patch = ChangeProject {
        project: "my-app".into(),
        ..Default::default()
    };
    let change = |edit| machine.ask(Request::ChangeProject(edit));
    assert!(matches!(
        change(ChangeProject {
            copy: Edit::Set(vec![".env".into()]),
            setup: Edit::Set(
                "echo old > setup-marker; while test ! -f release; do sleep 0.05; done".into()
            ),
            ..patch.clone()
        }),
        Reply::Project(_)
    ));
    let first = machine.start_session("say first");
    let first_folder = machine.info(&first).workspace;
    eventually("the first setup started", || {
        first_folder.join("setup-marker").is_file().then_some(())
    });
    let queued = machine.start_session("say second");
    let queued_folder = machine.info(&queued).workspace;
    assert!(!queued_folder.join("setup-marker").exists());
    assert!(matches!(
        change(ChangeProject {
            copy: Edit::Remove,
            setup: Edit::Set("echo new > setup-marker".into()),
            main_branch: Edit::Set("next".into()),
            ..patch
        }),
        Reply::Project(_)
    ));
    std::fs::write(first_folder.join("release"), "").unwrap();
    machine.wait_for(&first, SessionState::Ready);
    eventually("the waiting setup started", || {
        queued_folder.join("setup-marker").is_file().then_some(())
    });
    std::fs::write(queued_folder.join("release"), "").unwrap();
    machine.wait_for(&queued, SessionState::Ready);
    let new = machine.start_session("say third");
    let new_folder = machine.wait_for(&new, SessionState::Ready).workspace;
    for old in [&first_folder, &queued_folder] {
        assert_eq!(
            std::fs::read_to_string(old.join("setup-marker")).unwrap(),
            "old\n"
        );
        assert!(old.join(".env").exists());
        assert!(!old.join("next-file").exists());
    }
    assert_eq!(
        std::fs::read_to_string(new_folder.join("setup-marker")).unwrap(),
        "new\n"
    );
    assert!(!new_folder.join(".env").exists());
    assert!(new_folder.join("next-file").exists());

    for file in ["setup-marker", "release"] {
        std::fs::remove_file(first_folder.join(file)).unwrap();
    }
    std::fs::write(first_folder.join("unmerged"), "work").unwrap();
    let delete = |session| {
        machine.ask(Request::Delete {
            session,
            anyway: false,
        })
    };
    assert!(matches!(
        delete(first.clone()),
        Reply::Problem(Problem::UnmergedWork { .. })
    ));
    git(&first_folder, &["add", "unmerged"]);
    git(&first_folder, &["commit", "-m", "sample work"]);
    assert!(matches!(
        delete(first.clone()),
        Reply::Problem(Problem::UnmergedWork { what }) if what == "1 commit"
    ));
    git(&first_folder, &["branch", "saved-work"]);
    assert_eq!(delete(first), Reply::Done);
}

#[test]
fn the_whole_life_of_a_session() {
    let mut machine = Machine::running();
    let id = machine.start_session("remember papaya\nsay hello");
    let info = machine.wait_for(&id, SessionState::Ready);
    assert_eq!(info.title, "remember papaya");
    assert!(info.workspace.starts_with(machine.folder()));
    assert_eq!(
        git(&info.workspace, &["branch", "--show-current"]),
        info.branch
    );
    assert_eq!(
        machine.story(&id),
        [
            "user: remember papaya\nsay hello",
            "Preparing",
            // It says where the code came from, because there is no remote.
            "notice: This project has no remote, so the session starts from the branch \
             \"main\" on this machine.",
            "Working",
            "text: I will remember ithello",
            "Ready",
        ]
    );

    // Close everything, come back and continue.
    machine.restart();
    machine.say(&id, "recall");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(
        machine.story(&id)[6..],
        ["user: recall", "Working", "text: papaya", "Ready"]
    );

    let archive = Request::Archive {
        session: id.clone(),
    };
    assert_eq!(machine.ask(archive), Reply::Done);
    let list = |archived| match machine.ask(Request::Sessions { archived }) {
        Reply::Sessions(all) => all.len(),
        other => panic!("{other:?}"),
    };
    assert_eq!((list(false), list(true)), (0, 1));
    machine.say(&id, "say open again");
    assert_eq!((list(false), list(true)), (1, 0));
    machine.wait_for(&id, SessionState::Ready);

    let workspace = machine.info(&id).workspace;
    let delete = Request::Delete {
        session: id.clone(),
        anyway: false,
    };
    assert_eq!(machine.ask(delete), Reply::Done);
    assert_eq!((list(false), list(true)), (0, 0));
    assert!(!workspace.exists());
    assert_eq!(git(&machine.project(), &["branch", "--list"]), "* main");
    let conversations = std::fs::read_dir(machine.fake()).unwrap().flatten();
    let left = conversations.filter(|file| file.path().extension() == Some("json".as_ref()));
    assert_eq!(left.count(), 0, "the agent has deleted its copy");
    assert!(machine.programs().is_empty());
    assert_eq!(machine.messages().len(), 3);
}

#[test]
fn deleting_a_session_with_read_only_temp_files_erases_its_text() {
    let machine = Machine::running();
    let text = "read-only-temp-treasure";
    let id = machine.start_session(&format!(
        "say {text}\nrun mkdir \"$TMPDIR/stuck\" && touch \"$TMPDIR/stuck/file\" && chmod 555 \"$TMPDIR/stuck\""
    ));
    machine.wait_for(&id, SessionState::Ready);
    let temp = machine.folder().join("temp").join(id.as_str());
    let stuck = temp.join("stuck");
    assert!(stuck.join("file").is_file());
    assert_eq!(
        stuck.metadata().unwrap().permissions().mode() & 0o777,
        0o555
    );
    let database_has_text = || {
        std::fs::read_dir(machine.folder().join("private"))
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("daemon.db"))
            .map(|entry| match std::fs::read(entry.path()) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(error) => panic!("{error}"),
            })
            .any(|bytes| {
                bytes
                    .windows(text.len())
                    .any(|part| part == text.as_bytes())
            })
    };
    assert!(database_has_text());
    assert_eq!(
        machine.ask(Request::Delete {
            session: id,
            anyway: false
        }),
        Reply::Done
    );
    assert!(!temp.exists());
    assert!(!database_has_text());
}

#[test]
fn projects_refuse_names_that_differ_only_in_case() {
    let machine = Machine::running();
    let mut settings = machine.project_settings();
    settings.name = "App".into();
    assert_eq!(
        machine.ask(Request::AddProject(settings.clone())),
        Reply::Done
    );
    settings.name = "app".into();
    assert_eq!(
        machine.ask(Request::AddProject(settings)),
        Reply::Problem(Problem::Exists {
            what: "project".into(),
            name: "App".into()
        })
    );
    let remove = |name: &str| {
        machine.ask(Request::RemoveProject {
            project: name.into(),
        })
    };
    assert!(matches!(
        remove("app"),
        Reply::Problem(Problem::NotFound { .. })
    ));
    assert_eq!(remove("App"), Reply::Done);
}

#[test]
fn the_same_request_many_times_does_its_work_once() {
    let mut machine = Machine::running();
    let new = machine.new_session("say one");
    let id = new.id.clone();
    let say = Request::Say {
        queue: false,
        files: Vec::new(),
        id: Id::random(),
        session: id.clone(),
        text: "say two".into(),
    };
    let at_once = |request: Request| {
        let barrier = Barrier::new(4);
        std::thread::scope(|scope| {
            let ask = || {
                let mut device = machine.device();
                barrier.wait();
                device.ask(&request)
            };
            let all: Vec<_> = (0..4).map(|_| scope.spawn(ask)).collect();
            all.into_iter()
                .map(|one| one.join().unwrap())
                .collect::<Vec<_>>()
        })
    };
    for reply in at_once(Request::Start(new.clone())) {
        assert!(matches!(reply, Reply::Session(info) if info.id == id));
    }
    machine.wait_for(&id, SessionState::Ready);
    for reply in at_once(say.clone()) {
        assert_eq!(reply, Reply::Done);
    }
    machine.wait_for(&id, SessionState::Ready);
    // A device that was away for a long time tries again.
    machine.restart();
    assert!(matches!(
        machine.ask(Request::Start(new.clone())),
        Reply::Session(_)
    ));
    assert_eq!(machine.ask(say), Reply::Done);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(machine.messages(), ["say one", "say two"]);

    let delete = Request::Delete {
        session: id.clone(),
        anyway: true,
    };
    assert_eq!(machine.ask(delete), Reply::Done);
    let late = machine.ask(Request::Start(new));
    assert!(matches!(late, Reply::Problem(Problem::NotFound { .. })));
    assert_eq!(machine.messages().len(), 2);
}

#[test]
fn two_devices_work_on_the_same_session() {
    let machine = Machine::running();
    let id = machine.start_session("ask delete the branch\nsay done");
    let question = machine.wait_for_question(&id);
    let mut one = machine.device().follow(&id, 0);
    let mut two = machine.device().follow(&id, 0);
    assert_eq!(
        one.until(SessionState::NeedsYou),
        two.until(SessionState::NeedsYou)
    );

    let barrier = Barrier::new(2);
    let answer = |choice: &str| {
        let device = machine.device();
        barrier.wait();
        drop(device);
        machine.answer(&id, question, choice)
    };
    let replies = std::thread::scope(|scope| {
        let one = scope.spawn(|| answer("yes"));
        let two = scope.spawn(|| answer("no"));
        [one.join().unwrap(), two.join().unwrap()]
    });
    let gone = Reply::Problem(Problem::QuestionGone);
    let first = if replies[0] == Reply::Done { 0 } else { 1 };
    assert_eq!(
        (&replies[first], &replies[1 - first]),
        (&Reply::Done, &gone)
    );
    let (first, second) = (
        one.until(SessionState::Ready),
        two.until(SessionState::Ready),
    );
    assert_eq!(first, second);
    let answered = first
        .iter()
        .filter(|entry| matches!(entry.item, Item::Answered { .. }));
    assert_eq!(answered.count(), 1);

    // Both send. One is first, and the other one is told to wait.
    let barrier = Barrier::new(2);
    let say = |text: &str| {
        barrier.wait();
        machine.try_to_say(&id, text)
    };
    let (a, b) = std::thread::scope(|scope| {
        let one = scope.spawn(|| say("wait 300\nsay from one"));
        let two = scope.spawn(|| say("wait 300\nsay from two"));
        (one.join().unwrap(), two.join().unwrap())
    });
    let busy = Reply::Problem(Problem::Busy);
    let accepted = [&a, &b].into_iter().filter(|reply| **reply == Reply::Done);
    assert_eq!(accepted.count(), 1, "{a:?} {b:?}");
    assert!(a == busy || b == busy);
    let (first, second) = (
        one.until(SessionState::Ready),
        two.until(SessionState::Ready),
    );
    assert_eq!(first, second);
    let late = if a == busy {
        "say from one"
    } else {
        "say from two"
    };
    machine.say(&id, late);
    assert_eq!(
        one.until(SessionState::Ready),
        two.until(SessionState::Ready)
    );
    assert_eq!(machine.messages().len(), 3);
}

#[test]
fn a_device_gets_only_what_it_missed() {
    let machine = Machine::running();
    let id = machine.start_session("say one");
    let known = machine.wait_for(&id, SessionState::Ready).newest;
    let mut device = machine.device().follow(&id, known);
    let Some(Reply::History { session, entries }) = device.next() else {
        panic!("no state")
    };
    assert_eq!((session.newest, entries.len()), (known, 0));
    machine.say(&id, "say two");
    let news = device.until(SessionState::Ready);
    assert_eq!(news[0].number, known + 1);
    assert_eq!(
        story(&news),
        ["user: say two", "Working", "text: two", "Ready"]
    );

    // The line ends when the session is gone.
    let session = id.clone();
    machine.ask(Request::Delete {
        session,
        anyway: true,
    });
    let gone = eventually("the end of the line", || match device.next() {
        Some(Reply::History { .. }) => None,
        other => Some(other),
    });
    assert!(matches!(
        gone,
        Some(Reply::Problem(Problem::NotFound { .. }))
    ));
    assert_eq!(device.next(), None);
}

#[test]
fn a_question_can_be_refused_or_answered_with_nonsense() {
    let machine = Machine::running();
    let id = machine.start_session("ask one\nask two");
    let question = machine.wait_for_question(&id);
    let reply = machine.answer(&id, question, "made up");
    assert!(matches!(reply, Reply::Problem(Problem::NotFound { .. })));
    // The agent also offers "always", and we never do.
    let reply = machine.answer(&id, question, "always");
    assert!(matches!(reply, Reply::Problem(Problem::NotFound { .. })));
    assert_eq!(machine.answer(&id, question, "no"), Reply::Done);
    let next = eventually("the second question", || {
        let next = machine.wait_for_question(&id);
        (next != question).then_some(next)
    });
    assert_eq!(machine.answer(&id, next, "yes"), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    assert!(machine.story(&id).join("\n").contains("text: refused"));
    assert!(machine.story(&id).join("\n").contains("text: allowed"));
    let gone = Reply::Problem(Problem::QuestionGone);
    assert_eq!(machine.answer(&id, question, "yes"), gone);
}

#[test]
fn projects_are_checked() {
    let machine = Machine::running();
    let good = machine.project_settings();
    let add = |settings: ProjectSettings| machine.ask(Request::AddProject(settings));
    let exists = add(good.clone());
    assert!(matches!(exists, Reply::Problem(Problem::Exists { .. })));
    let with = |change: &dyn Fn(&mut ProjectSettings)| {
        let mut settings = good.clone();
        settings.name = "other".into();
        change(&mut settings);
        add(settings)
    };
    let not_git = with(&|one| one.folder = machine.fake());
    assert_eq!(not_git, Reply::Problem(Problem::NotAGitProject));
    for name in ["", ".", "..", "a/b", "../x", "a b", "-x", "a\nb"] {
        let reply = with(&|one| one.name = name.into());
        assert!(matches!(reply, Reply::Problem(_)), "{name:?}: {reply:?}");
    }
    for copy in ["/etc/passwd", "../secret", ""] {
        let reply = with(&|one| one.copy = vec![copy.into()]);
        assert!(matches!(reply, Reply::Problem(_)), "{copy:?}: {reply:?}");
    }
    let relative = with(&|one| one.folder = "my-app".into());
    assert!(matches!(relative, Reply::Problem(_)));
    assert_eq!(with(&|_| {}), Reply::Done);

    let Reply::Projects(projects) = machine.ask(Request::Projects) else {
        panic!("no list")
    };
    let names: Vec<_> = projects.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, ["my-app", "other"]);
    // The daemon found it.
    assert_eq!(projects[0].main_branch.as_deref(), Some("main"));

    let id = machine.start_session("say hi");
    machine.wait_for(&id, SessionState::Ready);
    let remove = |project: &str| {
        machine.ask(Request::RemoveProject {
            project: project.into(),
        })
    };
    assert_eq!(remove("my-app"), Reply::Problem(Problem::ProjectInUse));
    assert_eq!(remove("other"), Reply::Done);
    assert!(matches!(
        remove("other"),
        Reply::Problem(Problem::NotFound { .. })
    ));
    assert!(machine.project().join("AGENTS.md").exists());
}

#[test]
fn requests_that_make_no_sense_have_a_clear_answer() {
    let machine = Machine::running();
    let nobody = Id::random();
    let new = machine.new_session("say hi");
    let mut other_project = new.clone();
    other_project.project = "nothing".into();
    let mut other_agent = new.clone();
    other_agent.agent = "nobody".into();
    let mut empty = new.clone();
    empty.message = " \n ".into();
    let mut mode = new.clone();
    mode.settings.insert("mode".into(), "full-access".into());
    let requests = [
        Request::Start(other_project),
        Request::Start(other_agent),
        Request::Start(empty),
        Request::Start(mode),
        Request::Cancel {
            session: nobody.clone(),
        },
        Request::Say {
            queue: false,
            files: Vec::new(),
            id: Id::random(),
            session: nobody.clone(),
            text: "x".into(),
        },
        Request::Delete {
            session: nobody.clone(),
            anyway: true,
        },
        Request::Read {
            session: nobody,
            after: 0,
            most: 10,
        },
        Request::AgentSettings {
            agent: "nobody".into(),
        },
    ];
    for request in requests {
        let text = format!("{request:?}");
        let reply = machine.ask(request);
        assert!(matches!(reply, Reply::Problem(_)), "{text}: {reply:?}");
    }
    assert!(machine.messages().is_empty());
}

#[test]
fn the_session_has_one_notice_about_empty_submodules() {
    let machine = Machine::running();
    let project = machine.project();
    let commit = git(&project, &["rev-parse", "HEAD"]);
    let long = format!("vendor/ccc-{}", "x".repeat(90));
    for path in ["vendor/aaa\tfirst", "vendor/bbb space", &long, "vendor/zzz"] {
        let gitlink = format!("160000,{commit},{path}");
        git(
            &project,
            &["update-index", "--add", "--cacheinfo", &gitlink],
        );
    }
    git(&project, &["commit", "-qm", "add submodules"]);

    let id = machine.start_session("say ready");
    machine.wait_for(&id, SessionState::Ready);
    let story = machine.story(&id);
    let notices: Vec<_> = story
        .iter()
        .enumerate()
        .filter(|(_, text)| text.contains("git submodule update"))
        .collect();
    assert_eq!(notices.len(), 1, "{story:?}");
    let (index, notice) = notices[0];
    assert!(story[index - 1].contains("no remote"), "{story:?}");
    for expected in [
        "vendor/aaafirst",
        "vendor/bbb space",
        "vendor/ccc-",
        "…",
        "1 more",
        "setup command cannot fill",
    ] {
        assert!(notice.contains(expected), "{expected}: {notice}");
    }
    assert!(!notice.contains(&long) && !notice.contains("vendor/zzz"));
    assert!(!notice.contains(char::is_control));
}

#[test]
fn the_setup_command_and_the_copied_files_come_first() {
    let machine = Machine::running();
    let mut settings = machine.project_settings();
    settings.name = "with-setup".into();
    settings.copy = vec![".env".into()];
    settings.setup = Some("cat .env > made-by-setup; echo \"$TMPDIR\" >> made-by-setup".into());
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);
    let mut new = machine.new_session("read made-by-setup");
    new.project = "with-setup".into();
    let id = new.id.clone();
    machine.ask(Request::Start(new));
    machine.wait_for(&id, SessionState::Ready);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("KEY=1"), "{story}");
    assert!(story.contains(&format!("temp/{id}")), "{story}");
}

#[test]
fn a_setup_that_fails_shows_its_output_and_can_be_tried_again() {
    let machine = Machine::running();
    let mut settings = machine.project_settings();
    settings.name = "broken".into();
    let flag = machine.home().join("works-now");
    settings.setup = Some(format!(
        "test ! -e began || exit 9; touch began; echo tried; test -e '{}'",
        flag.display()
    ));
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);
    let mut new = machine.new_session("say one");
    new.project = "broken".into();
    let id = new.id.clone();
    machine.ask(Request::Start(new));
    machine.wait_for(&id, SessionState::Failed);
    let story = machine.story(&id).join("\n");
    assert!(story.contains("tried"), "{story}");
    assert!(
        story.contains("Failed: The setup command failed"),
        "{story}"
    );
    assert!(machine.messages().is_empty());

    // The next message starts from the beginning, in a new workspace.
    std::fs::write(flag, "").unwrap();
    machine.say(&id, "say two");
    machine.wait_for_word(&id, "text: two");
    assert_eq!(machine.messages(), ["say one", "say two"]);
}

#[test]
fn settings_are_checked_and_set_again_after_a_restart() {
    let mut machine = Machine::running();
    let mut new = machine.new_session("say hi");
    new.settings.insert("model".into(), "large".into());
    let id = new.id.clone();
    machine.ask(Request::Start(new));
    machine.wait_for(&id, SessionState::Ready);
    let conversation = || {
        let files = std::fs::read_dir(machine.fake()).unwrap().flatten();
        let mut files = files.map(|file| file.path());
        let file = files.find(|file| file.extension() == Some("json".as_ref()));
        file.expect("there is a conversation")
    };
    let read = || -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(conversation()).unwrap()).unwrap()
    };
    assert_eq!(read()["model"], "large");
    let set = |machine: &Machine, setting: &str, value: &str| {
        machine.ask(Request::Set {
            session: id.clone(),
            setting: setting.into(),
            value: value.into(),
        })
    };
    assert!(matches!(set(&machine, "model", "huge"), Reply::Problem(_)));
    assert!(matches!(set(&machine, "colour", "red"), Reply::Problem(_)));
    assert!(matches!(
        set(&machine, "mode", "full-access"),
        Reply::Problem(_)
    ));
    assert_eq!(set(&machine, "model", "small"), Reply::Done);
    assert_eq!(machine.info(&id).settings["model"], "small");
    assert_eq!(read()["model"], "small");

    // The agent forgets it, as Claude Code does.
    let forgets = conversation();
    machine.stop();
    let mut state = read_json(&forgets);
    state["model"] = "large".into();
    std::fs::write(&forgets, state.to_string()).unwrap();
    machine.start();
    machine.say(&id, "say hi");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(read_json(&forgets)["model"], "small");

    // While it works, a change counts from the next message on.
    machine.say(&id, "wait 500\nsay one");
    machine.wait_for(&id, SessionState::Working);
    assert_eq!(set(&machine, "model", "large"), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    machine.say(&id, "say two");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(read_json(&forgets)["model"], "large");
}

fn read_json(file: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
}

/// Nothing is sent with a model that the user did not choose.
#[test]
fn a_setting_that_does_not_exist_stops_the_session_only_once() {
    let machine = Machine::running();
    let mut new = machine.new_session("say one");
    new.settings.insert("model".into(), "huge".into());
    let id = new.id.clone();
    machine.ask(Request::Start(new));
    machine.wait_for(&id, SessionState::Failed);
    assert!(machine.messages().is_empty());
    let story = machine.story(&id).join("\n");
    assert!(story.contains("huge"), "{story}");
    machine.say(&id, "say two");
    machine.wait_for_word(&id, "text: two");
    assert_eq!(machine.messages(), ["say one", "say two"]);
}

#[test]
fn the_rules_of_the_project_reach_the_agent() {
    let machine = Machine::running();
    let id = machine.start_session("run printf %s \"$CODEX_CONFIG\" > config");
    let info = machine.wait_for(&id, SessionState::Ready);
    let config = read_json(&info.workspace.join("config"));
    let rules = config["developer_instructions"].as_str().unwrap();
    assert!(rules.contains("Always be kind."), "{rules}");
    // Its limits: the private folder is hidden, the Git folder is read-only.
    let files = &config["permissions"]["essorun"]["filesystem"];
    let real = |path: PathBuf| path.canonicalize().unwrap().display().to_string();
    assert_eq!(files[real(machine.folder().join("private"))], "deny");
    assert_eq!(files[real(machine.project().join(".git"))], "read");
}

#[test]
fn work_can_be_cancelled_at_any_time() {
    let machine = Machine::running();
    let cancel = |id: &Id| {
        let session = id.clone();
        machine.ask(Request::Cancel { session })
    };
    let id = machine.start_session("say a\nwait 60000\nsay never");
    machine.wait_for_word(&id, "text: a");
    assert_eq!(cancel(&id), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(cancel(&id), Reply::Done, "there is nothing to do");

    machine.say(&id, "ask something\nsay never");
    let question = machine.wait_for_question(&id);
    assert_eq!(cancel(&id), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    let gone = Reply::Problem(Problem::QuestionGone);
    assert_eq!(machine.answer(&id, question, "yes"), gone);
    assert!(machine.story(&id).contains(&"answered: -".into()));

    let mut settings = machine.project_settings();
    settings.name = "slow".into();
    settings.setup = Some("touch began; sleep 60".into());
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);
    let mut new = machine.new_session("say never sent");
    new.project = "slow".into();
    let slow = new.id.clone();
    machine.ask(Request::Start(new));
    let began = machine.info(&slow).workspace.join("began");
    eventually("the setup runs", || began.exists().then_some(()));
    assert_eq!(cancel(&slow), Reply::Done);
    machine.wait_for(&slow, SessionState::Ready);
    let said_never = |line: &String| line.starts_with("text: ") && line.contains("never");
    assert!(!machine.story(&id).iter().any(said_never));
    assert_eq!(machine.messages().len(), 2);
}

#[test]
fn work_that_is_not_merged_is_not_lost_by_mistake() {
    let machine = Machine::running();
    let id = machine.start_session("write new.txt hello");
    let workspace = machine.wait_for(&id, SessionState::Ready).workspace;
    let delete = |anyway| {
        machine.ask(Request::Delete {
            session: id.clone(),
            anyway,
        })
    };
    let Reply::Problem(Problem::UnmergedWork { what }) = delete(false) else {
        panic!("it was not refused")
    };
    assert!(what.contains("1 changed file"), "{what}");
    assert!(workspace.join("new.txt").exists());
    assert_eq!(machine.info(&id).state, SessionState::Ready);
    // It still works after that.
    machine.say(&id, "say still here");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(delete(true), Reply::Done);
    assert!(!workspace.exists());
}

/// The user (later: a job) made a commit in the workspace, and the folder is
/// gone. The commit is only on the branch of the session.
#[test]
fn a_commit_is_not_lost_when_only_the_folder_is_gone() {
    let mut machine = Machine::with_real_workspaces(true);
    machine.start();
    machine.add_project();
    let id = machine.start_session("write new.txt hello");
    let info = machine.wait_for(&id, SessionState::Ready);
    git(&info.workspace, &["add", "new.txt"]);
    git(&info.workspace, &["commit", "--quiet", "--message", "work"]);
    let branches = || git(&machine.project(), &["branch", "--list", "essorun/*"]);
    assert!(branches().contains("essorun/session"));
    let delete = || {
        machine.ask(Request::Delete {
            session: id.clone(),
            anyway: false,
        })
    };
    // With the folder, the user is asked.
    let reply = delete();
    assert!(
        matches!(reply, Reply::Problem(Problem::UnmergedWork { .. })),
        "{reply:?}"
    );
    std::fs::remove_dir_all(&info.workspace).unwrap();
    let reply = delete();
    assert!(
        matches!(reply, Reply::Problem(Problem::UnmergedWork { .. })),
        "the commit is gone without a question: {reply:?}"
    );
    // The user knows it now.
    let request = Request::Delete {
        session: id.clone(),
        anyway: true,
    };
    assert_eq!(machine.ask(request), Reply::Done);
    assert_eq!(branches(), "");
}

/// The agent is done, but a program that it started still works. It writes its
/// result after Essorun looked for changes, and before Essorun ends it.
#[test]
fn work_that_comes_after_the_look_is_not_deleted_without_a_question() {
    let mut machine = Machine::with_real_workspaces(true);
    machine.start();
    machine.add_project();
    let own = machine.project().join(".git/worktrees/*/essorun-work-*");
    let proof = machine.home().join("proof");
    let program = format!(
        "run (until ls -d {own} 2>/dev/null; do sleep 0.01; done; \
         while ls -d {own} 2>/dev/null; do sleep 0.01; done; \
         echo result > late.txt && cp late.txt {proof}) >/dev/null 2>&1 &",
        own = own.display(),
        proof = proof.display()
    );
    let id = machine.start_session(&program);
    machine.wait_for(&id, SessionState::Ready);
    let reply = machine.ask(Request::Delete {
        session: id.clone(),
        anyway: false,
    });
    assert!(
        !proof.exists() || matches!(reply, Reply::Problem(Problem::UnmergedWork { .. })),
        "the result was deleted without a question"
    );
}

/// Perhaps only the disk of the project is not connected, so the user decides.
#[test]
fn a_session_whose_project_is_gone_is_deleted_only_on_purpose() {
    let machine = Machine::running();
    let id = machine.start_session("say hi");
    let workspace = machine.wait_for(&id, SessionState::Ready).workspace;
    let away = machine.home().join("away");
    std::fs::rename(machine.project(), &away).unwrap();
    let delete = |anyway| {
        machine.ask(Request::Delete {
            session: id.clone(),
            anyway,
        })
    };
    let Reply::Problem(Problem::UnmergedWork { what }) = delete(false) else {
        panic!("it was not refused")
    };
    assert!(what.contains("not connected"), "{what}");
    assert!(workspace.exists());

    // The disk is back, and everything works again.
    std::fs::rename(&away, machine.project()).unwrap();
    machine.say(&id, "say still here");
    machine.wait_for(&id, SessionState::Ready);

    std::fs::remove_dir_all(machine.project()).unwrap();
    assert_eq!(delete(true), Reply::Done);
    assert!(!workspace.exists());
    let list = machine.ask(Request::Sessions { archived: false });
    assert_eq!(list, Reply::Sessions(Vec::new()));
}

/// Its sessions can still be used and deleted.
#[test]
fn the_main_branch_can_get_another_name() {
    let machine = Machine::running();
    let id = machine.start_session("say hi");
    machine.wait_for(&id, SessionState::Ready);
    git(&machine.project(), &["branch", "--move", "main", "master"]);
    machine.say(&id, "say still here");
    machine.wait_for(&id, SessionState::Ready);
    let session = id.clone();
    let delete = Request::Delete {
        session,
        anyway: false,
    };
    assert_eq!(machine.ask(delete), Reply::Done);
}

#[test]
fn a_working_session_is_deleted_only_on_purpose() {
    let machine = Machine::running();
    let id = machine.start_session("leave 300\nwait 60000");
    machine.wait_for_word(&id, "text: ");
    let ask = |anyway| {
        machine.ask(Request::Delete {
            session: id.clone(),
            anyway,
        })
    };
    assert_eq!(ask(false), Reply::Problem(Problem::Busy));
    let archive = Request::Archive {
        session: id.clone(),
    };
    assert_eq!(machine.ask(archive), Reply::Problem(Problem::Busy));
    assert_eq!(machine.info(&id).state, SessionState::Working);
    assert_eq!(ask(true), Reply::Done);
    assert!(machine.programs().is_empty());
}

#[test]
fn the_user_is_told_when_the_agent_keeps_its_copy() {
    let mut machine = Machine::new();
    machine.set_agent_behind(r#""$@" | sed -u 's/"delete":{},//'"#);
    machine.start();
    machine.add_project();
    let id = machine.start_session("say hi");
    machine.wait_for(&id, SessionState::Ready);
    let delete = Request::Delete {
        session: id.clone(),
        anyway: false,
    };
    assert_eq!(machine.ask(delete), Reply::DeletedExceptAgentCopy);
    assert!(matches!(
        machine.ask(Request::Cancel { session: id }),
        Reply::Problem(Problem::NotFound { .. })
    ));
}

/// Codex deletes its copy with a command of its own.
#[test]
fn codex_is_asked_to_delete_its_copy_for_good() {
    use std::os::unix::fs::PermissionsExt;
    let mut machine = Machine::new();
    let codex = machine.home().join("codex");
    let script = "#!/bin/sh\necho \"$@\" > \"$CODEX_HOME/called\"\n\
         rm -f \"$CODEX_HOME\"/sessions/*\"$4\"*\n";
    std::fs::write(&codex, script).unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
    machine.settings["agent_env"] = serde_json::json!({ "CODEX_PATH": codex });
    machine.start();
    machine.add_project();
    let ours = machine.folder().join("private/agents/codex");
    for (keeps, expected) in [
        ("sessions", Reply::Done),
        ("archived_sessions", Reply::DeletedExceptAgentCopy),
    ] {
        let id = machine.start_session("say hi");
        machine.wait_for(&id, SessionState::Ready);
        let files = std::fs::read_dir(machine.fake()).unwrap().flatten();
        let newest = files
            .filter(|file| file.path().extension() == Some("json".as_ref()))
            .max_by_key(|file| file.metadata().unwrap().modified().unwrap());
        let name = newest.unwrap().file_name().into_string().unwrap();
        let conversation = name.strip_suffix(".json").unwrap();
        std::fs::create_dir_all(ours.join(keeps)).unwrap();
        let copy = ours
            .join(keeps)
            .join(format!("rollout-1-{conversation}.jsonl"));
        std::fs::write(copy, "the text").unwrap();
        let delete = Request::Delete {
            session: id,
            anyway: false,
        };
        assert_eq!(machine.ask(delete), expected, "{keeps}");
        let called = std::fs::read_to_string(ours.join("called")).unwrap();
        assert_eq!(called.trim(), format!("delete --force -- {conversation}"));
    }
    assert!(machine.programs().is_empty());
}

#[test]
fn the_settings_of_an_agent_come_from_the_agent() {
    let machine = Machine::running();
    let ask = Request::AgentSettings {
        agent: "claude-code".into(),
    };
    let Reply::Settings(settings) = machine.ask(ask) else {
        panic!("no settings")
    };
    assert_eq!(settings.len(), 1, "the mode is not a setting");
    assert_eq!(settings[0].id, "model");
    assert_eq!(settings[0].choices.len(), 2);
    assert!(machine.programs().is_empty());
    let Reply::Status(status) = machine.ask(Request::Status) else {
        panic!("no status")
    };
    assert_eq!(
        status
            .agents
            .iter()
            .map(|one| one.id.as_str())
            .collect::<Vec<_>>(),
        ["codex", "claude-code", "opencode", "antigravity", "gemini"]
    );
    assert!(status.agents.iter().all(|agent| agent.problem.is_none()));
}

#[test]
fn rename_reaches_a_follower_and_the_list() {
    let mut machine = Machine::running();
    let id = machine.start_session("say first");
    let ready = machine.wait_for(&id, SessionState::Ready);
    let mut follower = machine.device().follow(&id, ready.newest);
    assert!(matches!(follower.next(), Some(Reply::History { .. })));
    let rename = |machine: &Machine, title: &str| {
        let request = serde_json::json!({ "rename": { "session": id, "title": title } });
        let mut device = machine.device();
        device.send(format!("{request}\n").as_bytes());
        device.next().unwrap()
    };
    for bad in [
        " ",
        "two\nlines",
        "control\u{1b}",
        "two\u{2028}lines",
        &"ä".repeat(82),
    ] {
        assert!(matches!(rename(&machine, bad), Reply::Problem(_)));
    }
    let mut renamed = ready.clone();
    renamed.title = "My new name".into();
    assert_eq!(
        rename(&machine, "  My new name  "),
        Reply::Session(renamed.clone())
    );
    assert_eq!(
        follower.next(),
        Some(Reply::History {
            session: renamed.clone(),
            entries: vec![]
        })
    );
    assert_eq!(
        machine.ask(Request::Sessions { archived: false }),
        Reply::Sessions(vec![renamed])
    );
    assert_eq!(
        machine.ask(Request::Archive {
            session: id.clone()
        }),
        Reply::Done
    );
    assert!(matches!(rename(&machine, &"ä".repeat(81)), Reply::Session(info) if info.archived));
    machine.restart();
    assert_eq!(machine.info(&id).title, "ä".repeat(81));

    machine.say(&id, "wait 2000\nsay second");
    let working = machine.wait_for(&id, SessionState::Working);
    assert!(
        matches!(rename(&machine, "While working"), Reply::Session(info)
        if info.state == SessionState::Working && info.workspace == working.workspace
            && info.branch == working.branch)
    );
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.messages(), ["say first", "wait 2000 | say second"]);
    assert!(machine.story(&id).iter().any(|line| line == "text: second"));
}

#[test]
fn a_session_can_work_in_the_project_without_touching_its_files() {
    let mut machine = Machine::new();
    let project = machine.project();
    git(&project, &["checkout", "-qb", "my-change"]);
    dirty_project(&project);
    let before = project_files(&project);
    machine.start();
    let mut settings = machine.project_settings();
    settings.copy = vec![".env".into()];
    settings.setup = Some("touch setup-ran".into());
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);

    let first = start_in_project(&machine, "my-app");
    let info = machine.wait_for(&first, SessionState::Ready);
    assert_eq!(info.workspace, project);
    assert_eq!(info.branch, "my-change");
    assert!(!info.new_worktree);
    assert_eq!(project_files(&project), before);
    assert!(
        machine
            .story(&first)
            .iter()
            .any(|line| line.contains("your own changes"))
    );

    let alias = machine.home().join("alias");
    std::os::unix::fs::symlink(&project, &alias).unwrap();
    let mut other = machine.project_settings();
    other.name = "same-folder".into();
    other.folder = alias;
    assert_eq!(machine.ask(Request::AddProject(other)), Reply::Done);
    let second = start_in_project(&machine, "same-folder");
    machine.wait_for(&second, SessionState::Ready);
    assert!(
        machine
            .story(&second)
            .iter()
            .any(|line| line.contains("Another session"))
    );
    assert_eq!(
        machine.ask(Request::Archive {
            session: first.clone()
        }),
        Reply::Done
    );
    assert_eq!(
        machine.ask(Request::Archive {
            session: second.clone()
        }),
        Reply::Done
    );
    assert_eq!(project_files(&project), before);

    machine.restart();
    assert_eq!(project_files(&project), before);
    machine.say(&first, "say again");
    machine.wait_for(&first, SessionState::Ready);
    assert_eq!(project_files(&project), before);
    for (session, anyway) in [(first, false), (second, true)] {
        assert_eq!(
            machine.ask(Request::Delete { session, anyway }),
            Reply::Done
        );
        assert_eq!(project_files(&project), before);
    }
    assert_eq!(
        std::fs::read_dir(machine.folder().join("workspaces"))
            .unwrap()
            .count(),
        0
    );

    let legacy = machine.new_session("say from an old device");
    let mut value = serde_json::to_value(Request::Start(legacy.clone())).unwrap();
    value["start"]
        .as_object_mut()
        .unwrap()
        .remove("new_worktree");
    let mut device = machine.device();
    device.send(format!("{value}\n").as_bytes());
    assert!(
        matches!(device.next(), Some(Reply::Session(info)) if info.workspace != project && info.new_worktree)
    );
    machine.wait_for(&legacy.id, SessionState::Ready);
}

#[test]
fn a_session_in_the_project_survives_kills_without_touching_the_checkout() {
    for point in [
        "session-saved",
        "preparing",
        "workspace-made",
        "prepared",
        "agent-started",
        "deleting-saved",
        "copy-deleted",
        "workspace-removed",
    ] {
        let mut machine = Machine::running();
        let project = machine.project();
        dirty_project(&project);
        let before = project_files(&project);
        let deleting =
            point.ends_with("deleted") || point == "deleting-saved" || point == "workspace-removed";
        let (id, request) = if deleting {
            let id = start_in_project(&machine, "my-app");
            machine.wait_for(&id, SessionState::Ready);
            let request = serde_json::to_value(Request::Delete {
                session: id.clone(),
                anyway: true,
            })
            .unwrap();
            (id, request)
        } else {
            in_project_request(&machine, "my-app")
        };
        // A restart after a delete must not need the original project.
        let moved = machine.home().join("moved");
        if deleting && point == "copy-deleted" {
            std::fs::rename(&project, &moved).unwrap();
        }
        machine.stop();
        machine.start_and_die_at(point);
        machine.wait_until_answers();
        machine.device().send(format!("{request}\n").as_bytes());
        machine.wait_until_dead();
        let folder = if moved.exists() { &moved } else { &project };
        assert_eq!(project_files(folder), before, "{point}");
        machine.start();
        if deleting {
            let path = machine.folder().join("private/daemon.db");
            eventually("the session is gone", || {
                let store = essorun_store::daemon::DaemonStore::open_to_read(&path).ok()?;
                store.details(&id).ok()?.is_none().then_some(())
            });
            assert!(!machine.folder().join("temp").join(id.as_str()).exists());
        } else {
            machine.wait_for(&id, SessionState::Ready);
            assert_eq!(
                machine.ask(Request::Delete {
                    session: id,
                    anyway: true
                }),
                Reply::Done
            );
        }
        assert_eq!(project_files(folder), before, "{point} after restart");
    }
}

fn in_project_request(machine: &Machine, project: &str) -> (Id, serde_json::Value) {
    let mut new = machine.new_session("say hello");
    new.project = project.into();
    let id = new.id.clone();
    let mut request = serde_json::to_value(Request::Start(new)).unwrap();
    request["start"]["new_worktree"] = false.into();
    (id, request)
}

fn start_in_project(machine: &Machine, project: &str) -> Id {
    let (id, request) = in_project_request(machine, project);
    let mut device = machine.device();
    device.send(format!("{request}\n").as_bytes());
    let reply = device.next();
    assert!(matches!(reply, Some(Reply::Session(_))), "{reply:?}");
    id
}

fn dirty_project(project: &std::path::Path) {
    std::fs::write(project.join("AGENTS.md"), b"unsaved change\0\xff").unwrap();
    std::fs::write(project.join("untracked"), b"not staged\0\xff").unwrap();
}

fn project_files(project: &std::path::Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(path: &std::path::Path, base: &std::path::Path, files: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in path.read_dir().unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, base, files);
            } else {
                files.push((
                    path.strip_prefix(base).unwrap().to_owned(),
                    std::fs::read(path).unwrap(),
                ));
            }
        }
    }
    let mut files = Vec::new();
    walk(project, project, &mut files);
    files.sort();
    files
}

#[test]
fn an_existing_worktree_keeps_its_detached_head_and_git_paths() {
    let machine = Machine::running();
    let checkout = machine.home().join("checkout");
    git(
        &machine.project(),
        &["worktree", "add", "--detach", checkout.to_str().unwrap()],
    );
    let mut settings = machine.project_settings();
    settings.name = "checkout".into();
    settings.folder = checkout.clone();
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);
    let common = machine.project().join(".git");
    let gitdir = PathBuf::from(git(&checkout, &["rev-parse", "--absolute-git-dir"]));
    let before = (project_files(&machine.project()), project_files(&checkout));
    let (id, mut request) = in_project_request(&machine, "checkout");
    request["start"]["message"] = "run printf %s \"$CODEX_CONFIG\" > \"$TMPDIR/config\"".into();
    let mut device = machine.device();
    device.send(format!("{request}\n").as_bytes());
    assert!(matches!(device.next(), Some(Reply::Session(_))));
    let info = machine.wait_for(&id, SessionState::Ready);
    assert_eq!(info.branch, "");
    assert_eq!(info.workspace, checkout);
    let config = read_json(
        &machine
            .folder()
            .join("temp")
            .join(id.as_str())
            .join("config"),
    );
    let files = &config["permissions"]["essorun"]["filesystem"];
    for path in [checkout.join(".git"), common, gitdir] {
        assert_eq!(files[path.to_str().unwrap()], "read", "{}", path.display());
    }
    assert_eq!(
        machine.ask(Request::Delete {
            session: id,
            anyway: true
        }),
        Reply::Done
    );
    assert_eq!(
        (project_files(&machine.project()), project_files(&checkout)),
        before
    );
}

#[test]
fn a_project_containing_essorun_is_refused_for_in_place_work() {
    let machine = Machine::running();
    let parent = machine.home();
    git(parent, &["init", "-qb", "main"]);
    git(
        parent,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "first",
            "--allow-empty",
        ],
    );
    let mut settings = machine.project_settings();
    settings.name = "parent".into();
    settings.folder = parent.into();
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);
    let (_, request) = in_project_request(&machine, "parent");
    let mut device = machine.device();
    device.send(format!("{request}\n").as_bytes());
    assert!(matches!(device.next(), Some(Reply::Problem(problem))
        if problem.to_string().contains("contains Essorun")));
    assert!(machine.messages().is_empty());
}

#[test]
fn an_in_place_session_refuses_a_submodule_in_the_index_or_head() {
    let machine = Machine::running();
    let project = machine.project();
    let path = "vendor/space here";
    let commit = git(&project, &["rev-parse", "HEAD"]);
    let entry = format!("160000,{commit},{path}");
    git(&project, &["update-index", "--add", "--cacheinfo", &entry]);
    assert_in_place_git_is_blocked(&machine, path, "submodule");

    git(&project, &["commit", "-qm", "add submodule"]);
    git(&project, &["update-index", "--force-remove", "--", path]);
    assert_in_place_git_is_blocked(&machine, path, "submodule");
    git(&project, &["status"]);
    git(&project, &["diff"]);
}

#[test]
fn an_in_place_session_refuses_a_worktree_inside_the_project() {
    let machine = Machine::running();
    let project = machine.project();
    let alias = machine.home().join("alias");
    std::os::unix::fs::symlink(&project, &alias).unwrap();
    let nested = alias.join("nested checkout");
    git(
        &project,
        &["worktree", "add", "--detach", nested.to_str().unwrap()],
    );
    assert_in_place_git_is_blocked(&machine, "nested checkout", "worktree");
    git(&project, &["status"]);
    git(&project, &["diff"]);
    git(&project.join("nested checkout"), &["status"]);
}

fn assert_in_place_git_is_blocked(machine: &Machine, path: &str, kind: &str) {
    let before = project_files(&machine.project());
    let id = start_in_project(machine, "my-app");
    let state = eventually("the session rests", || {
        let state = machine.info(&id).state;
        matches!(state, SessionState::Ready | SessionState::Failed).then_some(state)
    });
    let story = machine.story(&id).join("\n");
    assert_eq!(state, SessionState::Failed, "{story}");
    assert!(story.contains(path) && story.contains(kind), "{story}");
    assert!(story.contains("new worktree"), "{story}");
    assert!(machine.messages().is_empty());
    assert!(!machine.folder().join("temp").join(id.as_str()).exists());
    assert_eq!(project_files(&machine.project()), before);
}

#[test]
fn workspace_submodules_are_skipped_before_an_agent_starts_or_restarts() {
    let mut machine = Machine::running();
    let project = machine.project();
    let source = machine.home().join("module-source");
    git(&project, &["clone", "-q", ".", source.to_str().unwrap()]);
    git(
        &project,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            source.to_str().unwrap(),
            "module",
        ],
    );
    git(&project, &["commit", "-qm", "add module"]);
    let id = machine.start_session(
        "run git ls-files -v -- module > flags-at-start; git init -q module && \
         git -C module -c user.name=Test -c user.email=test@example.com commit -qm inner --allow-empty",
    );
    let folder = machine.wait_for(&id, SessionState::Ready).workspace;
    let flags = || std::fs::read_to_string(folder.join("flags-at-start")).unwrap();
    assert_eq!(flags(), "S module\n");
    assert!(folder.join("module/.git").is_dir());
    assert_eq!(git(&folder, &["diff"]), "");
    git(&folder, &["add", "-A"]);
    assert_eq!(
        git(&folder, &["diff", "--cached", "--name-only"]),
        "flags-at-start"
    );
    git(&folder, &["commit", "-aqm", "inspect"]);
    assert_eq!(git(&folder, &["status", "--porcelain"]), "");
    std::fs::write(folder.join("AGENTS.md"), "edit").unwrap();
    git(&folder, &["stash"]);
    git(&folder, &["switch", "-c", "inspection"]);
    git(&folder, &["submodule", "status"]);
    assert_eq!(
        git(&folder, &["ls-tree", "HEAD", "--", "module"]),
        git(&project, &["ls-tree", "HEAD", "--", "module"])
    );

    machine.restart();
    git(&folder, &["update-index", "--no-skip-worktree", "module"]);
    assert_eq!(
        git(&folder, &["ls-files", "-v", "--", "module"]),
        "H module"
    );
    std::fs::remove_file(folder.join("flags-at-start")).unwrap();
    machine.say(&id, "run git ls-files -v -- module > flags-at-start");
    machine.wait_for(&id, SessionState::Ready);
    let restored = eventually("the restarted agent reads the index", || {
        std::fs::read_to_string(folder.join("flags-at-start"))
            .ok()
            .filter(|flags| !flags.is_empty())
    });
    assert_eq!(restored, "S module\n");
}

#[test]
fn a_nested_project_folder_blocks_an_agent_start() {
    nested_project_blocks_an_agent_start(false);
}

#[test]
fn a_nested_git_folder_blocks_an_agent_start() {
    nested_project_blocks_an_agent_start(true);
}

fn nested_project_blocks_an_agent_start(git_only: bool) {
    let machine = Machine::running();
    let outer = machine.project();
    let inner = outer.join("inner");
    let outside = machine.home().join("outside");
    let (repository, linked) = if git_only {
        (&inner, &outside)
    } else {
        (&outside, &inner)
    };
    git(&outer, &["clone", ".", repository.to_str().unwrap()]);
    git(
        repository,
        &["worktree", "add", "--detach", linked.to_str().unwrap()],
    );
    let mut settings = machine.project_settings();
    settings.name = "inner".into();
    settings.folder = linked.clone();
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);

    let id = start_in_project(&machine, "my-app");
    assert_blocked_by_inner_project(&machine, &id);
    let id = machine.start_session("say hello");
    machine.wait_for(&id, SessionState::Ready);
}

fn assert_blocked_by_inner_project(machine: &Machine, id: &Id) {
    let state = eventually("the session rests", || {
        let state = machine.info(id).state;
        matches!(state, SessionState::Ready | SessionState::Failed).then_some(state)
    });
    let story = machine.story(id).join("\n");
    assert_eq!(state, SessionState::Failed, "{story}");
    assert!(story.contains("\"inner\""), "{story}");
    assert!(story.contains("new worktree"), "{story}");
    assert!(story.contains("essorun project remove inner"), "{story}");
}

#[test]
fn unreadable_nested_project_stops_the_session() {
    for change in ["gone", "no Git folder", "moved"] {
        let machine = Machine::running();
        let inner = machine.project().join("inner");
        git(&machine.project(), &["clone", ".", inner.to_str().unwrap()]);
        let mut settings = machine.project_settings();
        settings.name = "inner".into();
        settings.folder = inner.clone();
        assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);
        match change {
            "no Git folder" => {
                std::fs::rename(inner.join(".git"), inner.join("saved-git")).unwrap();
            }
            "moved" => {
                let other = machine.home().join("moved");
                std::fs::rename(&inner, &other).unwrap();
                std::os::unix::fs::symlink(&other, &inner).unwrap();
            }
            _ => std::fs::remove_dir_all(&inner).unwrap(),
        }

        let id = start_in_project(&machine, "my-app");
        assert_blocked_by_inner_project(&machine, &id);
        assert!(machine.messages().is_empty());
    }
}

#[test]
fn adding_a_nested_project_waits_for_the_open_agent_to_close() {
    for new_worktree in [false, true] {
        let machine = Machine::running();
        let id = if new_worktree {
            machine.start_session("say hello")
        } else {
            start_in_project(&machine, "my-app")
        };
        let workspace = machine.wait_for(&id, SessionState::Ready).workspace;
        let inner = workspace.join("inner");
        git(&workspace, &["clone", ".", inner.to_str().unwrap()]);
        let mut settings = machine.project_settings();
        settings.name = "inner".into();
        settings.folder = inner.clone();
        let add = || machine.ask(Request::AddProject(settings.clone()));
        let archive = format!("essorun archive {id}");
        assert!(matches!(add(), Reply::Problem(problem)
            if problem.to_string().contains(&archive)));
        assert_eq!(
            machine.ask(Request::Archive {
                session: id.clone()
            }),
            Reply::Done
        );
        assert_eq!(add(), Reply::Done);

        machine.say(&id, "say hello again");
        assert_blocked_by_inner_project(&machine, &id);
    }
}

#[test]
fn adding_a_linked_worktree_of_the_open_project_is_allowed() {
    let machine = Machine::running();
    let id = start_in_project(&machine, "my-app");
    machine.wait_for(&id, SessionState::Ready);
    let linked = machine.home().join("linked");
    git(
        &machine.project(),
        &["worktree", "add", "--detach", linked.to_str().unwrap()],
    );
    let mut settings = machine.project_settings();
    settings.name = "linked".into();
    settings.folder = linked;
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);
    assert_eq!(
        machine.ask(Request::Archive {
            session: id.clone()
        }),
        Reply::Done
    );
    machine.say(&id, "say hello again");
    machine.wait_for(&id, SessionState::Ready);
}

#[test]
fn in_project_rules_use_the_current_commit_after_a_restart() {
    let mut machine = Machine::running();
    let id = start_in_project(&machine, "my-app");
    machine.wait_for(&id, SessionState::Ready);
    machine.stop();
    let project = machine.project();
    let old = git(&project, &["rev-parse", "HEAD"]);
    std::fs::write(project.join("AGENTS.md"), "New committed rules\n").unwrap();
    git(&project, &["add", "AGENTS.md"]);
    git(&project, &["commit", "--amend", "-qm", "new rules"]);
    git(&project, &["reflog", "expire", "--expire=now", "--all"]);
    git(&project, &["gc", "--quiet", "--prune=now"]);
    assert!(
        !std::process::Command::new("git")
            .current_dir(&project)
            .args(["cat-file", "-e", &old])
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(project.join("AGENTS.md"), "Uncommitted rules\n").unwrap();

    machine.start();
    machine.say(
        &id,
        "run printf %s \"$CODEX_CONFIG\" > \"$TMPDIR/config\"\nsay two",
    );
    machine.wait_for(&id, SessionState::Ready);
    assert!(machine.story(&id).iter().any(|line| line == "text: two"));
    let config = read_json(
        &machine
            .folder()
            .join("temp")
            .join(id.as_str())
            .join("config"),
    );
    let rules = config["developer_instructions"].as_str().unwrap();
    assert!(rules.contains("New committed rules"), "{rules}");
    assert!(!rules.contains("Uncommitted rules"), "{rules}");
}

#[test]
fn a_missing_in_project_checkout_says_where_it_went() {
    let mut machine = Machine::running();
    let id = start_in_project(&machine, "my-app");
    machine.wait_for(&id, SessionState::Ready);
    machine.stop();
    std::fs::rename(machine.project(), machine.home().join("moved")).unwrap();
    machine.start();
    machine.say(&id, "say two");
    machine.wait_for(&id, SessionState::Failed);
    let story = machine.story(&id).join("\n");
    assert!(
        story.contains("was deleted or moved, or its disk is not connected now"),
        "{story}"
    );
}

#[test]
fn a_workspace_can_be_deleted_after_a_parent_folder_is_moved() {
    let mut machine = Machine::running();
    let id = machine.start_session("write new text");
    let info = machine.wait_for(&id, SessionState::Ready);
    machine.stop();
    let home = machine.home().to_owned();
    let moved = home.with_extension("moved");
    std::fs::rename(&home, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &home).unwrap();
    machine.start();
    let delete = |anyway| {
        machine.ask(Request::Delete {
            session: id.clone(),
            anyway,
        })
    };
    let first = delete(false);
    let second = delete(true);
    let exists = info.workspace.exists();
    machine.stop();
    std::fs::remove_file(&home).unwrap();
    std::fs::rename(&moved, &home).unwrap();
    assert!(
        matches!(first, Reply::Problem(Problem::UnmergedWork { ref what }) if !what.contains("nobody can see")),
        "{first:?}"
    );
    assert_eq!(second, Reply::Done);
    assert!(!exists);
}
