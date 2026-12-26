//! The window as in the drawings, and what happens when somebody uses it. The
//! numbers in the tests are the places in the drawings, which are 1440 × 900.

use super::story::{Entry, State};
use super::*;
use crate::{look::Theme, testing::Hidden, writing::Message};
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{Bounds, ElementId, MouseButton, Pixels, Point, ScrollDelta, point};
use std::time::Duration;

/// The main window in a hidden window.
struct Opened {
    hidden: Hidden,
    main: Entity<MainWindow>,
}

impl Opened {
    fn new(example: Example, theme: Theme) -> Self {
        let mut main = None;
        let hidden = Hidden::open(
            theme,
            crate::app::WIDTH,
            crate::app::HEIGHT,
            |window, cx| {
                let view = cx.new(|cx| MainWindow::new(example, window, cx));
                main = Some(view.clone());
                view.into()
            },
        );
        Self {
            hidden,
            main: main.expect("the window was built"),
        }
    }

    fn parts(parts: usize) -> Self {
        Self::new(
            Example {
                parts,
                ..Example::default()
            },
            Theme::Dark,
        )
    }

    fn long(parts: usize, writing: bool) -> Self {
        Self::with_entries(parts, 10_000, writing)
    }

    fn with_entries(parts: usize, entries: usize, writing: bool) -> Self {
        Self::new(
            Example {
                parts,
                entries: Some(entries),
                writing,
            },
            Theme::Dark,
        )
    }

    fn update<R>(&mut self, action: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.hidden.update(action)
    }

    fn place(&mut self, id: impl Into<ElementId>) -> Bounds<Pixels> {
        self.update(|window, _| window.find(id).bounds())
    }

    fn places(&mut self, id: impl Into<ElementId>) -> Vec<Bounds<Pixels>> {
        let found = self.update(|window, _| window.find_all(id));
        found.iter().map(|found| found.bounds()).collect()
    }

    fn click(&mut self, id: impl Into<ElementId>) {
        self.update(|window, cx| window.click(id, cx));
        self.draw();
    }

    fn draw(&mut self) {
        self.update(|window, cx| window.render_frame(cx));
    }

    /// Takes hold of something and moves it, without letting go.
    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        for step in [from, from + point(px(5.), px(5.)), to] {
            self.update(|window, cx| {
                if step == from {
                    window.pointer_move(from, None, cx);
                    window.pointer_down(from, MouseButton::Left, cx);
                } else {
                    window.pointer_move(step, Some(MouseButton::Left), cx);
                }
            });
        }
        self.draw();
    }

    fn drop(&mut self, at: Point<Pixels>) {
        self.update(|window, cx| window.pointer_up(at, MouseButton::Left, cx));
        self.draw();
    }

    fn conversation(&mut self, session: usize) -> Entity<Conversation> {
        let main = self.main.clone();
        self.update(|_, cx| {
            let panel = main
                .read(cx)
                .panel_of(session, cx)
                .expect("the session is open");
            let part = session_part(&panel).expect("it is a session");
            part.read(cx).conversation.clone()
        })
    }

    fn entries(&mut self, session: usize) -> Vec<Entry> {
        let conversation = self.conversation(session);
        self.update(|_, cx| conversation.read(cx).entries.clone())
    }

    /// The sessions with a tab, part by part.
    fn tabs(&mut self) -> Vec<Vec<usize>> {
        let main = self.main.clone();
        self.update(|_, cx| {
            let dock = main.read(cx).dock.read(cx);
            let mut parts = Vec::new();
            let tree = dock.layout(DockPlacement::Center).expect("the parts");
            tree.root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, .. } = node.kind() {
                    let sessions = panels.iter().filter_map(|panel| {
                        let part = session_part(dock.panel(*panel)?)?;
                        Some(part.read(cx).session.id)
                    });
                    parts.push(sessions.collect());
                }
            });
            parts
        })
    }
}

/// Compares a place with the drawing: left, top, width and height.
#[track_caller]
fn assert_place(found: Bounds<Pixels>, drawn: [f32; 4]) {
    let found = [
        f32::from(found.origin.x),
        f32::from(found.origin.y),
        f32::from(found.size.width),
        f32::from(found.size.height),
    ];
    for (found, drawn) in found.iter().zip(drawn) {
        assert!((found - drawn).abs() <= 1.01, "{found}, drawn {drawn}");
    }
}

/// The box grows with its text, but it always ends at the same place.
#[track_caller]
fn assert_message_box(found: Bounds<Pixels>, left: f32, bottom: f32, width: f32) {
    let found = [
        f32::from(found.left()),
        f32::from(found.bottom()),
        f32::from(found.size.width),
    ];
    for (found, drawn) in found.iter().zip([left, bottom, width]) {
        assert!((found - drawn).abs() <= 1.01, "{found}, drawn {drawn}");
    }
}

#[test]
fn the_main_window_has_the_places_of_its_drawing() {
    let mut window = Opened::parts(1);
    assert_place(window.place("list"), [0., 0., 264., 900.]);
    assert_place(window.place("new-session"), [8., 40., 248., 28.]);
    assert_place(window.place(("need", 0_usize)), [6., 106., 252., 28.]);
    assert_place(window.place(("session", LOGIN)), [6., 325., 252., 28.]);
    assert_place(window.place(("session", INVOICES)), [6., 465., 252., 28.]);
    assert_place(window.place(("project", 3_usize)), [6., 605., 252., 28.]);

    assert_place(window.place(("tab", LOGIN)), [264., 0., 155., 34.]);
    assert_place(window.place(("tab", TRANSLATE)), [419., 0., 216., 34.]);
    assert_place(window.place(("tab", STYLES)), [635.3, 0., 166., 34.]);
    assert_place(window.place(("terminal", LOGIN)), [1220.8, 40., 85.5, 24.]);
    let changed_files = window.place(("changed-files", LOGIN));
    assert_place(changed_files, [1309.4, 40., 121.3, 24.]);

    // The lines between the entries are at 112, 192, 228, 328 and 364.
    assert_place(window.place(("entry", 0_usize)), [497., 77., 710., 35.]);
    assert_place(window.place(("entry", 1_usize)), [497., 112., 710., 80.]);
    assert_place(window.place(("entry", 2_usize)), [497., 192., 710., 36.]);
    assert_place(window.place(("entry", 3_usize)), [497., 228., 710., 100.]);
    assert_place(window.place(("answer", 3_usize)), [567., 259., 640., 63.]);
    assert_place(
        window.place(("question", 5_usize)),
        [567., 452., 640., 102.],
    );
    assert_place(window.place(("deny", 5_usize)), [1033., 513., 76., 28.]);
    assert_place(window.place(("allow", 5_usize)), [1117., 513., 76., 28.]);

    assert_message_box(window.place(("message-box", LOGIN)), 497., 846., 710.);
    assert_place(window.place(("place", LOGIN)), [511., 854., 37.3, 24.]);
    // Its last icon has 2.8 points of empty room at the end.
    let permission = window.place(("permission", LOGIN));
    assert_place(permission, [566.5, 854., 123.5 + 2.8, 24.]);
}

#[test]
fn two_agents_have_the_places_of_their_drawing() {
    let mut window = Opened::parts(2);
    assert_place(window.place(("tab", STYLES)), [419., 0., 166., 34.]);
    assert_place(window.place(("tab", TRANSLATE)), [853., 0., 219., 34.]);
    assert_place(
        window.place(("question", 3_usize)),
        [350., 336., 468., 102.],
    );
    assert_message_box(window.place(("message-box", LOGIN)), 280., 846., 556.);
    assert_message_box(window.place(("message-box", TRANSLATE)), 869., 846., 556.);
    assert_place(window.place(("stop", 3_usize)), [1365., 253., 60., 28.]);
}

#[test]
fn four_parts_have_the_places_of_their_drawing() {
    let mut window = Opened::parts(4);
    assert_place(window.place(("tab", LOGIN)), [264., 0., 155., 34.]);
    assert_place(window.place(("tab", PAGES)), [264., 450., 180., 34.]);
    assert_place(window.place(("tab", TRANSLATE)), [853., 0., 219., 34.]);
    assert_place(window.place(("tab", INVOICES)), [853., 400., 159., 34.]);
    let files = window.place(("changed-files", PAGES));
    assert_place(files, [713.8, 490., 128.3, 24.]);
    for (session, left, bottom) in [
        (LOGIN, 280., 396.),
        (PAGES, 280., 846.),
        (TRANSLATE, 869., 346.),
        (INVOICES, 869., 846.),
    ] {
        let found = window.place(("message-box", session));
        assert_message_box(found, left, bottom, 556.);
    }
    let questions = window.places(("question", 1_usize));
    assert_place(questions[1], [939., 600., 468., 102.]);
}

#[test]
fn pictures_of_all_parts() {
    for parts in [1, 2, 4] {
        for theme in [Theme::Dark, Theme::Light] {
            let example = Example {
                parts,
                ..Example::default()
            };
            let mut window = Opened::new(example, theme);
            window.draw();
            window
                .hidden
                .picture(&format!("parts-{parts}-{theme:?}").to_lowercase());
        }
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
fn a_question_is_answered_once() {
    let mut window = Opened::parts(1);
    window.click(("allow", 5_usize));
    let entries = window.entries(LOGIN);
    let Entry::Agent(turn) = &entries[5] else {
        panic!("the agent asked");
    };
    let answer = "Allowed once: git push -u origin fix-login-clock";
    assert_eq!(turn.state, State::Answered(answer.into()));
    assert!(window.update(|window, _| window.try_find(("allow", 5_usize)).is_none()));
}

#[test]
fn a_working_agent_can_be_stopped() {
    let mut window = Opened::parts(2);
    window.click(("stop", 3_usize));
    let entries = window.entries(TRANSLATE);
    assert!(matches!(&entries[3], Entry::Agent(turn) if turn.state == State::Done));
    assert!(window.update(|window, _| window.try_find(("stop", 3_usize)).is_none()));
}

#[test]
fn a_click_opens_the_steps_and_closes_them_again() {
    let mut window = Opened::parts(1);
    let closed = window.place(("entry", 1_usize)).size.height;
    window.click(("steps", 1_usize));
    let open = window.place(("entry", 1_usize)).size.height;
    assert_eq!(open - closed, px(4. * 20.));
    window.click(("steps", 1_usize));
    assert_eq!(window.place(("entry", 1_usize)).size.height, closed);
}

#[test]
fn a_sent_message_becomes_an_entry() {
    let mut window = Opened::long(1, false);
    let main = window.main.clone();
    window.update(|window, cx| window.scroll("conversation", up(2_000.), cx));
    window.update(|_, cx| {
        let panel = main.read(cx).panel_of(LOGIN, cx).expect("it is open");
        let part = session_part(&panel).expect("it is a session");
        let message_box = part.read(cx).message_box.clone();
        message_box.update(cx, |_, cx| {
            cx.emit(Message {
                text: "Größe, café, 東京".into(),
                pictures: Vec::new(),
                files: Vec::new(),
            });
        });
    });
    window.draw();
    let entries = window.entries(LOGIN);
    assert_eq!(entries.len(), 10_001);
    assert_eq!(entries[10_000], Entry::You("Größe, café, 東京".into()));
    // It is shown, although the user had scrolled up.
    assert!(window.update(|window, _| window.find(("entry", 10_000_usize)).visible()));
}

fn up(points: f32) -> ScrollDelta {
    ScrollDelta::Pixels(point(px(0.), px(points)))
}

#[test]
fn only_what_can_be_seen_is_prepared() {
    let mut window = Opened::long(1, false);
    let conversation = window.conversation(LOGIN);
    for _ in 0..300 {
        window.update(|window, cx| window.scroll("conversation", up(500.), cx));
    }
    let prepared = window.update(|_, cx| conversation.read(cx).answers.len());
    // In these frames, more than a thousand entries went by.
    assert!((1..600).contains(&prepared), "{prepared} answers are kept");
    let first = window.update(|_, cx| conversation.read(cx).list.logical_scroll_top().item_ix);
    assert!(first < 9_000, "the first visible entry is {first}");
}

#[test]
fn the_view_follows_the_writing_agent_only_at_the_end() {
    let mut window = Opened::long(1, true);
    let conversation = window.conversation(LOGIN);
    let written = |entries: &[Entry]| match entries.last() {
        Some(Entry::Agent(turn)) => turn.answer.len(),
        _ => 0,
    };
    window.hidden.cx.advance_clock(Duration::from_secs(1));
    window.draw();
    let after_a_second = written(&window.entries(LOGIN));
    // About 30 pieces with 9 letters.
    assert!((200..400).contains(&after_a_second), "{after_a_second}");
    let last = window.entries(LOGIN).len() - 1;
    let at_end = |window: &mut Opened| {
        let view = window.place("conversation");
        let last = window.update(|window, _| {
            let last = window.try_find(("entry", last));
            last.map(|last| last.bounds())
        });
        last.is_some_and(|last| (last.bottom() - view.bottom()).abs() < px(1.))
    };
    assert!(at_end(&mut window));

    window.update(|window, cx| window.scroll("conversation", up(700.), cx));
    window.draw();
    let first = window.update(|_, cx| conversation.read(cx).list.logical_scroll_top());
    let seen = window.place(("entry", first.item_ix));
    for _ in 0..60 {
        window.hidden.cx.advance_clock(Duration::from_millis(500));
        window.draw();
    }
    assert!(window.entries(LOGIN).len() > last + 2, "new turns began");
    assert_eq!(window.place(("entry", first.item_ix)), seen);

    // The heights below are guessed until they were seen, so one long way
    // down is not always enough.
    for _ in 0..10 {
        window.update(|window, cx| window.scroll("conversation", up(-100_000.), cx));
    }
    window.draw();
    let end = window.update(|_, cx| conversation.read(cx).list.is_following_tail());
    assert!(end, "at the end, the view follows again");
}

#[test]
fn the_window_can_measure_itself() {
    let mut window = Opened::long(2, false);
    let main = window.main.clone();
    let mut report = None;
    for frames_left in (0..=20).rev() {
        report = window.update(|_, cx| speed::step(&main, frames_left, cx));
        assert_eq!(report.is_some(), frames_left == 0);
    }
    let report = report.expect("no frame is left");
    assert!(report.starts_with("20 frames"), "{report}");
    let conversation = window.conversation(TRANSLATE);
    let first = window.update(|_, cx| conversation.read(cx).list.logical_scroll_top().item_ix);
    assert!(first < 9_995, "it has scrolled to {first}");
}

/// Prints how long a frame takes. A screen with 120 frames in each second
/// leaves 8.3 ms for one. Everything that is drawn in such a step counts as
/// one frame, although a hidden window draws again after every single change
/// and a real one only once.
#[test]
#[ignore = "only for its numbers"]
fn measure_four_parts_with_four_writing_agents() {
    const STEP: Duration = Duration::from_nanos(1_000_000_000 / 120);
    let cases = [
        ("Only 100 entries, at the end", 100, 0., 600),
        ("10,000 entries, at the end", 10_000, 0., 600),
        ("40 points in each frame", 10_000, 40., 1_200),
        ("1000 points in each frame", 10_000, 1_000., 2_500),
    ];
    for (name, entries, distance, steps) in cases {
        let mut window = Opened::with_entries(4, entries, true);
        let (main, meter) = (window.main.clone(), Meter::default());
        window.update(|_, cx| main.update(cx, |main, _| main.meter = meter.clone()));
        window.draw();
        let (mut frames, mut single) = (Vec::new(), Vec::new());
        for _ in 0..steps {
            meter.start();
            window.hidden.cx.advance_clock(STEP);
            window.update(|_, cx| {
                if distance > 0. {
                    speed::scroll(&main, px(-distance), cx);
                }
            });
            let drawn = meter.stop();
            single.extend(drawn.iter().copied());
            if let Some(first) = drawn.first() {
                frames.push(speed::Frame {
                    begin: first.begin,
                    layout: drawn.iter().map(|frame| frame.layout).sum(),
                    paint: drawn.iter().map(|frame| frame.paint).sum(),
                });
            }
        }
        let conversation = window.conversation(LOGIN);
        let first = window.update(|_, cx| conversation.read(cx).list.logical_scroll_top().item_ix);
        println!("\n{name}, now at entry {first}: {}", speed::report(&frames));
        println!("Each time it was drawn: {}", speed::report(&single));
        assert!(!frames.is_empty());
    }
}

#[test]
fn pictures_of_a_long_conversation() {
    for theme in [Theme::Dark, Theme::Light] {
        let example = Example {
            parts: 2,
            entries: Some(10_000),
            writing: true,
        };
        let mut window = Opened::new(example, theme);
        let main = window.main.clone();
        window.hidden.cx.advance_clock(Duration::from_secs(4));
        window.draw();
        let last = window.entries(LOGIN).len() - 3;
        let conversation = window.conversation(LOGIN);
        window.update(|_, cx| {
            conversation.update(cx, |conversation, cx| conversation.toggle_steps(last, cx));
            speed::scroll(&main, px(-300.), cx);
        });
        window.draw();
        window
            .hidden
            .picture(&format!("long-{theme:?}").to_lowercase());
    }
}
