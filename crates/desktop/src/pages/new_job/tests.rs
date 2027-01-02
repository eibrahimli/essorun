use crate::{
    app::{self, HEIGHT, WIDTH},
    testing::{DesktopTest, picture_of},
};
use essorun_blocks::look::Theme;
use essorun_core::{
    api::{JobResult, JobSettings, Problem, ProjectSettings},
    permission::Permission,
    schedule::{Day, Repeat},
};
use essorun_desktop::{
    daemon::{Failure, Key, News},
    example::{self, Ask, Fault, Line, Planned, Scene, job},
    memory::{JobDraft, JobDraftKey, JobForm, Memory},
    state::{AppState, Delivery, REASONING},
    tabs::{Place, Tab, Tabs},
};
use gpui_kit::{
    Context, Role, px,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use std::time::Duration;

const TASK: &str = "Run the tests. If one fails, find out why and fix it.";

/// The window of the drawing, with this task in the form of a new job.
fn memory(task: &str) -> (JobDraftKey, Memory) {
    let key = JobDraftKey::New(essorun_core::id::Id::random());
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Session(example::key(Scene::Login)), key.tab()], 1);
    memory
        .agent_settings
        .entry("codex".into())
        .or_default()
        .insert(REASONING.into(), "high".into());
    memory.job_drafts.push(JobDraft {
        key: key.clone(),
        form: JobForm {
            task: task.into(),
            project: Some("shop".into()),
            ..JobForm::default()
        },
        began: None,
        attempt: None,
        not_sent: false,
    });
    (key, memory)
}

fn open(task: &str) -> (JobDraftKey, DesktopTest) {
    let (key, memory) = memory(task);
    let app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, memory, false);
    (key, app)
}

fn edit(planned: Planned) -> (JobDraftKey, DesktopTest) {
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    (begin_edit(&mut app, planned), app)
}

fn begin_edit(app: &mut DesktopTest, planned: Planned) -> JobDraftKey {
    let key = job(planned);
    act(app, |state, cx| {
        state.edit_job(key.clone(), Place::Current, cx)
    });
    app.advance(example::VISIT);
    act(app, |_, _| {});
    JobDraftKey::Edit(key)
}

fn act(app: &mut DesktopTest, change: impl FnOnce(&mut AppState, &mut Context<AppState>)) {
    let state = app.state.clone();
    app.hidden.update(|_, cx| state.update(cx, change));
    app.hidden.update(|window, cx| window.render_frame(cx));
}

fn read<R>(app: &mut DesktopTest, read: impl FnOnce(&AppState) -> R) -> R {
    let state = app.state.clone();
    app.hidden.update(|_, cx| read(state.read(cx)))
}

fn click(app: &mut DesktopTest, id: &'static str) {
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    });
    app.hidden.update(|window, cx| window.render_frame(cx));
}

fn press(app: &mut DesktopTest, key: &str) {
    app.hidden.update(|window, cx| window.press(key, cx));
    app.hidden.update(|window, cx| window.render_frame(cx));
}

/// Replaces the text of a field.
fn write(app: &mut DesktopTest, id: &'static str, text: &str) {
    click(app, id);
    app.hidden.update(|window, cx| {
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.input(text, cx);
    });
    app.hidden.update(|window, cx| window.render_frame(cx));
}

fn label(app: &mut DesktopTest, id: &'static str) -> String {
    app.hidden
        .update(|window, _| window.find(id).label().unwrap_or_default().to_owned())
}

/// The title and the words of the message above the buttons.
fn status(app: &mut DesktopTest) -> (String, String) {
    app.hidden.update(|window, _| {
        let status = window.find("job-status");
        (
            status.label().unwrap_or_default().to_owned(),
            status.description().unwrap_or_default().to_owned(),
        )
    })
}

fn can_save(app: &mut DesktopTest) -> bool {
    app.hidden
        .update(|window, _| window.find("save-job").disabled() != Some(true))
}

/// Saves the job, and agrees when it has Full access.
fn save(app: &mut DesktopTest) {
    click(app, "save-job");
    if shows(app, "save-full-access") {
        agree(app);
    }
}

/// A new window ignores clicks for a moment.
fn agree(app: &mut DesktopTest) {
    app.wait(Duration::from_millis(400));
    click(app, "save-full-access");
}

fn shows(app: &mut DesktopTest, id: &'static str) -> bool {
    app.hidden.update(|window, _| window.try_find(id).is_some())
}

/// The machine says which modes its agents offer, as another version of it can.
fn offer(app: &mut DesktopTest, modes: &[Permission]) {
    let machine = job(Planned::Packages).machine;
    let mut status = app.snapshot(&machine).status;
    for agent in &mut status.agents {
        agent.permissions = modes.to_vec();
    }
    app.tell(&machine, Ok(News::Status(status)));
    act(app, |_, _| {});
}

fn vps(app: &DesktopTest) -> &example::ExampleDaemon {
    app.example
        .machine(&job(Planned::Packages).machine)
        .unwrap()
}

/// The settings of the job that the Jobs page shows after saving.
fn saved(app: &mut DesktopTest) -> JobSettings {
    read(app, |state| {
        assert_eq!(state.tabs().active_part().active(), &Tab::Jobs);
        let key = state.chosen_job().unwrap();
        state.job(key).unwrap().info.job.clone()
    })
}

fn settings(app: &mut DesktopTest, key: &Key) -> JobSettings {
    read(app, |state| state.job(key).unwrap().info.job.clone())
}

fn form(app: &mut DesktopTest, key: &JobDraftKey) -> JobForm {
    read(app, |state| state.job_draft(key).unwrap().form.clone())
}

#[test]
fn the_form_is_where_the_drawing_has_it() {
    let (_, mut app) = open(TASK);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        for (id, x, y, width, height) in [
            ("job-task", 532., 138., 640., 108.),
            ("job-project", 544., 210., 73., 24.),
            ("job-machine", 621., 210., 66.83, 24.),
            ("job-agent", 691.99, 210., 78.83, 24.),
            ("job-model", 774.82, 210., 122.25, 24.),
            ("job-reasoning", 900.61, 210., 68.67, 24.),
            ("job-permission", 973.28, 210., 131., 24.),
            ("job-name-field", 682., 272., 490., 28.),
            ("job-once", 682., 364., 51., 28.),
            ("job-days", 817., 364., 49., 28.),
            ("job-every", 870., 364., 55., 28.),
            ("job-day-mon", 682., 404., 42., 28.),
            ("job-day-sun", 970., 404., 42., 28.),
            ("job-time", 1026., 404., 60., 28.),
            ("job-check", 1132., 494., 40., 24.),
            ("job-commit", 682., 572., 166., 28.),
            ("job-pull-request", 852., 572., 89., 28.),
            ("cancel-job", 1004., 664., 76., 28.),
            ("save-job", 1088., 664., 84., 28.),
        ] {
            let bounds = window.find(id).bounds();
            let wrong = |a: gpui_kit::Pixels, b: f32| (a - px(b)).abs() > px(1.5);
            assert!(
                !(wrong(bounds.left(), x)
                    || wrong(bounds.top(), y)
                    || wrong(bounds.size.width, width)
                    || wrong(bounds.size.height, height)),
                "{id}: {bounds:?}"
            );
        }
        assert_eq!(window.find_by_label("Task").focused(), Some(true));
        assert_eq!(window.find("job-day-mon").checked(), Some(true));
        assert_eq!(window.find("job-day-sat").checked(), Some(false));
        assert_eq!(window.find("job-day-mon").role(), Some(Role::CheckBox));
        assert_eq!(window.find("job-check").checked(), Some(true));
    });
    assert_eq!(
        label(&mut app, "job-check"),
        "Run npm test when the work is done"
    );
    assert_eq!(label(&mut app, "job-when-note"), "In your home time");
    assert_eq!(
        label(&mut app, "job-next"),
        "The first run is on Monday at 07:15."
    );
}

#[test]
fn the_keyboard_saves_one_job_and_the_jobs_page_shows_it() {
    let (_, mut app) = open("");
    assert!(!can_save(&mut app));
    press(&mut app, "cmd-enter");
    assert_eq!(vps(&app).asked(Ask::Add), 0);
    app.hidden.update(|window, cx| {
        window.input("Look for old links.", cx);
        window.press("enter", cx);
        window.input("Remove them.", cx);
    });
    app.hidden.update(|window, cx| {
        window.press("cmd-enter", cx);
        window.press("cmd-enter", cx);
    });
    act(&mut app, |_, _| {});
    assert_eq!(vps(&app).asked(Ask::Add), 1);
    let job = saved(&mut app);
    assert_eq!(job.name, "Look for old links");
    assert_eq!(job.message, "Look for old links.\nRemove them.");
    assert_eq!(
        (job.project.as_str(), job.agent.as_str()),
        ("shop", "codex")
    );
    assert_eq!(job.settings, [(REASONING.into(), "high".into())].into());
    assert_eq!(job.schedule.zone, "UTC");
    assert!(job.check);
    assert_eq!(job.result, JobResult::Commit);
}

#[test]
fn cmd_return_saves_from_a_field_and_from_a_button() {
    for id in ["job-time", "job-pull-request"] {
        let (_, mut app) = open(TASK);
        click(&mut app, id);
        press(&mut app, "cmd-enter");
        assert_eq!(vps(&app).asked(Ask::Add), 1, "{id}");
    }
}

#[test]
fn every_kind_of_time_is_saved_as_it_is_written() {
    let (_, mut app) = open(TASK);
    click(&mut app, "job-once");
    // It is Saturday after 07:15, so the next such time is tomorrow.
    assert_eq!(
        label(&mut app, "job-next"),
        "The first run is tomorrow at 07:15."
    );
    write(&mut app, "job-date", "2027-01-31");
    write(&mut app, "job-time", "23:05");
    assert_eq!(
        label(&mut app, "job-next"),
        "The first run is on 31 Jan 2027 at 23:05."
    );
    save(&mut app);
    assert_eq!(
        saved(&mut app).schedule.repeat,
        Repeat::Once {
            date: "2027-01-31".into(),
            time: "23:05".parse().unwrap()
        }
    );

    let (_, mut app) = open(TASK);
    click(&mut app, "job-daily");
    write(&mut app, "job-time", "03:30");
    assert_eq!(
        label(&mut app, "job-next"),
        "The first run is tomorrow at 03:30."
    );
    save(&mut app);
    let time = "03:30".parse().unwrap();
    assert_eq!(saved(&mut app).schedule.repeat, Repeat::Daily { time });

    let (_, mut app) = open(TASK);
    click(&mut app, "job-day-wed");
    click(&mut app, "job-day-sun");
    click(&mut app, "job-day-mon");
    click(&mut app, "job-day-mon");
    save(&mut app);
    let days = vec![Day::Mon, Day::Tue, Day::Thu, Day::Fri, Day::Sun];
    let time = "07:15".parse().unwrap();
    assert_eq!(saved(&mut app).schedule.repeat, Repeat::Days { days, time });

    let (_, mut app) = open(TASK);
    click(&mut app, "job-every");
    write(&mut app, "job-hours", "3");
    assert_eq!(
        label(&mut app, "job-next"),
        "The first run is 3 hours after you save it."
    );
    save(&mut app);
    let start = example::now();
    assert!(matches!(
        saved(&mut app).schedule.repeat,
        Repeat::Hours { every: 3, start: at } if at >= start
    ));
}

#[test]
fn a_wrong_time_says_why_and_nothing_is_saved() {
    let (_, mut app) = open(TASK);
    let refused = |app: &mut DesktopTest, why: &str| {
        assert_eq!(label(app, "job-when-note"), why);
        assert!(!can_save(app), "{why}");
        press(app, "cmd-enter");
        assert_eq!(vps(app).asked(Ask::Add), 0);
    };
    write(&mut app, "job-time", "7:5");
    refused(&mut app, "Write the time as 07:15.");
    assert_eq!(
        app.hidden.update(|window, _| window
            .find_by_label("Time, Write the time as 07:15.")
            .role()),
        Some(Role::TextInput)
    );
    write(&mut app, "job-time", "07:15");
    for day in [
        "job-day-mon",
        "job-day-tue",
        "job-day-wed",
        "job-day-thu",
        "job-day-fri",
    ] {
        click(&mut app, day);
    }
    refused(&mut app, "Choose at least one day.");
    click(&mut app, "job-every");
    for hours in ["0", "25", "two"] {
        write(&mut app, "job-hours", hours);
        refused(&mut app, "Write a number of hours from 1 to 24.");
    }
    click(&mut app, "job-once");
    write(&mut app, "job-date", "2026-02-30");
    refused(&mut app, "Write the date as 2026-12-24.");
    write(&mut app, "job-date", "2026-12-26");
    refused(&mut app, "This time is already over.");
    write(&mut app, "job-date", "2026-12-27");
    assert!(can_save(&mut app));
}

#[test]
fn a_time_that_is_over_while_the_form_is_open_is_not_saved() {
    let (_, mut app) = open(TASK);
    click(&mut app, "job-once");
    assert!(can_save(&mut app));
    let state = app.state.clone();
    app.hidden.update(|window, cx| {
        // Nothing tells the page that a day went by.
        state.read(cx).clock().advance(Duration::from_secs(86_400));
        window.click("save-job", cx);
    });
    act(&mut app, |_, _| {});
    assert_eq!(vps(&app).asked(Ask::Add), 0);
    assert_eq!(
        label(&mut app, "job-when-note"),
        "This time is already over."
    );
}

#[test]
fn an_edit_keeps_what_the_form_does_not_show() {
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = job(Planned::Packages);
    vps(&app).change_job(&key.id, |job| {
        job.settings.insert("speed".into(), "fast".into());
        job.schedule.zone = "America/New_York".into();
    });
    act(&mut app, |_, _| {});
    let before = settings(&mut app, &key);
    begin_edit(&mut app, Planned::Packages);
    assert_eq!(label(&mut app, "job-form-title"), "Edit “Update packages”");
    assert_eq!(
        label(&mut app, "job-when-note"),
        "In the time of America/New_York"
    );
    app.hidden.update(|window, _| {
        assert_eq!(window.find("job-machine").disabled(), Some(true));
        assert_ne!(window.find("job-project").disabled(), Some(true));
    });
    app.hidden.update(|window, cx| window.input(" Now.", cx));
    act(&mut app, |_, _| {});
    assert!(label(&mut app, "job-next").starts_with("The next run is "));
    save(&mut app);
    let after = saved(&mut app);
    assert!(after.message.ends_with(" Now."), "{}", after.message);
    let message = before.message.clone();
    assert_eq!(JobSettings { message, ..after }, before);
}

#[test]
fn another_time_is_a_time_of_this_mac() {
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = job(Planned::Packages);
    vps(&app).change_job(&key.id, |job| {
        job.schedule.zone = "America/New_York".into();
    });
    act(&mut app, |_, _| {});
    begin_edit(&mut app, Planned::Packages);
    assert_eq!(
        label(&mut app, "job-next"),
        "The next run is tomorrow at 09:00, in your home time."
    );
    write(&mut app, "job-time", "05:00");
    assert_eq!(label(&mut app, "job-when-note"), "In your home time");
    assert_eq!(
        label(&mut app, "job-next"),
        "The next run is tomorrow at 05:00."
    );
    write(&mut app, "job-time", "04:00");
    assert_eq!(
        label(&mut app, "job-when-note"),
        "In the time of America/New_York"
    );
    write(&mut app, "job-time", "05:00");
    save(&mut app);
    assert_eq!(saved(&mut app).schedule.zone, "UTC");
}

#[test]
fn hours_and_a_single_time_that_is_over_survive_an_edit() {
    let (_, mut app) = edit(Planned::Links);
    let key = job(Planned::Links);
    let before = settings(&mut app, &key);
    assert_eq!(
        label(&mut app, "job-next"),
        "The next run is today at 17:00."
    );
    app.hidden.update(|window, cx| window.input(" Twice.", cx));
    act(&mut app, |_, _| {});
    save(&mut app);
    assert_eq!(saved(&mut app).schedule, before.schedule);

    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, app::drawn_memory(), false);
    let key = job(Planned::Invoices);
    app.advance(Duration::from_secs(3 * 86_400));
    vps(&app).change_job(&key.id, |_| {});
    act(&mut app, |_, _| {});
    let before = settings(&mut app, &key);
    begin_edit(&mut app, Planned::Invoices);
    app.hidden.update(|window, cx| window.input(" Again.", cx));
    act(&mut app, |_, _| {});
    assert!(can_save(&mut app));
    save(&mut app);
    assert_eq!(saved(&mut app).schedule, before.schedule);
}

#[test]
fn a_project_without_a_check_says_how_to_set_one() {
    let (_, mut app) = open(TASK);
    let machine = job(Planned::Packages).machine;
    let project = |check: Option<&str>| ProjectSettings {
        name: "shop".into(),
        folder: Default::default(),
        main_branch: Some("main".into()),
        copy: Vec::new(),
        setup: None,
        check: check.map(Into::into),
    };
    app.tell(&machine, Ok(News::Project(project(None))));
    act(&mut app, |_, _| {});
    app.hidden.update(|window, _| {
        let check = window.find("job-check");
        assert_eq!(check.disabled(), Some(true));
        assert_eq!(check.checked(), Some(false));
        assert!(window.try_find("job-check-command").is_some());
    });
    let words = label(&mut app, "job-check-words");
    assert!(
        words.contains("shop has no check command on VPS."),
        "{words}"
    );
    app.tell(&machine, Ok(News::Project(project(Some("make check")))));
    act(&mut app, |_, _| {});
    assert_eq!(
        label(&mut app, "job-check"),
        "Run make check when the work is done"
    );
    click(&mut app, "job-check");
    click(&mut app, "job-pull-request");
    assert!(label(&mut app, "job-result-note").contains("VPS needs GitHub’s program gh"));
    save(&mut app);
    let job = saved(&mut app);
    assert!(!job.check);
    assert_eq!(job.result, JobResult::PullRequest);
}

#[test]
fn a_refusal_keeps_the_form() {
    let (key, mut app) = open(TASK);
    vps(&app).fail_next_job(Ask::Add, Fault::Refuse);
    let before = form(&mut app, &key);
    save(&mut app);
    assert_eq!(
        status(&mut app),
        (
            "Not saved".into(),
            "The example machine refused this request.".into()
        )
    );
    assert_eq!(form(&mut app, &key), before);
    save(&mut app);
    assert_eq!(saved(&mut app).message, TASK);
}

#[test]
fn a_lost_answer_holds_the_form_and_the_next_try_is_the_same_job() {
    let (key, mut app) = open(TASK);
    let jobs = |app: &mut DesktopTest| read(app, |state| state.jobs().len());
    let before = jobs(&mut app);
    vps(&app).fail_next_job(Ask::Add, Fault::NoAnswer);
    save(&mut app);
    assert_eq!(status(&mut app).0, "Saving the job…");
    assert!(!can_save(&mut app));
    // The app tries again for some seconds, and no try reaches the jobs.
    while read(&mut app, |state| {
        state.job_delivery(&key) == Some(&Delivery::Sending)
    }) {
        vps(&app).fail_next_job(Ask::Add, Fault::NoAnswer);
        app.wait(Duration::from_millis(500));
    }
    vps(&app).fail_next_job(Ask::Add, Fault::NoAnswer);
    assert!(vps(&app).asked(Ask::Add) > 1);
    act(&mut app, |_, _| {});
    let delivery = read(&mut app, |state| state.job_delivery(&key).cloned());
    assert_eq!(delivery, Some(Delivery::NotSent(Failure::NoAnswer)));
    assert_eq!(status(&mut app).0, "Could not confirm the job");
    assert_eq!(jobs(&mut app), before);
    app.hidden.update(|window, cx| {
        for id in [
            "job-project",
            "job-once",
            "job-day-mon",
            "job-time",
            "job-check",
            "job-commit",
            "cancel-job",
        ] {
            assert_eq!(window.find(id).disabled(), Some(true), "{id}");
        }
        window.click("job-task", cx);
        window.input(" More.", cx);
    });
    assert_eq!(form(&mut app, &key).task, TASK);
    let sent = read(&mut app, |state| {
        let attempt = state.job_draft(&key).unwrap().attempt.as_ref();
        attempt.unwrap().job.clone()
    });
    save(&mut app);
    app.wait(Duration::from_secs(1));
    act(&mut app, |_, _| {});
    assert_eq!(saved(&mut app), sent);
    assert_eq!(jobs(&mut app), before + 1);
}

/// The Mac can be in another zone each time somebody looks.
fn travelling(task: &str) -> (std::sync::Arc<std::sync::Mutex<&'static str>>, DesktopTest) {
    use essorun_desktop::{clock::Clock, example::Example};

    let place = std::sync::Arc::new(std::sync::Mutex::new("Europe/Berlin"));
    let read = place.clone();
    let clock = Clock::travelling(example::now(), move || {
        jiff::tz::TimeZone::get(*read.lock().unwrap()).unwrap()
    });
    let example = Example::new(clock.clone(), Default::default());
    let size = (WIDTH, HEIGHT);
    let memory = memory(task).1;
    let app = DesktopTest::with(Theme::Dark, size, memory, None, false, clock, example);
    (place, app)
}

#[test]
fn a_job_gets_the_zone_in_which_the_mac_is_now() {
    let (place, mut app) = travelling(TASK);
    *place.lock().unwrap() = "Asia/Baku";
    save(&mut app);
    assert_eq!(saved(&mut app).schedule.zone, "Asia/Baku");

    // A form that opens later, and one that is open while the Mac wakes up.
    *place.lock().unwrap() = "Asia/Tokyo";
    let sentence = |app: &mut DesktopTest| label(app, "job-next");
    begin_edit(&mut app, Planned::Packages);
    assert_eq!(
        sentence(&mut app),
        "The next run is tomorrow at 13:00, in your home time."
    );
    *place.lock().unwrap() = "Europe/Berlin";
    act(&mut app, |state, cx| state.wake(cx));
    assert_eq!(
        sentence(&mut app),
        "The next run is tomorrow at 05:00, in your home time."
    );
}

#[test]
fn the_new_settings_bring_the_models_of_their_agent() {
    let (_, mut app) = edit(Planned::Packages);
    write(&mut app, "job-time", "05:00");
    vps(&app).change_job(&job(Planned::Packages).id, |job| {
        job.agent = "claude-code".into();
        job.settings.clear();
    });
    act(&mut app, |_, _| {});
    assert!(status(&mut app).1.contains("Agent: Claude Code"));
    click(&mut app, "take-job");
    app.advance(example::VISIT);
    act(&mut app, |_, _| {});
    assert_eq!(label(&mut app, "job-agent"), "Claude Code");
    assert_ne!(label(&mut app, "job-model"), "Loading models…");
    assert!(can_save(&mut app));
}

#[test]
fn hours_that_began_at_another_time_are_named_and_kept() {
    let (_, mut app) = edit(Planned::Links);
    app.hidden.update(|window, cx| window.input(" Twice.", cx));
    vps(&app).change_job(&job(Planned::Links).id, |job| {
        if let Repeat::Hours { start, .. } = &mut job.schedule.repeat {
            start.0 += 3_600_000;
        }
    });
    act(&mut app, |_, _| {});
    let (_, words) = status(&mut app);
    assert!(
        words.contains("the count began on Monday at 00:00"),
        "{words}"
    );
    click(&mut app, "keep-job");
    // The form keeps its own beginning, so nothing counts from now.
    assert_eq!(
        label(&mut app, "job-when-note"),
        "The count began on Sunday at 23:00."
    );
    write(&mut app, "job-hours", "7");
    assert_eq!(
        label(&mut app, "job-when-note"),
        "The hours count from the moment you save the job."
    );
}

#[test]
fn a_short_hour_gets_its_zero() {
    let (key, mut app) = open(TASK);
    // Only an active window tells a field that it was left.
    app.hidden.update(|window, _| window.activate_window());
    write(&mut app, "job-time", "8:05");
    assert_eq!(
        label(&mut app, "job-next"),
        "The first run is on Monday at 08:05."
    );
    click(&mut app, "job-task");
    assert_eq!(form(&mut app, &key).when.time, "08:05");
    write(&mut app, "job-time", "7:15");
    press(&mut app, "cmd-enter");
    let time = "07:15".parse().unwrap();
    let repeat = saved(&mut app).schedule.repeat;
    assert!(matches!(repeat, Repeat::Days { time: at, .. } if at == time));

    let (_, mut app) = open(TASK);
    for time in ["7", "25:00", "7:5", "7:60", ":15"] {
        write(&mut app, "job-time", time);
        assert_eq!(label(&mut app, "job-when-note"), "Write the time as 07:15.");
        assert!(!can_save(&mut app), "{time}");
    }
}

#[test]
fn an_unconfirmed_change_is_called_a_change() {
    let (_, mut app) = edit(Planned::Packages);
    write(&mut app, "job-time", "05:00");
    vps(&app).fail_next_job(Ask::Change, Fault::NoAnswer);
    save(&mut app);
    app.wait(Duration::from_secs(1));
    act(&mut app, |_, _| {});
    let (title, words) = status(&mut app);
    assert_eq!(title, "Could not confirm the changes");
    assert!(
        words.ends_with("Save again to send the same changes."),
        "{words}"
    );
}

#[test]
fn nothing_goes_to_a_machine_that_is_away() {
    let (key, mut app) = open(TASK);
    for scene in [Scene::Login, Scene::Styles] {
        app.line(&example::key(scene), Line::Down);
    }
    act(&mut app, |_, _| {});
    assert_eq!(status(&mut app).0, "Machine unavailable");
    assert!(!can_save(&mut app));
    press(&mut app, "cmd-enter");
    assert_eq!(vps(&app).asked(Ask::Add), 0);
    assert_eq!(form(&mut app, &key).task, TASK);

    // An edit stays with the machine of the job, also when another one is there.
    let (_, mut app) = edit(Planned::Packages);
    app.line(&example::key(Scene::Login), Line::Down);
    act(&mut app, |_, _| {});
    assert_eq!(label(&mut app, "job-machine"), "VPS");
    assert_eq!(label(&mut app, "job-agent"), "Codex");
    assert!(!can_save(&mut app));
    assert_eq!(status(&mut app).1, "VPS is offline or asleep.");
}

#[test]
fn an_edit_works_while_its_agent_is_not_signed_in() {
    // No conversation is open, so nobody has asked for the models of Codex yet.
    let mut alone = app::drawn_memory();
    alone.tabs = Tabs::single(vec![Tab::Jobs], 0);
    let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, alone, false);
    let key = job(Planned::Packages);
    let before = settings(&mut app, &key);
    vps(&app).set_settings_problem(
        "codex",
        Some(Problem::other(
            "you are not signed in to this agent on this machine. Sign in with the agent's own program first",
        )),
    );
    begin_edit(&mut app, Planned::Packages);
    app.hidden.update(|window, _| {
        assert!(window.try_find("new-session-sign-in").is_some());
        assert_eq!(window.find("job-model").label(), Some("gpt-6.3-astra"));
    });
    write(&mut app, "job-time", "05:00");
    save(&mut app);
    let after = saved(&mut app);
    assert_eq!(after.settings, before.settings);
    assert_ne!(after.schedule, before.schedule);
}

#[test]
fn a_change_on_another_device_waits_for_the_user() {
    for take in [true, false] {
        let (key, mut app) = edit(Planned::Packages);
        let job = job(Planned::Packages);
        write(&mut app, "job-time", "05:00");
        vps(&app).change_job(&job.id, |job| {
            job.message = "Update nothing.".into();
            job.check = false;
        });
        act(&mut app, |_, _| {});
        let (title, words) = status(&mut app);
        assert_eq!(title, "This job was changed somewhere else");
        assert!(
            words.contains("Task: Update nothing.") && words.contains("Check: off"),
            "{words}"
        );
        assert!(!words.contains("When:"), "{words}");
        assert!(!can_save(&mut app));
        press(&mut app, "cmd-enter");
        assert_eq!(vps(&app).asked(Ask::Change), 0);
        click(&mut app, if take { "take-job" } else { "keep-job" });
        let form = form(&mut app, &key);
        assert_eq!(form.task == "Update nothing.", take);
        assert_eq!(form.when.time, if take { "04:00" } else { "05:00" });
        app.hidden.update(|window, _| {
            let time = window.find("job-time");
            assert_eq!(time.value(), Some(form.when.time.as_str()));
        });
        save(&mut app);
        assert_eq!(saved(&mut app).check, !take);
    }
}

#[test]
fn a_deleted_job_leaves_its_text_and_a_working_run_is_named() {
    let (_, mut app) = edit(Planned::Packages);
    let job = job(Planned::Packages);
    act(&mut app, |state, cx| state.run_job(job.clone(), cx));
    let words = label(&mut app, "job-next");
    assert!(words.ends_with("keeps the old settings."), "{words}");
    app.hidden.update(|window, cx| {
        window.click("job-task", cx);
        window.input(" Keep this.", cx);
    });
    act(&mut app, |_, _| {});
    app.tell(&job.machine, Ok(News::JobDeleted(job.id.clone())));
    let lost = read(&mut app, |state| state.unsent());
    let [tab @ Tab::NewJob(_)] = &lost[..] else {
        panic!("one text without a job: {lost:?}");
    };
    let key = JobDraftKey::of(tab).unwrap();
    assert!(form(&mut app, &key).task.contains(" Keep this."));
}

#[test]
fn cancel_closes_at_once_only_when_nothing_would_be_lost() {
    let (key, mut app) = open("");
    click(&mut app, "cancel-job");
    read(&mut app, |state| {
        assert!(state.job_draft(&key).is_none());
        assert!(state.tabs().location(&key.tab()).is_none());
    });

    let (key, mut app) = open(TASK);
    click(&mut app, "cancel-job");
    app.wait(Duration::from_secs(1));
    assert_eq!(form(&mut app, &key).task, TASK);
    click(&mut app, "keep-job-form");
    assert_eq!(form(&mut app, &key).task, TASK);
    // A closed tab keeps the text for the next new job.
    press(&mut app, "cmd-w");
    act(&mut app, |state, cx| {
        state.new_job(None, Place::Current, cx);
    });
    assert_eq!(form(&mut app, &key).task, TASK);
    click(&mut app, "cancel-job");
    app.wait(Duration::from_secs(1));
    click(&mut app, "discard-job-now");
    read(&mut app, |state| assert!(state.job_draft(&key).is_none()));
}

#[test]
fn the_keyboard_reaches_everything_in_the_smallest_part() {
    let (_, mut memory) = memory(TASK);
    memory.show_list = false;
    let mut app = DesktopTest::open(Theme::Dark, 280., 160., memory, false);
    act(&mut app, |_, _| {});
    let mut seen = Vec::new();
    for _ in 0..24 {
        press(&mut app, "tab");
        act(&mut app, |_, _| {});
        app.hidden.update(|window, _| {
            let view = window.find("job-form-page").bounds();
            for id in [
                "job-project",
                "job-machine",
                "job-agent",
                "job-model",
                "job-reasoning",
                "job-days",
                "job-day-mon",
                "job-day-sun",
                "job-check",
                "job-commit",
                "cancel-job",
                "save-job",
            ] {
                let control = window.find(id);
                let bounds = control.bounds();
                assert!(
                    bounds.left() >= view.left() && bounds.right() <= view.right(),
                    "{id} is cut: {bounds:?}"
                );
                if control.focused() == Some(true) {
                    assert!(
                        bounds.top() >= view.top() - px(1.)
                            && bounds.bottom() <= view.bottom() + px(1.),
                        "{id} is out of sight: {bounds:?} in {view:?}"
                    );
                    if !seen.contains(&id) {
                        seen.push(id);
                    }
                }
            }
        });
    }
    assert_eq!(seen.len(), 12, "{seen:?}");
}

#[test]
fn a_choice_in_the_box_changes_the_form_and_its_models() {
    let (key, mut app) = open(TASK);
    click(&mut app, "job-agent");
    click(&mut app, "new-agent-claude-code");
    app.advance(example::VISIT);
    act(&mut app, |_, _| {});
    click(&mut app, "job-model");
    app.hidden.update(|window, _| {
        assert_eq!(window.find_by_label("Model").role(), Some(Role::Menu));
        assert!(window.try_find("new-reasoning-high").is_none());
    });
    press(&mut app, "escape");
    click(&mut app, "job-project");
    click(&mut app, "new-project-billing");
    click(&mut app, "job-machine");
    click(&mut app, "new-machine-mac");
    let form = form(&mut app, &key);
    assert_eq!(form.project.as_deref(), Some("billing"));
    assert_eq!(form.choices.agent.as_deref(), Some("claude-code"));
    assert_eq!(label(&mut app, "job-machine"), "Mac");
}

#[test]
fn the_form_comes_back_after_all_projects_were_gone() {
    let (key, mut app) = open(TASK);
    let machines = [Scene::Login, Scene::Styles].map(|scene| example::key(scene).machine);
    for machine in &machines {
        for project in app.snapshot(machine).projects {
            app.tell(machine, Ok(News::ProjectDeleted(project.name)));
        }
    }
    act(&mut app, |_, _| {});
    // The page of the whole app says how to add the first project.
    app.hidden.update(|window, _| {
        assert!(window.try_find("empty-page").is_some());
        assert!(window.try_find("save-job").is_none());
    });
    let shop = app.snapshot(&machines[0]).projects.swap_remove(0);
    app.tell(&machines[0], Ok(News::Project(shop)));
    act(&mut app, |_, _| {});
    assert_eq!(form(&mut app, &key).task, TASK);
    assert!(can_save(&mut app));
}

#[test]
fn a_held_key_asks_only_once() {
    use gpui_kit::{InputEvent as _, KeyDownEvent, KeyUpEvent, Keystroke};

    for (id, key) in [("job-task", "cmd-enter"), ("save-job", "enter")] {
        let (_, mut app) = open(TASK);
        vps(&app).fail_next_job(Ask::Add, Fault::Refuse);
        act(&mut app, |_, _| {});
        // The task has the focus at first, and Save is the last control.
        while id == "save-job"
            && (app.hidden).update(|window, _| window.find(id).focused() != Some(true))
        {
            press(&mut app, "tab");
        }
        let keystroke = Keystroke::parse(key).unwrap();
        for is_held in [false, true, true] {
            let event = KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held,
                prefer_character_input: false,
            };
            app.hidden.update(|window, cx| {
                window.dispatch_event(event.to_platform_input(), cx);
            });
            act(&mut app, |_, _| {});
        }
        app.hidden.update(|window, cx| {
            window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
        });
        act(&mut app, |_, _| {});
        assert_eq!(vps(&app).asked(Ask::Add), 1, "{id}");
        assert_eq!(status(&mut app).0, "Not saved");
    }
}

#[test]
fn long_names_and_a_long_check_stay_inside_a_narrow_part() {
    let (_, mut memory) = memory(&"Look at everything. ".repeat(40));
    memory.show_list = false;
    let mut app = DesktopTest::open(Theme::Dark, 280., 400., memory, false);
    let machine = job(Planned::Packages).machine;
    let mut shop = app.snapshot(&machine).projects.swap_remove(0);
    shop.check = Some(format!("{} && ./{}", "npm test ".repeat(8), "x".repeat(90)));
    app.tell(&machine, Ok(News::Project(shop)));
    act(&mut app, |_, _| {});
    app.hidden.update(|window, _| {
        let view = window.find("job-form-page").bounds();
        for id in [
            "job-model",
            "job-check-words",
            "job-check",
            "job-result-note",
            "save-job",
        ] {
            let bounds = window.find(id).bounds();
            assert!(
                bounds.left() >= view.left() && bounds.right() <= view.right(),
                "{id}: {bounds:?}"
            );
        }
        let words = window.find("job-check-words").bounds();
        assert!(words.right() <= window.find("job-check").bounds().left());
    });
}

#[test]
fn a_new_job_begins_in_the_usual_mode_of_its_agent() {
    let (_, mut app) = open(TASK);
    assert_eq!(label(&mut app, "job-permission"), "Ask for approval");
    click(&mut app, "job-permission");
    app.hidden.update(|window, _| {
        let ask = window.find("job-mode-ask");
        assert_eq!(ask.description(), Some("It asks before risky steps"));
        assert!(window.try_find("job-mode-approve-for-me").is_some());
        assert!(window.try_find("job-mode-full-access").is_some());
        // Codex has no such mode.
        assert!(window.try_find("job-mode-accept-edits").is_none());
    });
    press(&mut app, "escape");
    click(&mut app, "save-job");
    assert_eq!(saved(&mut app).permission, Some(Permission::Ask));
}

#[test]
fn another_agent_gets_its_own_mode_and_never_full_access_from_the_one_before() {
    let (key, mut app) = open(TASK);
    click(&mut app, "job-permission");
    click(&mut app, "job-mode-full-access");
    assert_eq!(label(&mut app, "job-permission"), "Full access");
    click(&mut app, "job-agent");
    click(&mut app, "new-agent-claude-code");
    app.advance(example::VISIT);
    act(&mut app, |_, _| {});
    assert_eq!(label(&mut app, "job-permission"), "Accept edits");
    click(&mut app, "save-job");
    assert!(!shows(&mut app, "save-full-access"));
    let job = saved(&mut app);
    assert_eq!(job.agent, "claude-code");
    assert_eq!(job.permission, Some(Permission::AcceptEdits));
    read(&mut app, |state| assert!(state.job_draft(&key).is_none()));
}

#[test]
fn a_mode_that_is_not_offered_here_is_neither_shown_nor_sent() {
    let (_, mut app) = open(TASK);
    click(&mut app, "job-permission");
    click(&mut app, "job-mode-approve-for-me");
    offer(&mut app, &[Permission::Ask, Permission::FullAccess]);
    assert_eq!(label(&mut app, "job-permission"), "Ask for approval");
    let (_, words) = status(&mut app);
    assert!(
        words.contains("The previous permission mode is no longer offered here."),
        "{words}"
    );
    click(&mut app, "save-job");
    assert_eq!(saved(&mut app).permission, Some(Permission::Ask));

    // An older daemon knows no modes.
    let (_, mut app) = open(TASK);
    offer(&mut app, &[]);
    assert!(!shows(&mut app, "job-permission"));
    click(&mut app, "save-job");
    assert_eq!(saved(&mut app).permission, None);

    // A choice never goes away without a word.
    let (_, mut app) = open(TASK);
    click(&mut app, "job-permission");
    click(&mut app, "job-mode-approve-for-me");
    offer(&mut app, &[]);
    let (_, words) = status(&mut app);
    assert!(
        words.contains("The previous permission mode is no longer offered here."),
        "{words}"
    );
}

#[test]
fn an_edit_sends_the_mode_that_it_shows() {
    // Without it, the daemon would keep a mode that somebody set a moment ago.
    for mode in [None, Some(Permission::ApproveForMe)] {
        let (_, mut app) = edit(Planned::Tests);
        vps(&app).change_job(&job(Planned::Tests).id, |job| job.permission = mode);
        act(&mut app, |_, _| {});
        let shown = mode.unwrap_or(Permission::Ask);
        assert_eq!(label(&mut app, "job-permission"), shown.name());
        write(&mut app, "job-time", "05:00");
        click(&mut app, "save-job");
        assert_eq!(saved(&mut app).permission, Some(shown));
    }
}

#[test]
fn full_access_is_saved_only_after_a_yes() {
    let (_, mut app) = open(TASK);
    click(&mut app, "job-permission");
    click(&mut app, "job-mode-full-access");
    press(&mut app, "cmd-enter");
    assert!(shows(&mut app, "save-with-full-access"));
    let words = texts(&mut app);
    for part in [
        "Codex will do everything without asking, every time this job runs.",
        "on VPS, also Essorun’s own. If VPS is one of your computers, this can also put the \
         main key of all your sessions at risk.",
    ] {
        assert!(words.contains(part), "{part}: {words}");
    }
    // Neither the same key nor a held one goes through the window.
    press(&mut app, "cmd-enter");
    hold(&mut app, "cmd-enter");
    app.wait(Duration::from_secs(1));
    press(&mut app, "cmd-enter");
    hold(&mut app, "cmd-enter");
    hold(&mut app, "enter");
    assert_eq!(vps(&app).asked(Ask::Add), 0);
    assert!(shows(&mut app, "save-with-full-access"));
    // The main button goes back, and Return presses it.
    press(&mut app, "enter");
    assert!(!shows(&mut app, "save-with-full-access"));
    assert_eq!(vps(&app).asked(Ask::Add), 0);

    click(&mut app, "save-job");
    agree(&mut app);
    assert_eq!(vps(&app).asked(Ask::Add), 1);
    assert_eq!(saved(&mut app).permission, Some(Permission::FullAccess));

    // An edit asks again, also when it changes something else.
    begin_edit(&mut app, Planned::Packages);
    assert_eq!(label(&mut app, "job-permission"), "Full access");
    write(&mut app, "job-time", "05:00");
    click(&mut app, "save-job");
    assert_eq!(vps(&app).asked(Ask::Change), 0);
    agree(&mut app);
    assert_eq!(saved(&mut app).permission, Some(Permission::FullAccess));
}

#[test]
fn the_question_closes_when_its_job_is_another_one() {
    type Act = fn(&mut DesktopTest);
    let changes: [Act; 4] = [
        |app| app.line(&example::key(Scene::Login), Line::Down),
        |app| offer(app, &[Permission::Ask]),
        |app| {
            vps(app).change_job(&job(Planned::Packages).id, |job| job.check = false);
        },
        |app| {
            let packages = job(Planned::Packages);
            app.tell(&packages.machine, Ok(News::JobDeleted(packages.id)));
        },
    ];
    for (at, change) in changes.into_iter().enumerate() {
        let (_, mut app) = edit(Planned::Packages);
        write(&mut app, "job-time", "05:00");
        click(&mut app, "save-job");
        assert!(shows(&mut app, "save-with-full-access"), "{at}");
        // Time alone changes nothing.
        app.advance(Duration::from_secs(60));
        act(&mut app, |_, _| {});
        assert!(shows(&mut app, "save-with-full-access"), "{at}");
        change(&mut app);
        act(&mut app, |_, _| {});
        assert!(!shows(&mut app, "save-with-full-access"), "{at}");
        assert_eq!(vps(&app).asked(Ask::Change), 0);
    }
    // Hours count from the moment of saving, and that is no other job.
    let (_, mut app) = open(TASK);
    click(&mut app, "job-every");
    click(&mut app, "job-permission");
    click(&mut app, "job-mode-full-access");
    click(&mut app, "save-job");
    app.advance(Duration::from_secs(60));
    act(&mut app, |_, _| {});
    agree(&mut app);
    assert_eq!(vps(&app).asked(Ask::Add), 1);
}

#[test]
fn a_second_try_of_the_same_request_does_not_ask_again() {
    let (_, mut app) = edit(Planned::Packages);
    write(&mut app, "job-time", "05:00");
    vps(&app).fail_next_job(Ask::Change, Fault::NoAnswer);
    click(&mut app, "save-job");
    agree(&mut app);
    app.wait(Duration::from_secs(1));
    act(&mut app, |_, _| {});
    assert_eq!(status(&mut app).0, "Could not confirm the changes");
    click(&mut app, "save-job");
    assert!(!shows(&mut app, "save-with-full-access"));
    assert_eq!(vps(&app).asked(Ask::Change), 2);

    // After a refusal it is a new request.
    let (_, mut app) = edit(Planned::Packages);
    write(&mut app, "job-time", "05:00");
    vps(&app).fail_next_job(Ask::Change, Fault::Refuse);
    click(&mut app, "save-job");
    agree(&mut app);
    click(&mut app, "save-job");
    assert!(shows(&mut app, "save-with-full-access"));
}

#[test]
fn after_a_restart_the_agreed_request_goes_again_without_a_question() {
    let (key, mut app) = edit(Planned::Packages);
    write(&mut app, "job-time", "05:00");
    vps(&app).fail_next_job(Ask::Change, Fault::NoAnswer);
    click(&mut app, "save-job");
    agree(&mut app);
    app.wait(Duration::from_secs(1));
    let memory = read(&mut app, |state| state.memory().clone());
    let sent = memory.job_draft(&key).unwrap().attempt.clone().unwrap().job;
    assert_eq!(sent.permission, Some(Permission::FullAccess));
    let text = serde_json::to_string(&memory).unwrap();
    let memory = serde_json::from_str(&text).unwrap();
    let mut app = app.reopen(memory, (WIDTH, HEIGHT));
    act(&mut app, |_, _| {});
    assert_eq!(status(&mut app).0, "Could not confirm the changes");
    click(&mut app, "save-job");
    assert!(!shows(&mut app, "save-with-full-access"));
    assert_eq!(vps(&app).asked(Ask::Change), 2);
    assert_eq!(saved(&mut app), sent);
}

#[test]
fn the_second_half_of_a_double_click_agrees_to_nothing() {
    use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseUpEvent};

    let (_, mut app) = edit(Planned::Packages);
    write(&mut app, "job-time", "05:00");
    click(&mut app, "save-job");
    app.wait(Duration::from_millis(400));
    app.hidden.update(|window, cx| {
        let position = window.find("save-full-access").bounds().center();
        let (button, click_count) = (MouseButton::Left, 2);
        let down = MouseDownEvent {
            button,
            position,
            click_count,
            ..Default::default()
        };
        window.dispatch_event(down.to_platform_input(), cx);
        window.render_frame(cx);
        let up = MouseUpEvent {
            button,
            position,
            click_count,
            ..Default::default()
        };
        window.dispatch_event(up.to_platform_input(), cx);
    });
    act(&mut app, |_, _| {});
    assert_eq!(vps(&app).asked(Ask::Change), 0);
    assert!(shows(&mut app, "save-with-full-access"));
    agree(&mut app);
    assert_eq!(vps(&app).asked(Ask::Change), 1);
}

#[test]
fn the_question_says_what_is_at_risk_on_a_mac() {
    let (_, mut app) = edit(Planned::Summary);
    click(&mut app, "job-permission");
    assert!(shows(&mut app, "job-mode-accept-edits"));
    click(&mut app, "job-mode-full-access");
    click(&mut app, "save-job");
    let words = texts(&mut app);
    for part in [
        "Claude Code will do everything without asking",
        "on Mac, also Essorun’s own. On a Mac, this can also put the main key",
    ] {
        assert!(words.contains(part), "{part}: {words}");
    }
}

#[test]
fn a_conflict_names_the_other_mode() {
    let (_, mut app) = edit(Planned::Tests);
    write(&mut app, "job-time", "05:00");
    vps(&app).change_job(&job(Planned::Tests).id, |job| {
        job.permission = Some(Permission::FullAccess);
    });
    act(&mut app, |_, _| {});
    let (_, words) = status(&mut app);
    assert!(words.contains("Permission: Full access"), "{words}");
    click(&mut app, "keep-job");
    assert_eq!(label(&mut app, "job-permission"), "Ask for approval");
    click(&mut app, "save-job");
    assert_eq!(saved(&mut app).mode(), Permission::Ask);
}

#[test]
fn the_name_comes_from_the_task_until_the_user_writes_one() {
    let (key, mut app) = open(TASK);
    let example = |app: &mut DesktopTest| {
        app.hidden.update(|window, _| {
            let field = window.find("job-name-field");
            assert_eq!(field.value().unwrap_or_default(), "");
            field.placeholder().unwrap().to_owned()
        })
    };
    assert_eq!(example(&mut app), "Run the tests");
    write(&mut app, "job-name-field", "Nightly tests");
    click(&mut app, "job-task");
    app.hidden.update(|window, cx| window.input(" Twice.", cx));
    act(&mut app, |_, _| {});
    assert_eq!(form(&mut app, &key).name, "Nightly tests");
    click(&mut app, "save-job");
    assert_eq!(saved(&mut app).name, "Nightly tests");

    // Edit shows the name and can change it.
    begin_edit(&mut app, Planned::Tests);
    let name = |app: &mut DesktopTest| {
        (app.hidden).update(|window, _| window.find("job-name-field").value().unwrap().to_owned())
    };
    assert_eq!(name(&mut app), "Run tests and fix errors");
    write(&mut app, "job-name-field", "Tests");
    click(&mut app, "save-job");
    assert_eq!(saved(&mut app).name, "Tests");
}

#[test]
fn a_used_or_a_long_name_is_said_at_its_field() {
    let (_, mut app) = open(TASK);
    write(&mut app, "job-name-field", " Update packages ");
    assert_eq!(
        label(&mut app, "job-name-note"),
        "There is already a job with the name “Update packages”. Choose another name."
    );
    assert!(!can_save(&mut app));
    write(&mut app, "job-name-field", &"x".repeat(65));
    assert_eq!(
        label(&mut app, "job-name-note"),
        "Write at most 64 letters."
    );
    assert!(!can_save(&mut app));
    write(&mut app, "job-name-field", &"x".repeat(64));
    assert_eq!(
        label(&mut app, "job-name-note"),
        "Empty: the name comes from the first sentence."
    );
    assert!(can_save(&mut app));

    // Another device can be faster, so only the machine knows it.
    let (_, mut app) = open(TASK);
    let machine = job(Planned::Packages).machine;
    write(&mut app, "job-name-field", "Update packages");
    app.tell(&machine, Ok(News::JobDeleted(job(Planned::Packages).id)));
    act(&mut app, |_, _| {});
    click(&mut app, "save-job");
    assert!(label(&mut app, "job-name-note").starts_with("There is already a job"));
    assert_eq!(status(&mut app).0, "Not saved");
    write(&mut app, "job-name-field", "Packages");
    assert_eq!(
        label(&mut app, "job-name-note"),
        "Empty: the name comes from the first sentence."
    );
    click(&mut app, "save-job");
    assert_eq!(saved(&mut app).name, "Packages");
}

/// Everything that a screen reader finds.
fn texts(app: &mut DesktopTest) -> String {
    app.hidden.update(|window, _| {
        let elements = window.elements();
        let words = elements
            .iter()
            .flat_map(|one| [one.label(), one.value(), one.description()]);
        words.flatten().collect::<Vec<_>>().join("\n")
    })
}

/// A key that stays down.
fn hold(app: &mut DesktopTest, key: &'static str) {
    use gpui_kit::{InputEvent as _, KeyDownEvent, Keystroke};

    let event = KeyDownEvent {
        keystroke: Keystroke::parse(key).unwrap(),
        is_held: true,
        prefer_character_input: false,
    };
    app.hidden.update(|window, cx| {
        window.dispatch_event(event.to_platform_input(), cx);
    });
    act(app, |_, _| {});
}

fn drawn(task: &str) -> impl Fn() -> Memory {
    move || memory(task).1
}

#[test]
#[ignore = "Needs graphics to take a picture"]
fn pictures() {
    let all = (WIDTH, HEIGHT);
    picture_of("new-job", all, drawn(TASK), |app| act(app, |_, _| {}));
    for (name, id) in [
        ("new-job-once", "job-once"),
        ("new-job-daily", "job-daily"),
        ("new-job-hours", "job-every"),
        ("new-job-pull-request", "job-pull-request"),
        ("new-job-models", "job-model"),
        ("new-job-cancel", "cancel-job"),
    ] {
        picture_of(name, all, drawn(TASK), |app| {
            click(app, id);
            app.wait(Duration::from_secs(1));
        });
    }
    picture_of("new-job-wrong-time", all, drawn(TASK), |app| {
        write(app, "job-time", "7:5");
    });
    picture_of("new-job-refused", all, drawn(TASK), |app| {
        vps(app).fail_next_job(Ask::Add, Fault::Refuse);
        save(app);
    });
    let used = drawn("Update packages. All of them.");
    picture_of("new-job-used-name", all, used, |app| act(app, |_, _| {}));
    picture_of("new-job-modes", all, drawn(TASK), |app| {
        click(app, "job-permission");
    });
    picture_of("new-job-full-access", all, drawn(TASK), |app| {
        click(app, "job-permission");
        click(app, "job-mode-full-access");
        click(app, "save-job");
    });
    picture_of("new-job-no-check", all, drawn(TASK), |app| {
        let mut shop = app.snapshot(&job(Planned::Packages).machine).projects;
        let mut shop = shop.swap_remove(0);
        shop.check = None;
        app.tell(&job(Planned::Packages).machine, Ok(News::Project(shop)));
        act(app, |_, _| {});
    });
    picture_of("edit-job", all, app::drawn_memory, |app| {
        begin_edit(app, Planned::Packages);
    });
    picture_of("edit-job-conflict", all, app::drawn_memory, |app| {
        begin_edit(app, Planned::Packages);
        write(app, "job-time", "05:00");
        vps(app).change_job(&job(Planned::Packages).id, |job| {
            job.message = "Update nothing.".into();
            job.check = false;
        });
        act(app, |_, _| {});
    });
    let narrow = || {
        let (_, mut memory) = memory(TASK);
        memory.show_list = false;
        memory
    };
    picture_of("new-job-narrow", (280., 900.), narrow, |app| {
        act(app, |_, _| {});
    });
    picture_of("new-job-smallest", (280., 160.), narrow, |app| {
        act(app, |_, _| {});
    });
}
