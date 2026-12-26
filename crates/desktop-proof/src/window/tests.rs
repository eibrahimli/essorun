//! The window as in the drawings, and what happens when somebody uses it. The
//! numbers in the tests are the places in the drawings, which are 1440 × 900.

use super::story::{Entry, State};
use super::*;
use crate::{look::Theme, testing::Hidden, writing::Message};
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{Bounds, ElementId, MouseButton, Pixels, Point, ScrollDelta, point};
use std::time::{Duration, Instant};

mod conversations;
mod parts;
mod work;

/// The main window in a hidden window.
struct Opened {
    hidden: Hidden,
    main: Entity<MainWindow>,
}

impl Opened {
    fn new(example: Example, theme: Theme) -> Self {
        Self::open(example, theme, true)
    }

    fn layout(parts: usize) -> Self {
        Self::open(
            Example {
                parts,
                ..Example::default()
            },
            Theme::Dark,
            false,
        )
    }

    fn open(example: Example, theme: Theme, renderer: bool) -> Self {
        let mut main = None;
        let open = if renderer {
            Hidden::open
        } else {
            Hidden::layout
        };
        let hidden = open(
            theme,
            crate::app::WIDTH,
            crate::app::HEIGHT,
            |window: &mut Window, cx: &mut App| {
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
            let main = main.read(cx);
            let panel = main.panel_of(session, cx).expect("the session is open");
            let panel = main.dock.read(cx).panel(panel).expect("it has a tab");
            let part = session_part(panel).expect("it is a session");
            part.read(cx).conversation.clone()
        })
    }

    fn entries(&mut self, session: usize) -> Vec<Entry> {
        let conversation = self.conversation(session);
        self.update(|_, cx| conversation.read(cx).entries.clone())
    }

    /// The row that is chosen in the list on the left.
    fn selected(&mut self) -> Option<usize> {
        let main = self.main.clone();
        self.update(|_, cx| main.read(cx).list.read(cx).selected)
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
    assert_place(questions[0], [350., 200., 468., 102.]);
    assert_place(questions[1], [939., 600., 468., 102.]);
    // The first message of every part can be seen, right below its header.
    let first = window.places(("entry", 0_usize));
    let tops = [(280., 77.), (869., 77.), (869., 477.), (280., 527.)];
    assert_eq!(first.len(), tops.len());
    for (found, (left, top)) in first.into_iter().zip(tops) {
        assert_place(found, [left, top, 556., 35.]);
    }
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
