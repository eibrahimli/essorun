use super::*;
use crate::clock::{DAY, MINUTE};
use essorun_core::api::{ProjectSettings, SessionInfo, SessionState};

mod jobs;

#[test]
fn a_silent_daemon_times_out_and_only_an_explicit_retry_reuses_the_message_id() {
    use essorun_core::api::{Reply, Request};
    use futures::{FutureExt as _, future, stream};
    use gpui_kit::{AppContext as _, TestAppContext};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Silent(Mutex<Vec<Request>>);

    impl Daemon for Silent {
        fn request(
            &self,
            request: Request,
        ) -> future::BoxFuture<'static, crate::daemon::Result<Reply>> {
            self.0.lock().unwrap().push(request);
            future::pending().boxed()
        }

        fn watch(&self) -> stream::BoxStream<'static, crate::daemon::Result<News>> {
            stream::pending().boxed()
        }

        fn follow(
            &self,
            _: Id,
            _: u64,
        ) -> stream::BoxStream<'static, crate::daemon::Result<Vec<Entry>>> {
            stream::pending().boxed()
        }

        fn see_run(
            &self,
            _: Id,
            _: Moment,
        ) -> future::BoxFuture<'static, crate::daemon::Result<Reply>> {
            future::pending().boxed()
        }
    }

    let daemon = Arc::new(Silent::default());
    let key = Key {
        machine: MachineId("local".into()),
        id: Id::random(),
    };
    let draft = DraftKey::Session(key.clone());
    let text = "Keep my message.";
    let cx = TestAppContext::single();
    let state = cx.update(|cx| {
        cx.new(|cx| {
            AppState::new(
                Clock::manual(Moment(0), jiff::tz::TimeZone::UTC),
                Memory::default(),
                None,
                vec![(key.machine.clone(), "Mac".into(), daemon.clone())],
                cx,
            )
        })
    });
    let send =
        || cx.update(|cx| state.update(cx, |state, cx| state.say(key.clone(), text.into(), cx)));
    send();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(29));
    cx.update(|cx| assert_eq!(state.read(cx).delivery(&draft), Some(&Delivery::Sending)));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(
            state.delivery(&draft),
            Some(&Delivery::NotSent(Failure::NoAnswer))
        );
        assert_eq!(state.draft(&draft), text);
        assert!(state.unconfirmed(&draft).is_some());
    });
    assert_eq!(daemon.0.lock().unwrap().len(), 1);
    send();
    cx.run_until_parked();
    let requests = daemon.0.lock().unwrap();
    let [Request::Say { id, .. }, Request::Say { id: retried, .. }] = requests.as_slice() else {
        panic!("one send and one retry");
    };
    assert_eq!(id, retried);
}

fn row(
    machine: &MachineId,
    title: &str,
    state: SessionState,
    changed: Moment,
    archived: bool,
    job: bool,
) -> SessionRow {
    let key = Key {
        machine: machine.clone(),
        id: Id::random(),
    };
    SessionRow {
        session: Session {
            info: SessionInfo {
                permission: None,
                queue: Default::default(),
                new_worktree: true,
                id: key.id.clone(),
                project: "shop".into(),
                title: title.into(),
                agent: "codex".into(),
                state,
                archived,
                created: changed,
                changed,
                branch: "shop".into(),
                workspace: Default::default(),
                newest: 0,
                run: job.then(Id::random),
                settings: Default::default(),
            },
            changed_files: Some(1),
            mode: None,
        },
        key,
        since: changed,
    }
}

#[test]
fn the_list_expires_earlier_sessions_and_groups_machines_by_project_name() {
    let clock = Clock::manual(Moment(DAY * 2), jiff::tz::TimeZone::UTC);
    let now = clock.now();
    let mut vps = Machine::new(MachineId("vps".into()), "VPS".into());
    let mut mac = Machine::new(MachineId("mac".into()), "Mac".into());
    let project = ProjectSettings {
        name: "shop".into(),
        folder: Default::default(),
        main_branch: None,
        copy: Vec::new(),
        setup: None,
        check: None,
    };
    vps.projects.push(project.clone());
    mac.projects.push(project);
    for one in [
        row(
            &vps.id,
            "Old but open",
            SessionState::Working,
            Moment(now.0 - 2 * DAY),
            false,
            false,
        ),
        row(
            &vps.id,
            "Old failure",
            SessionState::Failed,
            Moment(now.0 - 2 * DAY),
            false,
            false,
        ),
        row(
            &vps.id,
            "Yesterday",
            SessionState::Ready,
            Moment(now.0 - DAY + 1),
            false,
            false,
        ),
        row(&vps.id, "Archived", SessionState::Ready, now, true, false),
        row(
            &vps.id,
            "Job session",
            SessionState::Ready,
            now,
            false,
            true,
        ),
    ] {
        vps.sessions.insert(one.key.id.clone(), one);
    }
    let machines = [vps, mac];
    let memory = Memory::default();
    let projects = catalogue::projects(&machines, &memory, now);
    assert_eq!(projects[0].machines.len(), 2);
    assert_eq!(
        projects[0]
            .sessions
            .iter()
            .map(|one| one.session.info.title.as_str())
            .collect::<Vec<_>>(),
        ["Old failure", "Old but open", "Yesterday"]
    );
    let after = catalogue::projects(&machines, &memory, Moment(now.0 + 1));
    assert_eq!(after[0].sessions.len(), 2);
    let project = catalogue::project_sessions(&machines, "shop");
    assert_eq!(
        (
            project.open.len(),
            project.earlier.len(),
            project.archived.len()
        ),
        (1, 2, 1)
    );
    assert_eq!(
        project.earlier[0].files().as_deref(),
        Some("1 file changed")
    );
    assert_eq!(
        project.earlier[1].files().as_deref(),
        Some("Stopped with an error")
    );
}

#[test]
fn the_most_recent_question_is_first_and_dates_use_the_shared_clock() {
    let clock = Clock::manual(Moment(DAY * 2), jiff::tz::TimeZone::UTC);
    let mut machine = Machine::new(MachineId("mac".into()), "Mac".into());
    for (name, minutes) in [("First", 12), ("Second", 2)] {
        let row = row(
            &machine.id,
            name,
            SessionState::NeedsYou,
            Moment(clock.now().0 - MINUTE * minutes),
            false,
            false,
        );
        machine.sessions.insert(row.key.id.clone(), row);
    }
    let machines = [machine];
    let needs = catalogue::needs_you(&machines);
    assert_eq!(needs[0].time(&clock), "2 min");
    assert_eq!(needs[1].time(&clock), "12 min");
    let project = catalogue::project_sessions(&machines, "shop");
    assert_eq!(project.open[0].time(&clock), "needs you, 12 min");
    clock.advance(Duration::from_secs(60));
    assert_eq!(needs[0].time(&clock), "3 min");
    assert_eq!(clock.date(Moment(DAY)), "Yesterday");
    assert_eq!(clock.date(Moment(0)), "1 Jan");
}

#[test]
fn long_times_use_hours_and_days_and_another_day_is_named() {
    let clock = Clock::manual(Moment(DAY * 2 + MINUTE * 300), jiff::tz::TimeZone::UTC);
    for (minutes, text) in [
        (59, "59 min"),
        (60, "1 h"),
        (1439, "23 h"),
        (1440, "1 day"),
        (2880, "2 days"),
    ] {
        let since = Moment(clock.now().0 - minutes * MINUTE);
        assert_eq!(crate::clock::age(since, clock.now()), text);
    }
    assert_eq!(clock.time(Moment(DAY * 2 + MINUTE * 252)), "04:12");
    assert_eq!(clock.time(Moment(DAY + MINUTE * 252)), "2 Jan 04:12");
}

#[test]
fn a_failed_session_shows_when_it_failed_until_midnight_adds_the_date() {
    let failed = Moment(DAY + 781 * MINUTE);
    let clock = Clock::manual(Moment(DAY + 900 * MINUTE), jiff::tz::TimeZone::UTC);
    let mut machine = Machine::new(MachineId("mac".into()), "Mac".into());
    let mut row = row(
        &machine.id,
        "Fix it",
        SessionState::Failed,
        failed,
        false,
        false,
    );
    row.session.info.changed = clock.now();
    machine.sessions.insert(row.key.id.clone(), row);
    let machines = [machine];
    let needs = catalogue::needs_you(&machines);
    let [Need::Session(row)] = needs.as_slice() else {
        panic!("one failed session");
    };
    assert_eq!(row.short_time(&clock), "13:01");
    assert_eq!(needs[0].time(&clock), "failed 13:01");
    assert_eq!(
        catalogue::next_change(&machines, &clock),
        Some(Moment(2 * DAY))
    );
    clock.advance(Duration::from_secs(10 * 60 * 60));
    assert_eq!(row.short_time(&clock), "2 Jan 13:01");
    assert_eq!(needs[0].time(&clock), "failed 2 Jan 13:01");
    assert_eq!(
        catalogue::next_change(&machines, &clock),
        Some(Moment(3 * DAY))
    );
}

#[test]
fn waiting_jobs_need_the_user_and_their_time_is_refreshed() {
    let clock = Clock::manual(Moment(DAY * 2), jiff::tz::TimeZone::UTC);
    let mut machine = Machine::new(MachineId("mac".into()), "Mac".into());
    for state in [
        SessionState::NeedsYou,
        SessionState::Interrupted,
        SessionState::Working,
    ] {
        let row = row(&machine.id, "Job", state, clock.now(), false, true);
        machine.sessions.insert(row.key.id.clone(), row);
    }
    let machines = [machine];
    assert_eq!(catalogue::needs_you(&machines).len(), 2);
    assert_eq!(
        catalogue::next_change(&machines, &clock),
        Some(Moment(clock.now().0 + MINUTE))
    );
}

#[test]
fn a_mac_keeps_its_picture_with_a_longer_name() {
    for (name, mac) in [("Mac", true), ("Mac mini", true), ("Machine 2", false)] {
        assert_eq!(
            Machine::new(MachineId("a".into()), name.into()).is_mac(),
            mac
        );
    }
}

#[test]
fn a_session_keeps_the_time_of_its_state_when_its_machine_comes_back() {
    let old = row(
        &MachineId("vps".into()),
        "Long work",
        SessionState::Working,
        Moment(0),
        false,
        false,
    );
    let mut session = old.session.clone();
    session.info.changed = Moment(5 * MINUTE);
    assert_eq!(since(Some(&old), &session), Moment(0));
    session.info.state = SessionState::NeedsYou;
    assert_eq!(since(Some(&old), &session), Moment(5 * MINUTE));
}

#[test]
fn a_paused_watch_can_retry_now_and_on_wake() {
    use futures::{
        future::BoxFuture,
        stream::{self, BoxStream},
    };
    use gpui_kit::{AppContext as _, TestAppContext};
    use std::{collections::VecDeque, sync::Mutex};

    type Watch = mpsc::UnboundedReceiver<crate::daemon::Result<News>>;
    struct TestDaemon(Mutex<VecDeque<Watch>>);

    impl Daemon for TestDaemon {
        fn request(
            &self,
            _: essorun_core::api::Request,
        ) -> BoxFuture<'static, crate::daemon::Result<essorun_core::api::Reply>> {
            panic!("watch uses its own line");
        }

        fn follow(&self, _: Id, _: u64) -> BoxStream<'static, crate::daemon::Result<Vec<Entry>>> {
            stream::pending().boxed()
        }

        fn watch(&self) -> BoxStream<'static, crate::daemon::Result<News>> {
            self.0
                .lock()
                .unwrap()
                .pop_front()
                .expect("one stream per try")
                .boxed()
        }

        fn see_run(
            &self,
            _: Id,
            _: Moment,
        ) -> BoxFuture<'static, crate::daemon::Result<essorun_core::api::Reply>> {
            panic!("watch cannot mark a run seen");
        }
    }

    let (first, failed) = mpsc::unbounded();
    let (second, refused) = mpsc::unbounded();
    let (online, third) = mpsc::unbounded();
    let daemon = Arc::new(TestDaemon(Mutex::new(VecDeque::from([
        failed, refused, third,
    ]))));
    let id = MachineId("mac".into());
    let cx = TestAppContext::single();
    let state = cx.update(|cx| {
        cx.new(|cx| {
            AppState::new(
                Clock::manual(Moment(0), jiff::tz::TimeZone::UTC),
                Memory::default(),
                None,
                vec![(id.clone(), "Mac".into(), daemon.clone())],
                cx,
            )
        })
    });
    first.unbounded_send(Err(Failure::Offline)).unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let machine = state.machine(&id).unwrap();
            assert_eq!(machine.failure, Some(Failure::Offline));
            assert!(!machine.asking);
            state.try_again(&id, cx);
            state.try_again(&id, cx);
            state.wake(cx);
            assert!(state.machine(&id).unwrap().asking);
        })
    });
    cx.run_until_parked();
    assert_eq!(daemon.0.lock().unwrap().len(), 1);
    let problem = essorun_core::api::Problem::other("please update the daemon");
    second
        .unbounded_send(Err(Failure::Refused(problem.clone())))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert_eq!(
                state.machine(&id).unwrap().failure,
                Some(Failure::Refused(problem))
            );
            state.wake(cx);
        })
    });
    online
        .unbounded_send(Ok(News::Snapshot(snapshot(vec![
            project("shop"),
            project("billing"),
        ]))))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let machine = state.read(cx).machine(&id).unwrap();
        assert!(machine.connected);
        assert!(!machine.asking);
        assert_eq!(machine.failure, None);
    });
    cx.executor().advance_clock(LONGEST_PAUSE);
    cx.run_until_parked();

    let changes = std::rc::Rc::new(std::cell::Cell::new(0));
    let _observe = cx.update(|cx| {
        cx.subscribe(&state, {
            let changes = changes.clone();
            move |_, change: &Change, _| {
                if matches!(change, Change::Catalogue) {
                    changes.set(changes.get() + 1);
                }
            }
        })
    });
    let mut shop = project("shop");
    shop.main_branch = Some("release".into());
    let mut newer = status();
    newer.warnings.push("Disk is almost full.".into());
    online
        .unbounded_send(Ok(News::Snapshot(snapshot(vec![
            project("billing"),
            project("shop"),
        ]))))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let machine = state.read(cx).machine(&id).unwrap();
        assert_eq!(machine.projects, [project("shop"), project("billing")]);
    });
    for news in [
        News::Project(shop.clone()),
        News::Project(project("website")),
        News::ProjectDeleted("billing".into()),
        News::Status(newer.clone()),
    ] {
        online.unbounded_send(Ok(news)).unwrap();
    }
    cx.run_until_parked();
    cx.update(|cx| {
        let machine = state.read(cx).machine(&id).unwrap();
        assert_eq!(machine.projects, [shop, project("website")]);
        assert_eq!(machine.status.as_ref(), Some(&newer));
        assert_eq!(changes.get(), 5);
    });
}

fn project(name: &str) -> ProjectSettings {
    ProjectSettings {
        name: name.into(),
        folder: Default::default(),
        main_branch: None,
        copy: Vec::new(),
        setup: None,
        check: None,
    }
}

fn status() -> essorun_core::api::Status {
    essorun_core::api::Status {
        version: "test".into(),
        agents: Vec::new(),
        sessions_working: 0,
        sessions_open: 0,
        warnings: Vec::new(),
        server: None,
    }
}

fn snapshot(projects: Vec<ProjectSettings>) -> crate::daemon::Snapshot {
    crate::daemon::Snapshot {
        status: status(),
        modes: Default::default(),
        projects,
        sessions: Vec::new(),
        jobs: Vec::new(),
    }
}

#[test]
fn unknown_seen_runs_only_show_when_the_user_is_needed() {
    use essorun_core::{
        api::{JobInfo, JobResult, JobSettings, RunInfo, RunState},
        schedule::{Repeat, Schedule},
    };
    let mut machine = Machine::new(MachineId("mac".into()), "Mac".into());
    let job = Id::random();
    let waiting = row(
        &machine.id,
        "Waiting session",
        SessionState::NeedsYou,
        Moment(0),
        false,
        true,
    );
    let with_session = waiting.key.id.clone();
    machine.sessions.insert(with_session.clone(), waiting);
    let runs = [
        (RunState::Finished, None),
        (RunState::Failed, None),
        (RunState::NeedsYou, Some(with_session)),
        (RunState::Interrupted, None),
    ]
    .map(|(state, session)| RunInfo {
        id: Id::random(),
        job: job.clone(),
        planned: None,
        created: Moment(0),
        ended: None,
        state,
        reason: None,
        session,
        branch: None,
        commit: None,
        pushed: false,
        pull_request: None,
    });
    machine.jobs.insert(
        job.clone(),
        crate::daemon::Job {
            unseen: None,
            info: JobInfo {
                job: JobSettings {
                    id: job,
                    name: "Checks".into(),
                    project: "shop".into(),
                    agent: "codex".into(),
                    message: "Run the checks".into(),
                    settings: Default::default(),
                    schedule: Schedule {
                        repeat: Repeat::Daily {
                            time: "03:00".parse().unwrap(),
                        },
                        zone: "UTC".into(),
                    },
                    result: JobResult::Commit,
                    check: false,
                    permission: None,
                },
                paused: false,
                next: None,
                last_runs: runs.into(),
                active_run: None,
            },
        },
    );
    assert!(
        matches!(catalogue::needs_you(&[machine]).as_slice(), [Need::Session(_), Need::Run { run, .. }] if run.state == RunState::Interrupted)
    );
}

mod reviews {
    use super::*;
    use essorun_core::api::{NewSession, Problem, Reply, Request};
    use futures::{FutureExt as _, channel::oneshot, future::BoxFuture, stream::BoxStream};
    use gpui_kit::{AppContext as _, TestAppContext};
    use std::{collections::VecDeque, sync::Mutex};

    type Answer = oneshot::Sender<crate::daemon::Result<Reply>>;

    #[derive(Default)]
    pub struct DaemonReplies(
        Mutex<VecDeque<(Request, Answer)>>,
        pub Mutex<VecDeque<(Id, Moment, Answer)>>,
    );

    impl Daemon for DaemonReplies {
        fn request(&self, request: Request) -> BoxFuture<'static, crate::daemon::Result<Reply>> {
            let (send, receive) = oneshot::channel();
            self.0.lock().unwrap().push_back((request, send));
            async move { receive.await.unwrap() }.boxed()
        }

        fn follow(&self, _: Id, _: u64) -> BoxStream<'static, crate::daemon::Result<Vec<Entry>>> {
            futures::stream::pending().boxed()
        }

        fn watch(&self) -> BoxStream<'static, crate::daemon::Result<News>> {
            futures::stream::pending().boxed()
        }

        fn see_run(
            &self,
            run: Id,
            ended: Moment,
        ) -> BoxFuture<'static, crate::daemon::Result<Reply>> {
            let (send, receive) = oneshot::channel();
            self.1.lock().unwrap().push_back((run, ended, send));
            async move { receive.await.unwrap() }.boxed()
        }
    }

    pub struct Desktop {
        pub cx: TestAppContext,
        pub state: gpui_kit::Entity<AppState>,
        pub daemon: Arc<DaemonReplies>,
        pub machine: MachineId,
    }

    impl Desktop {
        pub fn new() -> Self {
            Self::with(Memory::default(), Vec::new())
        }

        /// Starts the app with what it remembers.
        pub fn with(memory: Memory, jobs: Vec<crate::daemon::Job>) -> Self {
            let clock = Clock::manual(Moment(0), jiff::tz::TimeZone::UTC);
            Self::at(clock, memory, jobs)
        }

        pub fn at(clock: Clock, memory: Memory, jobs: Vec<crate::daemon::Job>) -> Self {
            let cx = TestAppContext::single();
            let daemon = Arc::new(DaemonReplies::default());
            let machine = crate::local::Local::id();
            let state = cx.update(|cx| {
                cx.new(|cx| {
                    AppState::new(
                        clock,
                        memory,
                        None,
                        vec![(machine.clone(), "Mac".into(), daemon.clone())],
                        cx,
                    )
                })
            });
            let app = Self {
                cx,
                state,
                daemon,
                machine,
            };
            let mut first = snapshot(vec![project("shop")]);
            first.jobs = jobs;
            app.news(News::Snapshot(first));
            app
        }

        pub fn update<R>(
            &self,
            action: impl FnOnce(&mut AppState, &mut Context<AppState>) -> R,
        ) -> R {
            self.cx.update(|cx| self.state.update(cx, action))
        }

        pub fn read<R>(&self, read: impl FnOnce(&AppState) -> R) -> R {
            self.cx.run_until_parked();
            self.cx.read(|cx| read(self.state.read(cx)))
        }

        pub fn news(&self, news: News) {
            self.update(|state, cx| state.news(&self.machine, Ok(news), cx));
        }

        pub fn request(&self) -> (Request, Answer) {
            self.cx.run_until_parked();
            self.daemon
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("a daemon request")
        }

        pub fn requests(&self) -> usize {
            self.cx.run_until_parked();
            self.daemon.0.lock().unwrap().len()
        }
    }

    #[test]
    fn a_new_failure_can_retry_even_when_the_watch_only_saw_failed() {
        let app = Desktop::new();
        let mut row = row(
            &app.machine,
            "A session",
            SessionState::Failed,
            Moment(0),
            false,
            false,
        );
        let key = &row.key;
        let entry = |number, state, reason| Entry {
            number,
            at: Moment(0),
            item: Item::State { state, reason },
        };
        let reason = "The connector is not installed in connectors/codex-acp. The message \"Check it\" was not sent and still waits. It goes to the agent before your next one. Continue to send it now, or cancel to drop it.";
        for number in [1, 3, 5] {
            row.session.info.newest = number;
            app.news(News::Session(row.session.clone()));
            app.update(|state, cx| {
                state.histories.entry(key.clone()).or_default();
                let mut batch = Vec::new();
                if number > 1 {
                    batch.push(entry(number - 1, SessionState::Working, None));
                }
                batch.push(entry(number, SessionState::Failed, Some(reason.into())));
                assert!(state.history_batch(key, Ok(batch), cx));
                let problem = state.start_problem(key).unwrap();
                assert_eq!(problem.entry, number);
                assert!(problem.agent && problem.connector_missing);
                assert_eq!(problem.command, Some("essorun connectors install"));
                state.retry_start(key.clone(), 1, cx);
                state.retry_start(key.clone(), number, cx);
            });
            let (request, answer) = app.request();
            assert!(matches!(request, Request::Continue { session } if session == key.id));
            answer.send(Ok(Reply::Done)).unwrap();
            app.read(|state| {
                assert_eq!(
                    state.operation(&Operation::RetryStart(key.clone(), number)),
                    Some(&Delivery::Sent)
                )
            });
            assert!(app.daemon.0.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn ordered_history_clears_a_stop_when_news_only_saw_working() {
        for reply_first in [false, true] {
            let app = Desktop::new();
            let mut row = row(
                &app.machine,
                "A session",
                SessionState::Working,
                Moment(0),
                false,
                false,
            );
            let key = &row.key;
            let operation = Operation::Stop(key.clone());
            let entry = |number, state| Entry {
                number,
                at: Moment(0),
                item: Item::State {
                    state,
                    reason: None,
                },
            };
            row.session.info.newest = 3;
            app.news(News::Session(row.session.clone()));
            app.update(|state, cx| {
                state.histories.entry(key.clone()).or_default();
                state.stop(key.clone(), cx);
            });
            let (request, first_reply) = app.request();
            assert!(matches!(request, Request::Cancel { session } if session == key.id));
            let late_reply = if reply_first {
                first_reply.send(Ok(Reply::Done)).unwrap();
                None
            } else {
                Some(first_reply)
            };

            app.update(|state, cx| {
                assert!(state.history_batch(
                    key,
                    Ok(vec![
                        entry(1, SessionState::Working),
                        entry(2, SessionState::Ready),
                        entry(3, SessionState::Working),
                    ]),
                    cx,
                ));
            });
            app.read(|state| {
                let expected = if reply_first {
                    Delivery::Sent
                } else {
                    Delivery::Sending
                };
                assert_eq!(state.operation(&operation), Some(&expected));
            });

            row.session.info.newest = 5;
            app.news(News::Session(row.session.clone()));
            app.update(|state, cx| {
                assert!(state.history_batch(
                    key,
                    Ok(vec![
                        entry(4, SessionState::Ready),
                        entry(5, SessionState::Working)
                    ]),
                    cx,
                ));
                assert_eq!(state.operation(&operation), None);
                state.stop(key.clone(), cx);
            });
            let (request, second_reply) = app.request();
            assert!(matches!(request, Request::Cancel { session } if session == key.id));
            if let Some(reply) = late_reply {
                reply.send(Ok(Reply::Done)).unwrap();
            }
            app.read(|state| assert_eq!(state.operation(&operation), Some(&Delivery::Sending)));
            second_reply.send(Ok(Reply::Done)).unwrap();
            app.read(|state| assert_eq!(state.operation(&operation), Some(&Delivery::Sent)));
        }
    }

    #[test]
    fn a_start_reply_names_the_tab_and_never_overwrites_news() {
        for news_first in [false, true] {
            let app = Desktop::new();
            app.update(|state, cx| {
                let draft = state.new_tab(Place::Current, cx);
                state.start(
                    draft,
                    app.machine.clone(),
                    NewSession {
                        permission: None,
                        id: Id::random(),
                        project: "shop".into(),
                        agent: "codex".into(),
                        message: "Check it".into(),
                        files: Vec::new(),
                        new_worktree: true,
                        settings: Default::default(),
                    },
                    cx,
                );
            });
            let (Request::Start(request), answer) = app.request() else {
                panic!("start request")
            };
            let mut session = row(
                &app.machine,
                "Check it",
                SessionState::Preparing,
                Moment(0),
                false,
                false,
            )
            .session;
            session.info.id = request.id.clone();
            let mut newer = session.clone();
            newer.info.title = "Renamed from the terminal".into();
            newer.info.state = SessionState::Working;
            if news_first {
                app.news(News::Session(newer.clone()));
            }
            answer.send(Ok(Reply::Session(session.info))).unwrap();
            app.read(|state| {
                let Tab::Session(key) = state.tabs().active_part().active() else {
                    panic!("session tab")
                };
                assert_eq!(key.id, request.id);
                assert_eq!(
                    state.session_title(key),
                    if news_first {
                        &newer.info.title
                    } else {
                        "Check it"
                    }
                );
            });
            if !news_first {
                app.news(News::Session(newer.clone()));
            }
            app.read(|state| {
                let Tab::Session(key) = state.tabs().active_part().active() else {
                    panic!("session tab")
                };
                assert_eq!(state.session_title(key), newer.info.title);
                assert_eq!(
                    state.session(key).unwrap().session.info.state,
                    SessionState::Working
                );
            });
        }
    }

    #[test]
    fn a_delete_warns_about_leftover_files_with_the_reply_on_either_side_of_news() {
        for news_first in [false, true] {
            let app = Desktop::new();
            let row = row(
                &app.machine,
                "A session",
                SessionState::Ready,
                Moment(0),
                false,
                false,
            );
            let operation = Operation::Delete(row.key.clone());
            app.news(News::Session(row.session.clone()));
            app.update(|state, cx| {
                state.delete_checked(row.key.clone(), row.session.info, None, cx)
            });
            let (request, answer) = app.request();
            assert!(matches!(request, Request::DeleteReviewed(_)));
            app.read(|state| assert_eq!(state.pending_list_action(), None));
            app.cx.executor().advance_clock(Duration::from_secs(1));
            app.read(|state| assert_eq!(state.pending_list_action(), Some(&operation)));
            if news_first {
                app.news(News::SessionDeleted(row.key.id.clone()));
                app.read(|state| assert_eq!(state.operation(&operation), Some(&Delivery::Sent)));
            }
            let failure = Failure::Refused(Problem::other(
                "the session is gone, but its files could not be removed completely: permission denied. Essorun tries it again when it starts the next time",
            ));
            answer.send(Err(failure.clone())).unwrap();
            app.read(|state| {
                assert_eq!(state.pending_list_action(), None);
                assert_eq!(
                    state.operation(&operation),
                    Some(&Delivery::DeletedWithWarning(failure))
                );
            });
            if !news_first {
                app.news(News::SessionDeleted(row.key.id));
                app.read(|state| {
                    assert!(matches!(
                        state.operation(&operation),
                        Some(Delivery::DeletedWithWarning(_))
                    ))
                });
            }
        }
    }
}
