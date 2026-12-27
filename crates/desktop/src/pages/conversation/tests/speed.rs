//! How long one picture takes while four agents write in four parts.
//!
//! `cargo test --release -p essorun-desktop --all-features measure_ -- --ignored --nocapture --test-threads=1`

use super::*;
use essorun_blocks::testing::Hidden;
use essorun_desktop::{
    clock::Clock,
    example::Example,
    state::AppState,
    tabs::{Axis, Place},
};
use gpui_kit::{
    AnyView, AppContext as _, Context, IntoElement, PlatformInput, Render, ScrollDelta, ScrollEvent,
};
use std::{cell::Cell, rc::Rc, time::Instant};

const SCENES: [Scene; 4] = [Scene::Login, Scene::Translate, Scene::Styles, Scene::Faster];
/// A screen with 120 pictures in each second leaves this for one.
const STEP: Duration = Duration::from_nanos(1_000_000_000 / 120);

/// Knows how often the window was drawn.
struct Counted(AnyView, Rc<Cell<usize>>);

impl Render for Counted {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.1.set(self.1.get() + 1);
        self.0.clone()
    }
}

struct Work {
    app: DesktopTest,
    draws: Rc<Cell<usize>>,
    /// Each time that the window was drawn, with the news or the scrolling that
    /// led to it, and without the graphics card.
    pictures: Vec<Duration>,
}

impl Work {
    /// Four parts with 10,000 entries in each one, and `more` after them.
    fn open(more: &[Item]) -> Self {
        let options = example::Options {
            entries: Some(10_000),
            writing: true,
        };
        let clock = Clock::manual(example::now(), jiff::tz::TimeZone::UTC);
        let example = Example::new(clock.clone(), options);
        for key in SCENES.map(example::key) {
            for item in more {
                let machine = example.machine(&key.machine).unwrap();
                machine.add_entry(&key.id, item.clone());
            }
        }
        let mut memory = app::drawn_memory();
        memory.tabs = Tabs::single(vec![Tab::Look], 0);
        let connections = example.connections();
        let draws = Rc::new(Cell::new(0));
        let mut state = None;
        let build = |window: &mut Window, cx: &mut App| {
            let entity = cx.new(|cx| AppState::new(clock, memory, None, connections, cx));
            state = Some(entity.clone());
            let view = app::content(entity, window, cx);
            cx.new(|_| Counted(view, draws.clone())).into()
        };
        let hidden = Hidden::layout(Theme::Dark, app::WIDTH, app::HEIGHT, build);
        let state = state.unwrap();
        let mut app = DesktopTest {
            hidden,
            state: state.clone(),
            example,
        };
        // A hidden window draws after every entry, so the parts open afterwards.
        app.hidden.update(|_, cx| {
            state.update(cx, |state, cx| {
                for key in SCENES.map(example::key) {
                    state.read_history(key, cx);
                }
            })
        });
        app.hidden.update(|_, cx| {
            state.update(cx, |state, cx| {
                let [first, second, third, fourth] =
                    SCENES.map(|scene| Tab::Session(example::key(scene)));
                state.open_tab(first, Place::Current, cx);
                state.open_tab(second, Place::Split(1, Axis::Right), cx);
                state.open_tab(third, Place::Split(1, Axis::Down), cx);
                state.open_tab(fourth, Place::Split(2, Axis::Down), cx);
            })
        });
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find_all("transcript").len(), SCENES.len());
        });
        Self {
            app,
            draws,
            pictures: Vec::new(),
        }
    }

    fn note(&mut self, begin: Instant, draws: usize) {
        let time = begin.elapsed();
        match self.draws.get() - draws {
            0 => {}
            drawn => self.pictures.push(time / u32::try_from(drawn).unwrap()),
        }
    }

    /// Lets everything happen that is due. Parsing on its own is not a picture.
    fn settle(&mut self) {
        loop {
            let (begin, draws) = (Instant::now(), self.draws.get());
            if !self.app.hidden.cx.background_executor().tick() {
                break;
            }
            self.note(begin, draws);
        }
    }

    /// The agents write 30 times in each second, and each part moves by
    /// `distance` of its height, or by `points`.
    fn run(mut self, name: &str, steps: usize, distance: f32, points: f32) {
        for _ in 0..steps {
            let state = self.app.state.clone();
            let cx = &mut self.app.hidden.cx;
            cx.update(|cx| state.read(cx).clock().advance(STEP));
            self.app.example.advance();
            self.settle();
            if distance + points > 0. {
                let (begin, draws) = (Instant::now(), self.draws.get());
                let window = self.app.hidden.window;
                let cx = &mut self.app.hidden.cx;
                cx.update_window(window, |_, window, cx| {
                    for area in window.find_all("transcript") {
                        let bounds = area.bounds();
                        let far = bounds.size.height * distance + px(points);
                        let event = ScrollEvent {
                            position: bounds.center(),
                            delta: ScrollDelta::Pixels(point(px(0.), far)),
                            ..Default::default()
                        };
                        window.dispatch_event(PlatformInput::Scroll(event), cx);
                    }
                })
                .unwrap();
                self.note(begin, draws);
                self.settle();
            }
        }
        self.pictures.sort_unstable();
        let count = self.pictures.len();
        let at = |part: usize| self.pictures[(count - 1) * part / 100].as_secs_f64() * 1_000.;
        let late = self.pictures.iter().filter(|time| **time > STEP).count();
        println!(
            "{name}: median {:.2} ms, 95 of 100 below {:.2} ms, 99 of 100 below {:.2} ms, \
             worst {:.2} ms, {late} of {count} pictures above 8.3 ms",
            at(50),
            at(95),
            at(99),
            at(100),
        );
    }
}

/// Each case is a test of its own, so that its memory can be measured alone.
macro_rules! measure {
    ($test:ident, $name:literal, $more:expr, $steps:literal, $distance:literal, $points:literal) => {
        #[test]
        #[ignore = "Only for its numbers, in the optimised build"]
        fn $test() {
            if cfg!(debug_assertions) {
                println!("Nothing is measured without --release.");
                return;
            }
            Work::open(&$more).run($name, $steps, $distance, $points);
        }
    };
}

measure!(measure_scrolling_fast, "Scrolling fast", [], 300, 0.9, 0.);
measure!(
    measure_scrolling_slowly,
    "Scrolling slowly",
    [],
    600,
    0.,
    40.
);
measure!(
    measure_long_answers,
    "Long answers that grow",
    long_answer(),
    240,
    0.,
    0.
);
measure!(
    measure_one_long_turn,
    "One turn with 1,000 pieces",
    long_turn(),
    600,
    0.,
    40.
);

fn long_answer() -> Vec<Item> {
    let text = "The receipt uses the **email theme** in `receipt.css`.\n\n- Light\n- Dark\n\n\
        ```css\n.receipt { color: black; }\n```\n\n| Part | Colour |\n| --- | --- |\n\
        | Link | Light |\n\n";
    vec![Item::Text {
        text: text.repeat(20_000 / text.len() + 1),
    }]
}

fn long_turn() -> Vec<Item> {
    let piece = |number| {
        let text = "The project tests passed.\n\n".into();
        let words = format!("Step {number}.");
        [Item::Notice { text: words }, Item::Text { text }]
    };
    (0..1_000).flat_map(piece).collect()
}
