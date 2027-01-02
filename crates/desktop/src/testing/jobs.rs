//! Jobs in the whole app, with the example machines.

use super::*;
use essorun_blocks::status::State;
use essorun_core::api::{JobSettings, RunState};
use essorun_desktop::{
    example::{Ask, Planned, job, run},
    job_words,
    memory::JobDraftKey,
};

fn open() -> DesktopTest {
    DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false)
}

impl DesktopTest {
    fn change(&mut self, change: impl FnOnce(&mut AppState, &mut gpui_kit::Context<AppState>)) {
        let state = self.state.clone();
        self.hidden.update(|_, cx| state.update(cx, change));
        self.hidden.update(|window, cx| window.render_frame(cx));
    }

    fn read<R>(&mut self, read: impl FnOnce(&AppState) -> R) -> R {
        let state = self.state.clone();
        self.hidden.update(|_, cx| read(state.read(cx)))
    }

    fn vps(&self) -> &example::ExampleDaemon {
        self.example
            .machine(&job(Planned::Packages).machine)
            .unwrap()
    }

    fn run_state(&mut self, key: &Key) -> Option<RunState> {
        self.read(|state| Some(state.find_run(key)?.state))
    }
}

#[test]
fn the_link_opens_the_jobs_and_each_page_has_its_caption() {
    let mut app = open();
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let link = window.find("jobs");
        assert_eq!(link.description(), Some("next 17:00"));
        assert_ne!(link.disabled(), Some(true));
        assert_ne!(link.selected(), Some(true));
        window.click("jobs", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("jobs-page").is_some());
        assert_eq!(window.find("jobs").selected(), Some(true));
        assert_eq!(window.find("jobs-tab").label(), Some("Jobs"));
    });
    let key = job(Planned::Packages);
    let mut drafts = Vec::new();
    app.change(|state, cx| {
        let id = state.new_job(None, Place::Current, cx);
        drafts.push(JobDraftKey::New(id));
        state.edit_job(key.clone(), Place::Current, cx);
        drafts.push(JobDraftKey::Edit(key));
    });
    app.hidden.update(|window, _| {
        for (draft, title) in drafts.iter().zip(["New job", "Edit “Update packages”"]) {
            assert_eq!(window.find(draft.tab().element_name()).label(), Some(title));
        }
        assert!(window.try_find("job-form-page").is_some());
        assert_eq!(window.find("jobs").selected(), Some(true));
    });
}

#[test]
fn the_example_has_the_jobs_and_runs_of_the_drawing() {
    use State::{Failed, Finished, Passed, Skipped};
    let mut app = open();
    app.change(|state, cx| {
        state.open_job(job(Planned::Packages), None, Place::Current, cx);
    });
    app.read(|state| {
        let clock = state.clock();
        let rows: Vec<_> = state
            .jobs()
            .iter()
            .map(|row| {
                let info = &row.job.info;
                let marks = info.last_runs.iter().rev();
                (
                    info.job.name.clone(),
                    job_words::next(row.machine, row.job, clock),
                    job_words::repeats(&info.job.schedule.repeat),
                    marks
                        .map(|run| job_words::run_mark(run.state))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let drawn = [
            (
                "Check for broken links",
                "Today 17:00",
                "Every 6 hours",
                vec![Finished, Finished, Skipped, Finished, Finished],
            ),
            (
                "Update packages",
                "Tomorrow 04:00",
                "Every day",
                // The drawing has a green mark for the run that changed nothing.
                vec![Passed, Skipped, Finished, Passed, Failed],
            ),
            ("Move old invoices", "Tomorrow 22:00", "Once", vec![]),
            (
                "Write the weekly summary",
                "Paused",
                "Every Sunday",
                vec![Finished, Skipped, Finished, Finished, Finished],
            ),
            (
                "Run tests and fix errors",
                "Monday 07:15",
                "Monday to Friday",
                vec![Passed, Passed, Failed, Passed, Passed],
            ),
        ]
        .map(|(name, next, when, marks)| (name.into(), next.into(), when.into(), marks));
        assert_eq!(rows, drawn);

        let runs = state.job_runs().unwrap();
        assert!(runs.all && !runs.loading);
        let machine = job(Planned::Packages).machine;
        let rows: Vec<_> = runs
            .rows
            .iter()
            .map(|one| {
                let key = Key {
                    machine: machine.clone(),
                    id: one.id.clone(),
                };
                (
                    job_words::run_time(one, clock),
                    job_words::run(one, state.run_files(&key)),
                    job_words::run_length(one, clock.now()),
                )
            })
            .collect();
        let drawn = [
            (
                "Today 04:00",
                "Failed, the check failed 3 times",
                Some("12 min"),
            ),
            ("Yesterday 04:00", "Passed, 6 files changed", Some("8 min")),
            ("Wednesday 04:00", "Nothing changed", Some("2 min")),
            ("Tuesday 04:00", "Skipped, the VPS was off", None),
            ("Monday 04:00", "Passed, 3 files changed", Some("9 min")),
        ]
        .map(|(time, how, length)| (time.into(), how.into(), length.map(Into::into)));
        assert_eq!(rows, drawn);
        let vps = state.machine(&machine).unwrap();
        let job = state.job(&job(Planned::Packages)).unwrap();
        assert_eq!(
            job_words::next_sentence(vps, job, clock),
            "Next run tomorrow at 04:00"
        );
    });
}

#[test]
fn only_an_opened_run_is_seen_and_its_check_can_be_read() {
    let mut app = open();
    let (key, failed) = (job(Planned::Packages), run(Planned::Packages, 0));
    app.change(|state, cx| {
        state.open_job(key.clone(), None, Place::Current, cx);
        assert!(state.job(&key).unwrap().is_unseen(&failed.id));
    });
    app.hidden.update(|window, _| {
        assert_eq!(window.find("needs-you").label(), Some("Needs you 4"));
    });
    app.change(|state, cx| state.choose_job(key.clone(), Some(failed.id.clone()), cx));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("needs-you").label(), Some("Needs you 3"));
    });
    app.read(|state| {
        let check = state.run_check(&failed).unwrap();
        assert_eq!(check.command, "npm test");
        assert!(check.output.starts_with("checkout.test.ts\n  × adds VAT"));
    });
    let session = app.read(|state| state.run_session(&failed)).unwrap();
    app.change(|state, cx| state.open_tab(Tab::Look, Place::Current, cx));
    app.read(|state| assert!(state.conversation(&session).is_none()));
}

#[test]
fn a_run_starts_works_is_checked_and_needs_the_user_at_the_end() {
    let mut app = open();
    let key = job(Planned::Packages);
    app.vps().fail_next_job(Ask::Run, Fault::LostAnswer);
    app.change(|state, cx| state.run_job(key.clone(), cx));
    let started = app.read(|state| {
        let job = state.job(&key).unwrap();
        let run = job.info.active_run.as_ref().unwrap();
        assert_eq!(run.state, RunState::Preparing);
        assert_eq!(job.info.last_runs.len(), 5);
        Key {
            machine: key.machine.clone(),
            id: run.id.clone(),
        }
    });
    app.wait(Duration::from_secs(1));
    app.read(|state| {
        let operation = state.operation(&Operation::RunJob(key.clone()));
        assert_eq!(operation, Some(&Delivery::Sent));
        assert!(state.memory().run_attempts.is_empty());
    });
    let mut states = Vec::new();
    for _ in 0..30 {
        app.advance(Duration::from_millis(200));
        let now = app.run_state(&started).unwrap();
        if states.last() != Some(&now) {
            states.push(now);
        }
    }
    assert_eq!(
        states,
        [
            RunState::Preparing,
            RunState::Working,
            RunState::Checking,
            RunState::Finished
        ]
    );
    let row = format!("run-{}", started.id);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("needs-you").label(), Some("Needs you 5"));
        window.click(row.clone(), cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(row.clone()).is_none());
        let active = app.state.read(cx).tabs().active_part().active().clone();
        assert!(matches!(active, Tab::Session(session) if session.id == started.id));
    });
}

#[test]
fn a_stopped_run_waits_goes_on_fails_its_check_and_passes_the_next_one() {
    let mut app = open();
    let key = job(Planned::Invoices);
    app.vps().fail_next_check();
    app.change(|state, cx| state.run_job(key.clone(), cx));
    let started = app.read(|state| Key {
        machine: key.machine.clone(),
        id: state.job(&key).unwrap().info.last_runs[0].id.clone(),
    });
    let needs = |app: &mut DesktopTest| {
        app.read(|state| {
            let needs = state.needs_you().into_iter();
            needs
                .filter(|need| match need {
                    essorun_desktop::state::Need::Run { run, .. } => run.id == started.id,
                    essorun_desktop::state::Need::Session(row) => row.key.id == started.id,
                })
                .count()
        })
    };
    app.advance(Duration::from_secs(1));
    app.change(|state, cx| state.stop_run(&started, cx));
    assert_eq!(app.run_state(&started), Some(RunState::Interrupted));
    // Looking at it does not take it away, and it is there only once.
    app.change(|state, cx| state.choose_job(key.clone(), Some(started.id.clone()), cx));
    assert_eq!(needs(&mut app), 1);
    app.read(|state| {
        let unseen = state.job(&key).unwrap().unseen.as_ref().unwrap();
        assert_eq!(
            (unseen.runs[0].id.clone(), unseen.count),
            (started.id.clone(), 1)
        );
    });
    // At rest, a stop would drop waiting messages, so nothing is sent.
    app.change(|state, cx| state.stop_run(&started, cx));
    app.change(|state, cx| state.continue_run(&started, cx));
    assert_eq!(app.run_state(&started), Some(RunState::Working));
    assert_eq!(needs(&mut app), 0);
    app.advance(Duration::from_secs(10));
    assert_eq!(app.run_state(&started), Some(RunState::Failed));
    assert_eq!(needs(&mut app), 1);

    app.change(|state, cx| state.see_run(&started, cx));
    assert_eq!(needs(&mut app), 0);
    app.change(|state, cx| state.retry_run(started.clone(), cx));
    assert_eq!(app.run_state(&started), Some(RunState::Checking));
    app.change(|state, cx| state.run_job(key.clone(), cx));
    app.read(|state| {
        assert!(matches!(
            state.operation(&Operation::RunJob(key.clone())),
            Some(Delivery::NotSent(Failure::Refused(Problem::JobBusy)))
        ));
    });
    app.advance(Duration::from_secs(10));
    assert_eq!(app.run_state(&started), Some(RunState::Finished));
    // The new end was not seen yet.
    assert_eq!(needs(&mut app), 1);
}

#[test]
fn a_result_without_a_conversation_opens_its_details() {
    let mut app = open();
    let key = job(Planned::Packages);
    let failed = run(Planned::Packages, 0);
    let mut news = (app.snapshot(&key.machine).jobs.into_iter())
        .find(|job| job.info.job.id == key.id)
        .unwrap();
    news.info.last_runs[0].session = None;
    news.unseen.as_mut().unwrap().runs[0].session = None;
    app.tell(&key.machine, Ok(News::Job(news)));
    let row = format!("run-{}", failed.id);
    app.hidden
        .update(|window, cx| window.click(row.clone(), cx));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(row.clone()).is_none());
        assert!(window.try_find("jobs-page").is_some());
        let state = app.state.read(cx);
        assert_eq!(state.chosen_job(), Some(&key));
        assert_eq!(state.chosen_run(), Some(&failed.id));
    });
}

#[test]
fn a_job_is_added_changed_paused_and_removed_in_the_example() {
    let mut app = open();
    let machine = job(Planned::Packages).machine;
    let mut settings: JobSettings = app.read(|state| {
        let job = state.job(&job(Planned::Packages)).unwrap();
        job.info.job.clone()
    });
    settings.name = "Nightly".into();
    let mut draft = None;
    app.vps().fail_next_job(Ask::Add, Fault::LostAnswer);
    app.change(|state, cx| {
        let key = JobDraftKey::New(state.new_job(None, Place::Current, cx));
        state.save_job(key.clone(), machine.clone(), settings.clone(), cx);
        draft = Some(key);
    });
    app.wait(Duration::from_secs(1));
    let key = app.read(|state| {
        assert!(state.job_draft(draft.as_ref().unwrap()).is_none());
        assert_eq!(state.jobs().len(), 6);
        state.chosen_job().unwrap().clone()
    });
    app.change(|state, cx| state.pause_job(key.clone(), true, cx));
    app.read(|state| {
        let info = &state.job(&key).unwrap().info;
        assert!(info.paused && info.next.is_none());
        assert_eq!(info.job.name, "Nightly");
    });

    // The old runs stay unless the user decides otherwise, and a warning comes first.
    let packages = job(Planned::Packages);
    app.change(|state, cx| {
        state.ask_remove_job(packages.clone(), cx);
        state.set_removal(true, false, cx);
        state.remove_job(cx);
    });
    app.read(|state| {
        let [warning] = &state.removal().unwrap().warnings[..] else {
            panic!("one warning");
        };
        assert!(warning.contains("not merged yet"), "{warning}");
        assert!(state.job(&packages).is_some());
    });
    app.vps().fail_next_removal("Could not reach GitHub.");
    app.change(|state, cx| state.remove_job(cx));
    app.read(|state| assert!(state.job(&packages).unwrap().info.paused));
    app.change(|state, cx| state.remove_job(cx));
    app.change(|state, cx| state.remove_job(cx));
    app.read(|state| {
        assert!(state.job(&packages).is_none());
        let report = state.removal().unwrap().report.as_ref().unwrap();
        assert_eq!((report.deleted_here, report.kept_here), (3, 0));
        assert!(state.session(&example_session("220")).is_none());
    });
}

fn example_session(number: &str) -> Key {
    Key {
        machine: job(Planned::Packages).machine,
        id: format!("{number:0>16}").try_into().unwrap(),
    }
}

#[test]
fn more_runs_come_page_by_page_and_only_for_a_visible_page() {
    let mut app = open();
    let key = job(Planned::Packages);
    app.vps().add_old_runs(&key.id, 60);
    app.change(|state, cx| state.choose_job(key.clone(), None, cx));
    assert_eq!(app.vps().asked(Ask::Runs), 0);
    app.change(|state, cx| state.open_tab(Tab::Jobs, Place::Current, cx));
    let count = |app: &mut DesktopTest| {
        app.read(|state| {
            let runs = state.job_runs().unwrap();
            (runs.rows.len(), runs.all)
        })
    };
    assert_eq!(count(&mut app), (50, false));
    app.change(|state, cx| state.more_runs(cx));
    assert_eq!(count(&mut app), (65, true));
    app.vps().fail_next_job(Ask::Runs, Fault::NoAnswer);
    app.change(|state, cx| state.read_runs_again(cx));
    app.read(|state| {
        let runs = state.job_runs().unwrap();
        assert_eq!((runs.rows.len(), runs.failure.is_some()), (65, true));
    });
    app.change(|state, cx| state.read_runs_again(cx));
    assert_eq!(count(&mut app), (65, true));
}

fn jobs_memory() -> Memory {
    one_extra(Tab::Jobs)
}

#[test]
#[ignore = "Needs graphics to take a picture"]
fn jobs() {
    picture("jobs", jobs_memory, |app| {
        app.change(|state, cx| state.choose_job(job(Planned::Packages), None, cx));
    });
}
