//! Tabs, splitting and dragging.

use super::*;
use crate::testing::press_titlebar;

#[test]
fn only_empty_space_on_the_top_rows_claims_a_window_drag() {
    let mut window = Opened::layout(4);
    window.draw();
    let mut gaps = window.places("after-tabs");
    gaps.sort_by_key(|gap| (gap.top(), gap.left()));
    assert_eq!(gaps.len(), 4);
    for (index, gap) in gaps.into_iter().enumerate() {
        let at = gap.center();
        window.update(|window, cx| {
            assert_eq!(press_titlebar(window, at, cx), index < 2);
            window.pointer_up(at, MouseButton::Left, cx);
        });
    }
    let at = point(px(150.), px(12.));
    window.update(|window, cx| {
        assert!(press_titlebar(window, at, cx));
        window.pointer_up(at, MouseButton::Left, cx);
    });
    let before = window.tabs();
    window.update(|window, cx| {
        let new_tab = window.find_all("new-tab")[0].bounds().center();
        window.pointer_down(new_tab, MouseButton::Left, cx);
        window.pointer_up(new_tab, MouseButton::Left, cx);
    });
    assert_ne!(window.tabs(), before);
}

#[test]
fn the_top_strip_responds_across_the_icon_columns() {
    let mut window = Opened::layout(1);
    window.draw();
    window.update(|window, cx| {
        for y in [1., 17., 33.] {
            let at = point(px(242.), px(y));
            assert!(press_titlebar(window, at, cx));
            window.pointer_up(at, MouseButton::Left, cx);
        }
    });
    for (button, y, part_count) in [("new-tab", 1., 1), ("split", 33., 2)] {
        let gap = window.place("after-tabs");
        let bounds = window.place(button);
        if button == "new-tab" {
            assert_eq!(bounds.left() - gap.left(), px(9.5));
        } else {
            assert_eq!(gap.right() - bounds.right(), px(14.));
        }
        let at = point(bounds.center().x, px(y));
        let before = window.tabs();
        window.update(|window, cx| {
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
        window.draw();
        let after = window.tabs();
        assert_ne!(after, before, "{button}");
        assert_eq!(after.len(), part_count, "{button}");
    }
}

#[test]
fn a_click_in_the_list_shows_the_session() {
    let mut window = Opened::parts(1);
    window.click(("session", TRANSLATE));
    assert!(window.update(|window, _| window.find(("part", TRANSLATE)).visible()));
    assert_eq!(window.tabs(), [[LOGIN, TRANSLATE, STYLES]]);

    // This one has no tab yet.
    window.click(("need", 1_usize));
    assert_eq!(window.tabs(), [[LOGIN, TRANSLATE, STYLES, INVOICES]]);
    assert!(window.update(|window, _| window.find(("part", INVOICES)).visible()));
}

#[test]
fn a_session_opens_in_the_part_where_the_user_works() {
    let mut window = Opened::parts(2);
    window.click(("part", TRANSLATE));
    window.click(("session", PAGES));
    assert_eq!(window.tabs(), [vec![LOGIN, STYLES], vec![TRANSLATE, PAGES]]);
    // The other part still shows what it showed before.
    assert!(window.update(|window, _| window.find(("part", LOGIN)).visible()));
    window.click("new-session");
    assert_eq!(window.tabs()[1].len(), 3);
}

#[test]
fn a_part_goes_with_its_last_tab() {
    let mut window = Opened::parts(2);
    let close = window.places("close");
    assert_eq!(close.len(), 3);
    window.update(|window, cx| {
        window.within(("tab", TRANSLATE)).click("close", cx);
    });
    window.draw();
    assert_eq!(window.tabs(), [[LOGIN, STYLES]]);
    assert_place(window.place(("tab", LOGIN)), [264., 0., 155., 34.]);
    assert_message_box(window.place(("message-box", LOGIN)), 497., 846., 710.);
}

#[test]
fn a_session_from_the_list_splits_a_part() {
    for theme in [Theme::Dark, Theme::Light] {
        let example = Example {
            parts: 2,
            ..Example::default()
        };
        let mut window = Opened::new(example, theme);
        let from = window.place(("session", INVOICES)).center();
        let to = point(px(1180.), px(742.));
        window.drag(from, to);
        assert_place(window.place("outline"), [853., 450., 587., 450.]);
        assert_place(window.place("outline-label"), [1107., 662., 79., 26.]);
        assert_place(window.place("preview"), [1192., 758., 139., 30.]);
        let label = window.update(|window, _| {
            let label = window.find("outline-label");
            label.label().map(ToOwned::to_owned)
        });
        assert_eq!(label.as_deref(), Some("Split down"));
        window
            .hidden
            .picture(&format!("drag-{theme:?}").to_lowercase());

        window.drop(to);
        assert_eq!(
            window.tabs(),
            [vec![LOGIN, STYLES], vec![TRANSLATE], vec![INVOICES]]
        );
        assert_place(window.place(("tab", INVOICES)), [853., 450., 159., 34.]);
        assert!(window.update(|window, _| window.try_find("outline").is_none()));
    }
}

#[test]
fn escape_stops_the_dragging() {
    let mut window = Opened::parts(2);
    let from = window.place(("tab", STYLES)).center();
    let to = point(px(1400.), px(500.));
    window.drag(from, to);
    assert!(window.update(|window, _| window.try_find("outline").is_some()));
    window.update(|window, cx| window.press("escape", cx));
    window.draw();
    assert!(window.update(|window, _| window.try_find("outline").is_none()));
    window.drop(to);
    assert_eq!(window.tabs(), [vec![LOGIN, STYLES], vec![TRANSLATE]]);
}

#[test]
fn a_tab_can_move_to_an_edge_and_between_other_tabs() {
    let mut window = Opened::parts(1);
    let from = window.place(("tab", STYLES)).center();
    let right = point(px(1400.), px(500.));
    window.drag(from, right);
    assert_place(window.place("outline"), [852., 0., 588., 900.]);
    window.drop(right);
    assert_eq!(window.tabs(), [vec![LOGIN, TRANSLATE], vec![STYLES]]);

    let from = window.place(("tab", STYLES)).center();
    let between = window.place(("tab", TRANSLATE)).center();
    window.drag(from, between);
    window.drop(between);
    assert_eq!(window.tabs(), [[LOGIN, STYLES, TRANSLATE]]);

    // The same with a session that has no tab yet.
    let from = window.place(("session", PAGES)).center();
    let first = window.place(("tab", LOGIN)).center();
    window.drag(from, first);
    window.drop(first);
    assert_eq!(window.tabs(), [[PAGES, LOGIN, STYLES, TRANSLATE]]);
}

#[test]
fn the_line_between_two_parts_changes_their_size() {
    let mut window = Opened::parts(2);
    let line = point(px(852.5), px(400.));
    let to = point(px(1000.), px(400.));
    window.drag(line, to);
    window.drop(to);
    let left = window.place(("tab", TRANSLATE)).left();
    assert!((left - px(1001.)).abs() < px(6.), "{left:?}");
}

#[test]
fn the_terminal_opens_below_the_session() {
    let mut window = Opened::parts(1);
    // Not the shell of whoever runs the tests.
    let main = window.main.clone();
    window.update(|_, cx| {
        main.update(cx, |main, _| main.start.program = vec!["/bin/cat".into()]);
    });
    window.click(("terminal", LOGIN));
    let terminal = window.place("terminal-part");
    assert_place(terminal, [264., 484., 1176., 416.]);
    assert_message_box(window.place(("message-box", LOGIN)), 497., 396., 710.);
}

#[test]
fn a_tab_lands_in_front_of_the_tab_below_the_pointer() {
    let mut window = Opened::parts(1);
    let move_to = |window: &mut Opened, from: Point<Pixels>, tab: usize| {
        let to = window.place(("tab", tab)).center();
        window.drag(from, to);
        window.drop(to);
    };
    // To the right in its own row.
    let from = window.place(("tab", LOGIN)).center();
    move_to(&mut window, from, STYLES);
    assert_eq!(window.tabs(), [[TRANSLATE, LOGIN, STYLES]]);
    // To the left.
    let from = window.place(("tab", STYLES)).center();
    move_to(&mut window, from, TRANSLATE);
    assert_eq!(window.tabs(), [[STYLES, TRANSLATE, LOGIN]]);
    // From the list, although it has a tab already.
    let from = window.place(("session", STYLES)).center();
    move_to(&mut window, from, LOGIN);
    assert_eq!(window.tabs(), [[TRANSLATE, STYLES, LOGIN]]);
    // Onto itself.
    let from = window.place(("tab", STYLES)).center();
    let near = from + point(px(20.), px(0.));
    window.drag(from, near);
    window.drop(near);
    assert_eq!(window.tabs(), [[TRANSLATE, STYLES, LOGIN]]);
}

#[test]
fn the_last_tab_of_all_has_no_close_button() {
    let mut window = Opened::parts(1);
    for (session, left) in [(LOGIN, 2), (TRANSLATE, 0)] {
        window.update(|window, cx| window.within(("tab", session)).click("close", cx));
        window.draw();
        assert_eq!(window.places("close").len(), left);
    }
    assert_eq!(window.tabs(), [[STYLES]]);
    assert_eq!(window.selected(), Some(STYLES));
    // With a second tab, both have one again.
    window.click(("session", LOGIN));
    assert_eq!(window.places("close").len(), 2);
}

#[test]
fn a_session_opens_where_a_tab_was_dropped() {
    let mut window = Opened::parts(2);
    let from = window.place(("tab", STYLES)).center();
    let below = point(px(1150.), px(780.));
    window.drag(from, below);
    window.drop(below);
    assert_eq!(window.tabs(), [[LOGIN], [TRANSLATE], [STYLES]]);
    assert_eq!(window.selected(), Some(STYLES));
    window.click(("session", PAGES));
    assert_eq!(
        window.tabs(),
        [vec![LOGIN], vec![TRANSLATE], vec![STYLES, PAGES]]
    );
    // A drag that was stopped does not count.
    let from = window.place(("tab", LOGIN)).center();
    window.drag(from, below);
    window.update(|window, cx| window.press("escape", cx));
    window.drop(below);
    window.click(("part", TRANSLATE));
    window.click(("session", INVOICES));
    assert_eq!(window.tabs()[1], [TRANSLATE, INVOICES]);
}

#[test]
fn only_the_row_that_is_dragged_has_a_line() {
    let mut window = Opened::parts(2);
    let main = window.main.clone();
    let dragged = |window: &mut Opened| window.update(|_, cx| main.read(cx).list.read(cx).dragged);
    let to = point(px(1180.), px(742.));
    let from = window.place(("session", INVOICES)).center();
    window.drag(from, to);
    assert_eq!(dragged(&mut window), Some(INVOICES));
    window.update(|window, cx| window.press("escape", cx));
    window.drop(to);
    let from = window.place(("tab", STYLES)).center();
    window.drag(from, to);
    assert_eq!(dragged(&mut window), None);
}

#[test]
fn a_terminal_keeps_running_in_another_part() {
    let folder = tempfile::tempdir().expect("a folder for the test");
    let file = folder.path().join("lines");
    let mut window = Opened::parts(2);
    let main = window.main.clone();
    window.update(|_, cx| {
        let script = "echo started >>lines; \
                      while read -r line; do echo \"$line\" >>lines; done";
        let start = Start {
            program: vec!["/bin/sh".into(), "-c".into(), script.into()],
            folder: Some(folder.path().into()),
        };
        main.update(cx, |main, _| main.start = start);
    });
    let wait_for = |window: &mut Opened, lines: &str| {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let found = std::fs::read_to_string(&file).unwrap_or_default();
            if found == lines {
                break;
            }
            assert!(Instant::now() < end, "{found:?}");
            std::thread::sleep(Duration::from_millis(5));
            window.draw();
        }
    };
    let write = |window: &mut Opened, line: &str| {
        window.click("terminal-part");
        window.update(|window, cx| {
            window.input(line, cx);
            window.press("enter", cx);
        });
    };
    window.click(("terminal", LOGIN));
    wait_for(&mut window, "started\n");
    write(&mut window, "one");
    wait_for(&mut window, "started\none\n");

    let terminal = ("terminal-tab", 0_usize);
    let from = window.place(terminal).center();
    let to = window.place(("tab", TRANSLATE)).center();
    window.drag(from, to);
    window.drop(to);
    assert_eq!(window.places(terminal).len(), 1);
    assert!(window.place("terminal-part").left() > px(850.));
    write(&mut window, "two");
    // It was not started a second time.
    wait_for(&mut window, "started\none\ntwo\n");

    // A session opens next to it, because the user works there now.
    window.click(("session", PAGES));
    assert_eq!(window.tabs(), [vec![LOGIN, STYLES], vec![TRANSLATE, PAGES]]);
}
