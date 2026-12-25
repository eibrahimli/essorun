//! Projects and sessions, when nothing goes wrong.

use std::{os::unix::fs::PermissionsExt, path::PathBuf, sync::Barrier};

use essorun_core::{
    api::{Item, Problem, ProjectSettings, Reply, Request, SessionState},
    id::Id,
};

use crate::machine::{Machine, eventually, git, story};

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
    assert_eq!(status.agents.len(), 2);
    assert!(status.agents.iter().all(|agent| agent.problem.is_none()));
}
