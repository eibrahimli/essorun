use crate::{app, testing::DesktopTest};
use essorun_blocks::look::Theme;
use essorun_core::api::{Problem, SessionState};
use essorun_desktop::{
    daemon::{Failure, Key, MachineId, News},
    example::{self, Fault, Scene},
    memory::DraftKey,
    state::{Delivery, Operation},
    tabs::{Place, Tab},
};
use gpui_kit::{
    App, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta,
    Window, point, px, size,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use std::time::Duration;

const STYLES: &str = "project-session-vps-0000000000000006";
const LOGIN: &str = "project-session-vps-0000000000000001";
const PDF: &str = "project-session-vps-0000000000000004";
const LOGIN_NEED: &str = "need-session-vps-0000000000000001";
const FAILED_NEED: &str = "need-session-vps-0000000000000090";
const FAILED_PROJECT: &str = "project-session-vps-0000000000000090";

fn app() -> DesktopTest {
    DesktopTest::open(Theme::Dark, 1440., 900., app::drawn_memory(), false)
}

fn vps(id: &str) -> Key {
    Key {
        machine: MachineId("vps".into()),
        id: id.to_owned().try_into().unwrap(),
    }
}

pub(crate) fn hold_pdf_row(window: &mut Window, cx: &mut App) {
    let start = window.find(PDF).bounds().center();
    window.simulate_mouse_move(start, cx);
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: start,
            click_count: 1,
            modifiers: Default::default(),
            first_mouse: false,
        }),
        cx,
    );
    for position in [start + point(px(12.), px(0.)), point(px(1168.), px(726.))] {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            }),
            cx,
        );
        window.render_frame(cx);
    }
}

#[test]
fn a_drag_carries_the_session_and_releasing_it_clears_the_preview() {
    let mut app = app();
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        hold_pdf_row(window, cx);
        assert_eq!(window.find("drag-label").label(), Some("Add PDF invoices"));
        let outside = point(px(-1.), px(-1.));
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: outside,
                click_count: 1,
                modifiers: Default::default(),
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(window.try_find("drag-label").is_none());
    });
}

#[test]
fn the_drawn_rows_fit_and_the_list_remembers_folds_when_hidden() {
    let mut app = app();
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("new").bounds().origin, point(px(8.), px(40.)));
        assert_eq!(window.find("needs-you").label(), Some("Needs you 4"));
        assert_eq!(window.find("jobs").bounds().origin, point(px(6.), px(230.)));
        assert_eq!(window.find("jobs").disabled(), Some(true));
        assert_eq!(window.find("add-project").disabled(), Some(true));
        assert_eq!(window.find(LOGIN).bounds().origin, point(px(6.), px(325.)));
        assert_eq!(window.find(LOGIN).bounds().size, size(px(252.), px(28.)));
        assert_eq!(window.find(LOGIN).selected(), Some(true));
        assert_eq!(
            window.find("gear").bounds().center(),
            point(px(241.), px(868.))
        );
        window.click_at("project-shop", point(px(13.), px(14.)), cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(LOGIN).is_none());
        assert_eq!(window.find("project-shop").expanded(), Some(false));
        window.click("hide-list", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.click("show-list", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("project-shop").expanded(), Some(false));
        window.click_at("project-shop", point(px(13.), px(14.)), cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.press("left", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("project-shop").expanded(), Some(false));
        window.press("right", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("project-shop").expanded(), Some(true));
        window.press("down", cx);
        assert_eq!(window.find(LOGIN).focused(), Some(true));
        window.press("enter", cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &Tab::Session(example::key(Scene::Login))
        );
        window.click("project-shop", cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &Tab::Project("shop".into())
        );
    });
}

#[test]
fn rename_accepts_return_or_a_click_elsewhere_and_escape_discards() {
    let mut app = app();
    let key = vps("0000000000000006");
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(STYLES, cx);
        assert_eq!(
            window.find("session-menu").bounds().size,
            size(px(184.), px(105.))
        );
        window.click("rename-session", cx);
        window.input("Dark theme for all emails", cx);
        window.press("escape", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(STYLES).label(), Some("Dark colours for emails"));
        window.press("shift-f10", cx);
        assert!(window.try_find("session-menu").is_some());
        window.press("enter", cx);
        assert!(window.try_find("session-name").is_some());
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.press("enter", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find_by_label("Session name, Enter a name.")
                .is_some()
        );
        window.press("cmd-a", cx);
        window.input("Dark email colours", cx);
        window.click(PDF, cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.state.read(cx).session(&key).unwrap().session.info.title,
            "Dark email colours"
        );
        assert_eq!(window.find(STYLES).label(), Some("Dark email colours"));
        window.right_click(STYLES, cx);
        window.click("rename-session", cx);
        window.input("Dark emails", cx);
        window.press("enter", cx);
    });
    app.hidden.update(|_, cx| {
        assert_eq!(
            app.state.read(cx).session(&key).unwrap().session.info.title,
            "Dark emails"
        );
    });
}

#[test]
fn a_refused_rename_shows_the_old_name_and_keeps_the_attempt_for_retry() {
    let mut app = app();
    app.example
        .machine(&MachineId("vps".into()))
        .unwrap()
        .fail_next_rename(Fault::Refuse);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(STYLES, cx);
        window.click("rename-session", cx);
        window.input("Dark theme for all emails", cx);
        window.press("enter", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(STYLES).label(), Some("Dark colours for emails"));
        assert_eq!(
            window.find("list-notice").label(),
            Some("Could not rename “Dark colours for emails”.")
        );
        window.right_click(STYLES, cx);
        window.click("rename-session", cx);
        assert_eq!(
            window.find_by_label("Session name").value(),
            Some("Dark theme for all emails")
        );
        window.press("enter", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(STYLES).label(),
            Some("Dark theme for all emails")
        );
        assert!(window.try_find("list-notice").is_none());
    });
}

#[test]
fn an_old_failure_goes_when_its_wish_came_true_or_the_user_closes_it() {
    for closed in [true, false] {
        let mut app = app();
        let machine = MachineId("vps".into());
        app.example
            .machine(&machine)
            .unwrap()
            .fail_next_rename(Fault::NoAnswer);
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.right_click(STYLES, cx);
            window.click("rename-session", cx);
            window.input("Dark emails", cx);
            window.press("enter", cx);
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("list-notice").is_some());
            if closed {
                window.click("close-list-notice", cx);
            }
        });
        if !closed {
            let mut session = app.hidden.update(|_, cx| {
                app.state
                    .read(cx)
                    .session(&vps("0000000000000006"))
                    .unwrap()
                    .session
                    .clone()
            });
            session.info.title = "Dark emails".into();
            app.tell(&machine, Ok(News::Session(session)));
        }
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("list-notice").is_none());
        });
    }
}

#[test]
fn rename_from_a_gone_need_starts_at_the_project_row() {
    let mut app = app();
    let key = example::key(Scene::Login);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(LOGIN_NEED, cx);
    });
    app.hidden.update(|_, _| {
        app.example.machine(&key.machine).unwrap().add_entry(
            &key.id,
            essorun_core::api::Item::State {
                state: SessionState::Ready,
                reason: None,
            },
        );
    });
    let row = app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(LOGIN_NEED).is_none());
        let row = window.find(LOGIN).bounds();
        window.click("rename-session", cx);
        row
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let field = window.find("session-name");
        assert_eq!(field.bounds().top(), row.top());
        assert_eq!(field.focused(), Some(true));
    });
}

#[test]
fn clicking_the_current_session_again_focuses_its_message_box() {
    let mut app = app();
    let key = example::key(Scene::Login);
    let tab = Tab::Session(key.clone());
    let draft = DraftKey::Session(key);
    for (target, text) in [(LOGIN.to_owned(), "Hello"), (tab.element_name(), " again")] {
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.click(target, cx);
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.input(text, cx);
        });
    }
    app.hidden.update(|_, cx| {
        assert_eq!(app.state.read(cx).draft(&draft), "Hello again");
    });
}

#[test]
fn a_name_is_typed_to_its_end_when_its_row_leaves_the_picture() {
    let login = example::key(Scene::Login);
    for scrolled in [false, true] {
        let mut app = DesktopTest::open(Theme::Dark, 1440., 500., app::drawn_memory(), false);
        app.example
            .machine(&login.machine)
            .unwrap()
            .add_list_sessions(100);
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.right_click(LOGIN_NEED, cx);
            window.click("rename-session", cx);
            window.input("Half a na", cx);
            if scrolled {
                window.scroll(
                    "list-scroll",
                    ScrollDelta::Pixels(point(px(0.), px(-1500.))),
                    cx,
                );
            } else {
                app.state
                    .update(cx, |state, cx| state.stop(login.clone(), cx));
            }
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.input("me", cx);
            window.press("enter", cx);
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            let state = app.state.read(cx);
            assert_eq!(
                state.session(&login).unwrap().session.info.title,
                "Half a name"
            );
            assert_eq!(state.draft(&DraftKey::Session(login.clone())), "");
            assert_eq!(window.try_find(LOGIN_NEED).is_some(), scrolled);
            assert!(window.try_find("session-name").is_none());
        });
    }
}

#[test]
fn renaming_a_session_that_is_deleted_elsewhere_ends_in_the_list() {
    let mut app = app();
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(STYLES, cx);
        window.click("rename-session", cx);
        window.input("Half a na", cx);
    });
    let key = vps("0000000000000006");
    app.tell(&key.machine, Ok(News::SessionDeleted(key.id)));
    app.hidden.update(|window, _| {
        assert!(window.try_find("session-name").is_none());
        assert_eq!(window.find("project-billing").focused(), Some(true));
    });
}

#[test]
fn a_job_that_waits_is_shown_with_its_name_and_opens_its_conversation() {
    let mut app = app();
    let machine = MachineId("vps".into());
    for (state, mark) in [
        (SessionState::NeedsYou, "Needs you"),
        (SessionState::Interrupted, "Interrupted"),
    ] {
        let mut session = app.hidden.update(|_, cx| {
            app.state
                .read(cx)
                .session(&vps("0000000000000220"))
                .unwrap()
                .session
                .clone()
        });
        session.info.state = state;
        session.info.changed = example::now();
        app.tell(&machine, Ok(News::Session(session)));
        app.hidden.update(|window, cx| {
            let row = window.find("need-session-vps-0000000000000220");
            assert_eq!(row.label(), Some("Update packages"));
            assert_eq!(row.description(), Some(format!("{mark}, 0 min").as_str()));
            window.click("need-session-vps-0000000000000220", cx);
            assert_eq!(
                app.state.read(cx).tabs().active_part().active(),
                &Tab::Session(vps("0000000000000220"))
            );
        });
    }
}

fn add_failed_session(app: &mut DesktopTest) -> Key {
    let key = example::key(Scene::SignIn);
    app.example
        .machine(&key.machine)
        .unwrap()
        .show_sign_in_problem();
    app.hidden.update(|_, _| {});
    key
}

#[test]
fn a_failed_session_fits_the_drawing_and_stays_until_a_new_message_arrives() {
    let mut app = app();
    let key = add_failed_session(&mut app);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("needs-you").label(), Some("Needs you 5"));
        for (id, y) in [
            (FAILED_NEED, 106.),
            (LOGIN_NEED, 134.),
            ("run-0000000000000120", 190.),
            ("project-shop", 325.),
            (FAILED_PROJECT, 353.),
            (LOGIN, 381.),
        ] {
            let bounds = window.find(id).bounds();
            assert!((bounds.top() - px(y)).abs() <= px(1.), "{id}: {bounds:?}");
            assert_eq!(bounds.left(), px(6.));
            assert_eq!(bounds.size, size(px(252.), px(28.)));
        }
        assert!(
            window
                .try_find("need-session-vps-0000000000000220")
                .is_none()
        );
        let failed = window.find(FAILED_NEED);
        assert_eq!(failed.label(), Some("Show the right month"));
        assert_eq!(failed.description(), Some("Failed, 13:01"));
        window.click(FAILED_NEED, cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &Tab::Session(key.clone())
        );
        assert_eq!(window.find(FAILED_PROJECT).selected(), Some(true));
        assert_eq!(window.find("needs-you").label(), Some("Needs you 5"));
        window.click("message-box", cx);
        window.input("Check the year as well.", cx);
        assert!(window.try_find(FAILED_NEED).is_some());
        window.press("enter", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            app.state.read(cx).session(&key).unwrap().session.info.state,
            SessionState::Working
        );
        assert!(window.try_find(FAILED_NEED).is_none());
        assert!(window.try_find(FAILED_PROJECT).is_some());
    });
}

#[test]
fn a_failed_session_leaves_both_lists_when_archived_or_deleted() {
    for archive in [true, false] {
        let mut app = app();
        let key = add_failed_session(&mut app);
        if archive {
            app.hidden.update(|window, cx| {
                window.render_frame(cx);
                window.right_click(FAILED_NEED, cx);
                window.click("archive-session", cx);
            });
        } else {
            open_delete(&mut app, FAILED_NEED);
            confirm_when_ready(&mut app, true);
        }
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(FAILED_NEED).is_none());
            assert!(window.try_find(FAILED_PROJECT).is_none());
            let state = app.state.read(cx);
            if archive {
                assert!(state.session(&key).unwrap().session.info.archived);
            } else {
                assert!(state.session(&key).is_none());
            }
        });
    }
}

#[test]
fn a_result_without_a_conversation_tells_its_reason_and_goes() {
    let mut app = app();
    let machine = MachineId("vps".into());
    let run = "run-0000000000000120";
    let mut job = app
        .snapshot(&machine)
        .jobs
        .into_iter()
        .find(|job| job.info.job.name == "Update packages")
        .unwrap();
    job.info.last_runs[0].session = None;
    app.tell(&machine, Ok(News::Job(job)));
    app.hidden.update(|window, cx| window.click(run, cx));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(run).is_none());
        assert_eq!(window.find("needs-you").label(), Some("Needs you 3"));
        let notice = window.find("list-notice");
        assert_eq!(notice.label(), Some("“Update packages” failed."));
        assert_eq!(notice.description(), Some("npm test did not pass"));
        window.click("close-list-notice", cx);
        assert!(window.try_find("list-notice").is_none());
    });
}

#[test]
fn the_list_says_that_nothing_needs_you_only_when_every_machine_answers() {
    let mut app = app();
    let machines = ["vps", "mac"].map(|id| MachineId(id.into()));
    for machine in &machines {
        let mut snapshot = app.snapshot(machine);
        snapshot.sessions.clear();
        snapshot.jobs.clear();
        snapshot.projects.clear();
        app.tell(machine, Ok(News::Snapshot(snapshot)));
    }
    app.hidden.update(|window, _| {
        assert_eq!(window.find("needs-you").label(), Some("Needs you"));
        assert!(window.try_find("nothing-needs-you").is_some());
        assert!(window.try_find("no-projects").is_some());
        assert_eq!(window.find("machine-vps").label(), Some("VPS, ready"));
    });
    app.tell(&machines[0], Err(Failure::NoAnswer));
    app.hidden.update(|window, _| {
        assert!(window.try_find("nothing-needs-you").is_none());
        assert!(window.try_find("no-projects").is_none());
        assert!(window.try_find("not-connected").is_some());
        assert_eq!(window.find("machine-vps").label(), Some("VPS, no answer"));
    });
}

#[test]
fn a_machine_that_is_off_offers_nothing_in_the_menu() {
    let mut app = app();
    app.tell(&MachineId("vps".into()), Err(Failure::NoAnswer));
    app.hidden.update(|window, cx| {
        window.right_click(STYLES, cx);
        for row in ["rename-session", "archive-session", "delete-session-menu"] {
            assert_eq!(window.find(row).disabled(), Some(true), "{row}");
        }
    });
}

#[test]
fn a_new_snapshot_keeps_the_time_of_a_state_that_did_not_change() {
    let mut app = app();
    let key = example::key(Scene::Translate);
    let mut snapshot = app.snapshot(&key.machine);
    for session in &mut snapshot.sessions {
        session.info.changed = example::now();
    }
    let since = |app: &mut DesktopTest| {
        app.hidden
            .update(|_, cx| app.state.read(cx).session(&key).unwrap().since)
    };
    let before = since(&mut app);
    app.tell(&key.machine, Ok(News::Snapshot(snapshot)));
    assert_eq!(since(&mut app), before);
}

#[test]
fn opening_both_job_results_opens_their_conversations_and_marks_them_seen() {
    let mut app = app();
    for (run, session) in [(120, "0000000000000220"), (150, "0000000000000250")] {
        let row = format!("run-{run:016}");
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.click(row.clone(), cx);
            assert_eq!(
                app.state.read(cx).tabs().active_part().active(),
                &Tab::Session(vps(session))
            );
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(row.clone()).is_none());
            assert!(app.state.read(cx).conversation(&vps(session)).is_some());
        });
    }
}

#[test]
fn archiving_removes_the_row_and_keeps_the_session() {
    let mut app = app();
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(STYLES, cx);
        window.click("archive-session", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let session = app
            .state
            .read(cx)
            .session(&vps("0000000000000006"))
            .unwrap();
        assert!(session.session.info.archived);
        assert!(window.try_find(STYLES).is_none());
        assert_eq!(window.find("project-billing").focused(), Some(true));
    });
}

fn open_delete(app: &mut DesktopTest, row: &'static str) {
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(row, cx);
        window.click("delete-session-menu", cx);
    });
    confirm_when_ready(app, false);
}

/// Waits until the dialog takes clicks, then chooses its delete button.
fn confirm_when_ready(app: &mut DesktopTest, confirm: bool) {
    app.hidden.cx.advance_clock(Duration::from_millis(310));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        if confirm {
            window.click("confirm-delete", cx);
        }
    });
    app.hidden.update(|window, cx| window.render_frame(cx));
}

#[test]
fn the_window_behind_the_delete_question_keeps_its_tabs_and_its_list() {
    let mut app = app();
    open_delete(&mut app, STYLES);
    app.hidden.update(|window, cx| {
        let tabs = app.state.read(cx).tabs().clone();
        for keys in ["cmd-w", "cmd-n", "cmd-2", "cmd-alt-s", "cmd-,"] {
            window.press(keys, cx);
            assert_eq!(app.state.read(cx).tabs(), &tabs, "{keys}");
        }
        assert!(app.state.read(cx).memory().show_list);
        window.press("escape", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("confirm-delete").is_none());
        assert_eq!(window.find(STYLES).focused(), Some(true));
        window.press("cmd-w", cx);
        assert_eq!(app.state.read(cx).tabs().active_part().tabs.len(), 2);
    });
}

fn stop_before_delete(app: &mut DesktopTest, key: &essorun_desktop::daemon::Key) {
    app.hidden.update(|_, cx| {
        app.state
            .update(cx, |state, cx| state.stop(key.clone(), cx));
    });
    app.advance(Duration::from_secs(2));
}

#[test]
fn news_confirms_a_delete_without_a_reply() {
    let mut app = app();
    let key = example::key(Scene::Pdf);
    stop_before_delete(&mut app, &key);
    open_delete(&mut app, PDF);
    app.line(&key, example::Line::Silent);
    confirm_when_ready(&mut app, true);
    app.hidden.update(|window, _| {
        assert_eq!(window.find("confirm-delete").label(), Some("Deleting…"));
    });
    app.line(&key, example::Line::Up);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("delete-session").is_none());
        assert!(app.state.read(cx).session(&key).is_none());
    });
}

#[test]
fn a_waiting_delete_can_close_and_reports_its_result_in_the_list() {
    let mut app = app();
    let key = example::key(Scene::Pdf);
    stop_before_delete(&mut app, &key);
    open_delete(&mut app, PDF);
    app.line(&key, example::Line::Silent);
    confirm_when_ready(&mut app, true);
    app.hidden.update(|window, cx| {
        window.press("escape", cx);
        assert_eq!(window.find("cancel-delete").disabled(), Some(true));
    });
    app.wait(Duration::from_secs(3));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("cancel-delete").label(), Some("Close"));
        window.click("cancel-delete", cx);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("delete-session").is_none());
        assert_eq!(
            app.state
                .read(cx)
                .operation(&Operation::Delete(key.clone())),
            Some(&Delivery::Sending)
        );
    });
    app.line(&key, example::Line::Up);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("list-notice").label(), Some("Session deleted."));
    });
}

#[test]
fn a_reviewed_delete_cannot_remove_a_working_session() {
    let mut app = app();
    let key = vps("0000000000000006");
    app.hidden.update(|_, cx| {
        app.state
            .update(cx, |state, cx| state.say(key.clone(), "Go on.".into(), cx))
    });
    open_delete(&mut app, STYLES);
    confirm_when_ready(&mut app, true);
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert!(state.session(&key).is_some());
        assert_eq!(
            state.operation(&Operation::Delete(key)),
            Some(&Delivery::NotSent(Failure::Refused(Problem::Busy)))
        );
    });
}

#[test]
fn the_app_reports_a_copy_that_the_agent_keeps() {
    let mut app = app();
    app.example
        .machine(&MachineId("vps".into()))
        .unwrap()
        .keep_agent_copies();
    stop_before_delete(&mut app, &example::key(Scene::Login));
    open_delete(&mut app, LOGIN);
    confirm_when_ready(&mut app, true);
    app.hidden.update(|window, cx| {
        assert!(
            app.state
                .read(cx)
                .session(&example::key(Scene::Login))
                .is_none()
        );
        if window.try_find("delete-session").is_some() {
            let dialog = window.find_by_label("Session deleted");
            assert!(dialog.description().unwrap().ends_with("stays on VPS."));
            assert!(window.try_find("confirm-delete").is_none());
            assert_eq!(window.find("cancel-delete").focused(), Some(true));
        } else {
            assert_eq!(
                window.find("list-notice").description(),
                Some("The agent kept its own copy.")
            );
        }
    });
    app.hidden.cx.advance_clock(Duration::from_millis(310));
    app.hidden.update(|window, cx| {
        if window.try_find("delete-session").is_some() {
            window.press("enter", cx);
        }
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("cancel-delete").is_none());
        assert!(window.within("left-list").try_find(LOGIN).is_none());
        window.press("down", cx);
        window.press("enter", cx);
        let state = app.state.read(cx);
        assert_eq!(
            state.draft(&DraftKey::Session(example::key(Scene::Translate))),
            ""
        );
        assert!(state.deleting().is_none());
    });
}

#[test]
fn unmerged_work_requires_a_second_click_and_a_changed_session_survives_it() {
    for changed in [false, true] {
        let mut app = app();
        let key = vps("0000000000000006");
        let operation = Operation::Delete(key.clone());
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.right_click(STYLES, cx);
            window.click("delete-session-menu", cx);
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            assert!(
                window
                    .find_by_label("Delete session?")
                    .description()
                    .unwrap()
                    .contains("workspace for good")
            );
        });
        app.hidden.cx.advance_clock(Duration::from_millis(310));
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.click("confirm-delete", cx);
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            assert!(matches!(
                app.state.read(cx).operation(&operation),
                Some(Delivery::NotSent(Failure::Refused(
                    Problem::UnmergedWork { .. }
                )))
            ));
            assert_eq!(
                window.find("delete-detail").value(),
                Some(
                    "Not deleted. This work is not merged yet and will be lost: \
                     3 commits and 2 changed files."
                )
            );
            assert!(app.state.read(cx).session(&key).is_some());
            window.click("confirm-delete", cx);
            assert!(matches!(
                app.state.read(cx).operation(&operation),
                Some(Delivery::NotSent(Failure::Refused(
                    Problem::UnmergedWork { .. }
                )))
            ));
            if changed {
                app.state.update(cx, |state, cx| {
                    state.rename(key.clone(), "A changed name".into(), cx)
                });
            }
        });
        app.hidden.cx.advance_clock(Duration::from_millis(310));
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.click("confirm-delete", cx);
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(app.state.read(cx).session(&key).is_some(), changed);
            if changed {
                assert!(matches!(
                    app.state.read(cx).operation(&operation),
                    Some(Delivery::NotSent(Failure::Refused(Problem::Other { .. })))
                ));
                assert_eq!(window.find("confirm-delete").disabled(), Some(true));
            }
        });
    }
}

#[test]
fn a_long_list_draws_visible_rows_and_keeps_its_footer_still() {
    let mut app = DesktopTest::open(Theme::Light, 1440., 430., app::drawn_memory(), false);
    app.example
        .machine(&MachineId("vps".into()))
        .unwrap()
        .add_list_sessions(500);
    let far = vps("0000000000001499");
    let far_row = "project-session-vps-0000000000001499";
    let gear = app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.find("gear").bounds()
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(far_row).is_none());
        window.scroll(
            "list-scroll",
            ScrollDelta::Pixels(point(px(0.), px(-600.))),
            cx,
        );
        assert!(window.try_find("project-shop").is_none());
        assert_eq!(window.find("gear").bounds(), gear);
        let drawn = (1000..1500)
            .filter(|id| {
                window
                    .try_find(format!("project-session-vps-{id:016}"))
                    .is_some()
            })
            .count();
        assert!((5..30).contains(&drawn), "{drawn}");
        app.state.update(cx, |state, cx| {
            state.open_tab(Tab::Session(far), Place::Current, cx)
        });
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let row = window.find(far_row);
        assert!(row.visible());
        assert_eq!(row.selected(), Some(true));
        assert_eq!(window.find("gear").bounds(), gear);
    });
}

#[test]
fn clicking_away_from_an_untouched_name_keeps_a_rename_from_another_window() {
    let mut app = app();
    let key = vps("0000000000000006");
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(STYLES, cx);
        window.click("rename-session", cx);
    });
    app.hidden.update(|_, cx| {
        app.state.update(cx, |state, cx| {
            state.rename(key.clone(), "Renamed elsewhere".into(), cx)
        });
    });
    app.hidden.update(|window, cx| {
        window.click(PDF, cx);
        assert!(window.try_find("session-name").is_none());
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(STYLES).label(), Some("Renamed elsewhere"));
    });
}

#[test]
fn a_delete_that_could_not_be_sent_says_the_session_is_still_there() {
    let mut app = app();
    let key = example::key(Scene::Styles);
    app.line(&key, example::Line::Down);
    app.hidden.update(|_, cx| {
        let session = app
            .state
            .read(cx)
            .session(&key)
            .unwrap()
            .session
            .info
            .clone();
        app.state.update(cx, |state, cx| {
            state.delete_checked(key.clone(), session, None, cx)
        });
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let notice = window.find("list-notice");
        assert_eq!(notice.label(), Some("Not deleted."));
        assert_eq!(
            notice.description(),
            Some("Essorun is not running on this Mac.")
        );
        assert!(app.state.read(cx).session(&key).is_some());
    });
}
