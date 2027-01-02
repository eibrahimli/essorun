//! What an agent may do is saved with each session and job, and who chose it.

use essorun_core::{
    api::{Item, JobResult, JobSettings, Moment, NewSession, ProjectSettings},
    id::Id,
    permission::Permission,
};
use essorun_store::daemon::{Added, Changed, DaemonStore, Planned, Started};

fn open(folder: &tempfile::TempDir) -> DaemonStore {
    DaemonStore::open(&folder.path().join("daemon.db")).unwrap()
}

fn with_project() -> (tempfile::TempDir, DaemonStore) {
    let folder = tempfile::tempdir().unwrap();
    let mut store = open(&folder);
    let project = ProjectSettings {
        name: "my-app".into(),
        folder: "/projects/my-app".into(),
        main_branch: Some("main".into()),
        copy: Vec::new(),
        setup: None,
        check: None,
    };
    store.add_project(&project).unwrap();
    (folder, store)
}

fn planned(by_phone: bool) -> Planned {
    Planned {
        title: "one".into(),
        branch: "essorun/session/x".into(),
        workspace: "/workspaces/x".into(),
        by_phone,
    }
}

fn new_session(permission: Option<Permission>) -> NewSession {
    NewSession {
        id: Id::random(),
        project: "my-app".into(),
        agent: "claude-code".into(),
        message: "one".into(),
        files: Vec::new(),
        new_worktree: true,
        settings: Default::default(),
        permission,
    }
}

fn job(permission: Option<Permission>) -> JobSettings {
    JobSettings {
        id: Id::random(),
        name: "nightly".into(),
        project: "my-app".into(),
        agent: "claude-code".into(),
        message: "work".into(),
        settings: Default::default(),
        schedule: serde_json::from_str(r#"{"repeat":{"daily":{"time":"07:15"}},"zone":"UTC"}"#)
            .unwrap(),
        result: JobResult::Commit,
        check: false,
        permission,
    }
}

fn saved(store: &DaemonStore, session: &Id) -> (Permission, bool) {
    let details = store.details(session).unwrap().unwrap();
    (
        details.info.permission.unwrap(),
        details.permission_by_phone,
    )
}

#[test]
fn a_session_keeps_its_mode_and_every_change_of_it() {
    let (folder, mut store) = with_project();
    for (chosen, expected) in [
        (None, Permission::AcceptEdits),
        (Some(Permission::Ask), Permission::Ask),
        (Some(Permission::FullAccess), Permission::FullAccess),
    ] {
        let new = new_session(chosen);
        let started = store.start(&new, &planned(true), Moment(1)).unwrap();
        assert!(matches!(started, Started::New(info) if info.permission == Some(expected)));
        drop(store);
        store = open(&folder);
        assert_eq!(saved(&store, &new.id), (expected, true));
    }

    let new = new_session(None);
    store.start(&new, &planned(false), Moment(1)).unwrap();
    let note = [Item::Notice {
        text: "another mode".into(),
    }];
    let newest = store.session(&new.id).unwrap().unwrap().newest;
    for (number, (permission, by_phone)) in (newest + 1..).zip([
        (Permission::FullAccess, true),
        (Permission::FullAccess, false),
        (Permission::Ask, true),
    ]) {
        let info = store
            .set_permission(&new.id, permission, by_phone, &note, Moment(2))
            .unwrap();
        assert_eq!(info.permission, Some(permission));
        assert_eq!((info.changed, info.newest), (Moment(2), number));
        drop(store);
        store = open(&folder);
        assert_eq!(saved(&store, &new.id), (permission, by_phone));
    }
    // The same request once more is no second choice.
    let again = new_session(Some(Permission::FullAccess));
    let again = NewSession {
        id: new.id,
        ..again
    };
    let started = store.start(&again, &planned(false), Moment(3)).unwrap();
    assert!(matches!(started, Started::Exists(info) if info.permission == Some(Permission::Ask)));
}

#[test]
fn a_run_keeps_the_mode_that_the_job_had_when_it_started() {
    let (folder, mut store) = with_project();
    let mut job = job(Some(Permission::FullAccess));
    assert!(matches!(
        store.add_job(&job, true, Moment(0)).unwrap(),
        Added::New(_)
    ));
    let start = |store: &mut DaemonStore| {
        let id = Id::random();
        let plan = |_: &JobSettings, _| planned(false);
        store.run_now(&id, &job.id, Moment(1), &plan).unwrap();
        // The next one may start.
        store.start_deleting(&id, true, Moment(1)).unwrap();
        id
    };
    let first = start(&mut store);
    assert_eq!(saved(&store, &first), (Permission::FullAccess, true));

    job.permission = Some(Permission::Ask);
    let changed = store.change_job(&job, Some(false), Moment(2)).unwrap();
    assert!(matches!(changed, Changed::Done(info) if info.job.permission == Some(Permission::Ask)));
    drop(store);
    let mut store = open(&folder);
    assert_eq!(saved(&store, &first), (Permission::FullAccess, true));
    let start = |store: &mut DaemonStore| {
        let id = Id::random();
        let plan = |_: &JobSettings, _| planned(false);
        store.run_now(&id, &job.id, Moment(3), &plan).unwrap();
        store.start_deleting(&id, true, Moment(3)).unwrap();
        id
    };
    let second = start(&mut store);
    assert_eq!(saved(&store, &second), (Permission::Ask, false));
}

/// Somebody who changes only the time of a job did not choose its mode.
#[test]
fn another_change_of_a_job_does_not_forget_that_a_phone_chose_its_mode() {
    let (_folder, mut store) = with_project();
    let mut job = job(Some(Permission::FullAccess));
    store.add_job(&job, true, Moment(0)).unwrap();
    job.message = "other work".into();
    for (by, expected) in [(None, true), (Some(false), false), (None, false)] {
        store.change_job(&job, by, Moment(1)).unwrap();
        let id = Id::random();
        let plan = |_: &JobSettings, _| planned(false);
        store.run_now(&id, &job.id, Moment(1), &plan).unwrap();
        assert_eq!(saved(&store, &id), (Permission::FullAccess, expected));
        store.start_deleting(&id, true, Moment(1)).unwrap();
    }
}
