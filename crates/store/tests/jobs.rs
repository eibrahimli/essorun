//! Jobs and their runs in the database, with real files.

use std::{collections::BTreeMap, path::Path};

use essorun_core::{
    api::{
        ChangeProject, Edit, Item, JobInfo, JobResult, JobSettings, Moment, NewSession,
        ProjectSettings, RunState, SessionState,
    },
    id::Id,
    schedule::{Clock, Repeat, Schedule, Skipped},
};
use essorun_store::daemon::{
    Added, Change, Changed, DaemonStore, Decided, MessageEnd, Outcome, Planned, Recovery, Removed,
    Retried, RunChange, RunNow, Said, Started, Target,
};

const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;
/// 24 December 2026, 06:00 UTC, which is 07:00 in Berlin.
const MORNING: i64 = 1_798_092_000_000;

struct Place {
    folder: tempfile::TempDir,
    store: DaemonStore,
}

/// The daemon chooses these.
fn plan(id: &Id) -> impl Fn(&JobSettings, Moment) -> Planned {
    move |job, at| Planned {
        title: job.name.clone(),
        branch: format!("essorun/{}/{}", job.name, at.0),
        workspace: Path::new("/workspaces").join(id.as_str()),
        by_phone: false,
    }
}

fn why(skipped: Skipped) -> String {
    format!("{skipped:?}")
}

fn reason(unknown: &str, waiting: &[String], run: Option<&Id>) -> String {
    let run = if run.is_some() { ", the run waits" } else { "" };
    format!("unknown: {unknown}, waiting: {waiting:?}{run}")
}

fn at(minutes: i64) -> Moment {
    Moment(MORNING + minutes * MINUTE)
}

fn job(name: &str) -> JobSettings {
    JobSettings {
        id: Id::random(),
        name: name.into(),
        project: "my-app".into(),
        agent: "codex".into(),
        message: format!("message of {name}"),
        settings: BTreeMap::from([("model".into(), "small".into())]),
        schedule: Schedule {
            repeat: Repeat::Daily {
                time: "07:15".parse::<Clock>().unwrap(),
            },
            zone: "Europe/Berlin".into(),
        },
        result: JobResult::Commit,
        check: true,
        permission: None,
    }
}

impl Place {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut store = DaemonStore::open(&folder.path().join("daemon.db")).unwrap();
        let project = ProjectSettings {
            name: "my-app".into(),
            folder: "/projects/my-app".into(),
            main_branch: Some("main".into()),
            copy: Vec::new(),
            setup: None,
            check: None,
        };
        assert_eq!(store.add_project(&project).unwrap(), None);
        Self { folder, store }
    }

    /// Like a new start of the daemon.
    fn open_again(&mut self, now: Moment) -> Recovery {
        self.store = DaemonStore::open(&self.folder.path().join("daemon.db")).unwrap();
        self.store.recover(now, &reason).unwrap()
    }

    /// A job that runs every day at 07:15. It was made at 07:00.
    fn with_job(name: &str) -> (Self, JobSettings) {
        let mut place = Self::new();
        let job = job(name);
        let added = place.store.add_job(&job, false, at(0)).unwrap();
        assert!(matches!(added, Added::New(_)));
        (place, job)
    }

    fn decide(&mut self, job: &JobSettings, now: Moment) -> Decided {
        let id = Id::random();
        let plan = plan(&id);
        self.store
            .decide(&job.id, &id, now, None, &plan, &why)
            .unwrap()
    }

    fn started(&mut self, job: &JobSettings, now: Moment) -> Id {
        match self.decide(job, now) {
            Decided::Started(run) => run.id,
            other => panic!("{other:?}"),
        }
    }

    fn run_now(&mut self, id: &Id, job: &Id) -> RunNow {
        self.store.run_now(id, job, at(1), &plan(id)).unwrap()
    }

    fn job(&self, job: &JobSettings) -> JobInfo {
        self.store.job(&job.id).unwrap().unwrap()
    }

    fn state(&self, run: &Id) -> (RunState, SessionState) {
        let session = self.store.session(run).unwrap().unwrap().state;
        (self.store.run(run).unwrap().unwrap().info.state, session)
    }

    fn set(&mut self, run: &Id, change: &Change) {
        self.store.set_state(run, change, &[], at(20)).unwrap();
    }

    /// The user writes something.
    fn say(&mut self, run: &Id, text: &str) -> Said {
        let working = Change::to(SessionState::Working);
        let said = self
            .store
            .say(run, &Id::random(), text, &[], &working, at(21));
        said.unwrap()
    }

    /// The user goes on.
    fn go_on(&mut self, run: &Id) -> Said {
        let next = Change::to(SessionState::Working);
        self.store.go_on(run, &next, "go on", at(17)).unwrap()
    }

    /// The agent has answered the message with these entries.
    fn done(&mut self, message: &essorun_store::daemon::Message, items: &[Item], next: &Change) {
        let (receipt, end) = (&message.receipt, MessageEnd::Done);
        self.store
            .finish(receipt, end, items, next, at(20))
            .unwrap();
    }

    /// The agent gets the oldest message that waits.
    fn send(&mut self, run: &Id) -> essorun_store::daemon::Message {
        self.store.take_message(run, at(16)).unwrap().unwrap()
    }

    fn notices(&self, run: &Id) -> Vec<String> {
        let (_, entries) = self.store.read(run, 0, 1000).unwrap().unwrap();
        let text = |item| match item {
            Item::Notice { text } => Some(text),
            _ => None,
        };
        entries
            .into_iter()
            .filter_map(|entry| text(entry.item))
            .collect()
    }
}

/// The step that the run takes together with this state of the session.
fn step(session: SessionState, run: RunChange) -> Change {
    Change::to(session).with_run(run)
}

fn to(state: RunState) -> Change {
    step(SessionState::Working, RunChange::to(state))
}

#[test]
fn a_job_is_added_once_and_knows_its_next_time() {
    let (mut place, job) = Place::with_job("nightly");
    let info = place.job(&job);
    assert_eq!((&info.job, info.paused), (&job, false));
    assert_eq!((info.next, info.last_runs), (Some(at(15)), Vec::new()));

    let again = place.store.add_job(&job, false, at(60)).unwrap();
    assert!(matches!(again, Added::Exists(info) if info.next == Some(at(15))));
    let same_name = self::job("nightly");
    assert_eq!(
        place.store.add_job(&same_name, false, at(0)).unwrap(),
        Added::NameInUse
    );
    let mut elsewhere = self::job("other");
    elsewhere.project = "nothing".into();
    assert_eq!(
        place.store.add_job(&elsewhere, false, at(0)).unwrap(),
        Added::NoProject
    );
    assert_eq!(place.store.jobs().unwrap().len(), 1);
    assert_eq!(
        place.store.remove_project("my-app").unwrap(),
        Removed::InUse
    );
}

/// The run, its session, its message and the next time are one change.
#[test]
fn a_planned_time_starts_one_run() {
    let (mut place, job) = Place::with_job("nightly");
    assert_eq!(place.store.next_time().unwrap(), Some(at(15)));
    assert!(place.store.due_jobs(at(14)).unwrap().is_empty());
    assert_eq!(place.decide(&job, at(14)), Decided::Wait);

    assert_eq!(
        place.store.due_jobs(at(15)).unwrap(),
        std::slice::from_ref(&job.id)
    );
    let run = place.started(&job, at(15));
    assert_eq!(place.decide(&job, at(15)), Decided::Wait);
    let info = place.job(&job);
    assert_eq!(info.next, Some(Moment(at(15).0 + DAY)));
    let [only] = &info.last_runs[..] else {
        panic!("{info:?}")
    };
    assert_eq!((only.planned, only.ended), (Some(at(15)), None));
    assert_eq!(only.session.as_ref(), Some(&run));
    assert_eq!(only.branch, Some(format!("essorun/nightly/{}", at(15).0)));

    let session = place.store.session(&run).unwrap().unwrap();
    assert_eq!(session.run.as_ref(), Some(&run));
    assert_eq!(session.settings, job.settings);
    assert_eq!(
        place.state(&run),
        (RunState::Planned, SessionState::Preparing)
    );
    assert_eq!(place.send(&run).text, job.message);
}

#[test]
fn a_run_is_skipped_with_a_reason() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let next = Moment(at(20).0 + DAY);
    let Decided::Skipped(skipped) = place.decide(&job, next) else {
        panic!("the first run is still busy")
    };
    assert_eq!(skipped.state, RunState::Skipped);
    assert_eq!(skipped.reason.as_deref(), Some("StillBusy"));
    assert_eq!((skipped.session, skipped.ended), (None, Some(next)));

    // A run that waits for the user without a limit is busy too.
    let message = place.send(&run);
    place.set(&run, &Change::to(SessionState::NeedsYou));
    assert_eq!(place.state(&run).0, RunState::NeedsYou);
    let next = Moment(at(15).0 + 2 * DAY);
    assert!(matches!(place.decide(&job, next), Decided::Skipped(_)));
    drop(message);

    // The machine was off for a week. That is one line in the list.
    let later = Moment(at(60).0 + 9 * DAY);
    let Decided::Skipped(missed) = place.decide(&job, later) else {
        panic!("it is too late")
    };
    assert_eq!(missed.reason.as_deref(), Some("Missed"));
    assert_eq!(place.job(&job).next, Some(Moment(at(15).0 + 10 * DAY)));

    // The disk is almost full.
    let run = place.store.run(&run).unwrap().unwrap().info.id;
    let end = RunChange::because(RunState::Failed, "broken");
    place.set(&run, &step(SessionState::Failed, end));
    let (id, now) = (Id::random(), Moment(at(15).0 + 10 * DAY));
    let full = Some("the disk is almost full");
    let decided = place
        .store
        .decide(&job.id, &id, now, full, &plan(&id), &why)
        .unwrap();
    assert!(matches!(decided, Decided::Skipped(run) if run.reason.as_deref() == full));
    assert!(place.store.session(&id).unwrap().is_none());
}

#[test]
fn only_the_newest_runs_come_with_the_job() {
    let (mut place, job) = Place::with_job("nightly");
    let first = place.started(&job, at(15));
    for day in 1..8 {
        place.decide(&job, Moment(at(15).0 + day * DAY));
    }
    let info = place.job(&job);
    assert_eq!(info.last_runs.len(), 5);
    assert_eq!(info.last_runs[0].planned, Some(Moment(at(15).0 + 7 * DAY)));
    // The first one still works, so all others were skipped.
    let works = |place: &Place| place.job(&job).active_run.map(|run| run.id);
    assert_eq!(works(&place).as_ref(), Some(&first));
    place.set(&first, &Change::to(SessionState::Interrupted));
    assert_eq!(works(&place), None);

    let page = place.store.runs(&job.id, None, 6).unwrap().unwrap();
    assert_eq!(page.len(), 6);
    let rest = place.store.runs(&job.id, Some(&page[5].id), 6).unwrap();
    let rest = rest.unwrap();
    assert_eq!((rest.len(), &rest[1].id), (2, &first));
    assert!(place.store.runs(&Id::random(), None, 6).unwrap().is_none());
}

/// The runs that wait for a look of the user, in the order of the list.
fn unseen(place: &Place, job: &JobSettings) -> (Vec<Id>, u32) {
    let info = place.job(job);
    (
        info.unseen.into_iter().map(|run| run.id).collect(),
        info.unseen_count,
    )
}

/// A run by hand that ends in this state.
fn ended(place: &mut Place, job: &JobSettings, state: RunState) -> Id {
    let id = Id::random();
    assert!(matches!(place.run_now(&id, &job.id), RunNow::New(_)));
    place.set(&id, &step(SessionState::Ready, RunChange::to(state)));
    id
}

#[test]
fn an_ended_run_is_unseen_until_the_user_has_seen_this_end() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    assert_eq!(unseen(&place, &job), (vec![], 0));
    // It has not ended, so there is nothing to see yet.
    assert!(!place.store.see_run(&run, at(20)).unwrap());

    let mut failed = RunChange::because(RunState::Failed, "no network");
    failed.again = Some(RunState::Committing);
    place.set(&run, &step(SessionState::Ready, failed.clone()));
    assert_eq!(unseen(&place, &job), (vec![run.clone()], 1));
    assert!(!place.job(&job).unseen[0].seen);
    for other in [at(19), at(21)] {
        assert!(!place.store.see_run(&run, other).unwrap());
    }
    assert!(!place.store.see_run(&Id::random(), at(20)).unwrap());
    assert_eq!(unseen(&place, &job).1, 1);

    assert!(place.store.see_run(&run, at(20)).unwrap());
    assert!(
        !place.store.see_run(&run, at(20)).unwrap(),
        "once is enough"
    );
    assert_eq!(unseen(&place, &job), (vec![], 0));
    assert!(place.job(&job).last_runs[0].seen);
    place.open_again(at(25));
    assert!(place.job(&job).last_runs[0].seen);

    // The user tries again, and it fails again.
    let again = place.store.retry_run(&run, "again", at(30)).unwrap();
    assert!(matches!(again, Retried::Yes(run) if !run.seen));
    assert_eq!(unseen(&place, &job), (vec![], 0));
    let end = step(SessionState::Ready, failed);
    place.store.set_state(&run, &end, &[], at(31)).unwrap();
    assert!(!place.store.see_run(&run, at(20)).unwrap(), "the old end");
    assert_eq!(unseen(&place, &job), (vec![run.clone()], 1));
    assert!(place.store.see_run(&run, at(31)).unwrap());
    assert_eq!(unseen(&place, &job), (vec![], 0));
}

#[test]
fn an_interrupted_run_stays_in_the_list_until_the_user_goes_on() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    place.set(&run, &Change::to(SessionState::Interrupted));
    assert!(place.store.see_run(&run, at(20)).unwrap());
    assert_eq!(unseen(&place, &job), (vec![run.clone()], 1));
    assert!(place.job(&job).unseen[0].seen);

    assert_eq!(place.go_on(&run), Said::New);
    assert_eq!(unseen(&place, &job), (vec![], 0));
    let info = place.job(&job);
    assert!(!info.active_run.unwrap().seen);
    place.set(
        &run,
        &step(SessionState::Ready, RunChange::to(RunState::Finished)),
    );
    assert_eq!(unseen(&place, &job), (vec![run], 1));
}

#[test]
fn the_unseen_runs_are_limited_but_not_the_interrupted_ones() {
    use RunState::{Failed, Finished, FinishedNotChecked, Interrupted, NothingChanged, Skipped};
    let (mut place, job) = Place::with_job("nightly");
    let mut stopped = Vec::new();
    for _ in 0..22 {
        stopped.insert(0, ended(&mut place, &job, Interrupted));
    }
    let mut others = Vec::new();
    for state in [Failed, Finished, FinishedNotChecked].repeat(7) {
        others.insert(0, ended(&mut place, &job, state));
        ended(&mut place, &job, NothingChanged);
        ended(&mut place, &job, Skipped);
    }
    let mut other = self::job("other");
    other.id = Id::random();
    place.store.add_job(&other, false, at(0)).unwrap();
    ended(&mut place, &other, Failed);

    let expected = [&stopped[..], &others[..20]].concat();
    assert_eq!(unseen(&place, &job), (expected, 43));
    assert!(place.store.see_run(&others[0], at(20)).unwrap());
    let expected = [&stopped[..], &others[1..]].concat();
    assert_eq!(unseen(&place, &job), (expected, 42));
    assert_eq!(place.store.jobs().unwrap()[0].unseen_count, 42);
}

#[test]
fn the_same_start_by_hand_counts_once() {
    let (mut place, job) = Place::with_job("nightly");
    let id = Id::random();
    let RunNow::New(run) = place.run_now(&id, &job.id) else {
        panic!("it is new")
    };
    assert_eq!((run.planned, run.state), (None, RunState::Planned));
    assert_eq!(place.run_now(&id, &job.id), RunNow::Exists(run));
    assert_eq!(place.run_now(&Id::random(), &job.id), RunNow::Busy);
    assert_eq!(place.run_now(&Id::random(), &Id::random()), RunNow::NoJob);
    // Its own time comes all the same.
    assert_eq!(place.job(&job).next, Some(at(15)));

    // An id of something else.
    let mut other = self::job("other");
    other.id = Id::random();
    place.store.add_job(&other, false, at(0)).unwrap();
    assert_eq!(place.run_now(&id, &other.id), RunNow::IdInUse);
    let session = NewSession {
        files: Vec::new(),
        id: Id::random(),
        project: "my-app".into(),
        agent: "codex".into(),
        message: "one".into(),
        new_worktree: true,
        settings: BTreeMap::new(),
        permission: None,
    };
    let planned = plan(&session.id)(&job, at(0));
    let started = place.store.start(&session, &planned, at(0)).unwrap();
    assert!(matches!(started, Started::New(info) if info.run.is_none()));
    assert_eq!(place.run_now(&session.id, &other.id), RunNow::IdInUse);
}

#[test]
fn a_paused_job_starts_nothing_and_later_goes_on() {
    let (mut place, job) = Place::with_job("nightly");
    let paused = place.store.pause_job(&job.id, true, at(1)).unwrap();
    assert_eq!(paused.map(|job| (job.paused, job.next)), Some((true, None)));
    assert_eq!(place.decide(&job, at(15)), Decided::Wait);
    assert_eq!(place.store.next_time().unwrap(), None);

    let later = Moment(at(0).0 + 3 * DAY);
    let next = Some(Moment(at(15).0 + 3 * DAY));
    let resumed = place.store.pause_job(&job.id, false, later).unwrap();
    assert_eq!(
        resumed.map(|job| (job.paused, job.next)),
        Some((false, next))
    );
    // A second request to go on must not leave out a time that is just due.
    let due = Moment(at(16).0 + 3 * DAY);
    place.store.pause_job(&job.id, false, due).unwrap();
    assert_eq!(place.job(&job).next, next);
    assert!(
        place
            .store
            .pause_job(&Id::random(), true, due)
            .unwrap()
            .is_none()
    );
}

/// When the clock went back, a time that already ran must not come again.
#[test]
fn no_change_brings_a_planned_time_back() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let end = RunChange::to(RunState::Finished);
    place.set(&run, &step(SessionState::Ready, end));
    let tomorrow = Some(Moment(at(15).0 + DAY));

    let mut changed = job.clone();
    changed.message = "another".into();
    let done = place
        .store
        .change_job(&changed, Some(false), at(5))
        .unwrap();
    assert!(matches!(done, Changed::Done(info) if info.next == tomorrow));

    let Repeat::Daily { time } = &mut changed.schedule.repeat else {
        unreachable!()
    };
    *time = "07:10".parse().unwrap();
    let done = place
        .store
        .change_job(&changed, Some(false), at(5))
        .unwrap();
    let next = Some(Moment(at(10).0 + DAY));
    assert!(matches!(done, Changed::Done(info) if info.next == next));

    place.store.pause_job(&job.id, true, at(5)).unwrap();
    let resumed = place.store.pause_job(&job.id, false, at(5)).unwrap();
    assert_eq!(resumed.unwrap().next, next);
}

#[test]
fn a_change_does_not_touch_a_run_that_works() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let mut changed = job.clone();
    changed.name = "weekly".into();
    changed.message = "another".into();
    // It is due now. Another message must not make it miss this time.
    let due = Moment(at(16).0 + DAY);
    let done = place.store.change_job(&changed, Some(false), due).unwrap();
    assert!(matches!(done, Changed::Done(info) if info.next == Some(Moment(at(15).0 + DAY))));
    assert_eq!(place.store.run(&run).unwrap().unwrap().settings, Some(job));

    let other = self::job("other");
    place.store.add_job(&other, false, at(0)).unwrap();
    changed.name = "other".into();
    let change =
        |place: &mut Place, job: &JobSettings| place.store.change_job(job, Some(false), at(0));
    assert_eq!(change(&mut place, &changed).unwrap(), Changed::NameInUse);
    changed.id = Id::random();
    assert_eq!(change(&mut place, &changed).unwrap(), Changed::Missing);
}

/// The store removes the job row after the daemon has stopped its run.
#[test]
fn a_removed_job_does_not_come_back() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    place.decide(&job, Moment(at(15).0 + DAY));
    assert!(place.store.remove_job(&job.id).unwrap());
    assert!(place.store.remove_job(&job.id).unwrap(), "asked twice");
    assert!(!place.store.remove_job(&Id::random()).unwrap());
    assert!(place.store.jobs().unwrap().is_empty());
    assert_eq!(
        place.store.add_job(&job, false, at(0)).unwrap(),
        Added::Removed
    );
    assert!(place.store.runs(&job.id, None, 5).unwrap().is_none());

    let kept = place.store.run(&run).unwrap().unwrap();
    assert_eq!(kept.settings, Some(job.clone()));
    assert_eq!(place.send(&run).text, job.message);
    place.store.start_deleting(&run, true, at(20)).unwrap();
    place.store.forget(&run).unwrap();
    assert!(place.store.run(&run).unwrap().is_none());
    // The name is free again.
    let same_name = self::job("nightly");
    let added = place.store.add_job(&same_name, false, at(0)).unwrap();
    assert!(matches!(added, Added::New(_)));
}

#[test]
fn the_pause_saved_for_removal_stops_a_planned_run_after_a_crash() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    assert_eq!(place.state(&run).0, RunState::Planned);
    let paused = place.store.pause_for_removal(&job.id).unwrap().unwrap();
    assert!(paused.paused && paused.next.is_none());
    assert!(place.open_again(at(16)).resume.is_empty());
    assert_eq!(place.state(&run).0, RunState::Interrupted);
    let next = Change::to(SessionState::Working);
    place.store.go_on(&run, &next, "go on", at(17)).unwrap();
    assert_eq!(place.send(&run).text, job.message);
}

/// While the agent works, the run says the same as its session.
#[test]
fn a_run_follows_its_session() {
    use SessionState as S;
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    for (session, expected) in [
        (S::Preparing, RunState::Preparing),
        // It waits for a free place.
        (S::Waiting, RunState::Preparing),
        (S::Working, RunState::Working),
        (S::NeedsYou, RunState::NeedsYou),
        // The user answered, but there is no place at the moment.
        (S::Waiting, RunState::Working),
        (S::Interrupted, RunState::Interrupted),
        // Only a talk. The run still waits for the user.
        (S::Working, RunState::Interrupted),
        (S::Ready, RunState::Interrupted),
    ] {
        place.set(&run, &Change::to(session));
        assert_eq!(place.state(&run), (expected, session));
        let info = place.store.run(&run).unwrap().unwrap().info;
        assert_eq!(info.ended.is_some(), expected.is_over());
    }
    // Later steps are only taken on purpose.
    place.set(&run, &to(RunState::Checking));
    place.set(&run, &Change::to(S::Working));
    assert_eq!(place.state(&run).0, RunState::Checking);
}

/// A run at its end has a normal session.
#[test]
fn a_message_to_a_finished_run_does_not_wake_it() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let message = place.send(&run);
    let end = step(
        SessionState::Ready,
        RunChange::because(RunState::Failed, "the check failed"),
    );
    place
        .store
        .finish(&message.receipt, MessageEnd::Done, &[], &end, at(20))
        .unwrap();
    let working = Change::to(SessionState::Working);
    let said = place
        .store
        .say(&run, &Id::random(), "more", &[], &working, at(21));
    assert_eq!(said.unwrap(), Said::New);
    let info = place.store.run(&run).unwrap().unwrap().info;
    assert_eq!((info.state, info.ended), (RunState::Failed, Some(at(20))));
    assert_eq!(info.reason.as_deref(), Some("the check failed"));
}

#[test]
fn the_steps_after_the_work_are_kept() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let target = Target {
        address: "https://me:secret@example.org/x".into(),
        main_branch: "main".into(),
        repository: "example.org/ada/x".into(),
    };
    assert!(!format!("{target:?}").contains("secret"));
    place.store.set_target(&run, &target).unwrap();
    let other = Target {
        address: "https://example.org/ada/other".into(),
        main_branch: "other".into(),
        repository: "example.org/ada/other".into(),
    };
    place.store.set_target(&run, &other).unwrap();
    place.store.set_worked(&run, 5000).unwrap();
    let message = place.send(&run);
    let mut failed = RunChange::to(RunState::Working);
    failed.failed_check = true;
    failed.message = Some("fix it".into());
    let checking = to(RunState::Checking);
    place
        .store
        .finish(&message.receipt, MessageEnd::Done, &[], &checking, at(17))
        .unwrap();
    place.set(&run, &step(SessionState::Working, failed));
    let found = place.store.run(&run).unwrap().unwrap();
    assert_eq!((found.failed_checks, found.worked), (1, 5000));
    assert_eq!(found.target, Some(target));
    // Our own message is in the history, but not as a message of the user.
    let message = place.send(&run);
    assert_eq!(message.text, "fix it");
    let notices = place.notices(&run);
    assert!(notices[0].contains("fix it"), "{notices:?}");

    let mut committing = RunChange::to(RunState::Committing);
    committing.outcome = Some(Outcome {
        state: RunState::Failed,
        reason: Some("too long".into()),
    });
    let next = step(SessionState::Working, committing.clone());
    let unknown = MessageEnd::Unknown;
    place
        .store
        .finish(&message.receipt, unknown, &[], &next, at(18))
        .unwrap();
    let mut pushing = RunChange::to(RunState::Pushing);
    pushing.commit = Some("abc".into());
    place.set(&run, &step(SessionState::Working, pushing));
    place.store.set_pushed(&run, false).unwrap();
    let found = place.store.run(&run).unwrap().unwrap();
    assert!(found.pushed && !found.info.pushed);
    place.store.set_pushed(&run, true).unwrap();
    place.store.set_pushed(&run, false).unwrap();
    let mut end = RunChange::because(RunState::Failed, "too long");
    end.pull_request = Some("https://example.org/1".into());
    place.set(&run, &step(SessionState::Ready, end));
    let found = place.store.run(&run).unwrap().unwrap();
    assert_eq!(found.outcome, committing.outcome);
    assert!(found.info.pushed);
    let info = found.info;
    assert_eq!(info.commit.as_deref(), Some("abc"));
    assert_eq!(info.pull_request.as_deref(), Some("https://example.org/1"));
    assert_eq!(info.reason.as_deref(), Some("too long"));
}

#[test]
fn a_gone_branch_leaves_its_pull_request_in_the_run_history() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    place.store.set_pushed(&run, true).unwrap();
    let mut end = RunChange::to(RunState::Finished);
    end.pull_request = Some("https://example.org/1".into());
    place.set(&run, &step(SessionState::Ready, end));
    place.store.set_branch_gone(&run).unwrap();

    let found = place.store.run(&run).unwrap().unwrap();
    assert!(found.branch_gone);
    assert!(!found.pushed && !found.info.pushed, "{found:?}");
    assert_eq!(
        found.info.pull_request.as_deref(),
        Some("https://example.org/1")
    );
    place.store.start_deleting(&run, true, at(21)).unwrap();
    place.store.forget(&run).unwrap();
    assert!(place.store.runs_to_remove(&job.id).unwrap().is_empty());
    let history = place.store.runs(&job.id, None, 1).unwrap().unwrap();
    assert_eq!(history[0].pull_request, found.info.pull_request);
}

#[test]
fn a_new_push_can_leave_a_branch_again_before_it_is_saved() {
    for stopped in [RunState::Failed, RunState::Interrupted] {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        place.store.set_pushed(&run, true).unwrap();
        let mut stop = RunChange::because(stopped, "it stopped");
        stop.again = Some(RunState::Pushing);
        place.set(&run, &step(SessionState::Ready, stop.clone()));
        place.store.set_branch_gone(&run).unwrap();

        if stopped == RunState::Failed {
            assert!(matches!(
                place.store.retry_run(&run, "again", at(21)).unwrap(),
                Retried::Yes(_)
            ));
        } else {
            assert_eq!(place.go_on(&run), Said::New);
        }
        let found = place.store.run(&run).unwrap().unwrap();
        assert_eq!(found.info.state, RunState::Pushing);
        assert!(!found.branch_gone, "{stopped:?}");
        assert!(!found.pushed && !found.info.pushed, "{found:?}");
        place.set(&run, &step(SessionState::Ready, stop));
        place.store.start_deleting(&run, true, at(22)).unwrap();
        place.store.forget(&run).unwrap();
        let runs = place.store.runs_to_remove(&job.id).unwrap();
        assert_eq!(runs[0].info.id, run);
        assert_eq!(runs[0].again, Some(RunState::Pushing));
    }
}

#[test]
fn only_a_failed_last_step_can_be_repeated() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let retry = |place: &mut Place, run: &Id| place.store.retry_run(run, "again", at(30)).unwrap();
    assert_eq!(retry(&mut place, &run), Retried::Nothing);
    assert_eq!(retry(&mut place, &Id::random()), Retried::NoRun);
    let mut failed = RunChange::because(RunState::Failed, "no login");
    failed.again = Some(RunState::Pushing);
    place.set(&run, &step(SessionState::Failed, failed));
    assert!(matches!(retry(&mut place, &run), Retried::Yes(run) if run.reason.is_none()));
    assert_eq!(
        place.state(&run),
        (RunState::Pushing, SessionState::Working)
    );
    assert_eq!(retry(&mut place, &run), Retried::Nothing);

    let failed = RunChange::because(RunState::Failed, "the check failed");
    place.set(&run, &step(SessionState::Failed, failed));
    assert_eq!(retry(&mut place, &run), Retried::Nothing);
}

/// Since the commit failed, somebody can have changed the work.
#[test]
fn an_old_run_with_an_exhausted_check_and_a_saved_commit_can_retry() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let fail = "The check failed 3 times.";
    for _ in 0..3 {
        let mut check = RunChange::to(RunState::Committing);
        check.failed_check = true;
        check.outcome = Some(Outcome {
            state: RunState::Failed,
            reason: Some(fail.into()),
        });
        place.set(&run, &step(SessionState::Working, check));
    }
    let mut failed = RunChange::because(RunState::Failed, fail);
    failed.commit = Some("sample-commit".into());
    place.set(&run, &step(SessionState::Failed, failed));
    let retry = |place: &mut Place| place.store.retry_run(&run, "again", at(20)).unwrap();
    assert!(matches!(retry(&mut place), Retried::Yes(info) if info.state == RunState::Checking));
    assert_eq!(retry(&mut place), Retried::Busy);
    let recovery = place.open_again(at(21));
    assert!(recovery.resume.is_empty());
    assert!(recovery.reopen_work.is_empty());
    assert_eq!(place.state(&run).0, RunState::Failed);
    assert!(matches!(retry(&mut place), Retried::Yes(info)
        if info.commit.as_deref() == Some("sample-commit")));
}

#[test]
fn a_failed_commit_is_repeated_from_the_check() {
    for (check, end, expected) in [
        (true, RunState::Finished, RunState::Checking),
        (false, RunState::FinishedNotChecked, RunState::Committing),
        // The agent worked too long. No check makes this a good run.
        (true, RunState::Failed, RunState::Committing),
    ] {
        let mut place = Place::new();
        let mut job = job("nightly");
        job.check = check;
        place.store.add_job(&job, false, at(0)).unwrap();
        let run = place.started(&job, at(15));
        let mut committing = RunChange::to(RunState::Committing);
        committing.outcome = Some(Outcome {
            state: end,
            reason: None,
        });
        place.set(&run, &step(SessionState::Working, committing));
        let mut failed = RunChange::because(RunState::Failed, "it did not work");
        failed.again = Some(RunState::Committing);
        place.set(&run, &step(SessionState::Failed, failed));
        let retried = place.store.retry_run(&run, "again", at(30)).unwrap();
        assert!(matches!(retried, Retried::Yes(_)));
        assert_eq!(place.state(&run).0, expected, "{end:?}");
    }
}

#[test]
fn retry_saves_one_current_check_in_the_same_write_as_the_step() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let before = place.store.details(&run).unwrap().unwrap().project;
    let mut failed = RunChange::because(RunState::Failed, "commit failed");
    failed.again = Some(RunState::Committing);
    place.set(&run, &step(SessionState::Failed, failed));
    let initial = ChangeProject {
        project: job.project,
        main_branch: Edit::Set("next".into()),
        check: Edit::Set("make check".into()),
        copy: Edit::Set(vec![".sample".into()]),
        setup: Edit::Set("make setup".into()),
    };
    place.store.change_project(initial.clone()).unwrap();
    place.open_again(at(19));
    assert_eq!(place.store.details(&run).unwrap().unwrap().project, before);

    let file = place.folder.path().join("daemon.db");
    let race = std::sync::Barrier::new(3);
    let replies = std::thread::scope(|scope| {
        let retries = [(), ()].map(|()| {
            let mut store = DaemonStore::open(&file).unwrap();
            let (race, run) = (&race, &run);
            scope.spawn(move || {
                race.wait();
                store.retry_run(run, "again", at(20)).unwrap()
            })
        });
        race.wait();
        place
            .store
            .change_project(ChangeProject {
                check: Edit::Set("make verify".into()),
                ..initial.clone()
            })
            .unwrap();
        retries.map(|retry| retry.join().unwrap())
    });
    assert_eq!(
        replies
            .iter()
            .filter(|reply| matches!(reply, Retried::Yes(_)))
            .count(),
        1
    );
    assert!(replies.contains(&Retried::Nothing));
    assert_eq!(place.state(&run).0, RunState::Checking);
    let saved = place.store.details(&run).unwrap().unwrap().project;
    assert!(matches!(
        saved.check.as_deref(),
        Some("make check" | "make verify")
    ));
    assert_eq!(
        saved,
        ProjectSettings {
            check: saved.check.clone(),
            ..before
        }
    );
    place
        .store
        .change_project(ChangeProject {
            check: Edit::Remove,
            ..initial
        })
        .unwrap();
    place.open_again(at(21));
    assert_eq!(place.store.details(&run).unwrap().unwrap().project, saved);
}

/// A message to a run that waits for the user is only a talk. It neither takes the
/// task with it, nor does it let the run go on.
#[test]
fn a_talk_does_not_wake_a_run_that_waits() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    // The setup failed, so the agent has no task yet.
    let stopped = RunChange::because(RunState::Interrupted, "no network");
    place.set(&run, &step(SessionState::Failed, stopped));
    assert_eq!(place.store.ready_messages(&run).unwrap(), [] as [&str; 0]);
    assert_eq!(place.store.take_message(&run, at(16)).unwrap(), None);

    assert_eq!(place.say(&run, "hello"), Said::New);
    assert_eq!(place.store.ready_messages(&run).unwrap(), ["hello"]);
    let talk = place.send(&run);
    assert_eq!(talk.text, "hello");
    assert_eq!(place.store.take_message(&run, at(16)).unwrap(), None);
    place.done(&talk, &[], &Change::to(SessionState::Ready));
    assert_eq!(place.state(&run).0, RunState::Interrupted);

    // The next one could not be sent. To go on sends it, and only it.
    assert_eq!(place.say(&run, "why?"), Said::New);
    place.set(&run, &Change::to(SessionState::Failed));
    assert_eq!(place.go_on(&run), Said::New);
    assert_eq!(place.state(&run).0, RunState::Interrupted);
    let talk = place.send(&run);
    assert_eq!(talk.text, "why?");
    place.done(&talk, &[], &Change::to(SessionState::Ready));

    // Nobody wants the next one any more. The task still waits.
    assert_eq!(place.say(&run, "never mind"), Said::New);
    let ready = Change::to(SessionState::Ready);
    assert_eq!(
        place
            .store
            .drop_waiting(&run, &ready, at(17), false)
            .unwrap(),
        1
    );
    assert_eq!(place.store.waiting(&run).unwrap(), [job.message.as_str()]);
    assert_eq!(place.store.waiting_from_user(&run).unwrap().len(), 0);

    assert_eq!(place.go_on(&run), Said::New);
    assert_eq!(place.state(&run).0, RunState::Working);
    assert_eq!(place.send(&run).text, job.message);
    assert_eq!(place.store.take_message(&run, at(16)).unwrap(), None);
}

#[test]
fn after_a_restart_the_agent_still_gets_the_failed_check_output() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let task = place.send(&run);
    place.done(&task, &[], &to(RunState::Checking));
    let mut failed = RunChange::to(RunState::Working);
    failed.failed_check = true;
    failed.message = Some("the check says no".into());
    place.set(&run, &step(SessionState::Working, failed));
    // The daemon dies after it records the message as sending, before the agent
    // can read it. The next message has to make sense in either case.
    assert_eq!(place.send(&run).text, "the check says no");
    assert_eq!(place.open_again(at(17)).resume, std::slice::from_ref(&run));
    let resumed = place.send(&run);
    assert!(
        resumed.text.contains("the check says no"),
        "{}",
        resumed.text
    );
}

/// The agent was stopped while it repaired its work. It needs the output again,
/// because it may not have seen it.
#[test]
fn the_agent_gets_the_failed_check_again() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let task = place.send(&run);
    place.done(&task, &[], &to(RunState::Checking));
    let mut failed = RunChange::to(RunState::Working);
    failed.failed_check = true;
    failed.message = Some("the check says no".into());
    place.set(&run, &step(SessionState::Working, failed));
    let _ = place.send(&run);
    let interrupted = Change::to(SessionState::Interrupted);
    place.store.stop_run(&run).unwrap();
    place.set(&run, &interrupted);
    // As if the daemon had died now.
    assert!(place.open_again(at(17)).resume.is_empty());
    assert_eq!(place.go_on(&run), Said::New);
    assert_eq!(place.send(&run).text, "go on\n\nthe check says no");
}

/// `Continue` in an interrupted run always leads on.
#[test]
fn an_interrupted_run_goes_on_when_the_user_wants_it() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let message = place.send(&run);
    let end = Change::to(SessionState::Interrupted);
    let unknown = MessageEnd::Unknown;
    place
        .store
        .finish(&message.receipt, unknown, &[], &end, at(16))
        .unwrap();
    let go_on = |place: &mut Place| {
        let next = Change::to(SessionState::Working);
        place.store.go_on(&run, &next, "go on", at(17)).unwrap()
    };
    assert_eq!(go_on(&mut place), Said::New);
    assert_eq!(place.state(&run).0, RunState::Working);
    let message = place.send(&run);
    assert_eq!(message.text, "go on");

    // It was stopped in the middle of a check.
    let checking = to(RunState::Checking);
    place
        .store
        .finish(&message.receipt, MessageEnd::Done, &[], &checking, at(18))
        .unwrap();
    let mut stopped = RunChange::because(RunState::Interrupted, "you stopped it");
    stopped.again = Some(RunState::Checking);
    place.set(&run, &step(SessionState::Ready, stopped));
    assert_eq!(go_on(&mut place), Said::New);
    assert_eq!(
        place.state(&run),
        (RunState::Checking, SessionState::Working)
    );
    assert!(!place.store.has_waiting(&run).unwrap());

    let end = step(SessionState::Ready, RunChange::to(RunState::Finished));
    place.set(&run, &end);
    assert_eq!(go_on(&mut place), Said::NothingWaits);
}

#[test]
fn a_branch_belongs_to_one_session() {
    let (mut place, job) = Place::with_job("nightly");
    let (first, other) = (place.started(&job, at(15)), self::job("other"));
    place.store.add_job(&other, false, at(0)).unwrap();
    let second = place.started(&other, at(15));
    // Another job with the same name for Git, at the same time.
    let mut same = self::job("same");
    same.message = "third".into();
    place.store.add_job(&same, false, at(0)).unwrap();
    let id = Id::random();
    let plan = |_: &JobSettings, _| Planned {
        title: "third".into(),
        branch: format!("essorun/other/{}", at(15).0),
        workspace: "/w".into(),
        by_phone: false,
    };
    place.store.run_now(&id, &same.id, at(15), &plan).unwrap();
    let third = place.store.session(&id).unwrap().unwrap().branch;
    assert_eq!(third, format!("essorun/other/{}-2", at(15).0));
    assert!(place.store.set_branch(&first, "essorun/a").unwrap());
    assert!(place.store.set_branch(&first, "essorun/a").unwrap());
    assert!(!place.store.set_branch(&second, "essorun/a").unwrap());
    assert!(place.store.set_branch(&second, "essorun/a-2").unwrap());
    let branch = place.store.session(&second).unwrap().unwrap().branch;
    assert_eq!(branch, "essorun/a-2");
}

/// Only what the agent said while it worked on the run is published.
#[test]
fn the_answer_of_a_run_ends_with_its_work() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let answer = |place: &Place| place.store.run_answer(&run).unwrap();
    assert_eq!(answer(&place), "");
    let text = |text: &str| Item::Text { text: text.into() };
    let tool = Item::Notice { text: "x".into() };
    let task = place.send(&run);
    let items = [text("I look."), tool.clone(), text("All ")];
    place.store.add(&run, &items, at(16)).unwrap();
    assert_eq!(answer(&place), "", "its work goes on");
    let stopped = Change::to(SessionState::Interrupted);
    place.done(&task, &[text("done."), tool.clone()], &stopped);
    assert_eq!(answer(&place), "All done.");

    // A talk in between is private.
    assert_eq!(place.say(&run, "a question"), Said::New);
    let talk = place.send(&run);
    let ready = Change::to(SessionState::Ready);
    place.done(&talk, &[text("a secret")], &ready);
    assert_eq!(answer(&place), "All done.");
    // It says nothing more, so its last words still count.
    assert_eq!(place.go_on(&run), Said::New);
    let last = place.send(&run);
    place.done(&last, &[tool], &to(RunState::Pushing));
    assert_eq!(answer(&place), "All done.");

    let failed = RunChange::because(RunState::Failed, "no login");
    place.set(&run, &step(SessionState::Failed, failed));
    assert_eq!(place.say(&run, "another question"), Said::New);
    let talk = place.send(&run);
    place.done(&talk, &[text("another secret")], &ready);
    assert_eq!(answer(&place), "All done.");
}

/// Deleting the session ends its run, and takes the message away.
#[test]
fn a_run_without_its_session_stays_in_the_list() {
    let (mut place, job) = Place::with_job("nightly");
    let run = place.started(&job, at(15));
    let target = Target {
        address: "https://me:secret@example.org/x".into(),
        main_branch: "main".into(),
        repository: "example.org/ada/x".into(),
    };
    place.store.set_target(&run, &target).unwrap();
    place.store.start_deleting(&run, true, at(20)).unwrap();
    let info = place.job(&job).last_runs.remove(0);
    assert_eq!((info.state, info.session), (RunState::Failed, None));
    assert!(info.reason.unwrap().contains("deleted"));
    place.store.forget(&run).unwrap();
    let found = place.store.run(&run).unwrap().unwrap();
    assert_eq!((found.settings, found.info.branch), (None, None));
    assert_eq!(found.target, None);
    // The same request again must not start it again.
    let again = place.run_now(&run, &job.id);
    assert!(matches!(again, RunNow::Exists(_)), "{again:?}");
}

mod a_new_start {
    use super::*;

    #[test]
    fn begins_again_when_the_agent_never_got_the_message() {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        place.set(&run, &Change::to(SessionState::Preparing));
        let recovery = place.open_again(at(24));
        assert_eq!(recovery.resume, std::slice::from_ref(&run));
        assert_eq!(place.send(&run).text, job.message);
    }

    #[test]
    fn skips_it_when_it_is_too_late() {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        place.store.start_preparing(&run).unwrap();
        let recovery = place.open_again(at(26));
        assert!(recovery.resume.is_empty());
        // What was already made is removed.
        assert_eq!(recovery.delete, std::slice::from_ref(&run));
        let info = place.job(&job).last_runs.remove(0);
        assert_eq!((info.state, info.session), (RunState::Skipped, None));
        assert!(info.reason.unwrap().contains("10 minutes"));
        assert_eq!(place.store.take_message(&run, at(26)).unwrap(), None);
        assert!(place.store.details(&run).unwrap().unwrap().delete_anyway);

        // By hand, the time counts from that moment.
        let id = Id::random();
        place.run_now(&id, &job.id);
        assert_eq!(place.open_again(at(9)).resume, std::slice::from_ref(&id));
        assert_eq!(place.open_again(at(12)).delete.len(), 2);
    }

    /// What the user wants now is not too late, whatever the planned time was.
    #[test]
    fn never_skips_a_run_that_the_user_went_on_with() {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        // Stopped before the agent got the task, and continued hours later.
        let stopped = RunChange::because(RunState::Interrupted, "you stopped it");
        place.set(&run, &step(SessionState::Ready, stopped));
        let next = Change::to(SessionState::Preparing);
        let said = place.store.go_on(&run, &next, "go on", at(300)).unwrap();
        assert_eq!(said, Said::New);
        let recovery = place.open_again(at(301));
        assert_eq!(recovery.resume, std::slice::from_ref(&run));
        assert!(recovery.delete.is_empty());
        assert_eq!(place.send(&run).text, job.message);
    }

    /// The message of the job is never sent again. The agent gets another one.
    #[test]
    fn asks_the_agent_to_finish_what_it_may_have_begun() {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        place.store.prepared(&run, "abc").unwrap();
        let _ = place.send(&run);
        // Much later. It is not skipped, because it has begun.
        let recovery = place.open_again(at(600));
        assert_eq!(recovery.resume, std::slice::from_ref(&run));
        assert_eq!(
            place.state(&run),
            (RunState::Working, SessionState::Working)
        );
        let message = place.send(&run);
        assert!(message.text.contains("Do not repeat"), "{message:?}");
        assert_eq!(place.store.take_message(&run, at(600)).unwrap(), None);
    }

    #[test]
    fn does_the_same_when_the_agent_had_a_question() {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        let _ = place.send(&run);
        let nothing = serde_json::from_str("{\"id\":\"1\"}").unwrap();
        place.store.ask(&run, nothing, Vec::new(), at(16)).unwrap();
        assert_eq!(place.state(&run).0, RunState::NeedsYou);
        assert_eq!(place.open_again(at(600)).resume.len(), 1);
        assert!(place.send(&run).text.contains("Do not repeat"));
    }

    /// The user stopped it, and the machine died before the agent reacted.
    #[test]
    fn keeps_a_run_stopped_that_the_user_stopped() {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        let _ = place.send(&run);
        place.store.stop_run(&run).unwrap();
        assert!(place.open_again(at(16)).resume.is_empty());
        assert_eq!(
            place.state(&run),
            (RunState::Interrupted, SessionState::Interrupted)
        );
        // It is forgotten as soon as the user goes on.
        let next = Change::to(SessionState::Working);
        place.store.go_on(&run, &next, "go on", at(17)).unwrap();
        let _ = place.send(&run);
        assert_eq!(place.open_again(at(18)).resume.len(), 1);
    }

    /// Somebody wrote it and is there, so nothing is hidden from them.
    #[test]
    fn asks_the_user_about_a_message_that_the_user_wrote() {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        let message = place.send(&run);
        let end = Change::to(SessionState::Interrupted);
        let unknown = MessageEnd::Unknown;
        place
            .store
            .finish(&message.receipt, unknown, &[], &end, at(16))
            .unwrap();
        let working = Change::to(SessionState::Working);
        let said = place
            .store
            .say(&run, &Id::random(), "and more", &[], &working, at(17));
        assert_eq!(said.unwrap(), Said::New);
        assert_eq!(place.send(&run).text, "and more");
        assert!(place.open_again(at(18)).resume.is_empty());
        assert_eq!(place.state(&run).0, RunState::Interrupted);
        let (_, entries) = place.store.read(&run, 0, 1000).unwrap().unwrap();
        let last = format!("{:?}", entries.last().unwrap());
        let expected = "unknown: and more, waiting: [], the run waits";
        assert!(last.contains(expected), "{last}");
    }

    /// Something that kills the daemon every time must not go on for ever.
    #[test]
    fn stops_after_the_third_time_in_a_row() {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        for _ in 0..3 {
            let _ = place.send(&run);
            assert_eq!(place.open_again(at(16)).resume.len(), 1);
        }
        let _ = place.send(&run);
        assert!(place.open_again(at(16)).resume.is_empty());
        assert_eq!(
            place.state(&run),
            (RunState::Interrupted, SessionState::Interrupted)
        );
        // It waits for the user, also after the next start.
        assert!(place.open_again(at(16)).resume.is_empty());
        let next = Change::to(SessionState::Working);
        assert_eq!(
            place.store.go_on(&run, &next, "go on", at(17)).unwrap(),
            Said::New
        );
        // The user looked at it, so the counting begins again.
        let _ = place.send(&run);
        assert_eq!(place.open_again(at(18)).resume.len(), 1);
    }

    #[test]
    fn goes_on_with_the_step_after_the_work() {
        for state in [RunState::Checking, RunState::Committing, RunState::Pushing] {
            let (mut place, job) = Place::with_job("nightly");
            let run = place.started(&job, at(15));
            let message = place.send(&run);
            let done = MessageEnd::Done;
            place
                .store
                .finish(&message.receipt, done, &[], &to(state), at(20))
                .unwrap();
            for _ in 0..3 {
                let recovery = place.open_again(at(600));
                assert_eq!(recovery.resume, std::slice::from_ref(&run));
                assert!(recovery.reopen_work.is_empty());
                assert_eq!(place.state(&run), (state, SessionState::Working));
            }
            let reopen = if state == RunState::Pushing {
                &[][..]
            } else {
                std::slice::from_ref(&run)
            };
            for _ in 0..2 {
                let recovery = place.open_again(at(600));
                assert!(recovery.resume.is_empty());
                assert_eq!(recovery.reopen_work, reopen);
                if !reopen.is_empty() {
                    assert_eq!(place.state(&run), (state, SessionState::Working));
                }
            }
            place.store.finish_reopening(&run, &[], at(600)).unwrap();
            let found = place.store.run(&run).unwrap().unwrap();
            assert_eq!(found.again, Some(state));
            let end = if state == RunState::Checking {
                RunState::Interrupted
            } else {
                RunState::Failed
            };
            assert_eq!(found.info.state, end);
        }
    }
}

/// Everything that the file for the last changes holds.
fn log_has(folder: &std::path::Path, word: &str) -> bool {
    let log = std::fs::read(folder.join("daemon.db-wal")).unwrap_or_default();
    log.windows(word.len()).any(|part| part == word.as_bytes())
}

/// SQLite cannot empty its file for the last changes while somebody reads. So it is
/// done later, at the latest by the next daemon.
#[test]
fn a_reader_does_not_leave_deleted_text_in_the_log() {
    for (removes_job, by_the_next_one) in
        [(true, false), (true, true), (false, false), (false, true)]
    {
        let (mut place, job) = Place::with_job("nightly");
        let folder = place.folder.path().to_owned();
        let session = place.started(&job, at(15));
        place.set(&session, &Change::to(SessionState::Ready));
        assert_eq!(place.say(&session, "the private text"), Said::New);
        let word = if removes_job {
            &*job.message
        } else {
            "the private text"
        };
        assert!(log_has(&folder, word));
        let mut reader = rusqlite::Connection::open(folder.join("daemon.db")).unwrap();
        let reads = reader.transaction().unwrap();
        let count = reads.query_row("SELECT count(*) FROM jobs", [], |row| row.get(0));
        assert_eq!(count, Ok(1));
        if removes_job {
            assert!(place.store.remove_job(&job.id).unwrap());
        } else {
            place.store.start_deleting(&session, true, at(20)).unwrap();
            place.store.forget(&session).unwrap();
        }
        // Nobody waits for the reader a second time.
        let began = std::time::Instant::now();
        place.store.clear_deleted_text().unwrap();
        assert!(began.elapsed() < std::time::Duration::from_secs(1));
        assert!(log_has(&folder, word));
        drop(reads);
        if by_the_next_one {
            // A killed daemon does not close the file.
            let next = DaemonStore::open(&folder.join("daemon.db")).unwrap();
            std::mem::forget(std::mem::replace(&mut place.store, next));
        }
        place.store.clear_deleted_text().unwrap();
        assert!(!log_has(&folder, word));
    }
}

/// A talk that was not sent waits until the run is over. Otherwise the answer would
/// be published with the work.
#[test]
fn a_waiting_talk_never_gets_into_a_run() {
    let mut place = Place::new();
    let mut job = job("nightly");
    job.check = true;
    place.store.add_job(&job, false, at(0)).unwrap();
    let run = place.started(&job, at(15));
    let task = place.send(&run);
    let mut failed = RunChange::because(RunState::Failed, "it could not be committed");
    failed.again = Some(RunState::Committing);
    place.done(&task, &[], &step(SessionState::Failed, failed));
    assert_eq!(place.say(&run, "a talk"), Said::New);
    place.set(&run, &Change::to(SessionState::Failed));

    let retried = place.store.retry_run(&run, "again", at(30)).unwrap();
    assert!(matches!(retried, Retried::Yes(_)));
    assert_eq!(place.store.take_message(&run, at(31)).unwrap(), None);
    let mut repair = RunChange::to(RunState::Working);
    repair.failed_check = true;
    repair.message = Some("the check says no".into());
    place.set(&run, &step(SessionState::Working, repair));
    assert_eq!(
        place.store.ready_messages(&run).unwrap(),
        ["the check says no"]
    );
    // The user wrote the oldest one, but it is not the next one.
    assert!(!place.store.may_begin_again(&run).unwrap());
    let message = place.send(&run);
    assert_eq!(message.text, "the check says no");

    // The daemon dies. The run goes on by itself, and the talk still waits.
    drop(message);
    assert_eq!(place.open_again(at(32)).resume, std::slice::from_ref(&run));
    let message = place.send(&run);
    assert_ne!(message.text, "a talk");
    assert_eq!(place.store.take_message(&run, at(33)).unwrap(), None);
    let end = step(SessionState::Ready, RunChange::to(RunState::Finished));
    place.done(&message, &[], &end);

    assert_eq!(place.store.waiting_from_user(&run).unwrap(), ["a talk"]);
    assert_eq!(place.go_on(&run), Said::New);
    assert_eq!(place.send(&run).text, "a talk");
    assert_eq!(place.state(&run).0, RunState::Finished);
}

/// The branch may be on the remote, and only the run can still say so.
#[test]
fn a_stopped_push_is_remembered_when_the_session_is_deleted() {
    for state in [RunState::Pushing, RunState::Interrupted, RunState::Failed] {
        let (mut place, job) = Place::with_job("nightly");
        let run = place.started(&job, at(15));
        let mut change = RunChange::to(state);
        if state != RunState::Pushing {
            change = RunChange::because(state, "it stopped");
            change.again = Some(RunState::Pushing);
        }
        place.set(&run, &step(SessionState::Ready, change));
        place.store.start_deleting(&run, true, at(20)).unwrap();
        place.store.forget(&run).unwrap();
        let runs = place.store.runs_to_remove(&job.id).unwrap();
        assert_eq!(runs.len(), 1, "{state:?}");
        assert_eq!(runs[0].again, Some(RunState::Pushing), "{state:?}");
    }
}
