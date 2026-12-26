//! How long the window needs for a frame.
//!
//! A frame is one time that the window is drawn: every view that changed is
//! built again, laid out and painted into a list of shapes. The time that the
//! graphics card needs for these shapes is not in the numbers.

use super::MainWindow;
use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Window, px,
};
use std::{
    cell::RefCell,
    fmt,
    rc::Rc,
    time::{Duration, Instant},
};

/// With this variable, the window measures so many frames while it scrolls,
/// and then writes the result into the terminal that started it.
const FRAMES: &str = "ESSORUN_FRAMES";
/// How far each conversation moves in one frame.
const STEP: f32 = 40.;

/// The time that one frame needed.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub begin: Instant,
    pub layout: Duration,
    pub paint: Duration,
}

/// Collects the times of the frames, once it was started.
#[derive(Clone, Default)]
pub struct Meter(Rc<RefCell<Option<Vec<Frame>>>>);

impl Meter {
    /// Does nothing when it runs already.
    pub fn start(&self) {
        self.0.borrow_mut().get_or_insert_default();
    }

    pub fn stop(&self) -> Vec<Frame> {
        self.0.borrow_mut().take().unwrap_or_default()
    }

    fn add(&self, frame: Frame) {
        if let Some(frames) = &mut *self.0.borrow_mut() {
            frames.push(frame);
        }
    }
}

/// The spread of many times, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spread {
    pub median: f64,
    pub of_100_95: f64,
    pub of_100_99: f64,
    pub worst: f64,
}

impl Spread {
    pub fn of(times: impl IntoIterator<Item = Duration>) -> Self {
        let mut times: Vec<Duration> = times.into_iter().collect();
        times.sort_unstable();
        let at = |part: f64| {
            let last = times.len().saturating_sub(1);
            let index = (last as f64 * part).round() as usize;
            times
                .get(index)
                .map_or(0., |time| time.as_secs_f64() * 1_000.)
        };
        Self {
            median: at(0.5),
            of_100_95: at(0.95),
            of_100_99: at(0.99),
            worst: at(1.),
        }
    }
}

impl fmt::Display for Spread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "median {:.2} ms, 95th {:.2} ms, 99th {:.2} ms, worst {:.2} ms",
            self.median, self.of_100_95, self.of_100_99, self.worst
        )
    }
}

pub fn report(frames: &[Frame]) -> String {
    let whole = |frame: &Frame| frame.layout + frame.paint;
    let late = frames
        .iter()
        .filter(|frame| whole(frame) > Duration::from_secs(1) / 120)
        .count();
    let between = frames.windows(2).map(|pair| pair[1].begin - pair[0].begin);
    format!(
        "{} frames, {late} of them needed more than 8.3 ms\n\
         layout:  {}\npaint:   {}\nboth:    {}\nbetween: {}",
        frames.len(),
        Spread::of(frames.iter().map(|frame| frame.layout)),
        Spread::of(frames.iter().map(|frame| frame.paint)),
        Spread::of(frames.iter().map(whole)),
        Spread::of(between),
    )
}

/// Scrolls through every conversation that can be seen, frame by frame. The
/// window has to stay in front, because macOS draws other windows less often.
pub fn measure_when_asked(main: &Entity<MainWindow>, window: &mut Window) {
    let frames = std::env::var(FRAMES)
        .ok()
        .and_then(|frames| frames.parse().ok());
    if let Some(frames) = frames {
        next(main.clone(), frames, window);
    }
}

fn next(main: Entity<MainWindow>, frames: usize, window: &mut Window) {
    window.on_next_frame(move |window, cx| match step(&main, frames, cx) {
        Some(report) => eprintln!("{report}"),
        None => next(main, frames - 1, window),
    });
}

/// Prepares the next frame, or reports about all of them when none is left.
pub fn step(main: &Entity<MainWindow>, frames_left: usize, cx: &mut App) -> Option<String> {
    let meter = main.read(cx).meter.clone();
    if frames_left == 0 {
        return Some(report(&meter.stop()));
    }
    meter.start();
    scroll(main, px(-STEP), cx);
    None
}

/// Moves every conversation that can be seen. A number below zero moves it
/// towards its beginning.
pub fn scroll(main: &Entity<MainWindow>, distance: Pixels, cx: &mut App) {
    for conversation in main.read(cx).conversations(cx) {
        conversation.update(cx, |conversation, cx| conversation.scroll(distance, cx));
    }
}

/// Draws `content` and tells the meter how long that took.
pub struct Measured {
    meter: Meter,
    content: AnyElement,
    begin: Instant,
}

impl Measured {
    pub fn new(meter: Meter, content: impl IntoElement) -> Self {
        Self {
            meter,
            content: content.into_any_element(),
            begin: Instant::now(),
        }
    }
}

impl Element for Measured {
    type RequestLayoutState = ();
    type PrepaintState = Duration;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.begin = Instant::now();
        (self.content.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Duration {
        self.content.prepaint(window, cx);
        self.begin.elapsed()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        layout: &mut Duration,
        window: &mut Window,
        cx: &mut App,
    ) {
        let begin = Instant::now();
        self.content.paint(window, cx);
        self.meter.add(Frame {
            begin: self.begin,
            layout: *layout,
            paint: begin.elapsed(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spread_names_the_slow_frames() {
        let spread = Spread::of((1..=101).rev().map(Duration::from_millis));
        assert_eq!(spread.median, 51.);
        assert_eq!(spread.of_100_95, 96.);
        assert_eq!(spread.of_100_99, 100.);
        assert_eq!(spread.worst, 101.);
        assert_eq!(Spread::of([]).worst, 0.);
    }
}
