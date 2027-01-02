//! Pictures of the page, to lay beside its drawing.

use super::*;
use crate::{
    app::{HEIGHT, WIDTH},
    testing::picture_of,
};

fn drawn() -> Memory {
    let mut memory = app::drawn_memory();
    let login = Tab::Session(example::key(example::Scene::Login));
    memory.tabs = Tabs::single(vec![login, Tab::Jobs], 1);
    memory
}

fn show(app: &mut DesktopTest, planned: Planned, run: Option<Id>) {
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.ask_agent_settings(job(planned).machine, "codex".into(), cx);
            state.choose_job(job(planned), run, cx);
        })
    });
    app.advance(example::VISIT);
    frames(app);
}

fn frames(app: &mut DesktopTest) {
    for _ in 0..3 {
        app.hidden.update(|window, cx| window.render_frame(cx));
    }
}

fn click(app: &mut DesktopTest, id: &str) {
    app.wait(Duration::from_millis(400));
    app.hidden
        .update(|window, cx| window.click(id.to_owned(), cx));
    frames(app);
}

fn start(app: &mut DesktopTest) -> Id {
    show(app, Planned::Invoices, None);
    click(app, "job-run");
    app.advance(Duration::from_secs(1));
    let job = job(Planned::Invoices);
    let id = app.hidden.update(|_, cx| {
        let job = app.state.read(cx).job(&job).unwrap();
        job.info.last_runs[0].id.clone()
    });
    show(app, Planned::Invoices, Some(id.clone()));
    id
}

fn failed(app: &mut DesktopTest) {
    show(app, Planned::Packages, Some(run(Planned::Packages, 0).id));
}

macro_rules! drawing {
    ($test:ident, $name:literal, $size:expr, $steps:expr) => {
        #[test]
        #[ignore = "Needs graphics to take a picture"]
        fn $test() {
            picture_of($name, $size, drawn, $steps);
        }
    };
}

const WHOLE: (f32, f32) = (WIDTH, HEIGHT);

drawing!(a_job, "job", WHOLE, |app| show(
    app,
    Planned::Packages,
    None
));
drawing!(a_failed_run, "job-failed-run", WHOLE, failed);
drawing!(a_working_run, "job-working-run", WHOLE, |app| {
    start(app);
});
drawing!(an_interrupted_run, "job-interrupted-run", WHOLE, |app| {
    start(app);
    click(app, "run-stop");
});
drawing!(run_again, "job-run-again", WHOLE, |app| {
    failed(app);
    click(app, "run-again-button");
});
drawing!(run_again_commit, "job-run-again-commit", WHOLE, |app| {
    failed(app);
    let key = job(Planned::Packages);
    let mut all = app.snapshot(&key.machine).jobs.into_iter();
    let mut news = all.find(|one| one.info.job.id == key.id).unwrap();
    news.info.last_runs[0].commit = None;
    news.info.last_runs[0].reason =
        Some("The work could not be committed. The disk is full.".into());
    app.tell(&key.machine, Ok(News::Job(news)));
    frames(app);
    click(app, "run-again-button");
});
drawing!(menu, "job-menu", WHOLE, |app| {
    failed(app);
    click(app, "job-more");
});
drawing!(delete, "job-delete", WHOLE, |app| {
    show(app, Planned::Packages, None);
    click(app, "job-more");
    click(app, "job-delete");
});
drawing!(delete_warning, "job-delete-warning", WHOLE, |app| {
    show(app, Planned::Packages, None);
    click(app, "job-more");
    click(app, "job-delete");
    click(app, "remove-here");
    click(app, "confirm-remove-job");
});
drawing!(deleted, "job-deleted", WHOLE, |app| {
    show(app, Planned::Packages, None);
    click(app, "job-more");
    click(app, "job-delete");
    click(app, "confirm-remove-job");
});
drawing!(pull_request, "job-pull-request", WHOLE, |app| {
    show(app, Planned::Tests, Some(run(Planned::Tests, 0).id));
});
drawing!(away, "job-machine-away", WHOLE, |app| {
    failed(app);
    app.line(&job(Planned::Packages), Line::Down);
});
drawing!(none, "jobs-none", WHOLE, |app| {
    for planned in [
        Planned::Links,
        Planned::Packages,
        Planned::Invoices,
        Planned::Summary,
        Planned::Tests,
    ] {
        let key = job(planned);
        app.tell(&key.machine, Ok(News::JobDeleted(key.id)));
    }
    frames(app);
});

fn narrow() -> Memory {
    memory(false)
}

#[test]
#[ignore = "Needs graphics to take a picture"]
fn narrow_parts() {
    picture_of("jobs-narrow-list", (420., 560.), narrow, |app| {
        show(app, Planned::Packages, None);
        click(app, "jobs-back");
    });
    picture_of("jobs-narrow-run", (420., 760.), narrow, failed);
    picture_of("jobs-smallest", (280., 194.), narrow, failed);
}
