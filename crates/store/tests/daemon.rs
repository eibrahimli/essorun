//! The database of the daemon, with real files.

use std::{
    collections::BTreeMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use essorun_core::{
    api::{
        AnswerChoice, ChangeProject, Edit, Entry, Item, Moment, NewSession, ProjectSettings,
        SessionState, ToolStep,
    },
    id::Id,
};
use essorun_store::{
    Error,
    daemon::{Change, DaemonStore, MessageEnd, Program, Recovery, Removed, Said, Started},
};

struct Place {
    folder: tempfile::TempDir,
    store: DaemonStore,
}

impl Place {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut store = DaemonStore::open(&folder.path().join("daemon.db")).unwrap();
        assert_eq!(store.add_project(&project("my-app")).unwrap(), None);
        Self { folder, store }
    }

    fn file(&self) -> PathBuf {
        self.folder.path().join("daemon.db")
    }

    /// Like a new start of the daemon.
    fn open_again(&mut self) -> Recovery {
        self.store = DaemonStore::open(&self.file()).unwrap();
        self.store.recover(Moment(9000), &reason).unwrap()
    }

    fn start(&mut self, message: &str) -> Id {
        let new = new_session(message);
        let started = self.store.start(&new, &change("title"), at(1)).unwrap();
        assert!(matches!(started, Started::New(_)));
        new.id
    }

    /// A session that is ready for its next message.
    fn ready(&mut self) -> Id {
        let id = self.start("one");
        let message = self.store.take_message(&id, at(2)).unwrap().unwrap();
        let end = MessageEnd::Done;
        self.store
            .finish(&message.receipt, end, &[], &to(SessionState::Ready), at(3))
            .unwrap();
        id
    }

    fn state(&self, id: &Id) -> SessionState {
        self.store.session(id).unwrap().unwrap().state
    }

    fn entries(&self, id: &Id) -> Vec<Entry> {
        self.store.read(id, 0, 100_000).unwrap().unwrap().1
    }
}

/// The daemon writes the real text.
fn reason(unknown: &str, waiting: &[String], _: Option<&Id>) -> String {
    format!("unknown: {unknown}, waiting: {waiting:?}")
}

fn at(number: i64) -> Moment {
    Moment(number)
}

fn to(state: SessionState) -> Change {
    Change::to(state)
}

fn change(title: &str) -> essorun_store::daemon::Planned {
    essorun_store::daemon::Planned {
        title: title.into(),
        branch: "essorun/session/x".into(),
        workspace: "/somewhere".into(),
        by_phone: false,
    }
}

fn project(name: &str) -> ProjectSettings {
    ProjectSettings {
        name: name.into(),
        folder: Path::new("/projects").join(name),
        main_branch: Some("main".into()),
        copy: vec![".env".into()],
        setup: Some("npm install".into()),
        check: None,
    }
}

fn new_session(message: &str) -> NewSession {
    NewSession {
        files: Vec::new(),
        id: Id::random(),
        project: "my-app".into(),
        agent: "codex".into(),
        message: message.into(),
        new_worktree: true,
        settings: BTreeMap::from([("model".into(), "small".into())]),
        permission: None,
    }
}

fn text(text: &str) -> Item {
    Item::Text { text: text.into() }
}

#[test]
fn only_the_user_can_read_the_files() {
    let place = Place::new();
    for name in ["daemon.db", "daemon.db-wal", "daemon.db-shm"] {
        let mode = std::fs::metadata(place.folder.path().join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{name}");
    }
}

#[test]
fn a_newer_database_is_refused_and_not_changed() {
    let place = Place::new();
    let file = place.file();
    drop(place.store);
    let db = rusqlite::Connection::open(&file).unwrap();
    db.pragma_update(None, "user_version", 999).unwrap();
    drop(db);
    let error = DaemonStore::open(&file).err().unwrap();
    assert!(matches!(error, Error::TooNew), "{error}");
}

#[test]
fn projects_are_kept_until_they_are_removed() {
    let mut place = Place::new();
    assert_eq!(
        place
            .store
            .add_project(&project("my-app"))
            .unwrap()
            .as_deref(),
        Some("my-app")
    );
    place.open_again();
    assert_eq!(place.store.projects().unwrap(), [project("my-app")]);
    assert_eq!(place.store.project("other").unwrap(), None);
    assert_eq!(
        place.store.remove_project("other").unwrap(),
        Removed::Missing
    );
    let id = place.start("one");
    assert_eq!(
        place.store.remove_project("my-app").unwrap(),
        Removed::InUse
    );
    place.store.forget(&id).unwrap();
    assert_eq!(place.store.remove_project("my-app").unwrap(), Removed::Done);
    assert!(place.store.projects().unwrap().is_empty());
}

#[test]
fn concurrent_project_changes_keep_both_edits_and_cannot_recreate_a_project() {
    let mut place = Place::new();
    let old = place.start("before");
    let race = std::sync::Barrier::new(2);
    let patch = ChangeProject {
        project: "my-app".into(),
        ..Default::default()
    };
    std::thread::scope(|scope| {
        let edits = [
            ChangeProject {
                setup: Edit::Remove,
                ..patch.clone()
            },
            ChangeProject {
                check: Edit::Set("make check".into()),
                ..patch.clone()
            },
        ];
        let writers = edits.map(|edit| {
            let mut store = DaemonStore::open(&place.file()).unwrap();
            let race = &race;
            scope.spawn(move || {
                race.wait();
                store.change_project(edit).unwrap().unwrap()
            })
        });
        for writer in writers {
            writer.join().unwrap();
        }
    });
    let expected = ProjectSettings {
        setup: None,
        check: Some("make check".into()),
        ..project("my-app")
    };
    assert_eq!(
        place.store.project("my-app").unwrap(),
        Some(expected.clone())
    );
    let new = place.start("after");
    place.open_again();
    assert_eq!(
        place.store.details(&old).unwrap().unwrap().project,
        project("my-app")
    );
    assert_eq!(
        place.store.details(&new).unwrap().unwrap().project,
        expected
    );

    place.store.forget(&old).unwrap();
    place.store.forget(&new).unwrap();
    let mut other = DaemonStore::open(&place.file()).unwrap();
    assert_eq!(other.remove_project("my-app").unwrap(), Removed::Done);
    assert_eq!(
        place
            .store
            .change_project(ChangeProject {
                copy: Edit::Remove,
                ..patch
            })
            .unwrap(),
        None
    );
    assert!(other.projects().unwrap().is_empty());
}

#[test]
fn projects_refuse_names_that_differ_only_in_case() {
    let place = Place::new();
    let race = std::sync::Barrier::new(2);
    let names = ["App", "app"];
    let results = std::thread::scope(|scope| {
        names
            .map(|name| {
                let mut store = DaemonStore::open(&place.file()).unwrap();
                let race = &race;
                scope.spawn(move || {
                    race.wait();
                    store.add_project(&project(name)).unwrap()
                })
            })
            .map(|request| request.join().unwrap())
    });
    let present = names
        .into_iter()
        .filter(|name| place.store.project(name).unwrap().is_some())
        .collect::<Vec<_>>();
    assert_eq!(present.len(), 1, "{present:?}");
    for (name, conflict) in names.into_iter().zip(results) {
        assert_eq!(
            conflict.as_deref(),
            (name != present[0]).then_some(present[0])
        );
    }
}

#[test]
fn the_same_start_twice_makes_one_session() {
    let mut place = Place::new();
    let new = new_session("fix it");
    let first = place.store.start(&new, &change("fix it"), at(1)).unwrap();
    let Started::New(first) = first else {
        panic!("{first:?}")
    };
    assert_eq!(first.state, SessionState::Preparing);
    assert_eq!(first.settings["model"], "small");
    let second = place.store.start(&new, &change("fix it"), at(2)).unwrap();
    assert_eq!(second, Started::Exists(first));
    assert_eq!(place.store.sessions(false).unwrap().len(), 1);

    let message = place.store.take_message(&new.id, at(3)).unwrap().unwrap();
    assert_eq!(message.text, "fix it");
    assert!(place.store.take_message(&new.id, at(3)).unwrap().is_none());
}

/// A late copy of an old request must not send the message again.
#[test]
fn a_deleted_session_cannot_be_started_again() {
    let mut place = Place::new();
    let new = new_session("fix it");
    place.store.start(&new, &change("x"), at(1)).unwrap();
    place.store.forget(&new.id).unwrap();
    assert_eq!(place.store.session(&new.id).unwrap(), None);
    place.open_again();
    let again = place.store.start(&new, &change("x"), at(2)).unwrap();
    assert_eq!(again, Started::Deleted);
}

#[test]
fn the_same_message_twice_is_kept_once() {
    let mut place = Place::new();
    let id = place.ready();
    let message = Id::random();
    let mut say = |id: &Id, message: &Id| {
        let next = to(SessionState::Working);
        place
            .store
            .say(id, message, "two", &[], &next, at(4))
            .unwrap()
    };
    assert_eq!(say(&id, &message), Said::New);
    assert_eq!(
        say(&id, &message),
        Said::Again,
        "also while the agent works"
    );
    assert_eq!(say(&id, &Id::random()), Said::Busy);
    assert_eq!(say(&Id::random(), &Id::random()), Said::NoSession);
    let taken = place.store.take_message(&id, at(5)).unwrap().unwrap();
    assert_eq!(taken.text, "two");
    assert!(place.store.take_message(&id, at(5)).unwrap().is_none());
    let users = place.entries(&id).into_iter();
    let users = users.filter(|entry| matches!(entry.item, Item::User { .. }));
    assert_eq!(users.count(), 2);
}

#[test]
fn an_id_of_another_session_is_refused() {
    let mut place = Place::new();
    let (one, two) = (place.ready(), place.ready());
    let next = to(SessionState::Working);
    let message = Id::random();
    place
        .store
        .say(&one, &message, "x", &[], &next, at(4))
        .unwrap();
    let said = place
        .store
        .say(&two, &message, "x", &[], &next, at(4))
        .unwrap();
    assert_eq!(said, Said::IdInUse);
}

#[test]
fn a_new_message_opens_an_archived_session() {
    let mut place = Place::new();
    let id = place.ready();
    place.store.archive(&id, true, at(4)).unwrap();
    assert!(place.store.sessions(false).unwrap().is_empty());
    assert_eq!(place.store.sessions(true).unwrap().len(), 1);
    let next = to(SessionState::Working);
    place
        .store
        .say(&id, &Id::random(), "x", &[], &next, at(5))
        .unwrap();
    assert_eq!(place.store.sessions(false).unwrap().len(), 1);
}

/// The most important rule. The program can die after every step.
#[test]
fn a_message_leaves_the_store_only_once() {
    let mut place = Place::new();
    let id = place.start("one");
    // It died before the message was sent: it is sent now.
    assert_eq!(place.open_again().resume, std::slice::from_ref(&id));
    let message = place.store.take_message(&id, at(2)).unwrap().unwrap();
    assert_eq!(place.state(&id), SessionState::Working);
    drop(message);
    // It died after that: nobody knows whether the agent got it.
    let recovery = place.open_again();
    assert!(recovery.resume.is_empty());
    assert_eq!(place.state(&id), SessionState::Interrupted);
    assert!(place.store.take_message(&id, at(3)).unwrap().is_none());
    let last = place.entries(&id).pop().unwrap();
    let Item::State { reason, .. } = last.item else {
        panic!("{last:?}")
    };
    assert_eq!(reason.unwrap(), "unknown: one, waiting: []");
    // And it stays like that.
    let before = place.entries(&id);
    place.open_again();
    assert_eq!(place.entries(&id), before);
}

#[test]
fn a_message_that_did_not_reach_the_agent_can_be_given_back() {
    let mut place = Place::new();
    let id = place.start("one");
    let message = place.store.take_message(&id, at(2)).unwrap().unwrap();
    place.store.give_back(&message.receipt).unwrap();
    let message = place.store.take_message(&id, at(2)).unwrap().unwrap();
    assert_eq!(message.text, "one");
}

#[test]
fn a_dropped_message_is_never_sent() {
    let mut place = Place::new();
    let id = place.start("one");
    let next = Change::because(SessionState::Ready, "You stopped it.");
    assert_eq!(
        place.store.drop_waiting(&id, &next, at(2), false).unwrap(),
        1
    );
    assert!(place.store.take_message(&id, at(3)).unwrap().is_none());
    assert!(place.open_again().resume.is_empty());
    assert_eq!(place.state(&id), SessionState::Ready);
}

/// Its message never reached the agent, but the user knows that it failed.
#[test]
fn a_failed_session_waits_for_the_user_and_then_sends_everything_in_order() {
    let mut place = Place::new();
    let id = place.start("one");
    let failed = to(SessionState::Failed);
    place.store.set_state(&id, &failed, &[], at(2)).unwrap();
    assert!(place.open_again().resume.is_empty());
    let next = to(SessionState::Working);
    let said = place
        .store
        .say(&id, &Id::random(), "two", &[], &next, at(3));
    assert_eq!(said.unwrap(), Said::New);
    for expected in ["one", "two"] {
        let message = place.store.take_message(&id, at(4)).unwrap().unwrap();
        assert_eq!(message.text, expected);
        let state = to(SessionState::Ready);
        place
            .store
            .finish(&message.receipt, MessageEnd::Done, &[], &state, at(5))
            .unwrap();
    }
}

/// After an interruption nothing is sent by itself, so the user has to know
/// exactly what waits.
#[test]
fn an_interruption_names_what_is_unknown_and_what_still_waits() {
    let mut place = Place::new();
    let id = place.start("one");
    let failed = to(SessionState::Failed);
    place.store.set_state(&id, &failed, &[], at(2)).unwrap();
    let next = to(SessionState::Working);
    let two = Id::random();
    place
        .store
        .say(&id, &two, "two", &[], &next, at(3))
        .unwrap();
    let _ = place.store.take_message(&id, at(4)).unwrap().unwrap();
    assert!(place.open_again().resume.is_empty());
    let last = place.entries(&id).pop().unwrap();
    let expected = r#"unknown: one, waiting: ["two"]"#;
    assert!(matches!(last.item, Item::State { reason: Some(text), .. } if text == expected));
    assert_eq!(place.store.waiting(&id).unwrap(), ["two"]);

    // The same request comes again, because its answer was lost. That is not
    // the user, so it sends nothing.
    let again = place
        .store
        .say(&id, &two, "two", &[], &next, at(5))
        .unwrap();
    assert_eq!(again, Said::Again);
    assert_eq!(place.state(&id), SessionState::Interrupted);
    // The user says so.
    place.store.archive(&id, true, at(6)).unwrap();
    assert_eq!(place.store.go_on(&id, &next, "", at(7)).unwrap(), Said::New);
    let info = place.store.session(&id).unwrap().unwrap();
    assert_eq!((info.state, info.archived), (SessionState::Working, false));
    let message = place.store.take_message(&id, at(8)).unwrap().unwrap();
    assert_eq!(message.text, "two");
    let ready = to(SessionState::Ready);
    let end = MessageEnd::Done;
    place
        .store
        .finish(&message.receipt, end, &[], &ready, at(9))
        .unwrap();
    let nothing = place.store.go_on(&id, &next, "", at(10)).unwrap();
    assert_eq!(nothing, Said::NothingWaits);
    assert_eq!(place.state(&id), SessionState::Ready, "nothing waits");
}

/// A long text is only named, so its beginning is enough.
#[test]
fn only_the_beginning_of_a_waiting_message_is_read() {
    let mut place = Place::new();
    let id = place.start(&"ä".repeat(100_000));
    let waiting = place.store.waiting(&id).unwrap();
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0].len() < 5000 && waiting[0].starts_with("ää"));
}

/// A device repeats a request with the same id. With another text it is not the
/// same request, and somebody would believe that the new text was sent.
#[test]
fn an_old_id_with_a_new_text_is_refused() {
    let mut place = Place::new();
    let id = place.ready();
    let next = to(SessionState::Working);
    let message = Id::random();
    let mut say = |text: &str| {
        place
            .store
            .say(&id, &message, text, &[], &next, at(4))
            .unwrap()
    };
    assert_eq!(say("two"), Said::New);
    assert_eq!(say("three"), Said::IdInUse);
    assert_eq!(say("two"), Said::Again);
}

#[test]
fn a_question_is_answered_once_and_closed_after_a_crash() {
    let mut place = Place::new();
    let id = place.start("one");
    let _ = place.store.take_message(&id, at(2)).unwrap().unwrap();
    let choices = vec![AnswerChoice {
        id: "yes".into(),
        name: "Allow".into(),
        allows: true,
    }];
    let step = ToolStep::default();
    let first = place.store.ask(&id, step.clone(), choices.clone(), at(3));
    let first = first.unwrap();
    assert_eq!(place.state(&id), SessionState::NeedsYou);
    let second = place.store.ask(&id, step, choices, at(3)).unwrap();
    let next = to(SessionState::Working);
    let mut answer = |next| place.store.answer(&id, first, "yes", next, at(4)).unwrap();
    assert!(answer(None));
    assert!(!answer(Some(&next)));
    assert_eq!(place.state(&id), SessionState::NeedsYou, "the second waits");
    place.open_again();
    let closed: Vec<Item> = place
        .entries(&id)
        .into_iter()
        .map(|entry| entry.item)
        .filter(|item| matches!(item, Item::Answered { .. }))
        .collect();
    let answered = |question, choice: Option<&str>| Item::Answered {
        question,
        choice: choice.map(str::to_owned),
    };
    assert_eq!(
        closed,
        [answered(first, Some("yes")), answered(second, None)]
    );
}

#[test]
fn the_last_answer_changes_the_state_at_the_same_moment() {
    let mut place = Place::new();
    let id = place.start("one");
    let _ = place.store.take_message(&id, at(2)).unwrap().unwrap();
    let question = place.store.ask(&id, ToolStep::default(), vec![], at(3));
    let question = question.unwrap();
    let next = to(SessionState::Waiting);
    let answered = place.store.answer(&id, question, "yes", Some(&next), at(4));
    assert!(answered.unwrap());
    assert_eq!(place.state(&id), SessionState::Waiting);
}

#[test]
fn entries_have_no_gaps_and_are_read_in_parts() {
    let mut place = Place::new();
    let id = place.start("one");
    for round in 0..50 {
        let items: Vec<Item> = (0..20).map(|n| text(&format!("{round}-{n}"))).collect();
        place.store.add(&id, &items, at(round)).unwrap();
    }
    let all = place.entries(&id);
    let numbers: Vec<u64> = all.iter().map(|entry| entry.number).collect();
    let expected: Vec<u64> = (1..=all.len() as u64).collect();
    assert_eq!(numbers, expected);
    let (info, part) = place.store.read(&id, 41, 3).unwrap().unwrap();
    assert_eq!(info.newest, all.len() as u64);
    assert_eq!(part, all[41..44]);
    let (_, end) = place.store.read(&id, info.newest, 3).unwrap().unwrap();
    assert!(end.is_empty());
    let (_, all_numbers) = place.store.read(&id, u64::MAX, 3).unwrap().unwrap();
    assert!(all_numbers.is_empty());
    assert_eq!(place.store.read(&Id::random(), 0, 3).unwrap(), None);
}

/// One answer to a device must stay far below the longest line.
#[test]
fn a_part_with_large_entries_is_cut_short_but_never_empty() {
    let mut place = Place::new();
    let id = place.start("one");
    let large = "x".repeat(400 * 1024);
    let items: Vec<Item> = (0..10).map(|_| text(&large)).collect();
    place.store.add(&id, &items, at(2)).unwrap();
    let (mut after, mut parts, mut seen) = (0, 0, 0);
    loop {
        let (info, part) = place.store.read(&id, after, 1000).unwrap().unwrap();
        let Some(last) = part.last() else { break };
        assert!(part.len() <= 4, "{} entries", part.len());
        (after, parts, seen) = (last.number, parts + 1, seen + part.len());
        assert!(after <= info.newest);
    }
    assert!(parts > 2);
    assert_eq!(
        seen,
        place.store.session(&id).unwrap().unwrap().newest as usize
    );
    let very_large = text(&"y".repeat(5 * 1024 * 1024));
    place.store.add(&id, &[very_large], at(3)).unwrap();
    assert_eq!(
        place.store.read(&id, after, 10).unwrap().unwrap().1.len(),
        1
    );
}

#[test]
fn reading_the_end_of_a_long_session_is_fast() {
    let mut place = Place::new();
    let id = place.start("one");
    let items: Vec<Item> = (0..1000).map(|n| text(&format!("{n:0100}"))).collect();
    for round in 0..100 {
        place.store.add(&id, &items, at(round)).unwrap();
    }
    let began = Instant::now();
    for _ in 0..100 {
        let (_, part) = place.store.read(&id, 99_000, 100).unwrap().unwrap();
        assert_eq!(part.len(), 100);
    }
    let took = began.elapsed() / 100;
    assert!(took < Duration::from_millis(20), "{took:?} for one part");
}

#[test]
fn a_second_connection_sees_what_was_saved_and_cannot_change_it() {
    let mut place = Place::new();
    let mut reader = DaemonStore::open_to_read(&place.file()).unwrap();
    let id = place.start("one");
    place.store.add(&id, &[text("hello")], at(2)).unwrap();
    let (info, entries) = reader.read(&id, 0, 10).unwrap().unwrap();
    assert_eq!(info.newest as usize, entries.len());
    assert_eq!(entries.last().unwrap().item, text("hello"));
    assert!(reader.add(&id, &[text("no")], at(3)).is_err());
}

#[test]
fn everything_about_the_workspace_and_the_conversation_is_kept() {
    let mut place = Place::new();
    let id = place.start("one");
    let details = place.store.details(&id).unwrap().unwrap();
    assert_eq!((details.start_commit, details.conversation), (None, None));
    assert_eq!(details.info.branch, "essorun/session/x");
    place.store.prepared(&id, "abc123").unwrap();
    place.store.set_conversation(&id, "talk-1").unwrap();
    place
        .store
        .choose(&id, "model", Some("large"), at(5))
        .unwrap();
    place
        .store
        .choose(&id, "effort", Some("low"), at(5))
        .unwrap();
    place.store.choose(&id, "effort", None, at(5)).unwrap();
    place.open_again();
    let details = place.store.details(&id).unwrap().unwrap();
    assert_eq!(details.start_commit.as_deref(), Some("abc123"));
    assert_eq!(details.conversation.as_deref(), Some("talk-1"));
    assert_eq!(details.info.settings["model"], "large");
    assert_eq!(details.info.settings.len(), 1);
    assert!(!details.talked);
    let _ = place.store.take_message(&id, at(6)).unwrap().unwrap();
    assert!(place.store.details(&id).unwrap().unwrap().talked);
}

#[test]
fn a_second_try_to_make_the_workspace_is_known() {
    let mut place = Place::new();
    let id = place.start("one");
    assert!(!place.store.start_preparing(&id).unwrap());
    place.open_again();
    assert!(place.store.start_preparing(&id).unwrap());
}

#[test]
fn a_delete_that_was_interrupted_goes_on() {
    let mut place = Place::new();
    let id = place.start("one");
    place.store.start_deleting(&id, false, at(4)).unwrap();
    assert!(place.store.sessions(false).unwrap().is_empty());
    assert_eq!(
        place.store.session_ids().unwrap(),
        std::slice::from_ref(&id)
    );
    let recovery = place.open_again();
    assert_eq!(recovery.delete, std::slice::from_ref(&id));
    assert!(recovery.resume.is_empty(), "it is never sent");
    assert!(place.store.take_message(&id, at(3)).unwrap().is_none());
    let next = to(SessionState::Working);
    let said = place.store.say(&id, &Id::random(), "x", &[], &next, at(3));
    assert_eq!(said.unwrap(), Said::NoSession);
    place.store.forget(&id).unwrap();
    assert!(place.open_again().delete.is_empty());
}

/// The daemon can die before it is done, and the user is not asked again.
#[test]
fn a_delete_remembers_what_the_user_said() {
    let mut place = Place::new();
    for anyway in [false, true] {
        let id = place.start("one");
        place.store.start_deleting(&id, anyway, at(4)).unwrap();
        place.open_again();
        let details = place.store.details(&id).unwrap().unwrap();
        assert_eq!(details.delete_anyway, anyway);
    }
}

/// "Delete" means that the text is gone from the disk, not only from the list.
#[test]
fn a_deleted_text_is_not_in_the_files_any_more() {
    let mut place = Place::new();
    let id = place.start("a-very-private-word");
    let long = "another-private-word ".repeat(1000);
    place.store.add(&id, &[text(&long)], at(2)).unwrap();
    let found = |place: &Place| {
        let files = std::fs::read_dir(place.folder.path()).unwrap();
        let files = files.map(|entry| entry.unwrap().path());
        let has = |file: &PathBuf| {
            // Read from a separate process to keep the store's locks.
            let output = std::process::Command::new("cat")
                .arg(file)
                .output()
                .unwrap();
            assert!(output.status.success(), "{file:?}");
            output
                .stdout
                .windows(12)
                .any(|part| part == b"private-word")
        };
        files.filter(has).collect::<Vec<_>>()
    };
    assert!(
        !found(&place).is_empty(),
        "the test looks in the right place"
    );
    place.store.forget(&id).unwrap();
    assert_eq!(found(&place), Vec::<PathBuf>::new());
}

#[test]
fn the_programs_of_an_agent_are_remembered() {
    let mut place = Place::new();
    let id = place.start("one");
    let program = |pid| Program { pid, started: 77 };
    let set = |place: &mut Place, programs: &[Program]| {
        place.store.set_programs(&id, "boot-1", programs).unwrap();
    };
    set(&mut place, &[program(1), program(2)]);
    set(&mut place, &[program(3)]);
    // Also when the session itself is gone.
    place.store.forget(&id).unwrap();
    place.open_again();
    assert_eq!(place.store.programs("boot-1").unwrap(), [program(3)]);
    // The start time counts from the start of the machine. After that, the same
    // numbers can belong to any other program.
    assert!(place.store.programs("boot-2").unwrap().is_empty());
    set(&mut place, &[]);
    assert!(place.store.programs("boot-1").unwrap().is_empty());
}

/// The size of the write-ahead file. New changes are written at its end.
fn log_size(place: &Place) -> u64 {
    let log = place.folder.path().join("daemon.db-wal");
    std::fs::metadata(log).unwrap().len()
}

/// Opens the database as it is after a power cut: of the write-ahead file, only
/// this many bytes came to the disk.
fn after_a_power_cut(place: &Place, bytes: u64) -> (tempfile::TempDir, DaemonStore) {
    let folder = tempfile::tempdir().unwrap();
    // Copy from a separate process to keep the original store's locks.
    let copied = std::process::Command::new("cp")
        .current_dir(place.folder.path())
        .args(["daemon.db", "daemon.db-wal"])
        .arg(folder.path())
        .status()
        .unwrap();
    assert!(copied.success());
    let log = std::fs::OpenOptions::new()
        .write(true)
        .open(folder.path().join("daemon.db-wal"))
        .unwrap();
    log.set_len(bytes).unwrap();
    let store = DaemonStore::open(&folder.path().join("daemon.db")).unwrap();
    (folder, store)
}

/// An entry may leave the machine only when its number can never be given to
/// another entry. A power cut takes the last entries away, and then new ones get
/// their numbers.
#[test]
fn entries_that_are_durable_survive_a_power_cut() {
    let mut place = Place::new();
    let id = place.start("one");
    let durable = |place: &Place| place.store.durable_up_to(&id).unwrap().unwrap();
    assert_eq!(durable(&place), 2, "a new session is forced to the disk");
    let on_disk = log_size(&place);
    let newest = place
        .store
        .add(&id, &[text("a"), text("b")], at(2))
        .unwrap();
    assert_eq!((newest, durable(&place)), (4, 2), "pieces of text are not");

    // Now they may leave.
    assert_eq!(place.store.make_durable(&id).unwrap(), Some(4));
    assert_eq!(durable(&place), 4);
    let forced = log_size(&place);
    assert!(forced > on_disk);
    let nothing_new = place.store.make_durable(&id).unwrap();
    assert_eq!((nothing_new, log_size(&place)), (Some(4), forced));

    for round in 0..20 {
        place.store.add(&id, &[text("c")], at(round)).unwrap();
    }
    assert_eq!(durable(&place), 4);
    // The disk has everything that was forced, and any part of the rest.
    let end = log_size(&place);
    let mut lost = 0;
    for bytes in (forced..=end).step_by(1000).chain([end]) {
        let (_folder, store) = after_a_power_cut(&place, bytes);
        let (info, entries) = store.read(&id, 0, 1000).unwrap().unwrap();
        assert!(info.newest >= 4 && store.durable_up_to(&id).unwrap() == Some(4));
        assert_eq!(entries.len() as u64, info.newest, "{bytes}");
        assert_eq!(entries[..4], place.entries(&id)[..4]);
        lost += usize::from(info.newest < 24);
    }
    assert!(lost > 0, "the test proves something");
}

/// Every change that is forced to the disk takes all earlier entries with it.
#[test]
fn a_new_state_makes_everything_before_it_durable() {
    let mut place = Place::new();
    let id = place.start("one");
    let durable = |place: &Place| place.store.durable_up_to(&id).unwrap().unwrap();
    let newest = |place: &Place| place.store.session(&id).unwrap().unwrap().newest;
    let message = place.store.take_message(&id, at(2)).unwrap().unwrap();
    place.store.add(&id, &[text("a")], at(3)).unwrap();
    assert!(durable(&place) < newest(&place));
    let choices = vec![];
    let question = place.store.ask(&id, ToolStep::default(), choices, at(4));
    assert_eq!(durable(&place), newest(&place));
    place.store.add(&id, &[text("b")], at(5)).unwrap();
    place
        .store
        .answer(&id, question.unwrap(), "yes", None, at(6))
        .unwrap();
    assert_eq!(durable(&place), newest(&place));
    let state = to(SessionState::Ready);
    let end = MessageEnd::Done;
    place.store.add(&id, &[text("c")], at(7)).unwrap();
    place
        .store
        .finish(&message.receipt, end, &[text("d")], &state, at(8))
        .unwrap();
    assert_eq!(durable(&place), newest(&place));
    // Our own end is no power cut, so nothing is lost, but nobody forced it.
    let last = place.store.add(&id, &[text("e")], at(9)).unwrap();
    place.open_again();
    assert_eq!((newest(&place), durable(&place)), (last, last - 1));
    assert_eq!(place.store.durable_up_to(&Id::random()).unwrap(), None);
    assert_eq!(place.store.make_durable(&Id::random()).unwrap(), None);
}

/// Nothing is half saved when the disk is full.
#[test]
fn a_full_disk_changes_nothing() {
    let mut place = Place::new();
    let id = place.start("one");
    let before = place.entries(&id);
    place.store.limit_size(64).unwrap();
    let large = text(&"x".repeat(1024 * 1024));
    let error = place.store.add(&id, &[large], at(2)).unwrap_err();
    assert!(error.is_full() && error.is_temporary());
    assert!(error.to_string().contains("disk is full"), "{error}");
    assert_eq!(place.entries(&id), before);
    place.store.limit_size(1 << 20).unwrap();
    place.store.add(&id, &[text("fits")], at(3)).unwrap();
    assert_eq!(place.entries(&id).len(), before.len() + 1);
}

#[test]
fn opening_a_step_two_database_keeps_old_sessions_in_worktrees() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("daemon.db");
    let id = Id::random();
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch(include_str!("../src/daemon/tables-1.sql"))
        .unwrap();
    db.execute_batch(include_str!("../src/daemon/tables-2.sql"))
        .unwrap();
    db.pragma_update(None, "user_version", 2).unwrap();
    let settings = serde_json::to_string(&project("my-app")).unwrap();
    db.execute("INSERT INTO projects VALUES ('my-app', ?)", [settings])
        .unwrap();
    db.execute(
        "INSERT INTO sessions(id, project, agent, title, state, created, changed, branch,
                              workspace, settings)
         VALUES (?, 'my-app', 'codex', 'An old session', 'ready', 1, 1, 'main', '/work', '{}')",
        [id.as_str()],
    )
    .unwrap();
    drop(db);
    let opened = DaemonStore::open(&file).unwrap();
    let info = opened.session(&id).unwrap().unwrap();
    assert!(info.new_worktree);
}
