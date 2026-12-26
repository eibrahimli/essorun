//! Small pieces that several places of the window share.

use crate::look::colours;
use gpui_kit::{
    App, FontWeight, IntoElement, ParentElement, RenderOnce, Rgba, SharedString, Styled, Svg,
    Window, div, prelude::*, px, svg,
};

/// An icon with the path `icons/<name>.svg`, in one colour.
pub fn icon(name: &str, size: f32, colour: Rgba) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .flex_none()
        .size(px(size))
        .text_color(colour)
}

/// Text with the size and the line height of the drawings. GPUI and Figma round
/// the place of a line differently, so it is moved a little.
pub fn text(size: f32, colour: Rgba, text: impl Into<SharedString>) -> gpui_kit::Div {
    div()
        .flex_none()
        .whitespace_nowrap()
        .relative()
        .top(px(match size {
            13. => -1.,
            12. => 0.5,
            _ => 0.,
        }))
        .text_size(px(size))
        .line_height(px((size * 1.3).round()))
        .text_color(colour)
        .child(text.into())
}

/// The three bands that show how a session is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, IntoElement)]
pub enum Mark {
    Working,
    NeedsYou,
    Failed,
    Passed,
    Quiet,
}

impl RenderOnce for Mark {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colours = colours(cx);
        let bands = match self {
            Mark::Working => [
                Some(colours.band_low),
                Some(colours.band_middle),
                Some(colours.text),
            ],
            Mark::NeedsYou => [Some(colours.needs_you); 3],
            Mark::Failed => [None, Some(colours.failed), Some(colours.failed)],
            Mark::Passed => [Some(colours.passed); 3],
            Mark::Quiet => [Some(colours.band_off); 3],
        };
        let files = ["marks/top.svg", "marks/middle.svg", "marks/bottom.svg"];
        div()
            .relative()
            .flex_none()
            .w(px(14.))
            // Half a point less than the bands need, so that they begin on a
            // whole point in the middle of a row.
            .h(px(10.))
            .children(files.into_iter().zip(bands).filter_map(|(file, colour)| {
                let band = svg().path(file).absolute().top_0().left_0();
                Some(band.w(px(14.)).h(px(10.5)).text_color(colour?))
            }))
    }
}

/// A button with a word in it, 28 high.
pub fn button(
    id: impl Into<gpui_kit::ElementId>,
    label: &'static str,
    width: f32,
    main: bool,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let colours = colours(cx);
    let button = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(width))
        .h(px(28.))
        .rounded(px(8.))
        .cursor_pointer();
    let label = |colour| text(12., colour, label).font_weight(FontWeight::SEMIBOLD);
    if main {
        button
            .bg(colours.main_button)
            .child(label(colours.main_button_text))
    } else {
        button
            .border_1()
            .border_color(colours.text_faint)
            .child(label(colours.text))
    }
}
