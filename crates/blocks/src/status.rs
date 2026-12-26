//! The three bands that show a status.

use crate::look::{Colours, colours};
use gpui::{
    AnyWindowHandle, App, ElementId, Global, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, Rgba, Role, SharedString, StatefulInteractiveElement, Styled, TestSupportExt as _,
    Window, base, canvas, div, px,
};
use std::{mem, time::Duration};

/// The seven ways a mark can look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    NeedsYou,
    Failed,
    Passed,
    Finished,
    Skipped,
    Quiet,
}

/// The bands with a name supplied by the caller.
#[derive(IntoElement)]
pub struct Status {
    id: ElementId,
    label: SharedString,
    state: State,
    large: bool,
}

impl Status {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, state: State) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            state,
            large: false,
        }
    }

    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }
}

impl RenderOnce for Status {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let width = if self.large { 18. } else { 14. };
        let height = width * 0.75;
        let bands = canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let step = if self.state == State::Working
                    && !cx.reduce_motion()
                    && window.is_visible()
                    && window.content_mask().bounds.intersects(&bounds)
                {
                    tick_for(window.window_handle(), cx)
                } else {
                    0
                };
                for (file, colour) in bands(self.state, c, step).into_iter().flatten() {
                    let result = window.paint_svg(
                        bounds,
                        file.into(),
                        None,
                        Default::default(),
                        colour.into(),
                        cx,
                    );
                    if let Err(error) = result {
                        debug_assert!(false, "could not draw {file}: {error}");
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(px(width))
        .h(px(height));
        div()
            .id(self.id)
            .test_support()
            .role(Role::Image)
            .aria_label(self.label)
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .child(bands)
    }
}

fn bands(state: State, c: Colours, step: usize) -> [Option<(&'static str, Rgba)>; 3] {
    let filled = ["marks/top.svg", "marks/middle.svg", "marks/bottom.svg"];
    let outlined = [
        "marks/top-outline.svg",
        "marks/middle-outline.svg",
        "marks/bottom-outline.svg",
    ];
    match state {
        State::Working => {
            let grey = [c.band_low, c.band_middle, c.text];
            std::array::from_fn(|band| Some((filled[band], grey[(band + step) % 3])))
        }
        State::NeedsYou => filled.map(|file| Some((file, c.needs_you))),
        State::Failed => [
            None,
            Some((filled[1], c.failed)),
            Some((filled[2], c.failed)),
        ],
        State::Passed => filled.map(|file| Some((file, c.passed))),
        State::Finished => [
            Some((outlined[0], c.text_quiet)),
            Some((filled[1], c.text_quiet)),
            Some((filled[2], c.text_quiet)),
        ],
        State::Skipped => outlined.map(|file| Some((file, c.text_quiet))),
        State::Quiet => filled.map(|file| Some((file, c.band_off))),
    }
}

const STEP: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Clock {
    windows: Vec<AnyWindowHandle>,
    step: usize,
}

impl Global for Clock {}

// A painted mark asks for the next tick. A window that stops painting
// visible marks drops out after that tick. All marks use the same phase.
fn tick_for(window: AnyWindowHandle, cx: &mut App) -> usize {
    let clock = cx.default_global::<Clock>();
    let start = clock.windows.is_empty();
    if !clock.windows.contains(&window) {
        clock.windows.push(window);
    }
    let step = clock.step;
    if start {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(STEP).await;
            cx.update(|cx| {
                base::apply_system_reduce_motion(cx);
                let clock = cx.global_mut::<Clock>();
                clock.step = (clock.step + 1) % 3;
                for handle in mem::take(&mut clock.windows) {
                    let _ = handle.update(cx, |_, window: &mut Window, _| {
                        if window.is_visible() {
                            window.refresh();
                        }
                    });
                }
            });
        })
        .detach();
    }
    step
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Marks;

    impl Render for Marks {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .child(Status::new("working", "Working", State::Working))
                .child(Status::new("skipped", "Skipped", State::Skipped).large())
        }
    }

    #[test]
    fn marks_keep_their_shape_and_name_with_motion_reduced() {
        let mut hidden = Hidden::layout(Theme::Dark, 50., 30., |_, cx| {
            cx.set_reduce_motion(true);
            cx.new(|_| Marks).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let working = window.find_by_label("Working");
            let skipped = window.find_by_label("Skipped");
            assert_eq!(working.role(), Some(Role::Image));
            assert_eq!(working.bounds().size, size(px(14.), px(10.5)));
            assert_eq!(skipped.bounds().size, size(px(18.), px(13.5)));
            assert!(cx.try_global::<Clock>().is_none());
        });
    }

    #[test]
    fn visible_working_marks_share_a_clock_that_stops_without_a_paint() {
        let mut hidden = Hidden::layout(Theme::Light, 50., 30., |_, cx| cx.new(|_| Marks).into());
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let window = window.window_handle();
            assert_eq!(cx.global::<Clock>().windows, [window]);
            assert_eq!(tick_for(window, cx), 0);
            assert_eq!(cx.global::<Clock>().windows, [window]);
            cx.set_reduce_motion(true);
        });
        hidden.cx.advance_clock(STEP);
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(cx.global::<Clock>().step, 1);
            assert!(cx.global::<Clock>().windows.is_empty());
            let c = colours(cx);
            let rest = bands(State::Working, c, 0).map(|band| band.unwrap().1);
            let next = bands(State::Working, c, 1).map(|band| band.unwrap().1);
            assert_eq!(rest, [c.band_low, c.band_middle, c.text]);
            assert_eq!(next, [c.band_middle, c.text, c.band_low]);
        });
    }
}
