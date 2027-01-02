use crate::{app, testing::DesktopTest};
use essorun_blocks::look::Theme;
use essorun_desktop::{
    daemon::News,
    example::{self, Scene},
    memory::DraftKey,
    state::Operation,
    tabs::{Tab, Tabs},
};
use gpui_kit::{
    MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, Role, point, px,
    test::{TestQueryExt as _, TestWindowExt as _},
};

const FIRST: &str = "project-table-session-vps-0000000000000006";

fn project(width: f32, height: f32, show_list: bool) -> DesktopTest {
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Project("shop".into())], 0);
    memory.show_list = show_list;
    DesktopTest::open(Theme::Dark, width, height, memory, false)
}

/// The page of a project with this name, which the Mac has.
fn named(name: &str) -> DesktopTest {
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Project(name.into())], 0);
    let mut app = DesktopTest::open(Theme::Dark, 825., 500., memory, false);
    let machine = example::key(Scene::Styles).machine;
    let mut settings = app.snapshot(&machine).projects.remove(0);
    settings.name = name.into();
    app.tell(&machine, Ok(News::Project(settings)));
    app
}

#[test]
fn project_columns_and_controls_match_the_drawing_and_show_all_sessions() {
    let mut app = project(1440., 900., true);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("Open").bounds().origin,
            point(px(288.), px(135.))
        );
        assert_eq!(
            window.find(FIRST).bounds().origin,
            point(px(288.), px(304.))
        );
        let settings = window.find("project-settings");
        assert_eq!(settings.bounds().origin, point(px(1204.), px(66.)));
        assert_eq!(settings.role(), Some(Role::Button));
        assert_ne!(settings.disabled(), Some(true));
        window.click("project-settings", cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &Tab::Project("shop".into())
        );
        assert!(window.try_find("project-settings-page").is_some());
        window.click("back-to-project", cx);

        let row = window.within(FIRST);
        assert_eq!(row.find("second").bounds().left(), px(688.));
        assert_eq!(row.find("third").bounds().left(), px(908.));
        assert_eq!(
            window.find("project-show-more").label(),
            Some("Show 5 more")
        );
        assert_eq!(window.find("project-archive").label(), Some("Archive 4"));
        assert!(
            window
                .try_find("project-table-session-vps-0000000000000026")
                .is_none()
        );
        window.click("project-show-more", cx);
        assert!(window.try_find("project-show-more").is_none());
        assert!(
            window
                .try_find("project-table-session-vps-0000000000000026")
                .is_some()
        );

        window.click("project-new-session", cx);
        let state = app.state.read(cx);
        let Tab::NewSession(id) = state.tabs().active_part().active() else {
            panic!("Expected a new session");
        };
        assert_eq!(
            state.memory().new_projects.get(id).map(String::as_str),
            Some("shop")
        );
    });
}

#[test]
fn project_settings_matches_the_drawing_and_copies_the_command() {
    let mut app = project(1440., 900., true);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.press("tab", cx);
        assert_eq!(window.find("project-settings").focused(), Some(true));
        window.press("enter", cx);
        assert_eq!(window.find("back-to-project").focused(), Some(true));
        for (bounds, x, y) in [
            (window.find("project-settings-title").bounds(), 288., 62.),
            (window.find("back-to-project").bounds(), 1304., 66.),
            (window.within("folder").find("vps").bounds(), 476., 169.),
            (window.within("folder").find("mac").bounds(), 808., 169.),
            (window.find("project-change-command").bounds(), 288., 351.),
        ] {
            assert!((bounds.left() - px(x)).abs() <= px(1.), "{bounds:?}");
            assert!((bounds.top() - px(y)).abs() <= px(1.), "{bounds:?}");
        }
        assert_eq!(
            window.find("project-settings-command-intro").value(),
            Some("To change them, run this command on the machine that has the project:")
        );
        assert!(window.try_find("project-add-command").is_none());
        assert!(
            window
                .find("project-settings-command-note")
                .value()
                .unwrap()
                .contains("The next session or run uses the change.")
        );
        assert_eq!(
            window.within("files").find("mac").label(),
            Some(".env, .env.test")
        );
        assert_eq!(
            window.within("setup").find("vps").label(),
            Some("npm install")
        );
        window.press("tab", cx);
        assert_eq!(
            window
                .within("project-change-command")
                .find("copy")
                .focused(),
            Some(true)
        );
        window.press("space", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("essorun project change shop")
        );
        window.press("shift-tab", cx);
        window.press("enter", cx);
        assert_eq!(window.find("project-settings").focused(), Some(true));
    });
}

#[test]
fn the_command_to_change_a_project_keeps_its_name_in_one_piece() {
    for (name, command) in [
        ("my shop", "essorun project change 'my shop'"),
        ("it's $HOME", r"essorun project change 'it'\''s $HOME'"),
    ] {
        let mut app = named(name);
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.click("project-settings", cx);
            let shown = window.find("project-change-command");
            assert_eq!(shown.label(), Some(command));
            window.within("project-change-command").click("copy", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(command)
            );
        });
    }
}

#[test]
fn a_project_that_no_machine_has_shows_how_to_add_it() {
    let mut memory = app::drawn_memory();
    memory.tabs = Tabs::single(vec![Tab::Project("gone".into())], 0);
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("project-settings", cx);
        assert!(window.try_find("project-change-command").is_none());
        assert_eq!(
            window.find("project-settings-command-intro").value(),
            Some("You choose these when you add the project, in its folder, with this command:")
        );
        window.within("project-add-command").click("copy", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("essorun project add .")
        );
    });
}

#[test]
fn long_project_values_wrap_at_a_narrow_width_and_scroll_by_key() {
    let mut app = project(825., 500., true);
    let machine = example::key(Scene::Styles).machine;
    let mut settings = app.snapshot(&machine).projects.remove(0);
    let command = format!("run {}", "x".repeat(1200));
    settings.setup = Some(command.clone());
    settings.check = None;
    settings.copy = (0..100).map(|i| format!(".env.{i}").into()).collect();
    app.tell(&machine, Ok(News::Project(settings)));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("project-settings", cx);
        let value = window.within("setup").find("mac");
        assert_eq!(value.label(), Some(command.as_str()));
        assert!(value.bounds().size.height > px(100.));
        assert!(value.bounds().right() <= px(801.));
        assert_eq!(window.within("check").find("mac").label(), Some("none"));
        let check = window.find("check").bounds().top();
        window.press("end", cx);
        assert!(window.find("check").bounds().top() < check);
    });
}

#[test]
fn continue_and_enter_open_sessions_without_sending_anything() {
    let mut app = project(1440., 900., true);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.hover(FIRST, cx);
        window.within(FIRST).click("project-continue", cx);
        let state = app.state.read(cx);
        let Tab::Session(key) = state.tabs().active_part().active() else {
            panic!("Expected a session");
        };
        assert_eq!(
            state.session(key).unwrap().session.info.title,
            "Dark colours for emails"
        );
        assert_eq!(state.operation(&Operation::Continue(key.clone())), None);
        assert!(state.draft(&DraftKey::Session(key.clone())).is_empty());

        window.click("project-shop", cx);
        window.press("tab", cx);
        window.press("enter", cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &Tab::Session(example::key(Scene::Login)),
        );
    });
}

#[test]
fn moving_an_open_session_during_a_press_keeps_the_pressed_row_in_place() {
    let mut app = project(1440., 900., true);
    let moving = example::key(Scene::Translate);
    let (position, target) = app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.hover(FIRST, cx);
        let position = window
            .within(FIRST)
            .find("project-archive-session")
            .bounds()
            .center();
        let target = app.state.read(cx).project_sessions("shop").earlier[0]
            .key
            .clone();
        window.simulate_mouse_move(position, cx);
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                modifiers: Default::default(),
                first_mouse: false,
            }),
            cx,
        );
        app.state
            .update(cx, |state, cx| state.stop(moving.clone(), cx));
        (position, target)
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(!app.state.read(cx).session(&moving).unwrap().open());
        assert_eq!(
            window
                .within(FIRST)
                .find("project-archive-session")
                .bounds()
                .center(),
            position
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                modifiers: Default::default(),
            }),
            cx,
        );
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            app.state
                .read(cx)
                .session(&target)
                .unwrap()
                .session
                .info
                .archived
        );
        assert!(
            !app.state
                .read(cx)
                .session(&moving)
                .unwrap()
                .session
                .info
                .archived
        );
        window.click("project-archive", cx);
        window.hover(FIRST, cx);
        window.within(FIRST).click("project-restore", cx);
    });
    app.hidden.update(|_, cx| {
        assert!(
            !app.state
                .read(cx)
                .session(&target)
                .unwrap()
                .session
                .info
                .archived
        );
    });
}

#[test]
fn at_the_smallest_size_keyboard_scrolling_reaches_archive_and_its_actions() {
    let mut app = project(280., 194., false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.simulate_next_frame(cx);
        window.press("end", cx);
        assert!(window.find("project-archive").bounds().bottom() <= px(194.));
        window.click("project-archive", cx);
        window.press("end", cx);
        let row = "project-table-session-vps-0000000000000034";
        assert!(window.within(row).find("actions").bounds().bottom() <= px(194.));
        window.within(row).click("actions", cx);
        assert!(
            window
                .within("project-session-menu")
                .try_find_by_label("Bring back")
                .is_some()
        );
        window.press("escape", cx);
    });
}

#[test]
fn a_long_project_still_scrolls_when_its_machine_stops_answering() {
    use essorun_core::{api::SessionState, id::Id};
    use essorun_desktop::{
        daemon::{Failure, MachineId, News},
        tabs::Place,
    };

    let mut app = project(280., 194., false);
    let mac = MachineId("mac".into());
    let mut other = app.snapshot(&mac);
    other.projects.retain(|project| project.name != "shop");
    other.sessions.clear();
    app.tell(&mac, Ok(News::Snapshot(other)));
    let vps = MachineId("vps".into());
    let mut snapshot = app.snapshot(&vps);
    let template = snapshot
        .sessions
        .iter()
        .find(|row| row.info.project == "shop" && row.info.state == SessionState::Ready)
        .unwrap();
    snapshot.sessions = (1000..2000)
        .map(|id| {
            let mut row = template.clone();
            row.info.id = Id::try_from(format!("{id:016}")).unwrap();
            row.info.title = format!("Session {id} {}", "with a long name ".repeat(20));
            row.info.archived = false;
            row
        })
        .collect();
    app.tell(&vps, Ok(News::Snapshot(snapshot)));
    app.tell(&vps, Err(Failure::NoAnswer));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.simulate_next_frame(cx);
        assert_eq!(
            window.find("project-offline").label(),
            Some("VPS is not answering.")
        );
        assert_eq!(
            app.state.read(cx).project_sessions("shop").earlier.len(),
            1000
        );

        window.press("end", cx);
        window.click("project-show-more", cx);
        window.press("end", cx);
        let last = "project-table-session-vps-0000000000001999";
        assert!(window.find(last).bounds().bottom() <= px(194.));
        assert!(window.find_all("actions").len() < 10);
        window.within(last).click("actions", cx);
        let menu = window.within("project-session-menu");
        assert_eq!(menu.find("archive-session").disabled(), Some(true));
        assert_eq!(menu.find("delete-session-menu").disabled(), Some(true));
        window.press("escape", cx);

        app.state.update(cx, |state, cx| {
            state.open_tab(Tab::Project("newsletter".into()), Place::Current, cx);
        });
        window.render_frame(cx);
        window.simulate_next_frame(cx);
        window.press("end", cx);
        assert!(window.try_find_by_label("No earlier sessions.").is_some());
    });
}

#[test]
fn a_narrow_page_gives_a_name_more_room_than_its_time() {
    for width in [280., 400., 500.] {
        let mut app = project(width, 900., false);
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.simulate_next_frame(cx);
            for key in app.state.read(cx).project_sessions("shop").open {
                let id = format!("project-table-session-{}-{}", key.key.machine.0, key.key.id);
                let row = window.within(id.clone());
                let name = row.find("title").bounds().size.width;
                let time = row.find("detail").bounds().size.width;
                assert!(name > time, "{width}: {name} and {time}");
                assert!(window.find(id).description().unwrap().contains(" on "));
            }
        });
    }
}

#[test]
fn a_session_that_starts_to_need_the_user_moves_to_the_top() {
    use essorun_core::api::SessionState;
    use essorun_desktop::daemon::News;

    let mut app = project(1440., 900., true);
    let key = example::key(Scene::Translate);
    let row = "project-table-session-vps-0000000000000002";
    let mut session = app.hidden.update(|window, cx| {
        window.render_frame(cx);
        app.state.read(cx).session(&key).unwrap().session.clone()
    });
    let top = |app: &mut DesktopTest, id: &'static str| {
        app.hidden
            .update(|window, _| window.within("project-page").find(id).bounds().top())
    };
    let before = top(&mut app, row);
    session.info.state = SessionState::NeedsYou;
    session.info.changed.0 -= 60 * 60_000;
    app.tell(&key.machine, Ok(News::Session(session)));
    assert!(top(&mut app, row) < before);
}

#[test]
fn a_cancelled_delete_leaves_no_failure_in_the_row() {
    use std::time::Duration;

    let mut app = project(1440., 900., true);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.hover(FIRST, cx);
        window.within(FIRST).click("project-delete", cx);
    });
    for button in ["confirm-delete", "cancel-delete"] {
        app.hidden.cx.advance_clock(Duration::from_millis(310));
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.click(button, cx);
        });
    }
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("cancel-delete").is_none());
        assert!(window.try_find("list-notice").is_none());
        let label = window.within(FIRST).find("row").label().unwrap().to_owned();
        assert!(!label.contains("Could not"), "{label}");
    });
}

#[test]
fn a_long_project_name_keeps_the_back_button_inside_the_page() {
    let name = "A project with a long name ".repeat(20);
    let mut app = named(&name);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("project-settings", cx);
        let back = window.find("back-to-project");
        assert_eq!(back.label(), Some(format!("Back to {name}").as_str()));
        assert!(back.bounds().size.width > px(112.));
        assert!(back.bounds().right() <= px(801.));
        let command = window.find("project-change-command").bounds();
        assert!(command.size.height > px(34.));
        assert!(command.right() <= px(801.));
        window.press("enter", cx);
        assert!(window.try_find("project-settings-page").is_none());
    });
}
