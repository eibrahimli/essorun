use super::*;
use essorun_core::{
    api::{Entry, Moment, Reply, Request},
    id::Id,
};
use essorun_desktop::{
    daemon::{self, Daemon},
    state::Connection,
};
use futures::{
    StreamExt,
    channel::mpsc,
    future::{self, BoxFuture},
    stream::{self, BoxStream},
};
use gpui_kit::{Bounds, Pixels};
use std::sync::{Arc, Mutex};

fn near(bounds: Bounds<Pixels>, x: f32, y: f32, width: f32, height: f32) {
    for (actual, expected) in [
        (bounds.left(), x),
        (bounds.top(), y),
        (bounds.size.width, width),
        (bounds.size.height, height),
    ] {
        assert!((actual - px(expected)).abs() <= px(1.), "{bounds:?}");
    }
}

fn draft_memory(other: Vec<Tab>) -> (Memory, DraftKey) {
    let id = Id::random();
    let key = DraftKey::NewSession(id.clone());
    let mut memory = Memory {
        tabs: Tabs::single([vec![Tab::NewSession(id)], other].concat(), 0),
        ..Memory::default()
    };
    memory.drafts.push(Draft {
        key: key.clone(),
        text: "Keep my first message".into(),
        attempt: None,
        not_sent: false,
        files: Vec::new(),
        queue: false,
    });
    (memory, key)
}

#[test]
fn offline_empty_page_and_automatic_retry_keep_the_draft_and_tabs() {
    let clock = Clock::manual(example::now(), jiff::tz::TimeZone::UTC);
    let example = Example::at_start(
        clock.clone(),
        Default::default(),
        example::Start::NotRunning,
    );
    let session = example::key(Scene::Styles);
    let (mut memory, draft) = draft_memory(vec![Tab::Session(session.clone())]);
    let closed_id = Id::random();
    let closed_key = DraftKey::NewSession(closed_id.clone());
    memory.drafts.push(Draft {
        key: closed_key.clone(),
        text: "Keep my closed draft".into(),
        attempt: None,
        not_sent: true,
        files: Vec::new(),
        queue: false,
    });
    let unsent = format!("unsent-{}", Tab::NewSession(closed_id).element_name());
    let original = memory.tabs.clone();
    let (send, receive) = mpsc::unbounded();
    let watch = Arc::new(PausedWatch {
        first: Mutex::new(Some(Failure::Offline)),
        next: Mutex::new(Some(receive)),
    });
    let connection: Connection = (session.machine.clone(), "Mac".into(), watch);
    let mut state = None;
    let mut hidden = Hidden::layout(Theme::Dark, WIDTH, HEIGHT, |window, cx| {
        app::menus(cx);
        let entity = cx.new(|cx| AppState::new(clock, memory, None, vec![connection], cx));
        state = Some(entity.clone());
        app::content(entity, window, cx)
    });
    let state = state.unwrap();
    hidden.update(|window, cx| {
        window.render_frame(cx);
        near(window.find("empty-logo").bounds(), 612., 268., 64., 39.);
        near(
            window.find("install-daemon").bounds(),
            612.,
            388.,
            480.,
            36.,
        );
        near(window.find("try-again").bounds(), 612., 498., 86., 28.);
        assert_eq!(
            window.find("empty-title").label(),
            Some("Essorun is not running on this Mac")
        );
        assert_eq!(
            window.find("not-connected").label(),
            Some("This Mac does not answer")
        );
        assert_eq!(window.find("machine-mac").label(), Some("Mac, not running"));
        assert!(
            window
                .find("jobs")
                .description()
                .unwrap_or_default()
                .is_empty()
        );
        assert!(window.try_find("no-projects").is_none());
        assert!(window.try_find(unsent.clone()).is_none());
        assert!(window.try_find_by_label("Tabs").is_none());
        assert_eq!(window.find("new").disabled(), Some(true));
        window.click("new", cx);
        for key in ["cmd-n", "cmd-t", "cmd-w"] {
            window.press(key, cx);
        }
        assert_eq!(state.read(cx).tabs(), &original);
        window.click("gear", cx);
        assert!(window.try_find("look-content").is_some());
        window.press("cmd-w", cx);
        assert!(window.try_find("install-daemon").is_some());
        window.within("install-daemon").click("copy", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("essorun daemon install")
        );
    });
    hidden
        .cx
        .background_executor()
        .advance_clock(Duration::from_secs(2));
    hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(state.read(cx).machine(&session.machine).unwrap().asking);
        assert_ne!(window.find("try-again").disabled(), Some(true));
        assert_eq!(
            window.find("not-connected").label(),
            Some("This Mac does not answer")
        );
        for _ in 0..5 {
            if window.find("try-again").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("try-again").focused(), Some(true));
        window.press("enter", cx);
        let retry = window.find("try-again");
        assert_eq!(retry.label(), Some("Trying again…"));
        assert_eq!(retry.disabled(), Some(true));
    });
    example
        .machine(&session.machine)
        .unwrap()
        .set_line(Line::Up);
    let daemon = example.machine(&session.machine).unwrap();
    let snapshot = daemon.watch().next().now_or_never().unwrap().unwrap();
    send.unbounded_send(snapshot).unwrap();
    hidden.cx.run_until_parked();
    hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find_by_label("Tabs").is_some());
        assert!(window.try_find("empty-page").is_none());
        assert_eq!(state.read(cx).tabs(), &original);
        assert_eq!(state.read(cx).draft(&draft), "Keep my first message");
        assert_eq!(state.read(cx).draft(&closed_key), "Keep my closed draft");
        assert!(window.try_find(unsent.clone()).is_some());
    });
    send.unbounded_send(Err(Failure::NoAnswer)).unwrap();
    hidden.cx.run_until_parked();
    hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find_by_label("Tabs").is_some());
        assert_eq!(window.find("machine-mac").label(), Some("Mac, not running"));
        assert_eq!(state.read(cx).tabs(), &original);
        assert_eq!(state.read(cx).draft(&draft), "Keep my first message");
    });
}

#[test]
fn empty_projects_yields_to_the_first_project_and_keeps_settings_available() {
    let (memory, draft) = draft_memory(vec![Tab::Project("shop".into())]);
    let mut app = DesktopTest::at_start(
        Theme::Light,
        (WIDTH, HEIGHT),
        memory,
        None,
        false,
        example::Start::NoProjects,
    );
    let mac = MachineId("mac".into());
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        near(
            window.find("add-first-project").bounds(),
            612.,
            388.,
            480.,
            36.,
        );
        assert_eq!(
            window.find("empty-title").label(),
            Some("Add your first project")
        );
        assert_eq!(
            window.find("empty-intro").label(),
            Some("Open the project’s folder on your Mac, and run this command there:"),
        );
        assert_eq!(
            window.find("nothing-needs-you").label(),
            Some("Nothing needs you")
        );
        assert_eq!(window.find("jobs").description(), Some("none yet"));
        assert_eq!(window.find("no-projects").label(), Some("No projects yet"));
        assert_eq!(window.find("machine-mac").label(), Some("Mac, ready"));
        assert_eq!(window.find("new").disabled(), Some(true));
        let saved = app.state.read(cx).tabs().clone();
        window.press("cmd-,", cx);
        assert!(window.try_find("look-content").is_some());
        window.press("cmd-n", cx);
        window.press("cmd-t", cx);
        window.click("close-empty-settings", cx);
        assert!(window.try_find("add-first-project").is_some());
        assert_eq!(
            app.state.read(cx).tabs().active_part().tabs,
            saved.active_part().tabs
        );
        assert_eq!(app.state.read(cx).tabs(), &saved);
        assert!(window.try_find_by_label("Tabs").is_none());
    });
    let first = Example::new(
        Clock::manual(example::now(), jiff::tz::TimeZone::UTC),
        Default::default(),
    );
    let mut watch = first.machine(&mac).unwrap().watch();
    let Some(Some(Ok(News::Snapshot(snapshot)))) = watch.next().now_or_never() else {
        panic!("a project in the example");
    };
    app.tell(&mac, Ok(News::Project(snapshot.projects[0].clone())));
    app.hidden.update(|window, cx| {
        assert!(window.try_find("empty-page").is_none());
        assert!(window.try_find_by_label("Tabs").is_some());
        assert!(window.try_find("project-tab-shop").is_some());
        assert_ne!(window.find("new").disabled(), Some(true));
        assert_eq!(app.state.read(cx).draft(&draft), "Keep my first message");
    });
}

#[test]
fn an_initial_refusal_shows_the_reason_without_offering_install() {
    let reason = format!("The connection was refused. {}", "A detail. ".repeat(110));
    let daemon = Arc::new(PausedWatch {
        first: Mutex::new(Some(Failure::Refused(Problem::other(reason.trim())))),
        next: Mutex::new(None),
    });
    let mut hidden = Hidden::layout(Theme::Dark, WIDTH, HEIGHT, |window, cx| {
        app::menus(cx);
        let clock = Clock::manual(example::now(), jiff::tz::TimeZone::UTC);
        let state = cx.new(|cx| {
            AppState::new(
                clock,
                Memory::default(),
                None,
                vec![(MachineId("mac".into()), "Mac".into(), daemon)],
                cx,
            )
        });
        app::content(state, window, cx)
    });
    hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("empty-intro").label(), Some(reason.trim()));
        assert_eq!(
            window.find("machine-mac").label(),
            Some("Mac, connection refused")
        );
        assert!(window.try_find("install-daemon").is_none());
        assert!(window.try_find("try-again").is_some());
        assert!(window.find("empty-intro").bounds().size.width <= px(480.));
        window.press("end", cx);
        window.click("try-again", cx);
        assert_eq!(window.find("try-again").disabled(), Some(true));
    });
}

struct PausedWatch {
    first: Mutex<Option<Failure>>,
    next: Mutex<Option<mpsc::UnboundedReceiver<daemon::Result<News>>>>,
}

impl Daemon for PausedWatch {
    fn watch(&self) -> BoxStream<'static, daemon::Result<News>> {
        if let Some(first) = self.first.lock().unwrap().take() {
            return stream::iter([Err(first)]).boxed();
        }
        self.next
            .lock()
            .unwrap()
            .take()
            .map_or_else(|| stream::pending().boxed(), StreamExt::boxed)
    }

    fn request(&self, _: Request) -> BoxFuture<'static, daemon::Result<Reply>> {
        Box::pin(future::pending())
    }

    fn follow(&self, _: Id, _: u64) -> BoxStream<'static, daemon::Result<Vec<Entry>>> {
        stream::pending().boxed()
    }

    fn see_run(&self, _: Id, _: Moment) -> BoxFuture<'static, daemon::Result<Reply>> {
        Box::pin(future::pending())
    }
}

#[test]
fn saved_settings_and_tabs_show_while_connecting_but_the_first_failure_takes_over() {
    let (send, watch) = mpsc::unbounded();
    let daemon = Arc::new(PausedWatch {
        first: Mutex::new(None),
        next: Mutex::new(Some(watch)),
    });
    let mut hidden = Hidden::layout(Theme::Dark, WIDTH, HEIGHT, |window, cx| {
        app::menus(cx);
        let mut memory = app::drawn_memory();
        memory.tabs = Tabs::single(vec![Tab::Project("shop".into()), Tab::Look], 1);
        let state = cx.new(|cx| {
            AppState::new(
                Clock::manual(example::now(), jiff::tz::TimeZone::UTC),
                memory,
                None,
                vec![(MachineId("mac".into()), "Mac".into(), daemon)],
                cx,
            )
        });
        app::content(state, window, cx)
    });
    hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find_by_label("Tabs").is_some());
        assert!(window.try_find("look-content").is_some());
        assert!(window.try_find("empty-page").is_none());
        assert_eq!(window.find("machine-mac").label(), Some("Mac, Connecting…"));
    });
    send.unbounded_send(Err(Failure::Offline)).unwrap();
    hidden.cx.run_until_parked();
    hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("look-content").is_none());
        assert_eq!(
            window.find("empty-title").label(),
            Some("Essorun is not running on this Mac")
        );
        window.click("gear", cx);
        assert!(window.try_find("look-content").is_some());
        window.press("cmd-w", cx);
        assert!(window.try_find("install-daemon").is_some());
    });
}

#[test]
fn an_older_daemon_offers_the_update_command() {
    let daemon = Arc::new(PausedWatch {
        first: Mutex::new(Some(Failure::Refused(Problem::other(
            "The Essorun that runs on this Mac is older than this app.",
        )))),
        next: Mutex::new(None),
    });
    let mut hidden = Hidden::layout(Theme::Dark, WIDTH, HEIGHT, |window, cx| {
        app::menus(cx);
        let state = cx.new(|cx| {
            AppState::new(
                Clock::manual(example::now(), jiff::tz::TimeZone::UTC),
                Memory::default(),
                None,
                vec![(MachineId("mac".into()), "Mac".into(), daemon)],
                cx,
            )
        });
        app::content(state, window, cx)
    });
    hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("machine-mac").label(),
            Some("Mac, update needed")
        );
        assert_eq!(
            window.find("empty-title").label(),
            Some("Essorun needs an update")
        );
        window.within("install-daemon").click("copy", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("essorun daemon install")
        );
    });
}
