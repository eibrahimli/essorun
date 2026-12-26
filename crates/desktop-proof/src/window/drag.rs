//! What is seen while a tab or a session is dragged.

use super::blocks::{Mark, icon, text};
use crate::look::{TEXT_FONT, colours};
use gpui_kit::{
    AnyElement, App, Context, FontWeight, IntoElement, ParentElement, Pixels, Point, Render,
    Styled, TestSupportExt as _, Window,
    base::{Placement, dock::DropIndicator},
    deferred, div,
    prelude::*,
    px, relative,
};

/// A session from the list on the left, which has no tab yet.
#[derive(Clone, Copy, Debug)]
pub struct Dragged(pub usize);

/// The small copy of the tab that follows the pointer.
pub struct Preview {
    mark: Option<Mark>,
    title: &'static str,
    /// Where the user took hold of the tab or the row.
    held_at: Point<Pixels>,
}

impl Preview {
    pub fn new(mark: Option<Mark>, title: &'static str, held_at: Point<Pixels>) -> Self {
        Self {
            mark,
            title,
            held_at,
        }
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        // The window draws this where the dragged element would be. The
        // drawing has it at the lower right of the pointer.
        // It is not inside of the page, so it does not have the font of it.
        div()
            .font_family(TEXT_FONT)
            .pl(self.held_at.x + px(12.))
            .pt(self.held_at.y + px(16.))
            .child(
                div()
                    .id("preview")
                    .test_support()
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .pl(px(11.))
                    .pr(px(10.))
                    .gap(px(7.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(colours.text_faint)
                    .bg(colours.selected)
                    .map(|preview| match self.mark {
                        Some(mark) => preview.child(mark),
                        None => preview.child(icon("terminal", 14., colours.text_quiet)),
                    })
                    .child(text(12., colours.text, self.title).font_weight(FontWeight::MEDIUM)),
            )
    }
}

/// The outline that shows where the dragged tab will land. `above` is the
/// height of the row of tabs, which belongs to the part but not to the area
/// that `indicator` describes.
pub fn outline(indicator: DropIndicator, above: Pixels, cx: &App) -> AnyElement {
    let colours = colours(cx);
    let area = indicator.bounds().size;
    let height = area.height + above;
    let (left, top, width, height, label) = match indicator.placement() {
        Some(Placement::Left) => (px(0.), px(0.), area.width / 2., height, "Split left"),
        Some(Placement::Right) => (
            area.width / 2.,
            px(0.),
            area.width / 2.,
            height,
            "Split right",
        ),
        Some(Placement::Top) => (px(0.), px(0.), area.width, height / 2., "Split up"),
        Some(Placement::Bottom) => (px(0.), height / 2., area.width, height / 2., "Split down"),
        None => (px(0.), px(0.), area.width, height, "Open as a tab"),
    };
    // It is drawn later, because the area would cut it off below the tabs.
    deferred(
        div()
            .id("outline")
            .test_support()
            .absolute()
            .left(left)
            .top(top - above)
            .w(width)
            .h(height)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_2()
            .border_color(colours.text)
            .bg(gpui_kit::Hsla::from(colours.text).opacity(0.1))
            .child(
                div()
                    .id("outline-label")
                    .test_support()
                    .aria_label(label)
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .bg(colours.main_button)
                    .child(
                        text(12., colours.main_button_text, label).font_weight(FontWeight::MEDIUM),
                    ),
            ),
    )
    .into_any_element()
}

/// The line that shows between which tabs the dragged tab will land.
pub fn tab_line(cx: &App) -> impl IntoElement + use<> {
    div()
        .absolute()
        .left_0()
        .top_0()
        .w(px(2.))
        .h(relative(1.))
        .bg(colours(cx).text)
}
