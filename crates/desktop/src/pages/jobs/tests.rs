use crate::{app, testing::DesktopTest};
use essorun_blocks::{dialog::DialogState, look::Theme};
use essorun_core::{
    api::{RunInfo, RunState},
    id::Id,
    schedule::Repeat,
};
use essorun_desktop::{
    daemon::{Key, News},
    example::{self, Ask, ExampleDaemon, Fault, Line, Planned, job, run},
    memory::Memory,
    state::AppState,
    tabs::{Place, Tab, Tabs},
};
use gpui_kit::{
    App, Context, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent,
    PlatformInput, Role, ScrollDelta, Window, point, px,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use std::time::Duration;

mod pictures;

struct Jobs(DesktopTest);

fn memory(show_list: bool) -> Memory {
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Jobs], 0);
    memory.show_list = show_list;
    memory
}

impl Jobs {
    fn open(job: Planned) -> Self {
        Self::sized(job, (1440., 900.), true)
    }

    fn sized(planned: Planned, (width, height): (f32, f32), list: bool) -> Self {
        let app = DesktopTest::open(Theme::Dark, width, height, memory(list), false);
        let mut jobs = Self(app);
        jobs.change(|state, cx| state.choose_job(job(planned), None, cx));
        jobs
    }

    fn change(&mut self, change: impl FnOnce(&mut AppState, &mut Context<AppState>)) {
        let state = self.0.state.clone();
        self.0
            .hidden
            .update(|_, cx| state.update(cx, |state, cx| change(state, cx)));
        self.frame(|_, _| {});
    }

    fn read<R>(&mut self, read: impl FnOnce(&AppState) -> R) -> R {
        let state = self.0.state.clone();
        self.0.hidden.update(|_, cx| read(state.read(cx)))
    }

    fn frame<R>(&mut self, act: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        // The page measures itself in the first frame.
        for _ in 0..2 {
            self.0.hidden.update(|window, cx| window.render_frame(cx));
        }
        self.0.hidden.update(|window, cx| {
            window.render_frame(cx);
            act(window, cx)
        })
    }

    fn click(&mut self, id: impl Into<String>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
        self.frame(|_, _| {});
    }

    /// A new window ignores clicks for a moment.
    fn answer(&mut self, id: &str) {
        self.0.wait(Duration::from_millis(400));
        self.click(id);
    }

    /// Delete stands in the menu.
    fn delete(&mut self) {
        self.click("job-more");
        self.click("job-delete");
    }

    fn shows(&mut self, id: impl Into<String>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn label(&mut self, id: &str) -> String {
        self.frame(|window, _| window.find(id.to_owned()).label().unwrap().to_owned())
    }

    fn disabled(&mut self, id: &str) -> bool {
        self.frame(|window, _| window.find(id.to_owned()).disabled() == Some(true))
    }

    /// Every label and every text that a screen reader finds.
    fn all(&mut self) -> Vec<String> {
        self.frame(|window, _| {
            let elements = window.elements();
            let words = elements.iter().flat_map(|one| [one.label(), one.value()]);
            words.flatten().map(str::to_owned).collect()
        })
    }

    fn says(&mut self, text: &str) -> bool {
        self.all().iter().any(|one| one.contains(text))
    }

    fn vps(&self) -> &ExampleDaemon {
        let machine = job(Planned::Packages).machine;
        self.0.example.machine(&machine).unwrap()
    }

    fn open_run(&mut self, run: &Key) {
        self.click(row(run));
    }

    fn state_of(&mut self, run: &Key) -> RunState {
        self.read(|state| state.find_run(run).unwrap().state)
    }

    /// Starts a run with the button and gives its key.
    fn start(&mut self, planned: Planned) -> Key {
        self.click("job-run");
        let key = job(planned);
        self.read(|state| Key {
            machine: key.machine.clone(),
            id: state.job(&key).unwrap().info.last_runs[0].id.clone(),
        })
    }

    /// Sends news of this job after a change that only a real machine makes.
    fn tell_run(&mut self, planned: Planned, index: usize, change: impl Fn(&mut RunInfo)) {
        let key = job(planned);
        let snapshot = self.0.snapshot(&key.machine);
        let mut news = (snapshot.jobs.into_iter())
            .find(|job| job.info.job.id == key.id)
            .unwrap();
        change(&mut news.info.last_runs[index]);
        self.0.tell(&key.machine, Ok(News::Job(news)));
        self.frame(|_, _| {});
    }
}

fn row(run: &Key) -> String {
    format!("job-run-{}", run.id)
}

fn job_row(job: &Key) -> String {
    format!("job-{}-{}", job.machine.0, job.id)
}

/// One of several quick clicks at the same place.
fn click_number(click_count: usize, id: &'static str, window: &mut Window, cx: &mut App) {
    let position = window.find(id).bounds().center();
    let button = MouseButton::Left;
    let down = MouseDownEvent {
        button,
        position,
        click_count,
        ..Default::default()
    };
    window.dispatch_event(PlatformInput::MouseDown(down), cx);
    window.render_frame(cx);
    let up = MouseUpEvent {
        button,
        position,
        click_count,
        ..Default::default()
    };
    window.dispatch_event(PlatformInput::MouseUp(up), cx);
}

#[test]
fn the_page_stands_where_it_is_drawn() {
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.open_run(&run(Planned::Packages, 0));
    let first = job_row(&job(Planned::Links));
    let chosen = job_row(&job(Planned::Packages));
    jobs.frame(|window, _| {
        for (id, x, y, width) in [
            ("jobs-new", 618., 39., 76.),
            (first.as_str(), 270., 80., 428.),
            (chosen.as_str(), 270., 150., 428.),
            ("job-name", 729., 58., 0.),
            ("job-next", 729., 87., 0.),
            ("job-pause", 1118., 60., 80.),
            ("job-edit", 1206., 60., 69.),
            ("job-run", 1283., 60., 95.),
            ("job-more", 1386., 60., 30.),
            ("job-when", 729., 169., 687.),
            ("job-permission", 729., 244., 687.),
            ("job-result", 729., 294., 687.),
            ("output", 753., 407., 663.),
        ] {
            let bounds = window.find(id.to_owned()).bounds();
            assert!((bounds.left() - px(x)).abs() <= px(1.5), "{id} {bounds:?}");
            assert!((bounds.top() - px(y)).abs() <= px(1.5), "{id} {bounds:?}");
            assert!(
                width == 0. || (bounds.size.width - px(width)).abs() <= px(1.5),
                "{id} {bounds:?}"
            );
        }
        let button = window.find("run-write").bounds();
        assert!((button.right() - px(1416.)).abs() <= px(1.), "{button:?}");
        let next = window.find(row(&run(Planned::Packages, 1))).bounds();
        assert!(
            (next.top() - button.bottom() - px(13.)).abs() <= px(1.),
            "{next:?}"
        );
    });
}

#[test]
fn the_mode_of_a_job_stands_in_the_list_and_in_its_details() {
    let mut jobs = Jobs::open(Planned::Packages);
    assert_eq!(
        jobs.label("job-mode"),
        "Full access. Codex never asks in this job."
    );
    let row = jobs.label(&job_row(&job(Planned::Packages)));
    assert!(row.contains("Full access"), "{row}");
    for (planned, mode) in [
        (Planned::Links, "Accept edits"),
        (Planned::Invoices, "Ask for approval"),
    ] {
        let row = jobs.label(&job_row(&job(planned)));
        assert!(!row.contains(mode), "{row}");
        jobs.change(|state, cx| state.choose_job(job(planned), None, cx));
        assert_eq!(jobs.label("job-mode"), mode);
    }
}

#[test]
fn a_job_says_only_what_is_known_about_it() {
    let mut jobs = Jobs::open(Planned::Packages);
    assert_eq!(jobs.label("jobs-heading"), "Jobs 5");
    assert_eq!(jobs.label("job-name"), "Update packages");
    assert_eq!(jobs.label("job-next"), "Next run tomorrow at 04:00");
    let value = |jobs: &mut Jobs, id: &str| {
        jobs.frame(|window, _| {
            let found = window.within(id.to_owned()).find("value");
            found.label().unwrap().to_owned()
        })
    };
    assert_eq!(
        value(&mut jobs, "job-when"),
        "Every day at 04:00, in your home time"
    );
    assert_eq!(value(&mut jobs, "job-where"), "shop on VPS");
    // No agent is started just to learn how it writes the name of its model.
    assert_eq!(
        value(&mut jobs, "job-agent"),
        "Codex with gpt-6.3-astra, reasoning high"
    );
    jobs.change(|state, cx| {
        state.ask_agent_settings(job(Planned::Packages).machine, "codex".into(), cx)
    });
    jobs.0.advance(Duration::from_secs(5));
    assert_eq!(
        value(&mut jobs, "job-agent"),
        "Codex with GPT-6.3-Astra, reasoning High"
    );
    assert_eq!(value(&mut jobs, "job-check"), "npm test");
    assert_eq!(value(&mut jobs, "job-result"), "Commit on its own branch");

    jobs.vps().change_job(&job(Planned::Packages).id, |job| {
        job.schedule.zone = "Europe/Berlin".into();
        job.settings.clear();
        job.check = false;
        job.message = "One line.\n".repeat(40);
    });
    assert_eq!(
        value(&mut jobs, "job-when"),
        "Every day at 04:00, in the time of Europe/Berlin"
    );
    assert_eq!(value(&mut jobs, "job-agent"), "Codex");
    assert_eq!(value(&mut jobs, "job-check"), "No check");
    let lines = |jobs: &mut Jobs| value(jobs, "job-task").lines().count();
    assert_eq!(lines(&mut jobs), 6);
    jobs.click("whole-task");
    assert_eq!(lines(&mut jobs), 40);
    jobs.vps().change_job(&job(Planned::Packages).id, |job| {
        job.schedule.repeat = Repeat::Hours {
            every: 6,
            start: example::now(),
        };
    });
    assert_eq!(value(&mut jobs, "job-when"), "Every 6 hours");
}

#[test]
fn only_an_opened_run_is_seen_and_it_shows_only_what_it_has() {
    let mut jobs = Jobs::open(Planned::Links);
    let (key, failed) = (job(Planned::Packages), run(Planned::Packages, 0));
    jobs.click(job_row(&key));
    let unseen =
        |jobs: &mut Jobs| jobs.read(|state| state.job(&key).unwrap().is_unseen(&failed.id));
    assert!(unseen(&mut jobs));
    assert_eq!(jobs.vps().asked(Ask::See), 0);
    jobs.open_run(&failed);
    assert!(!unseen(&mut jobs));
    assert!(jobs.shows("output"));
    assert_eq!(
        jobs.label("run-branch-words"),
        "Tried 3 times. The work is kept on its own branch:"
    );
    assert!(jobs.shows("run-branch"));
    assert!(jobs.says("Failed, npm test did not pass"));
    for id in [
        "run-conversation",
        "run-files",
        "run-again-button",
        "run-write",
    ] {
        assert!(jobs.shows(id), "{id}");
    }
    assert_eq!(jobs.label("run-write"), "Write to Codex");
    jobs.frame(|window, cx| {
        window.within("run-branch-copy").click("copy", cx);
        let copied = cx.read_from_clipboard().unwrap().text();
        assert_eq!(
            copied.as_deref(),
            Some("essorun/update-packages/2026-12-25-0400")
        );
    });
    // A run that passed has nothing to run again, and a skipped one has no conversation.
    jobs.open_run(&run(Planned::Packages, 1));
    assert!(jobs.shows("run-conversation") && !jobs.shows("run-again-button"));
    assert!(!jobs.shows("output"));
    jobs.open_run(&run(Planned::Packages, 3));
    for id in [
        "run-conversation",
        "run-files",
        "run-again-button",
        "run-write",
    ] {
        assert!(!jobs.shows(id), "{id}");
    }
    assert!(jobs.says("There is no conversation for this run."));
    jobs.open_run(&run(Planned::Packages, 3));
    assert!(!jobs.shows("run-none"));
}

#[test]
fn a_pull_request_is_a_link_only_with_a_web_address() {
    let mut jobs = Jobs::open(Planned::Tests);
    let passed = run(Planned::Tests, 0);
    jobs.open_run(&passed);
    assert!(jobs.shows("run-link") && !jobs.shows("run-address"));
    jobs.tell_run(Planned::Tests, 0, |run| {
        run.pull_request = Some("file:///etc/passwd".into());
    });
    assert!(jobs.shows("run-address") && !jobs.shows("run-link"));
}

#[test]
fn run_again_asks_each_time_and_repeats_only_the_step() {
    let mut jobs = Jobs::open(Planned::Packages);
    let failed = run(Planned::Packages, 0);
    jobs.open_run(&failed);
    jobs.click("run-again-button");
    assert!(jobs.shows("repeat-step") && jobs.shows("start-over"));
    // A click that was meant for the page does not answer the question.
    jobs.click("repeat-step");
    assert_eq!(jobs.vps().asked(Ask::Retry), 0);
    jobs.0.wait(Duration::from_millis(400));
    jobs.frame(|window, cx| window.press("escape", cx));
    assert!(!jobs.shows("repeat-step"));
    let back = row(&failed);
    jobs.frame(|window, _| {
        let row = window.within(back).find("row");
        assert_eq!(row.focused(), Some(true));
    });
    assert_eq!(jobs.vps().asked(Ask::Retry) + jobs.vps().asked(Ask::Run), 0);

    jobs.click("run-again-button");
    jobs.0.wait(Duration::from_millis(400));
    jobs.frame(|window, cx| window.double_click("repeat-step", cx));
    assert_eq!(jobs.vps().asked(Ask::Retry), 1);
    assert_eq!(jobs.vps().asked(Ask::Run), 0);
    assert_eq!(jobs.state_of(&failed), RunState::Checking);
    assert!(!jobs.shows("run-again-button"));
}

#[test]
fn everything_from_the_beginning_is_a_new_run() {
    let mut jobs = Jobs::open(Planned::Packages);
    let failed = run(Planned::Packages, 0);
    jobs.open_run(&failed);
    jobs.click("run-again-button");
    jobs.answer("start-over");
    assert_eq!(jobs.vps().asked(Ask::Run), 1);
    assert_eq!(jobs.vps().asked(Ask::Retry), 0);
    assert_eq!(jobs.state_of(&failed), RunState::Failed);
    assert_eq!(
        jobs.label("job-next"),
        "A run works now. Next run tomorrow at 04:00"
    );
    // Another one cannot start now, but the step can still be repeated.
    jobs.click("run-again-button");
    assert!(jobs.disabled("start-over"));
    assert!(!jobs.disabled("repeat-step"));
}

#[test]
fn a_refused_new_start_is_said_beside_the_run_and_not_lost_with_it() {
    let mut jobs = Jobs::open(Planned::Packages);
    let failed = run(Planned::Packages, 0);
    jobs.open_run(&failed);
    jobs.vps().fail_next_job(Ask::Run, Fault::Refuse);
    jobs.click("run-again-button");
    jobs.answer("start-over");
    let said = |jobs: &mut Jobs| {
        jobs.frame(|window, _| {
            ["run-problem", "job-problem"].map(|id| window.try_find((id, 0usize)).is_some())
        })
    };
    assert_eq!(said(&mut jobs), [true, false]);
    jobs.open_run(&failed);
    assert_eq!(said(&mut jobs), [false, true]);
}

#[test]
fn a_step_that_cannot_be_repeated_is_not_offered() {
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.open_run(&run(Planned::Packages, 0));
    jobs.tell_run(Planned::Packages, 0, |run| {
        run.reason =
            Some("The agent worked for 3 hours, which is the longest time for a run.".into());
    });
    jobs.click("run-again-button");
    assert!(!jobs.shows("repeat-step"));
    assert!(jobs.shows("start-over"));
}

#[test]
fn a_lost_answer_about_a_step_is_not_repeated_by_itself() {
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.open_run(&run(Planned::Packages, 0));
    jobs.vps().fail_next_job(Ask::Retry, Fault::NoAnswer);
    jobs.click("run-again-button");
    jobs.answer("repeat-step");
    jobs.0.wait(Duration::from_secs(60));
    assert_eq!(jobs.vps().asked(Ask::Retry), 1);
    assert!(jobs.says("It is not confirmed that the step is repeated."));
    jobs.vps().fail_next_job(Ask::Retry, Fault::Refuse);
    jobs.click("run-again-button");
    jobs.answer("repeat-step");
    assert!(jobs.says("The step was not repeated."));
}

#[test]
fn two_quick_presses_start_only_one_run() {
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.frame(|window, cx| window.double_click("job-run", cx));
    assert_eq!(jobs.vps().asked(Ask::Run), 1);
    assert!(jobs.disabled("job-run"));

    // A key that stays down repeats itself.
    let mut jobs = Jobs::open(Planned::Invoices);
    jobs.vps().fail_next_job(Ask::Run, Fault::Refuse);
    jobs.frame(|window, cx| {
        window.press("tab", cx);
        while window.find("job-run").focused() != Some(true) {
            window.press("tab", cx);
        }
    });
    let keystroke = Keystroke::parse("enter").unwrap();
    for is_held in [false, true, true, true] {
        let down = PlatformInput::KeyDown(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held,
            prefer_character_input: false,
        });
        jobs.frame(|window, cx| window.dispatch_event(down, cx));
    }
    let up = PlatformInput::KeyUp(KeyUpEvent { keystroke });
    jobs.frame(|window, cx| window.dispatch_event(up, cx));
    jobs.frame(|_, _| {});
    assert_eq!(jobs.vps().asked(Ask::Run), 1);
    assert!(jobs.says("The run did not start."));
}

#[test]
fn a_busy_job_and_a_lost_answer_are_said_beside_the_button() {
    let mut jobs = Jobs::open(Planned::Packages);
    let key = job(Planned::Packages);
    jobs.0.line(&key, Line::Silent);
    jobs.click("job-run");
    jobs.0.wait(Duration::from_secs(60));
    assert!(jobs.says("It is not confirmed that the run started."));
    jobs.0.line(&key, Line::Up);
    jobs.click("job-run");
    assert!(!jobs.says("It is not confirmed"));
    jobs.change(|state, cx| state.run_job(key, cx));
    assert!(jobs.says("The run did not start. A run of this job is not over yet."));
}

#[test]
fn a_working_run_stops_once_and_goes_on_only_when_the_user_says_so() {
    let mut jobs = Jobs::open(Planned::Invoices);
    let started = jobs.start(Planned::Invoices);
    jobs.0.advance(Duration::from_secs(1));
    jobs.open_run(&started);
    assert!(jobs.shows("run-stop") && !jobs.shows("run-continue"));
    // Continue takes the place of Stop, and the second click would press it.
    jobs.frame(|window, cx| {
        click_number(1, "run-stop", window, cx);
    });
    let focus = row(&started);
    jobs.frame(|window, _| {
        assert_eq!(window.within(focus).find("row").focused(), Some(true));
    });
    jobs.frame(|window, cx| {
        click_number(2, "run-continue", window, cx);
    });
    assert_eq!(jobs.state_of(&started), RunState::Interrupted);
    assert!(jobs.says("Continue lets the run go on to its end"));
    jobs.click("run-continue");
    assert_eq!(jobs.state_of(&started), RunState::Working);
    assert!(jobs.shows("run-stop"));
}

#[test]
fn a_lost_stop_and_a_lost_continue_are_not_confirmed() {
    let mut jobs = Jobs::open(Planned::Invoices);
    let started = jobs.start(Planned::Invoices);
    jobs.0.advance(Duration::from_secs(1));
    jobs.open_run(&started);
    jobs.vps().fail_next_stop(Fault::NoAnswer);
    jobs.click("run-stop");
    jobs.0.wait(Duration::from_secs(200));
    assert!(jobs.says("It is not confirmed that the run stopped."));
    assert_eq!(jobs.state_of(&started), RunState::Working);
    jobs.click("run-stop");
    assert_eq!(jobs.state_of(&started), RunState::Interrupted);
    jobs.0.line(&started, Line::Silent);
    jobs.click("run-continue");
    jobs.0.wait(Duration::from_secs(200));
    assert!(jobs.says("It is not confirmed that the run goes on."));
    // The news says what really happened.
    jobs.0.line(&started, Line::Up);
    assert_eq!(jobs.state_of(&started), RunState::Working);
    assert!(!jobs.says("It is not confirmed"));
}

#[test]
fn a_question_leads_to_the_conversation() {
    let mut jobs = Jobs::open(Planned::Packages);
    let failed = run(Planned::Packages, 0);
    jobs.open_run(&failed);
    jobs.tell_run(Planned::Packages, 0, |run| {
        run.state = RunState::NeedsYou;
        run.ended = None;
        run.reason = None;
    });
    assert!(jobs.says("Its question is in the conversation."));
    jobs.click("run-conversation");
    let session = jobs.read(|state| state.run_session(&failed)).unwrap();
    assert!(jobs.read(|state| *state.tabs().active_part().active() == Tab::Session(session)));
}

#[test]
fn a_job_is_deleted_only_when_the_machine_says_so() {
    let mut jobs = Jobs::open(Planned::Packages);
    let key = job(Planned::Packages);
    let there = |jobs: &mut Jobs| jobs.shows(job_row(&key));
    jobs.delete();
    jobs.frame(|window, _| {
        for id in ["remove-here", "remove-pushed"] {
            assert_ne!(window.find(id).checked(), Some(true), "{id}");
        }
    });
    jobs.0.wait(Duration::from_millis(400));
    jobs.frame(|window, cx| window.press("escape", cx));
    assert!(!jobs.shows("confirm-remove-job"));
    jobs.frame(|window, _| assert_eq!(window.find("job-more").focused(), Some(true)));

    jobs.delete();
    jobs.answer("remove-here");
    jobs.click("confirm-remove-job");
    assert!(there(&mut jobs));
    assert_eq!(jobs.label("confirm-remove-job"), "Delete anyway");
    assert!(jobs.says("not merged yet"));
    // A click that came too early for the warning does not agree to it.
    jobs.click("confirm-remove-job");
    assert_eq!(jobs.vps().asked(Ask::Remove), 1);

    jobs.vps().fail_next_removal("Could not reach GitHub.");
    jobs.answer("confirm-remove-job");
    assert!(there(&mut jobs));
    assert!(jobs.says("The job was not deleted. Could not reach GitHub."));
    assert!(jobs.says("The job stays, and it is paused."));
    jobs.click("confirm-remove-job");
    jobs.answer("confirm-remove-job");
    assert!(!there(&mut jobs));
    assert!(jobs.says("Deleted on VPS: 3 sessions"));
    assert!(!jobs.shows("confirm-remove-job"));
    jobs.answer("cancel-remove-job");
    assert!(!jobs.shows("cancel-remove-job"));
    assert_eq!(jobs.label("jobs-heading"), "Jobs 4");
}

#[test]
fn the_question_says_that_a_working_run_stops() {
    let mut jobs = Jobs::open(Planned::Invoices);
    jobs.start(Planned::Invoices);
    jobs.delete();
    assert!(jobs.says("A run of this job is not over. It will stop."));
    // A lost answer is no deletion.
    jobs.vps().fail_next_job(Ask::Remove, Fault::NoAnswer);
    jobs.answer("confirm-remove-job");
    jobs.0.wait(Duration::from_secs(60));
    assert!(jobs.says("It is not confirmed that the job was deleted."));
    assert!(jobs.shows(job_row(&job(Planned::Invoices))));
}

#[test]
fn a_machine_that_is_away_keeps_its_jobs_and_takes_no_orders() {
    let mut jobs = Jobs::open(Planned::Packages);
    let key = job(Planned::Packages);
    let failed = run(Planned::Packages, 0);
    jobs.open_run(&failed);
    jobs.0.line(&failed, Line::Down);
    assert!(jobs.label(&job_row(&key)).contains("not connected"));
    assert_eq!(jobs.label("job-offline"), "VPS is not answering.");
    jobs.click("job-more");
    for id in [
        "job-delete",
        "job-pause",
        "job-edit",
        "job-run",
        "run-files",
        "run-again-button",
    ] {
        assert!(jobs.disabled(id), "{id}");
    }
    assert!(!jobs.disabled("run-conversation"));
    jobs.0.line(&failed, Line::Up);
    jobs.0.wait(Duration::from_secs(2));
    assert!(!jobs.disabled("job-run"));
}

#[test]
fn the_menu_of_a_job_works_with_the_keyboard() {
    let mut jobs = Jobs::open(Planned::Packages);
    assert_eq!(jobs.label("job-more"), "More actions");
    // The three dots stand after Run now.
    jobs.click("job-more");
    jobs.frame(|window, cx| {
        let menu = window.find_by_label("Actions of this job");
        assert_eq!(menu.role(), Some(Role::Menu));
        let edge = window.find("job-more").bounds();
        assert!((menu.bounds().right() - edge.right()).abs() <= px(1.));
        assert!((menu.bounds().top() - edge.bottom() - px(5.)).abs() <= px(1.5));
        assert_eq!(window.find("job-delete").label(), Some("Delete…"));
        window.press("escape", cx);
    });
    assert!(!jobs.shows("job-delete"));
    jobs.frame(|window, cx| {
        assert_eq!(window.find("job-more").focused(), Some(true));
        window.press("enter", cx);
    });
    jobs.frame(|window, cx| {
        assert!(window.try_find("job-delete").is_some());
        window.press("down", cx);
        window.press("enter", cx);
    });
    assert!(jobs.shows("confirm-remove-job"));
    assert!(!jobs.shows("job-delete"));

    // The menu belongs to one job.
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.click("job-more");
    jobs.change(|state, cx| state.choose_job(job(Planned::Links), None, cx));
    assert!(!jobs.shows("job-delete"));
}

#[test]
fn a_narrow_part_moves_pause_and_edit_into_the_menu() {
    let mut jobs = Jobs::sized(Planned::Links, (280., 400.), false);
    jobs.click(job_row(&job(Planned::Packages)));
    assert!(jobs.shows("job-run"));
    assert!(!jobs.shows("job-pause") && !jobs.shows("job-edit"));
    jobs.click("job-more");
    for (id, name) in [
        ("job-pause", "Pause"),
        ("job-edit", "Edit"),
        ("job-delete", "Delete…"),
    ] {
        assert_eq!(jobs.label(id), name);
    }
    jobs.click("job-pause");
    jobs.click("job-more");
    assert_eq!(jobs.label("job-pause"), "Resume");
    jobs.click("job-edit");
    assert!(jobs.read(|state| matches!(state.tabs().active_part().active(), Tab::EditJob(_))));
}

#[test]
fn a_job_is_paused_and_goes_on() {
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.click("job-pause");
    assert_eq!(jobs.label("job-pause"), "Resume");
    assert_eq!(jobs.label("job-next"), "Paused. It starts no new runs");
    jobs.vps().fail_next_job(Ask::Pause, Fault::Refuse);
    jobs.click("job-pause");
    assert!(jobs.says("The job was not changed."));
    jobs.click("job-pause");
    assert_eq!(jobs.label("job-pause"), "Pause");
    assert!(!jobs.says("The job was not changed."));
    jobs.click("job-edit");
    let edit = Tab::EditJob(job(Planned::Packages));
    assert!(jobs.read(|state| *state.tabs().active_part().active() == edit));
}

#[test]
fn a_job_without_runs_and_a_list_that_cannot_be_read_say_so() {
    let mut jobs = Jobs::open(Planned::Invoices);
    assert_eq!(jobs.label("job-runs-words"), "No runs yet.");
    jobs.vps().fail_next_job(Ask::Runs, Fault::NoAnswer);
    jobs.click(job_row(&job(Planned::Links)));
    jobs.0.wait(Duration::from_secs(60));
    assert!(
        jobs.label("runs-failure")
            .starts_with("The runs could not be read.")
    );
    jobs.click("read-runs-again");
    assert!(!jobs.shows("runs-failure"));
    assert!(jobs.shows(row(&run(Planned::Links, 0))));
}

#[test]
fn many_runs_come_in_steps_and_the_last_one_can_be_reached() {
    let mut jobs = Jobs::open(Planned::Links);
    let key = job(Planned::Packages);
    jobs.vps().add_old_runs(&key.id, 195);
    jobs.click(job_row(&key));
    // The last page is full, so only one more question shows that it was the last.
    for _ in 0..4 {
        jobs.scroll_to_end();
        jobs.click("older-runs");
    }
    let (count, last) = jobs.read(|state| {
        let runs = state.job_runs().unwrap();
        (runs.rows.len(), runs.rows.last().unwrap().id.clone())
    });
    assert_eq!(count, 200);
    jobs.scroll_to_end();
    let last = format!("job-run-{last}");
    assert!(jobs.shows(last.clone()));
    assert!(!jobs.shows("older-runs"));
    // Only the rows in view are drawn.
    let drawn = jobs.frame(|window, _| {
        let elements = window.elements();
        let runs = elements.iter().filter(|one| one.label() == Some("Passed"));
        runs.count()
    });
    assert!(drawn < 60, "{drawn}");
}

#[test]
fn a_narrow_part_shows_the_list_or_one_job() {
    for size in [(825. - 264., 500.), (300., 194.)] {
        let mut jobs = Jobs::sized(Planned::Links, size, false);
        let key = job(Planned::Packages);
        assert!(jobs.shows(job_row(&job(Planned::Links))), "{size:?}");
        assert!(!jobs.shows("job-name"));
        jobs.frame(|window, cx| {
            window.find(job_row(&job(Planned::Links)));
            window.press("tab", cx);
            while window
                .try_find(job_row(&key))
                .is_none_or(|row| row.focused() != Some(true))
            {
                let list = window.find(job_row(&job(Planned::Links))).focused() == Some(true);
                window.press(if list { "down" } else { "tab" }, cx);
            }
            window.press("enter", cx);
        });
        assert_eq!(jobs.label("job-name"), "Update packages");
        assert!(!jobs.shows(job_row(&key)));
        jobs.frame(|window, _| {
            let right = px(size.0);
            for element in window.elements() {
                if element.role() == Some(Role::Button) && element.visible() {
                    assert!(element.bounds().right() <= right, "{:?}", element.label());
                }
            }
            assert_eq!(window.find("jobs-back").focused(), Some(true));
        });
        jobs.click("jobs-back");
        jobs.frame(|window, _| {
            assert_eq!(window.find(job_row(&key)).focused(), Some(true));
        });
        // Another page leads to one run, which comes into view.
        let failed = run(Planned::Packages, 0);
        jobs.change(|state, cx| {
            state.open_job(key.clone(), Some(failed.id.clone()), Place::Current, cx)
        });
        let wanted = row(&failed);
        jobs.frame(|window, _| assert!(window.find(wanted).visible()));
    }
}

#[test]
fn after_a_deletion_a_narrow_part_shows_the_list() {
    let mut jobs = Jobs::sized(Planned::Links, (500., 600.), false);
    jobs.click(job_row(&job(Planned::Invoices)));
    jobs.delete();
    jobs.answer("confirm-remove-job");
    jobs.answer("cancel-remove-job");
    assert!(!jobs.shows("job-name"));
    assert_eq!(jobs.label("jobs-heading"), "Jobs 4");
}

#[test]
fn the_keyboard_moves_through_the_jobs_and_scrolls_one() {
    let mut jobs = Jobs::sized(Planned::Packages, (1100., 500.), false);
    jobs.click(job_row(&job(Planned::Packages)));
    let rows = [Planned::Packages, Planned::Invoices, Planned::Summary];
    let rows = rows.map(|planned| job_row(&job(planned)));
    jobs.frame(|window, cx| {
        for row in &rows[1..] {
            window.press("down", cx);
            assert_eq!(window.find(row.clone()).focused(), Some(true));
        }
        window.press("up", cx);
        assert_eq!(window.find(rows[1].clone()).focused(), Some(true));
        window.press("enter", cx);
    });
    assert_eq!(jobs.label("job-name"), "Move old invoices");
    jobs.click(rows[0].clone());
    jobs.open_run(&run(Planned::Packages, 0));
    let opened = row(&run(Planned::Packages, 0));
    jobs.frame(|window, _| {
        let row = window.within(opened).find("row");
        assert_eq!(row.expanded(), Some(true));
    });
    let top = |window: &Window| window.try_find("job-name").map(|name| name.bounds().top());
    jobs.frame(|window, cx| {
        let before = top(window);
        window.press("end", cx);
        assert_ne!(top(window), before);
        window.press("home", cx);
        assert_eq!(top(window), before);
    });
}

#[test]
fn without_jobs_the_page_says_what_a_job_is() {
    let app = DesktopTest::open(Theme::Dark, 1440., 900., memory(true), false);
    let mut jobs = Jobs(app);
    for planned in [
        Planned::Links,
        Planned::Packages,
        Planned::Invoices,
        Planned::Summary,
        Planned::Tests,
    ] {
        let key = job(planned);
        jobs.0.tell(&key.machine, Ok(News::JobDeleted(key.id)));
    }
    assert_eq!(jobs.label("no-jobs"), "No jobs yet.");
    assert!(!jobs.shows("job-detail"));
    jobs.click("jobs-new");
    assert!(jobs.read(|state| matches!(state.tabs().active_part().active(), Tab::NewJob(_))));
}

#[test]
fn the_conversation_of_a_stopped_run_leads_to_its_job() {
    let mut jobs = Jobs::open(Planned::Invoices);
    let started = jobs.start(Planned::Invoices);
    jobs.0.advance(Duration::from_secs(1));
    jobs.open_run(&started);
    jobs.click("run-stop");
    jobs.click("run-conversation");
    jobs.frame(|window, _| {
        assert_eq!(
            window.find("run-waits").value(),
            Some("The run waits. It goes on from the page of its job.")
        );
    });
    jobs.click("open-job");
    assert!(jobs.shows("run-continue"));
    assert!(jobs.read(|state| state.chosen_run() == Some(&started.id)));
}

#[test]
fn the_question_about_a_run_goes_away_with_it() {
    let (key, failed) = (job(Planned::Packages), run(Planned::Packages, 0));
    type Act = fn(&mut Jobs);
    let goes: [Act; 4] = [
        |jobs| jobs.change(|state, cx| state.choose_job(job(Planned::Links), None, cx)),
        |jobs| {
            let key = job(Planned::Packages);
            jobs.0.tell(&key.machine, Ok(News::JobDeleted(key.id)));
        },
        // It works again, because another device repeated the step.
        |jobs| {
            jobs.tell_run(Planned::Packages, 0, |run| {
                run.state = RunState::Checking;
                run.ended = None;
            })
        },
        |jobs| jobs.change(|state, cx| state.open_tab(Tab::Look, Place::Current, cx)),
    ];
    for (at, go) in goes.into_iter().enumerate() {
        let mut jobs = Jobs::open(Planned::Packages);
        jobs.open_run(&failed);
        jobs.click("run-again-button");
        assert!(jobs.shows("start-over"));
        jobs.frame(|window, cx| assert!(DialogState::is_open_in(window, cx)));
        go(&mut jobs);
        assert!(!jobs.shows("start-over"), "{at}");
        jobs.frame(|window, cx| assert!(!DialogState::is_open_in(window, cx), "{at}"));
        assert_eq!(jobs.vps().asked(Ask::Run) + jobs.vps().asked(Ask::Retry), 0);
    }
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.open_run(&failed);
    jobs.click("run-again-button");
    let name = jobs.read(|state| state.job(&key).unwrap().info.job.name.clone());
    jobs.frame(|window, _| {
        let elements = window.elements();
        let dialog = elements.iter().find(|one| one.role() == Some(Role::Dialog));
        let label = dialog.unwrap().label().unwrap();
        assert!(label.contains(&name), "{label}");
    });
}

#[test]
fn the_end_of_a_removal_is_shown_on_every_page() {
    let mut jobs = Jobs::open(Planned::Packages);
    let key = job(Planned::Packages);
    jobs.delete();
    jobs.vps().fail_next_removal("Could not reach GitHub.");
    jobs.change(|state, cx| {
        state.remove_job(cx);
        state.close_removal(cx);
        state.open_tab(Tab::Look, Place::Current, cx);
    });
    assert!(jobs.says("The job was not deleted. Could not reach GitHub."));
    jobs.answer("cancel-remove-job");
    jobs.frame(|window, cx| assert!(!DialogState::is_open_in(window, cx)));
    assert!(jobs.read(|state| state.job(&key).is_some()));
}

#[test]
fn the_end_of_a_removal_waits_while_somebody_writes() {
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.delete();
    jobs.vps().fail_next_removal("Could not reach GitHub.");
    jobs.change(|state, cx| {
        state.close_removal(cx);
        state.new_job(None, Place::Current, cx);
    });
    jobs.frame(|window, cx| {
        window.click("job-task", cx);
        window.input("Look", cx);
    });
    jobs.change(|state, cx| {
        state.ask_remove_job(job(Planned::Packages), cx);
        state.remove_job(cx);
        state.close_removal(cx);
    });
    jobs.frame(|window, cx| {
        assert!(!DialogState::is_open_in(window, cx));
        window.input(" here", cx);
        window.press("enter", cx);
    });
    let text = jobs.read(|state| state.memory().job_drafts[0].form.task.clone());
    assert_eq!(text, "Look here\n");
    // It comes as soon as the field is left.
    jobs.frame(|window, cx| window.press("tab", cx));
    assert!(jobs.says("The job was not deleted. Could not reach GitHub."));
    jobs.answer("cancel-remove-job");
    jobs.frame(|window, cx| assert!(!DialogState::is_open_in(window, cx)));
}

#[test]
fn the_second_half_of_a_double_click_starts_and_deletes_nothing() {
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.open_run(&run(Planned::Packages, 0));
    jobs.click("run-again-button");
    jobs.0.wait(Duration::from_millis(400));
    jobs.frame(|window, cx| click_number(2, "start-over", window, cx));
    assert!(jobs.shows("start-over"));
    assert_eq!(jobs.vps().asked(Ask::Run), 0);
    jobs.answer("cancel-run-again");
    jobs.delete();
    jobs.0.wait(Duration::from_millis(400));
    jobs.frame(|window, cx| click_number(2, "confirm-remove-job", window, cx));
    assert_eq!(jobs.vps().asked(Ask::Remove), 0);
    jobs.click("confirm-remove-job");
    assert_eq!(jobs.vps().asked(Ask::Remove), 1);
}

#[test]
fn an_older_run_also_has_the_way_to_its_page() {
    let mut jobs = Jobs::open(Planned::Invoices);
    let started = jobs.start(Planned::Invoices);
    jobs.0.advance(Duration::from_secs(1));
    jobs.open_run(&started);
    jobs.click("run-stop");
    // The news tells only about the newest runs.
    let key = job(Planned::Invoices);
    let snapshot = jobs.0.snapshot(&key.machine);
    let mut news = (snapshot.jobs.into_iter())
        .find(|job| job.info.job.id == key.id)
        .unwrap();
    news.info.last_runs.clear();
    news.unseen = None;
    jobs.0.tell(&key.machine, Ok(News::Job(news)));
    jobs.click("run-conversation");
    jobs.click("open-job");
    assert!(jobs.read(|state| state.chosen_run() == Some(&started.id)));
}

#[test]
fn a_time_that_is_over_on_a_machine_that_is_away_is_no_next_run() {
    let mut jobs = Jobs::open(Planned::Links);
    let links = job(Planned::Links);
    jobs.0.line(&links, Line::Down);
    assert_eq!(jobs.label("job-next"), "Next run today at 17:00");
    jobs.0.advance(Duration::from_secs(5 * 60 * 60));
    assert_eq!(
        jobs.label("job-next"),
        "A run was planned for today at 17:00. The app does not know if it ran"
    );
    assert!(jobs.label(&job_row(&links)).contains("Not known"));
    let order: Vec<_> = jobs.read(|state| state.jobs().into_iter().map(|row| row.key).collect());
    let at = |planned| order.iter().position(|key| *key == job(planned)).unwrap();
    assert!(at(Planned::Links) > at(Planned::Packages));
    assert!(at(Planned::Links) > at(Planned::Summary));
    let list = jobs.frame(|window, _| window.find("jobs").description().map(str::to_owned));
    assert_eq!(list.as_deref(), Some("next 27 Dec 04:00"));
}

#[test]
fn a_step_before_the_commit_says_that_the_agent_can_work_again() {
    let mut jobs = Jobs::open(Planned::Packages);
    jobs.open_run(&run(Planned::Packages, 0));
    let words = |jobs: &mut Jobs| {
        jobs.click("run-again-button");
        let words =
            jobs.frame(|window, _| window.find("repeat-step").description().unwrap().to_owned());
        jobs.answer("cancel-run-again");
        words
    };
    assert!(!words(&mut jobs).contains("check"));
    jobs.tell_run(Planned::Packages, 0, |run| {
        run.commit = None;
        run.reason = Some("The work could not be committed. The disk is full.".into());
    });
    let words = words(&mut jobs);
    assert!(
        words.contains("check") && words.contains("agent can"),
        "{words}"
    );
}

impl Jobs {
    /// Scrolls the details of the job to their end.
    fn scroll_to_end(&mut self) {
        self.frame(|window, cx| {
            let far = ScrollDelta::Pixels(point(px(0.), px(-100_000.)));
            window.scroll("job-detail", far, cx);
        });
    }
}
