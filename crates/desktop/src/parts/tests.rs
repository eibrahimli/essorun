//! Exercises splitting and tab movement through the hidden Mac window.

use crate::{app, testing::DesktopTest};
use essorun_blocks::look::{self, Theme};
use essorun_core::{
    api::{Reply, Request},
    id::Id,
};
use essorun_desktop::{
    clock::Clock,
    daemon::{Daemon as _, Key, MachineId},
    example::{self, Scene},
    memory::{Draft, DraftKey, Memory, SavedSession},
    state::AppState,
    tabs::{Axis, Place, Rect, Tab},
};
use gpui_kit::{
    App, AppContext as _, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, Role, ScrollDelta, TestAppContext,
    VisualTestContext, Window,
    base::Root,
    point, px, size,
    test::{ClickOptions, TestQueryExt as _, TestWindowExt as _},
};
use std::time::Duration;

fn session(scene: Scene) -> Tab {
    Tab::Session(example::key(scene))
}

fn pairs() -> Memory {
    let mut memory = app::drawn_memory();
    let translate = session(Scene::Translate);
    memory
        .tabs
        .move_tab(translate, Place::Split(1, Axis::Right));
    memory.tabs.select(1, 0);
    memory
}

#[test]
fn both_conversations_stay_in_the_accessibility_tree() {
    let mut cx = TestAppContext::single();
    cx.update(|cx| look::init(Theme::Dark, cx));
    let clock = Clock::manual(example::now(), jiff::tz::TimeZone::UTC);
    let example =
        example::Example::at_start(clock.clone(), Default::default(), example::Start::Drawn);
    let state = cx.new(|cx| AppState::new(clock, pairs(), None, example.connections(), cx));
    let window = cx.open_window(size(px(app::WIDTH), px(app::HEIGHT)), |window, cx| {
        let view = app::content(state.clone(), window, cx);
        let surface = cx.new(|cx| look::Surface::new(view, window, cx));
        Root::new(surface, window, cx)
    });
    let mut cx = VisualTestContext::from_window(window.into(), &cx);
    state.update(&mut cx, |state, cx| {
        state.advance(example::VISIT, cx);
        example.advance();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(!window.is_a11y_active());
        window.draw(cx).clear(cx);
    });
    cx.simulate_accessibility_activation();

    let check_tree = |cx: &mut VisualTestContext, draft: &str| {
        cx.update(|window, cx| {
            // A forced refresh would redraw even the cached conversation.
            window.draw(cx).clear(cx);
            let json = window
                .debug_a11y_tree_json()
                .expect("an accessibility tree");
            let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
            let nodes = tree["nodes"].as_object().unwrap();
            let labels = || {
                nodes
                    .values()
                    .filter_map(|node| node["aria"]["label"].as_str())
            };
            for label in ["fix-login-clock", "translate-checkout", "Allow", "Stop"] {
                assert!(labels().any(|name| name == label), "missing {label}");
            }
            assert_eq!(labels().filter(|label| *label == "Message").count(), 2);
            assert!(labels().any(|label| label.starts_with("Working for ")));
            if !draft.is_empty() {
                assert!(nodes.values().any(|node| node["aria"]["value"] == draft));
            }
        });
    };
    check_tree(&mut cx, "");

    let draft = DraftKey::Session(example::key(Scene::Translate));
    for words in ["One", "One more", "One more change."] {
        state.update(&mut cx, |state, cx| {
            state.set_draft(draft.clone(), words.into(), cx)
        });
        cx.run_until_parked();
        check_tree(&mut cx, words);
    }
}

#[test]
fn show_list_is_centred_between_the_lights_and_the_first_tab() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., app::drawn_memory(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let hide = window.find_by_label("Hide list").bounds();
        window.click("hide-list", cx);

        let show = window.find_by_label("Show list");
        let first = window.find(session(Scene::Login).element_name()).bounds();
        let button = show.bounds();
        assert_eq!(show.role(), Some(Role::Button));
        assert_eq!(button.size, hide.size);
        assert_eq!(button.center().y, px(17.));
        assert_eq!(button.center().y, first.center().y);
        assert_eq!(button.left() - px(app::TRAFFIC_LIGHTS.end), px(14.));
        assert_eq!(first.left() - button.right(), px(10.));

        window.click("show-list", cx);
        assert!(window.try_find("show-list").is_none());
        assert_eq!(window.find_by_label("Tabs").bounds().left(), px(264.));
    });
}

pub(crate) fn four_parts_memory() -> Memory {
    let mut memory = pairs();
    memory
        .tabs
        .open(session(Scene::Faster), Place::Split(1, Axis::Down));
    memory
        .tabs
        .open(session(Scene::Pdf), Place::Split(2, Axis::Down));
    let area = Rect {
        x: 264.,
        y: 0.,
        width: 1176.,
        height: 900.,
    };
    for line in &memory.tabs.tree.layout(area).dividers {
        if line.axis == Axis::Down {
            memory
                .tabs
                .resize(line, if line.bounds.x < 853. { 449. } else { 399. });
        }
    }
    memory.tabs.close(1, 1);
    memory.tabs.select(1, 0);
    memory
}

fn pointer(window: &mut Window, event: PlatformInput, cx: &mut App) {
    window.dispatch_event(event, cx);
    window.render_frame(cx);
}

fn move_to(window: &mut Window, position: Point<Pixels>, down: bool, cx: &mut App) {
    pointer(
        window,
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: down.then_some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }),
        cx,
    );
}

fn down(window: &mut Window, position: Point<Pixels>, button: MouseButton, cx: &mut App) {
    move_to(window, position, false, cx);
    pointer(
        window,
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            button,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
}

fn up(window: &mut Window, position: Point<Pixels>, button: MouseButton, cx: &mut App) {
    pointer(
        window,
        PlatformInput::MouseUp(MouseUpEvent {
            position,
            button,
            modifiers: Modifiers::default(),
            click_count: 1,
        }),
        cx,
    );
}

fn pdf_drag(window: &mut Window, cx: &mut App) -> Point<Pixels> {
    window.render_frame(cx);
    let key = example::key(Scene::Pdf);
    let start = window
        .find(format!("project-session-{}-{}", key.machine.0, key.id))
        .bounds()
        .center();
    let end = point(px(1180.), px(742.));
    down(window, start, MouseButton::Left, cx);
    move_to(window, start + point(px(7.), px(1.)), true, cx);
    move_to(window, end, true, cx);
    end
}

pub(crate) fn picture_drag(app: &mut DesktopTest) {
    app.hidden.update(|window, cx| {
        pdf_drag(window, cx);
    });
}

pub(crate) fn picture_menu(app: &mut DesktopTest) {
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let at = point(px(479.), px(24.));
        down(window, at, MouseButton::Right, cx);
        up(window, at, MouseButton::Right, cx);
        move_to(window, point(px(510.), px(44.)), false, cx);
    });
}

#[test]
fn previews_the_drawn_split_and_esc_and_outside_release_leave_the_tree_alone() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., pairs(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let before = app.state.read(cx).tabs().clone();
        let left = window.find(("part", 1_u64)).bounds();
        let right = window.find(("part", 2_u64)).bounds();
        assert_eq!(left.size.width, px(588.));
        assert_eq!(right.left(), px(853.));
        let end = pdf_drag(window, cx);
        let outline = window.find("drop-outline");
        assert_eq!(outline.label(), Some("Split down"));
        assert_eq!(outline.bounds().left(), right.left());
        assert!((outline.bounds().top() - px(450.)).abs() <= px(1.));
        assert_eq!(outline.bounds().bottom(), px(900.));
        window.press("escape", cx);
        assert!(window.try_find("drop-outline").is_none());
        up(window, end, MouseButton::Left, cx);
        assert_eq!(app.state.read(cx).tabs(), &before);
        pdf_drag(window, cx);
        let outside = point(px(1500.), px(910.));
        pointer(
            window,
            PlatformInput::MouseExited(MouseExitEvent {
                position: outside,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
            cx,
        );
        up(window, outside, MouseButton::Left, cx);
        assert_eq!(app.state.read(cx).tabs(), &before);
        let end = pdf_drag(window, cx);
        up(window, end, MouseButton::Left, cx);
        let tabs = app.state.read(cx).tabs();
        assert_eq!(tabs.tree.parts().count(), 3);
        assert_eq!(tabs.active_part().active(), &session(Scene::Pdf));
    });
}

#[test]
fn drags_an_open_tab_between_tabs_and_moves_it_to_the_other_part() {
    let mut app = DesktopTest::open(Theme::Light, 1440., 900., pairs(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let login = session(Scene::Login).element_name();
        let styles = session(Scene::Styles).element_name();
        let start = window
            .within(("part", 1_u64))
            .find_by_label("Clean up old styles")
            .bounds()
            .center();
        let end = window
            .within(("part", 1_u64))
            .find_by_label("Fix the login bug")
            .bounds()
            .origin
            + point(px(10.), px(16.));
        down(window, start, MouseButton::Left, cx);
        move_to(window, start + point(px(7.), px(1.)), true, cx);
        move_to(window, end, true, cx);
        let mark = window.find("tab-insertion").bounds();
        assert!((mark.left() - end.x).abs() <= px(12.));
        up(window, end, MouseButton::Left, cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().tabs,
            [session(Scene::Styles), session(Scene::Login)]
        );

        let from = window
            .within(("part", 1_u64))
            .find_by_label("Clean up old styles")
            .bounds()
            .center();
        window.drag(from, point(px(1110.), px(350.)), cx);
        let tabs = app.state.read(cx).tabs();
        assert_eq!(tabs.part(1).unwrap().active().element_name(), login);
        assert_eq!(tabs.active_part().active().element_name(), styles);
        assert_eq!(
            tabs.tree
                .parts()
                .filter(|part| part.tabs.contains(&session(Scene::Styles)))
                .count(),
            1
        );
    });
}

#[test]
fn tab_menu_works_by_mouse_and_keyboard_and_disables_splitting_a_single_tab() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., app::drawn_memory(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let translate = session(Scene::Translate);
        window.right_click(translate.element_name(), cx);
        assert_eq!(window.find_by_label("Tab menu").role(), Some(Role::Menu));
        window.within("tab-menu").click("split-down", cx);
        let tabs = app.state.read(cx).tabs();
        assert_eq!(tabs.tree.parts().count(), 2);
        assert_eq!(tabs.active_part().active(), &translate);
        window.click(translate.element_name(), cx);
        window.press("shift-f10", cx);
        assert_eq!(
            window
                .within("tab-menu")
                .find_by_label("Split right")
                .disabled(),
            Some(true)
        );
        assert_eq!(
            window
                .within("tab-menu")
                .find_by_label("Split down")
                .disabled(),
            Some(true)
        );
        window.press("enter", cx);
        assert_eq!(app.state.read(cx).tabs().tree.parts().count(), 1);
    });
}

#[test]
fn resizes_with_the_mouse_and_keys_and_double_click_equalises() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., pairs(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let id = ("part-divider", 0_usize);
        let grip = window.find(id);
        assert_eq!(grip.role(), Some(Role::Splitter));
        assert!(grip.bounds().size.width > px(1.));
        let at = grip.bounds().center();
        window.drag(at, point(px(1370.), at.y), cx);
        let right = window.find(("part", 2_u64)).bounds();
        assert_eq!(right.size.width, px(280.));
        window.input("Still here", cx);
        for _ in 0..60 {
            if window.find(id).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        window.press("left", cx);
        assert_eq!(window.find(("part", 2_u64)).bounds().size.width, px(281.));
        window.double_click(id, cx);
        assert_eq!(window.find(("part", 2_u64)).bounds().left(), px(853.));
    });
    app.hidden.update(|_, cx| {
        let draft = DraftKey::Session(example::key(Scene::Login));
        assert_eq!(app.state.read(cx).draft(&draft), "Still here");
    });
}

#[test]
fn closing_the_last_tab_of_a_part_keeps_its_unsent_text() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., pairs(), false);
    let id = app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.within(("part", 2_u64)).click("add-tab", cx);
        let Tab::NewSession(id) = app.state.read(cx).tabs().active_part().active().clone() else {
            panic!("new-session tab");
        };
        id
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.input("Keep this draft.", cx);
    });
    app.hidden.update(|window, cx| {
        let key = DraftKey::NewSession(id.clone());
        assert_eq!(app.state.read(cx).draft(&key), "Keep this draft.");
        let translate = session(Scene::Translate);
        window.within(("part", 2_u64)).click_with_options(
            translate.element_name(),
            ClickOptions::new().with_button(MouseButton::Middle),
            cx,
        );
        assert_eq!(app.state.read(cx).tabs().part(2).unwrap().tabs.len(), 1);
        window.press("cmd-w", cx);
        let state = app.state.read(cx);
        assert_eq!(state.tabs().tree.parts().count(), 1);
        assert_eq!(state.draft(&key), "Keep this draft.");
        assert!(state.session(&example::key(Scene::Translate)).is_some());
        window.within(("part", 1_u64)).click("add-tab", cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &Tab::NewSession(id.clone())
        );
        for _ in 0..3 {
            window.press("cmd-1", cx);
            window.press("cmd-w", cx);
        }
        assert_eq!(
            app.state.read(cx).tabs().active_part().tabs,
            [Tab::NewSession(id)]
        );
        assert_eq!(app.state.read(cx).draft(&key), "Keep this draft.");
    });
}

fn delete_elsewhere(app: &DesktopTest, scene: Scene) {
    let key = example::key(scene);
    let deletion = app
        .example
        .machine(&key.machine)
        .unwrap()
        .request(Request::Delete {
            session: key.id,
            anyway: true,
        });
    assert_eq!(futures::executor::block_on(deletion), Ok(Reply::Done));
}

#[test]
fn typing_does_not_go_on_in_another_session_when_the_current_one_is_deleted() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., pairs(), false);
    let [login, translate] =
        [Scene::Login, Scene::Translate].map(|scene| DraftKey::Session(example::key(scene)));
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window
            .within(("part", 1_u64))
            .click(session(Scene::Styles).element_name(), cx);
        window.press("cmd-w", cx);
        window.within(("part", 1_u64)).click("message-box", cx);
        window.input("Half a sen", cx);
    });
    app.hidden
        .update(|_, cx| assert_eq!(app.state.read(cx).draft(&login), "Half a sen"));
    delete_elsewhere(&app, Scene::Login);
    app.hidden.update(|window, cx| window.render_frame(cx));
    app.hidden.update(|window, cx| {
        assert_eq!(app.state.read(cx).tabs().tree.parts().count(), 1);
        window.press("t", cx);
        window.press("enter", cx);
    });
    app.hidden.update(|window, cx| {
        let state = app.state.read(cx);
        assert_eq!(state.draft(&translate), "");
        assert_eq!(state.delivery(&translate), None);
        window.press("cmd-n", cx);
        let state = app.state.read(cx);
        let Tab::NewSession(id) = state.tabs().active_part().active() else {
            panic!("the text waits in a new session");
        };
        assert_eq!(state.draft(&DraftKey::NewSession(id.clone())), "Half a sen");
        assert_eq!(state.memory().new_projects[id], "shop");
    });
}

#[test]
fn opens_without_a_deleted_session_but_with_its_texts_and_their_project() {
    let gone = Key {
        machine: example::key(Scene::Login).machine,
        id: "0000000000009999".to_owned().try_into().unwrap(),
    };
    let mut memory = pairs();
    memory.tabs.open(Tab::Session(gone.clone()), Place::Current);
    memory.sessions.push(SavedSession {
        key: gone.clone(),
        title: "Round the totals".into(),
        project: "billing".into(),
    });
    for (key, text) in [
        (DraftKey::Session(gone.clone()), "My message"),
        (DraftKey::Denial(gone.clone(), 3), "My reason"),
    ] {
        memory.put_draft(Draft {
            key,
            text: text.into(),
            attempt: None,
            not_sent: false,
            files: Vec::new(),
            queue: false,
        });
    }
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let tabs = app.state.read(cx).tabs();
        assert_eq!(tabs.tree.parts().count(), 2);
        assert_eq!(tabs.location(&Tab::Session(gone)), None);
        for text in ["My reason", "My message"] {
            window.press("cmd-n", cx);
            let state = app.state.read(cx);
            let Tab::NewSession(id) = state.tabs().active_part().active() else {
                panic!("the text waits in a new session");
            };
            assert_eq!(state.draft(&DraftKey::NewSession(id.clone())), text);
            assert_eq!(state.memory().new_projects[id], "billing");
        }
    });
}

#[test]
fn a_machine_that_was_away_comes_back_with_its_conversations() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., pairs(), false);
    let login = example::key(Scene::Login);
    let vps = app.example.machine(&login.machine).unwrap().clone();
    app.hidden.update(|window, cx| window.render_frame(cx));
    let before = app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        state.conversation(&login).unwrap().history.newest()
    });
    vps.disconnect();
    delete_elsewhere(&app, Scene::Translate);
    let stop = vps.request(Request::Cancel {
        session: login.id.clone(),
    });
    assert_eq!(futures::executor::block_on(stop), Ok(Reply::Done));
    app.hidden.update(|_, _| {});
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert!(!state.machine(&login.machine).unwrap().connected);
        assert!(state.conversation(&login).unwrap().failure.is_some());
    });
    app.hidden.cx.advance_clock(Duration::from_secs(1));
    app.hidden.update(|_, cx| {
        let state = app.state.read(cx);
        assert!(state.machine(&login.machine).unwrap().connected);
        let conversation = state.conversation(&login).unwrap();
        assert_eq!(conversation.failure, None);
        assert!(conversation.history.newest() > before);
        assert_eq!(state.tabs().location(&session(Scene::Translate)), None);
        assert!(
            state
                .conversation(&example::key(Scene::Translate))
                .is_none()
        );
    });
}

#[test]
fn a_closed_tab_is_not_followed_and_a_failed_text_leads_back_to_it() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., app::drawn_memory(), false);
    let login = example::key(Scene::Login);
    let row = format!("unsent-{}", session(Scene::Login).element_name());
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(app.state.read(cx).conversation(&login).is_some());
        app.state.update(cx, |state, cx| {
            state.say(login.clone(), "One more thing.".into(), cx)
        });
        window.press("cmd-w", cx);
        assert!(app.state.read(cx).conversation(&login).is_none());
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let unsent = window.find(row.clone());
        assert!(unsent.label().unwrap().starts_with("Fix the login bug"));
        window.click(row.clone(), cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &session(Scene::Login)
        );
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(row).is_none());
        let state = app.state.read(cx);
        assert!(!state.conversation(&login).unwrap().history.turns.is_empty());
        assert_eq!(state.draft(&DraftKey::Session(login)), "One more thing.");
    });
}

#[test]
fn a_tab_whose_machine_is_silent_keeps_its_name_and_can_be_moved() {
    let silent = Key {
        machine: MachineId("away".into()),
        id: Id::random(),
    };
    let tab = Tab::Session(silent.clone());
    let mut memory = pairs();
    memory.tabs.open(tab.clone(), Place::At(1, 0));
    memory.sessions.push(SavedSession {
        key: silent,
        title: "Round the totals".into(),
        project: "billing".into(),
    });
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., memory, false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let from = window
            .within(("part", 1_u64))
            .find_by_label("Round the totals")
            .bounds()
            .center();
        window.drag(from, point(px(1110.), px(350.)), cx);
        assert_eq!(app.state.read(cx).tabs().location(&tab), Some((2, 1)));
    });
}

#[test]
fn a_drop_inside_its_own_part_changes_nothing_and_single_columns_can_change_places() {
    let mut app = DesktopTest::open(Theme::Dark, 1200., 900., pairs(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let before = app.state.read(cx).tabs().clone();
        let login = session(Scene::Login).element_name();
        let start = window.within(("part", 1_u64)).find(login).bounds().center();
        let middle = window.find(("part", 1_u64)).bounds().center();
        down(window, start, MouseButton::Left, cx);
        move_to(window, start + point(px(7.), px(1.)), true, cx);
        move_to(window, middle, true, cx);
        assert!(cx.has_active_drag());
        assert!(window.try_find("drop-outline").is_none());
        up(window, middle, MouseButton::Left, cx);
        assert_eq!(app.state.read(cx).tabs(), &before);

        window
            .within(("part", 1_u64))
            .click(session(Scene::Styles).element_name(), cx);
        window.press("cmd-w", cx);
        let translate = session(Scene::Translate);
        let start = window
            .within(("part", 2_u64))
            .find(translate.element_name())
            .bounds()
            .center();
        window.drag(start, point(px(280.), px(450.)), cx);
        let order: Vec<_> = app
            .state
            .read(cx)
            .tabs()
            .tree
            .parts()
            .map(|part| part.active().clone())
            .collect();
        assert_eq!(order, [translate, session(Scene::Login)]);
    });
}

#[test]
fn the_split_button_of_a_single_tab_opens_a_new_session_at_the_right() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., pairs(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let split = window.within(("part", 2_u64)).find("split");
        assert_ne!(split.disabled(), Some(true));
        window.within(("part", 2_u64)).click("split", cx);
        let tabs = app.state.read(cx).tabs();
        let parts: Vec<_> = tabs.tree.parts().collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1].active(), &session(Scene::Translate));
        assert!(matches!(parts[2].active(), Tab::NewSession(_)));
        assert_eq!(tabs.active, parts[2].id);
    });
}

#[test]
fn a_conversation_keeps_its_scroll_place_in_another_part() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 500., pairs(), false);
    let place = |window: &mut Window| {
        let turns = window.find_all(("row", 4_usize));
        turns.iter().map(|turn| turn.bounds().top()).min()
    };
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let bottom = place(window);
        window.within(("part", 1_u64)).scroll(
            "transcript",
            ScrollDelta::Pixels(point(px(0.), px(60.))),
            cx,
        );
        window.render_frame(cx);
        assert_ne!(place(window), bottom);
    });
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let before = place(window);
        assert!(before.is_some());
        app.state.update(cx, |state, cx| {
            state.update_tabs(
                |tabs| {
                    tabs.select(2, 0);
                    tabs.move_tab(session(Scene::Login), Place::At(2, 1));
                },
                cx,
            )
        });
        window.render_frame(cx);
        assert_eq!(place(window), before);
    });
}

#[test]
fn the_four_parts_have_the_drawn_corners_and_shrink_without_overlapping() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., four_parts_memory(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        for (id, x, y) in [
            (1_u64, 264., 0.),
            (2, 853., 0.),
            (3, 264., 450.),
            (4, 853., 400.),
        ] {
            assert_eq!(
                window.find(("part", id)).bounds().origin,
                point(px(x), px(y))
            );
        }
    });
    drop(app);
    let mut small = DesktopTest::open(Theme::Dark, 825., 500., four_parts_memory(), false);
    small.hidden.update(|window, cx| {
        window.render_frame(cx);
        let one = window.find(("part", 1_u64)).bounds();
        let two = window.find(("part", 2_u64)).bounds();
        let three = window.find(("part", 3_u64)).bounds();
        let four = window.find(("part", 4_u64)).bounds();
        assert_eq!(one.right() + px(1.), two.left());
        assert_eq!(one.bottom() + px(1.), three.top());
        assert_eq!(two.bottom() + px(1.), four.top());
        assert_eq!(four.right(), px(825.));
        assert_eq!(four.bottom(), px(500.));
    });
}

#[test]
fn a_drop_has_no_split_outline_when_the_target_is_too_small() {
    let mut app = DesktopTest::open(Theme::Light, 824., 319., app::drawn_memory(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        let before = app.state.read(cx).tabs().clone();
        let start = window
            .find(session(Scene::Login).element_name())
            .bounds()
            .center();
        let end = point(px(810.), px(170.));
        down(window, start, MouseButton::Left, cx);
        move_to(window, start + point(px(7.), px(1.)), true, cx);
        move_to(window, end, true, cx);
        assert!(cx.has_active_drag());
        assert!(window.try_find("drop-outline").is_none());
        up(window, end, MouseButton::Left, cx);
        assert_eq!(app.state.read(cx).tabs(), &before);
    });
}

#[test]
fn using_the_right_part_routes_tab_shortcuts_there() {
    let mut app = DesktopTest::open(Theme::Dark, 1440., 900., pairs(), false);
    app.hidden.update(|window, cx| {
        window.render_frame(cx);
        window.within(("part", 2_u64)).click("add-tab", cx);
        let draft = app.state.read(cx).tabs().active_part().active().clone();
        let at = point(px(1100.), px(350.));
        down(window, at, MouseButton::Left, cx);
        up(window, at, MouseButton::Left, cx);
        window.press("cmd-1", cx);
        assert_eq!(
            app.state.read(cx).tabs().active_part().active(),
            &session(Scene::Translate)
        );
        window.press("ctrl-tab", cx);
        assert_eq!(app.state.read(cx).tabs().active_part().active(), &draft);
        window.press("cmd-shift-\\", cx);
        let tabs = app.state.read(cx).tabs();
        assert_eq!(tabs.tree.parts().count(), 3);
        assert_eq!(tabs.active_part().active(), &draft);
        assert_eq!(tabs.part(1).unwrap().active(), &session(Scene::Login));
        window.press("cmd-w", cx);
        assert_eq!(app.state.read(cx).tabs().tree.parts().count(), 2);
    });
}
