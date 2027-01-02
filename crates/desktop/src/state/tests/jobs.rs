//! Jobs against a daemon whose answers come when the test sends them.

use super::{reviews::Desktop, row, snapshot};
use crate::{
    clock::Clock,
    daemon::{Failure, Job, Key, MachineId, News, Unseen},
    memory::{JobDraftKey, JobForm, Memory},
    state::{AppState, Change, Delivery, Machine, Need, Operation, RUNS_PAGE, catalogue},
    tabs::{Place, Tab},
};
use essorun_core::{
    api::{
        Entry, Item, JobInfo, JobRemoval, JobResult, JobSettings, Moment, Problem, Reply, Request,
        RunInfo, RunState, SessionState,
    },
    id::Id,
    schedule::{Repeat, Schedule},
};
use std::{cell::Cell, rc::Rc, time::Duration};

fn settings(name: &str) -> JobSettings {
    JobSettings {
        id: Id::random(),
        name: name.into(),
        project: "shop".into(),
        agent: "codex".into(),
        message: "Run the checks.".into(),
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
    }
}

fn run(job: &JobSettings, state: RunState, ended: i64) -> RunInfo {
    RunInfo {
        id: Id::random(),
        job: job.id.clone(),
        planned: None,
        created: Moment(ended),
        ended: state.is_over().then_some(Moment(ended)),
        state,
        reason: None,
        session: None,
        branch: None,
        commit: None,
        pushed: false,
        pull_request: None,
    }
}

/// The news about a job with these runs, the newest one first.
fn news(job: &JobSettings, runs: &[RunInfo], unseen: &[RunInfo]) -> Job {
    Job {
        info: JobInfo {
            job: job.clone(),
            paused: false,
            next: None,
            last_runs: runs.iter().take(5).cloned().collect(),
            active_run: (runs.iter())
                .find(|run| !run.state.is_over())
                .cloned()
                .map(Box::new),
        },
        unseen: Some(Unseen {
            runs: unseen.to_vec(),
            count: unseen.len() as u32,
        }),
    }
}

impl Desktop {
    fn key(&self, id: &Id) -> Key {
        Key {
            machine: self.machine.clone(),
            id: id.clone(),
        }
    }

    fn job(&self, job: &JobSettings, runs: &[RunInfo], unseen: &[RunInfo]) -> Key {
        self.news(News::Job(news(job, runs, unseen)));
        self.key(&job.id)
    }

    fn needs(&self) -> Vec<Id> {
        self.read(|state| {
            let needs = state.needs_you().into_iter();
            needs
                .filter_map(|need| match need {
                    Need::Run { run, .. } => Some(run.id.clone()),
                    Need::Session(_) => None,
                })
                .collect()
        })
    }

    fn operation(&self, operation: &Operation) -> Option<Delivery> {
        self.read(|state| state.operation(operation).cloned())
    }

    /// Lets all tries of one request end without an answer.
    fn lose_answers(&self) -> Request {
        let (first, answer) = self.request();
        answer.send(Err(Failure::NoAnswer)).unwrap();
        for _ in 0..20 {
            self.cx.run_until_parked();
            self.cx.executor().advance_clock(Duration::from_millis(500));
            if self.requests() > 0 {
                let (again, answer) = self.request();
                assert_eq!(again, first);
                answer.send(Err(Failure::NoAnswer)).unwrap();
            }
        }
        first
    }
}

#[test]
fn needs_you_shows_unseen_results_and_runs_that_wait_exactly_once() {
    use RunState::*;
    let mut machine = Machine::new(MachineId("mac".into()), "Mac".into());
    let job = settings("Checks");
    let mut shown = Vec::new();
    let mut session = |state| {
        let row = row(&machine.id, "Checks", state, Moment(0), false, true);
        let id = row.key.id.clone();
        machine.sessions.insert(id.clone(), row);
        Some(id)
    };
    // This question is in the list as a session already.
    let mut asked = run(&job, NeedsYou, 1);
    asked.session = session(SessionState::NeedsYou);
    // After a stop the conversation is ready, and only the run waits.
    let mut stopped = run(&job, Interrupted, 90);
    stopped.session = session(SessionState::Ready);
    let last: Vec<_> = [Skipped, NothingChanged, Finished, Failed]
        .into_iter()
        .map(|state| run(&job, state, 80))
        .chain([stopped.clone()])
        .collect();
    let old = [
        run(&job, Failed, 50),
        run(&job, FinishedNotChecked, 40),
        run(&job, Finished, 60),
    ];
    let mut info = news(&job, &last, &[&last[..], &old[..]].concat());
    info.info.active_run = Some(Box::new(asked));
    // The daemon counts more than it sends.
    info.unseen.as_mut().unwrap().count = 99;
    for run in [&stopped, &last[3], &old[0], &last[2], &old[2], &old[1]] {
        shown.push(run.id.clone());
    }
    let ids = |machine: &Machine| -> (usize, Vec<Id>) {
        let machines = std::slice::from_ref(machine);
        let needs = catalogue::needs_you(machines);
        let sessions = needs
            .iter()
            .filter(|need| matches!(need, Need::Session(_)))
            .count();
        let runs = needs.iter().filter_map(|need| match need {
            Need::Run { run, .. } => Some(run.id.clone()),
            Need::Session(_) => None,
        });
        (sessions, runs.collect())
    };
    machine.jobs.insert(job.id.clone(), info.clone());
    assert_eq!(ids(&machine), (1, shown.clone()));

    // Seen or not, a stopped run stays until it goes on.
    info.unseen = Some(Unseen::default());
    machine.jobs.insert(job.id.clone(), info.clone());
    assert_eq!(ids(&machine), (1, vec![stopped.id.clone()]));
    info.unseen = None;
    machine.jobs.insert(job.id.clone(), info);
    assert_eq!(ids(&machine), (1, vec![stopped.id]));
}

#[test]
fn a_late_answer_about_an_old_end_does_not_hide_the_new_one() {
    let app = Desktop::new();
    let job = settings("Checks");
    let mut failed = run(&job, RunState::Failed, 10);
    let runs = std::slice::from_ref(&failed);
    let key = app.job(&job, runs, runs);
    let run_key = app.key(&failed.id);
    app.update(|state, cx| {
        state.open_job(key.clone(), None, Place::Current, cx);
        state.choose_job(key.clone(), None, cx);
    });
    app.cx.run_until_parked();
    assert!(app.daemon.1.lock().unwrap().is_empty());
    assert_eq!(app.needs(), [failed.id.clone()]);

    let see = || {
        app.update(|state, cx| state.choose_job(key.clone(), Some(run_key.id.clone()), cx));
        app.cx.run_until_parked();
        let mut seen = app.daemon.1.lock().unwrap();
        let (run, ended, answer) = seen.pop_front().expect("a seen run");
        assert_eq!(run, run_key.id);
        (ended, answer)
    };
    let (ended, answer) = see();
    assert_eq!(ended, Moment(10));
    failed.ended = Some(Moment(20));
    failed.state = RunState::Finished;
    let runs = std::slice::from_ref(&failed);
    app.job(&job, runs, runs);
    answer.send(Ok(Reply::Done)).unwrap();
    assert_eq!(app.needs(), [failed.id.clone()]);

    // A lost answer is asked for again, and the answer counts without any news.
    let (ended, answer) = see();
    assert_eq!(ended, Moment(20));
    answer.send(Err(Failure::NoAnswer)).unwrap();
    app.cx.run_until_parked();
    app.cx.executor().advance_clock(Duration::from_millis(500));
    app.cx.run_until_parked();
    let (_, ended, answer) = app.daemon.1.lock().unwrap().pop_front().unwrap();
    assert_eq!(ended, Moment(20));
    answer.send(Ok(Reply::Done)).unwrap();
    assert!(app.needs().is_empty());
}

#[test]
fn one_click_starts_one_run_also_after_a_lost_answer_and_a_restart() {
    let app = Desktop::new();
    let job = settings("Checks");
    let key = app.job(&job, &[], &[]);
    let operation = Operation::RunJob(key.clone());
    let start = |app: &Desktop| app.update(|state, cx| state.run_job(key.clone(), cx));
    start(&app);
    start(&app);
    let Request::RunJob { id: first, .. } = app.lose_answers() else {
        panic!("a run");
    };
    assert_eq!(
        app.operation(&operation),
        Some(Delivery::NotSent(Failure::NoAnswer))
    );

    let memory = app.read(|state| state.memory().clone());
    let app = Desktop::with(memory, vec![news(&job, &[], &[])]);
    start(&app);
    let (request, answer) = app.request();
    assert!(matches!(&request, Request::RunJob { id, .. } if *id == first));
    answer
        .send(Ok(Reply::Problem(Problem::other("the disk is full"))))
        .unwrap();
    app.cx.run_until_parked();
    start(&app);
    let (request, answer) = app.request();
    assert!(matches!(&request, Request::RunJob { id, .. } if *id == first));

    // The news is as good as the answer, and the next click is a new run.
    let mut started = run(&job, RunState::Working, 30);
    started.id = first.clone();
    app.job(&job, &[started], &[]);
    assert_eq!(app.operation(&operation), Some(Delivery::Sent));
    answer.send(Err(Failure::UnexpectedReply)).unwrap();
    assert_eq!(app.operation(&operation), Some(Delivery::Sent));
    start(&app);
    let (request, answer) = app.request();
    assert!(matches!(&request, Request::RunJob { id, .. } if *id != first));
    answer.send(Ok(Reply::Problem(Problem::JobBusy))).unwrap();
    let busy = Failure::Refused(Problem::JobBusy);
    assert_eq!(
        app.operation(&operation),
        Some(Delivery::NotSent(busy.clone()))
    );
    app.read(|state| {
        assert_eq!(
            state.failure_words(&key.machine, &busy),
            "A run of this job is not over yet. It works, or it waits for you."
        );
        assert!(state.memory().run_attempts.is_empty());
    });
    app.job(&job, &[run(&job, RunState::Finished, 40)], &[]);
    assert_eq!(app.operation(&operation), None);

    // The daemon repeats its answer about an old run that the news did not tell about.
    start(&app);
    let Request::RunJob { id, .. } = app.lose_answers() else {
        panic!("a run");
    };
    start(&app);
    let (_, answer) = app.request();
    let mut over = run(&job, RunState::Finished, 50);
    over.id = id.clone();
    answer.send(Ok(Reply::Run(over))).unwrap();
    assert!(matches!(
        app.operation(&operation),
        Some(Delivery::NotSent(Failure::Refused(_)))
    ));
    start(&app);
    assert!(matches!(app.request().0, Request::RunJob { id: new, .. } if new != id));
}

#[test]
fn the_runs_belong_to_the_chosen_job_and_follow_the_news_while_somebody_looks() {
    let app = Desktop::new();
    let (one, two) = (settings("One"), settings("Two"));
    let mut first = run(&one, RunState::Working, 100);
    let key = app.job(&one, std::slice::from_ref(&first), &[]);
    let other = app.job(&two, &[], &[]);
    app.update(|state, cx| state.choose_job(key.clone(), None, cx));
    assert_eq!(app.requests(), 0);

    app.update(|state, cx| state.open_tab(Tab::Jobs, Place::Current, cx));
    let (request, late) = app.request();
    assert!(
        matches!(&request, Request::Runs { job, before: None, most } if *job == one.id && *most == RUNS_PAGE)
    );
    app.update(|state, cx| state.choose_job(other.clone(), None, cx));
    let (_, answer) = app.request();
    let of_two = run(&two, RunState::Failed, 1);
    answer.send(Ok(Reply::Runs(vec![of_two.clone()]))).unwrap();
    let rows = |app: &Desktop| {
        app.read(|state| {
            let runs = state.job_runs().unwrap();
            (runs.rows.to_vec(), runs.all, runs.loading)
        })
    };
    assert_eq!(rows(&app), (vec![of_two], true, false));
    let _ = late.send(Ok(Reply::Runs(vec![first.clone()])));
    assert_eq!(rows(&app).0[0].job, two.id);

    // A full page can have more behind it.
    app.update(|state, cx| state.choose_job(key.clone(), None, cx));
    let (_, answer) = app.request();
    let mut page = vec![first.clone()];
    page.extend((1..RUNS_PAGE).map(|n| run(&one, RunState::Finished, 100 - i64::from(n))));
    answer.send(Ok(Reply::Runs(page.clone()))).unwrap();
    assert_eq!(rows(&app), (page.clone(), false, false));
    app.update(|state, cx| {
        state.more_runs(cx);
        state.more_runs(cx);
    });
    let (request, answer) = app.request();
    let last = page.last().unwrap().id.clone();
    assert!(matches!(request, Request::Runs { before: Some(id), .. } if id == last));
    let older = run(&one, RunState::Failed, 2);
    answer.send(Ok(Reply::Runs(vec![older.clone()]))).unwrap();
    page.push(older);
    assert_eq!(rows(&app), (page.clone(), true, false));

    // The same news again asks for nothing. An ended run does.
    app.job(&one, &page, &[]);
    assert_eq!(app.requests(), 0);
    first.state = RunState::Finished;
    first.ended = Some(Moment(120));
    page[0] = first;
    app.job(&one, &page, &[]);
    let (request, answer) = app.request();
    assert!(matches!(request, Request::Runs { before: None, .. }));
    answer
        .send(Ok(Reply::Runs(page[..RUNS_PAGE as usize].to_vec())))
        .unwrap();
    let (request, answer) = app.request();
    assert!(matches!(request, Request::Runs { before: Some(id), .. } if id == last));
    answer
        .send(Ok(Reply::Runs(vec![page[50].clone()])))
        .unwrap();
    assert_eq!(rows(&app), (page.clone(), true, false));

    app.update(|state, cx| state.open_tab(Tab::Look, Place::Current, cx));
    page[0].reason = Some("News".into());
    app.job(&one, &page, &[]);
    assert_eq!(app.requests(), 0);
    app.update(|state, cx| state.open_tab(Tab::Jobs, Place::Current, cx));
    assert!(matches!(app.request().0, Request::Runs { .. }));
}

#[test]
fn news_ends_the_wait_for_a_pause_and_a_retry() {
    let app = Desktop::new();
    let job = settings("Checks");
    let mut failed = run(&job, RunState::Failed, 10);
    let key = app.job(&job, std::slice::from_ref(&failed), &[]);
    let run_key = app.key(&failed.id);
    app.update(|state, cx| {
        state.pause_job(key.clone(), true, cx);
        state.retry_run(run_key.clone(), cx);
    });
    let pause = Operation::PauseJob(key.clone());
    let retry = Operation::RetryRun(run_key);
    // Each request has its own line, so either one can be first.
    let mut sent = [app.request(), app.request()];
    sent.sort_by_key(|(request, _)| matches!(request, Request::RetryRun { .. }));
    let [(pause_request, pausing), (retry_request, retrying)] = sent;
    assert!(matches!(
        pause_request,
        Request::PauseJob { paused: true, .. }
    ));
    assert!(matches!(retry_request, Request::RetryRun { run } if run == failed.id));
    // It is not known whether the run tries again, so the app does not ask twice.
    retrying.send(Err(Failure::NoAnswer)).unwrap();
    app.cx.run_until_parked();
    app.cx.executor().advance_clock(Duration::from_secs(10));
    assert_eq!(app.requests(), 0);
    assert_eq!(
        app.operation(&retry),
        Some(Delivery::NotSent(Failure::NoAnswer))
    );
    app.job(&job, std::slice::from_ref(&failed), &[]);
    assert!(app.operation(&retry).is_some());

    failed.state = RunState::Checking;
    failed.ended = None;
    let mut paused = news(&job, std::slice::from_ref(&failed), &[]);
    paused.info.paused = true;
    app.news(News::Job(paused));
    assert_eq!(app.operation(&retry), None);
    assert_eq!(app.operation(&pause), None);
    pausing.send(Err(Failure::UnexpectedReply)).unwrap();
    assert_eq!(app.operation(&pause), None);
}

/// Opens the form for a new job and writes into it.
fn write_job(app: &Desktop, task: &str) -> JobDraftKey {
    app.update(|state, cx| {
        let id = state.new_job(Some("shop".into()), Place::Current, cx);
        let key = JobDraftKey::New(id);
        let form = JobForm {
            task: task.into(),
            ..state.job_draft(&key).unwrap().form.clone()
        };
        state.set_job_form(&key, form, cx);
        key
    })
}

fn save(app: &Desktop, key: &JobDraftKey, job: &JobSettings) {
    app.update(|state, cx| state.save_job(key.clone(), app.machine.clone(), job.clone(), cx));
}

fn task(state: &AppState, key: &JobDraftKey) -> Option<String> {
    Some(state.job_draft(key)?.form.task.clone())
}

#[test]
fn a_new_job_is_added_once_and_its_text_stays_until_then() {
    let app = Desktop::new();
    let job = settings("Checks");
    let key = write_job(&app, "Check all");
    save(&app, &key, &job);
    let (_, answer) = app.request();
    answer
        .send(Ok(Reply::Problem(Problem::Exists {
            what: "job".into(),
            name: "Checks".into(),
        })))
        .unwrap();
    app.read(|state| {
        assert_eq!(task(state, &key).as_deref(), Some("Check all"));
        assert!(!state.job_draft_held(&key));
        let Some(Delivery::NotSent(failure)) = state.job_delivery(&key) else {
            panic!("a refusal");
        };
        assert_eq!(
            state.failure_words(&app.machine, failure),
            "There is already a job with the name “Checks”. Choose another name."
        );
    });
    save(&app, &key, &job);
    let Request::AddJob(sent) = app.lose_answers() else {
        panic!("a job");
    };
    app.update(|state, cx| {
        assert!(state.job_draft_held(&key));
        state.set_job_form(&key, JobForm::default(), cx);
        state.cancel_job_draft(&key, cx);
        assert_eq!(task(state, &key).as_deref(), Some("Check all"));
    });

    // The app starts again, with the form and the request that may have arrived.
    let app = Desktop::with(app.read(|state| state.memory().clone()), Vec::new());
    app.read(|state| {
        assert_eq!(state.tabs().active_part().active(), &key.tab());
        assert!(state.job_draft_held(&key));
    });
    save(&app, &key, &settings("Something else"));
    let (again, answer) = app.request();
    assert_eq!(again, Request::AddJob(sent.clone()));
    answer
        .send(Ok(Reply::Job(news(&sent, &[], &[]).info)))
        .unwrap();
    app.read(|state| {
        assert!(state.job_draft(&key).is_none());
        assert_eq!(state.tabs().active_part().active(), &Tab::Jobs);
        assert_eq!(state.chosen_job(), Some(&app.key(&sent.id)));
        assert!(state.unsent().is_empty());
    });
}

#[test]
fn a_form_is_free_again_when_the_machine_surely_has_no_such_job() {
    let app = Desktop::new();
    let key = write_job(&app, "Check all");
    save(&app, &key, &settings("Checks"));
    app.lose_answers();
    save(&app, &key, &settings("Checks"));
    let (_, answer) = app.request();
    let over = Problem::other("this time is already over");
    answer.send(Ok(Reply::Problem(over))).unwrap();
    app.read(|state| {
        assert!(!state.job_draft_held(&key));
        assert_eq!(task(state, &key).as_deref(), Some("Check all"));
    });

    // The news can bring the job before any answer, here with the form closed.
    save(&app, &key, &settings("Checks"));
    let (Request::AddJob(sent), _answer) = app.request() else {
        panic!("a job");
    };
    app.update(|state, cx| {
        let (part, index) = state.tabs().location(&key.tab()).unwrap();
        state.close_tab(part, index, cx);
    });
    app.job(&sent, &[], &[]);
    app.read(|state| {
        assert!(state.job_draft(&key).is_none());
        assert_ne!(state.tabs().active_part().active(), &Tab::Jobs);
    });
}

#[test]
fn a_closed_form_keeps_its_text_and_an_empty_one_goes() {
    let app = Desktop::new();
    let close = |key: &JobDraftKey| {
        app.update(|state, cx| {
            let (part, index) = state.tabs().location(&key.tab()).unwrap();
            state.close_tab(part, index, cx);
        });
    };
    let key = write_job(&app, "Check all");
    close(&key);
    app.update(|state, cx| {
        let id = state.new_job(None, Place::Current, cx);
        assert_eq!(JobDraftKey::New(id), key);
        assert_eq!(task(state, &key).as_deref(), Some("Check all"));
        state.cancel_job_draft(&key, cx);
        assert!(state.tabs().location(&key.tab()).is_none());
        let id = state.new_job(None, Place::Current, cx);
        assert_ne!(JobDraftKey::New(id.clone()), key);
        let key = JobDraftKey::New(id);
        let (part, index) = state.tabs().location(&key.tab()).unwrap();
        state.close_tab(part, index, cx);
        assert!(state.memory().job_drafts.is_empty());
    });
}

#[test]
fn an_edit_sees_changes_from_another_device_and_never_overwrites_them_silently() {
    let app = Desktop::new();
    let mut job = settings("Checks");
    let key = app.job(&job, &[], &[]);
    let draft = JobDraftKey::Edit(key.clone());
    app.update(|state, cx| state.edit_job(key.clone(), Place::Current, cx));

    // Nothing is written yet, so the form follows the job.
    job.message = "From the phone.".into();
    app.job(&job, &[], &[]);
    app.update(|state, cx| {
        assert_eq!(task(state, &draft).as_deref(), Some("From the phone."));
        assert!(state.job_conflict(&draft).is_none());
        let mut form = state.job_draft(&draft).unwrap().form.clone();
        form.task = "Mine.".into();
        state.set_job_form(&draft, form, cx);
    });
    let mut theirs = job.clone();
    theirs.name = "Renamed".into();
    app.job(&theirs, &[], &[]);
    let mut mine = job.clone();
    mine.message = "Mine.".into();
    save(&app, &draft, &mine);
    assert_eq!(app.requests(), 0);
    app.update(|state, cx| {
        assert_eq!(state.job_conflict(&draft), Some(&theirs));
        assert!(matches!(
            state.job_delivery(&draft),
            Some(Delivery::NotSent(_))
        ));
        assert_eq!(task(state, &draft).as_deref(), Some("Mine."));
        state.settle_job_conflict(&draft, false, cx);
        assert!(state.job_conflict(&draft).is_none());
    });

    // A change is not sent twice by itself, because another device can be faster.
    save(&app, &draft, &mine);
    let (request, answer) = app.request();
    assert_eq!(request, Request::ChangeJob(mine.clone()));
    answer.send(Err(Failure::NoAnswer)).unwrap();
    app.cx.run_until_parked();
    app.cx.executor().advance_clock(Duration::from_secs(10));
    assert_eq!(app.requests(), 0);
    app.read(|state| assert!(state.job_draft_held(&draft)));
    app.job(&mine, &[], &[]);
    app.read(|state| {
        assert!(state.job_draft(&draft).is_none());
        assert_eq!(state.tabs().active_part().active(), &Tab::Jobs);
    });
}

#[test]
fn the_same_days_in_another_order_are_no_change() {
    use essorun_core::schedule::Day;

    let app = Desktop::new();
    let mut job = settings("Checks");
    let repeat = |days| Repeat::Days {
        days,
        time: "03:00".parse().unwrap(),
    };
    job.schedule.repeat = repeat(vec![Day::Mon, Day::Wed]);
    let key = app.job(&job, &[], &[]);
    let draft = JobDraftKey::Edit(key.clone());
    app.update(|state, cx| {
        state.edit_job(key, Place::Current, cx);
        let mut form = state.job_draft(&draft).unwrap().form.clone();
        form.task = "Mine.".into();
        state.set_job_form(&draft, form, cx);
    });
    job.schedule.repeat = repeat(vec![Day::Wed, Day::Mon]);
    app.job(&job, &[], &[]);
    app.read(|state| assert!(state.job_conflict(&draft).is_none()));
    job.schedule.repeat = repeat(vec![Day::Wed]);
    app.job(&job, &[], &[]);
    app.read(|state| assert!(state.job_conflict(&draft).is_some()));
}

#[test]
fn the_usual_mode_is_the_same_with_and_without_its_name() {
    use essorun_core::permission::Permission;

    let app = Desktop::new();
    let mut job = settings("Checks");
    let key = app.job(&job, &[], &[]);
    let draft = JobDraftKey::Edit(key.clone());
    app.update(|state, cx| {
        state.edit_job(key, Place::Current, cx);
        let mut form = state.job_draft(&draft).unwrap().form.clone();
        form.task = "Mine.".into();
        state.set_job_form(&draft, form, cx);
    });
    job.permission = Some(Permission::Ask);
    app.job(&job, &[], &[]);
    app.read(|state| assert!(state.job_conflict(&draft).is_none()));
    job.permission = Some(Permission::FullAccess);
    app.job(&job, &[], &[]);
    app.read(|state| assert!(state.job_conflict(&draft).is_some()));
}

#[test]
fn the_hours_of_a_removed_job_begin_again_in_a_new_one() {
    let app = Desktop::new();
    let mut job = settings("Checks");
    job.schedule.repeat = Repeat::Hours {
        every: 6,
        start: Moment(-1_000),
    };
    let key = app.job(&job, &[], &[]);
    let draft = JobDraftKey::Edit(key.clone());
    app.update(|state, cx| {
        state.edit_job(key, Place::Current, cx);
        let mut form = state.job_draft(&draft).unwrap().form.clone();
        form.task = "Mine.".into();
        state.set_job_form(&draft, form, cx);
    });
    app.news(News::JobDeleted(job.id));
    app.read(|state| {
        let when = &state.memory().job_drafts[0].form.when;
        let schedule = when.schedule(Moment(5_000), Some("UTC")).unwrap();
        let start = Moment(5_000);
        assert_eq!(schedule.repeat, Repeat::Hours { every: 6, start });
    });
}

#[test]
fn the_changes_to_a_removed_job_wait_as_a_new_job() {
    let app = Desktop::new();
    let (one, two) = (settings("One"), settings("Two"));
    for job in [&one, &two] {
        let key = app.job(job, &[], &[]);
        app.update(|state, cx| state.edit_job(key, Place::Current, cx));
    }
    let draft = JobDraftKey::Edit(app.key(&one.id));
    app.update(|state, cx| {
        let mut form = state.job_draft(&draft).unwrap().form.clone();
        form.task = "Mine.".into();
        state.set_job_form(&draft, form, cx);
    });
    app.news(News::JobDeleted(two.id));
    // A new connection no longer has the other one.
    app.news(News::Snapshot(snapshot(Vec::new())));
    app.read(|state| {
        let [left] = &state.memory().job_drafts[..] else {
            panic!("one form with changes");
        };
        assert!(matches!(left.key, JobDraftKey::New(_)));
        assert_eq!(left.form.task, "Mine.");
        assert_eq!(state.unsent(), [left.key.tab()]);
        let tabs = &state.tabs().active_part().tabs;
        assert!(tabs.iter().all(|tab| !matches!(tab, Tab::EditJob(_))));
    });
}

#[test]
fn a_removal_agrees_only_to_warnings_that_the_user_has_seen() {
    let app = Desktop::new();
    let job = settings("Checks");
    let key = app.job(&job, &[], &[]);
    let operation = Operation::RemoveJob(key.clone());
    let warn = |warnings: &[&str]| {
        let warnings = warnings.iter().map(|one| (*one).into()).collect();
        Ok(Reply::Problem(Problem::JobRemovalWarning { warnings }))
    };
    let remove = || app.update(|state, cx| state.remove_job(cx));
    let sent = |expected: (bool, bool, &[&str])| {
        let (request, answer) = app.request();
        let Request::RemoveJob {
            delete_here,
            delete_pushed,
            anyway: false,
            agreed,
            ..
        } = request
        else {
            panic!("a removal without anyway");
        };
        let agreed: Vec<_> = agreed.iter().map(String::as_str).collect();
        assert_eq!((delete_here, delete_pushed, &agreed[..]), expected);
        answer
    };
    app.update(|state, cx| {
        state.ask_remove_job(key.clone(), cx);
        state.set_removal(true, false, cx);
    });
    remove();
    remove();
    sent((true, false, &[])).send(warn(&["one"])).unwrap();
    assert_eq!(app.operation(&operation), None);
    assert_eq!(app.requests(), 0);
    remove();
    sent((true, false, &["one"]))
        .send(warn(&["one", "two"]))
        .unwrap();
    app.read(|state| assert_eq!(state.removal().unwrap().warnings, ["one", "two"]));

    // Another choice forgets what was agreed to.
    app.update(|state, cx| state.set_removal(true, true, cx));
    remove();
    sent((true, true, &[])).send(warn(&["three"])).unwrap();
    app.cx.run_until_parked();
    remove();
    let incomplete = Problem::JobRemovalIncomplete {
        remaining: vec![
            "Could not reach GitHub.".into(),
            "The job stays paused. Repeat the same command to finish removing it.".into(),
        ],
        removal: Box::default(),
    };
    sent((true, true, &["three"]))
        .send(Ok(Reply::Problem(incomplete)))
        .unwrap();
    let Some(Delivery::NotSent(failure)) = app.operation(&operation) else {
        panic!("the job stays");
    };
    app.read(|state| {
        assert_eq!(
            state.failure_words(&app.machine, &failure),
            "Could not reach GitHub.\nThe job stays, and it is paused. You can delete it again."
        );
        assert!(state.removal().unwrap().warnings.is_empty());
        assert!(state.job(&key).is_some());
    });
    remove();
    let answer = sent((true, true, &[]));
    app.news(News::JobDeleted(job.id.clone()));
    assert_eq!(app.operation(&operation), Some(Delivery::Sent));
    let report = JobRemoval {
        deleted_here: 2,
        ..JobRemoval::default()
    };
    answer.send(Ok(Reply::JobRemoved(report.clone()))).unwrap();
    app.read(|state| assert_eq!(state.removal().unwrap().report, Some(report)));
}

#[test]
fn a_memory_without_jobs_starts_without_forms() {
    let app = Desktop::new();
    app.read(|state| {
        assert!(state.jobs().is_empty());
        assert!(state.job_runs().is_none());
        assert!(state.chosen_job().is_none());
    });
}

#[test]
fn the_end_of_a_removal_comes_back_into_a_closed_window() {
    let app = Desktop::new();
    let (job, other) = (settings("Checks"), settings("Links"));
    let (key, second) = (app.job(&job, &[], &[]), app.job(&other, &[], &[]));
    let shown = || {
        app.read(|state| {
            let removal = state.removal()?;
            Some((
                removal.key.clone(),
                removal.warnings.len(),
                removal.report.is_some(),
            ))
        })
    };
    let send = || {
        app.update(|state, cx| {
            state.remove_job(cx);
            state.close_removal(cx);
        });
        assert_eq!(shown(), None);
        app.request().1
    };
    app.update(|state, cx| state.ask_remove_job(key.clone(), cx));
    let warnings = vec!["one".into()];
    let answer = send();
    answer
        .send(Ok(Reply::Problem(Problem::JobRemovalWarning { warnings })))
        .unwrap();
    assert_eq!(shown(), Some((key.clone(), 1, false)));

    // Another question does not take the place of a removal on its way.
    let answer = send();
    app.update(|state, cx| state.ask_remove_job(second.clone(), cx));
    app.news(News::JobDeleted(job.id.clone()));
    let report = JobRemoval {
        kept_agent_copy: vec![Id::random()],
        ..JobRemoval::default()
    };
    answer.send(Ok(Reply::JobRemoved(report))).unwrap();
    assert_eq!(shown(), Some((second.clone(), 0, false)));
    app.update(|state, cx| state.close_removal(cx));
    assert_eq!(shown(), Some((key, 1, true)));
    app.update(|state, cx| state.close_removal(cx));
    assert_eq!(shown(), None);

    // Nothing is left to say when everything went as the user wanted.
    app.update(|state, cx| state.ask_remove_job(second.clone(), cx));
    let answer = send();
    app.news(News::JobDeleted(other.id.clone()));
    answer
        .send(Ok(Reply::JobRemoved(JobRemoval::default())))
        .unwrap();
    assert_eq!(shown(), None);
}

#[test]
fn a_new_end_of_a_run_frees_its_buttons() {
    let app = Desktop::new();
    let job = settings("Checks");
    let mut stopped = run(&job, RunState::Interrupted, 10);
    let row = row(
        &app.machine,
        "Checks",
        SessionState::Ready,
        Moment(0),
        false,
        true,
    );
    stopped.session = Some(row.key.id.clone());
    app.news(News::Session(row.session.clone()));
    app.job(&job, std::slice::from_ref(&stopped), &[]);
    for operation in [
        Operation::Continue(row.key.clone()),
        Operation::Stop(row.key.clone()),
    ] {
        app.update(|state, cx| match &operation {
            Operation::Stop(key) => state.stop(key.clone(), cx),
            _ => state.continue_run(&app.key(&stopped.id), cx),
        });
        app.request().1.send(Ok(Reply::Done)).unwrap();
        assert_eq!(app.operation(&operation), Some(Delivery::Sent));
        // It went on and ended again before the app heard of it.
        stopped.ended = stopped.ended.map(|end| Moment(end.0 + 10));
        app.job(&job, std::slice::from_ref(&stopped), &[]);
        assert_eq!(app.operation(&operation), None);
    }
}

#[test]
fn a_run_that_waits_stays_when_it_was_seen_and_is_old() {
    let app = Desktop::new();
    let job = settings("Checks");
    let waits = run(&job, RunState::Interrupted, 1);
    let newer: Vec<_> = (2..8)
        .map(|end| run(&job, RunState::Finished, end))
        .collect();
    let key = app.job(&job, &newer, std::slice::from_ref(&waits));
    let open = || {
        app.update(|state, cx| state.choose_job(key.clone(), Some(waits.id.clone()), cx));
        app.cx.run_until_parked();
        app.daemon.1.lock().unwrap().pop_front()
    };
    let (_, _, answer) = open().expect("a seen run");
    answer.send(Ok(Reply::Done)).unwrap();
    assert_eq!(app.needs(), std::slice::from_ref(&waits.id));
    assert!(open().is_none());
    assert_eq!(app.needs(), std::slice::from_ref(&waits.id));
}

#[test]
fn the_length_of_a_working_run_moves_on_only_while_somebody_looks() {
    let noon = Moment(12 * 60 * crate::clock::MINUTE);
    let clock = Clock::running(noon, jiff::tz::TimeZone::UTC);
    let app = Desktop::at(clock, Memory::default(), Vec::new());
    let job = settings("Checks");
    let mut works = run(&job, RunState::Working, noon.0);
    works.ended = None;
    let key = app.job(&job, &[works], &[]);
    let times = Rc::new(Cell::new(0));
    let count = times.clone();
    let _updates = app.cx.update(|cx| {
        cx.subscribe(&app.state, move |_, change, _| {
            if matches!(change, Change::Time) {
                count.set(count.get() + 1);
            }
        })
    });
    let minute = || {
        app.cx.executor().advance_clock(Duration::from_secs(61));
        app.cx.run_until_parked();
    };
    minute();
    assert_eq!(times.get(), 0);
    app.update(|state, cx| state.open_job(key.clone(), None, Place::Current, cx));
    minute();
    assert_eq!(times.get(), 1);
    app.update(|state, cx| state.open_tab(Tab::Look, Place::Current, cx));
    minute();
    assert_eq!(times.get(), 1);
}

#[test]
fn a_run_that_went_on_has_no_length() {
    let app = Desktop::new();
    let job = settings("Checks");
    let key = app.job(&job, &[], &[]);
    let length = |run: &RunInfo| app.read(|state| state.run_length(&app.key(&run.id), run));
    let mut failed = run(&job, RunState::Failed, 10);
    failed.created = Moment(0);
    app.job(&job, std::slice::from_ref(&failed), &[]);
    assert!(length(&failed).is_some());
    failed.state = RunState::Finished;
    failed.ended = Some(Moment(90 * crate::clock::MINUTE));
    app.job(&job, std::slice::from_ref(&failed), &[]);
    assert_eq!(length(&failed), None);

    // The history tells about what happened before the app was open.
    let mut row = row(
        &app.machine,
        "Checks",
        SessionState::Ready,
        Moment(0),
        false,
        true,
    );
    let mut old = run(&job, RunState::Finished, 20);
    old.session = Some(row.key.id.clone());
    row.session.info.run = Some(old.id.clone());
    app.news(News::Session(row.session.clone()));
    app.job(&job, &[old.clone()], &[]);
    assert!(length(&old).is_some());
    app.update(|state, cx| {
        state.open_job(key, Some(old.id.clone()), Place::Current, cx);
        let entry = Entry {
            number: 1,
            at: Moment(0),
            item: Item::State {
                state: SessionState::Working,
                reason: Some("You let the run try it again.".into()),
            },
        };
        state.history_batch(&row.key, Ok(vec![entry]), cx);
    });
    assert_eq!(length(&old), None);
}
