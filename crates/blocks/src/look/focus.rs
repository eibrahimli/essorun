//! Keyboard focus that leaves the content in place.

use gpui::{
    BorderStyle, FocusHandle, InteractiveElement, IntoElement, Pixels, Rgba, Styled, canvas,
    outline,
};

/// Colours a border that is already part of the layout.
pub fn focus_border<T: InteractiveElement>(control: T, text: Rgba) -> T {
    control.focus_visible(move |style| style.border_color(text))
}

/// Adds a one-point focus outline to a relative element without using layout space.
/// A two-point outset leaves a one-point gap. Add the width of any border on the element.
pub fn focus_ring(
    radius: Pixels,
    outset: Pixels,
    text: Rgba,
    focus: &FocusHandle,
) -> impl IntoElement {
    let focus = focus.clone();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if focus.is_focused(window) && window.last_input_was_keyboard() {
                window.paint_quad(
                    outline(bounds.dilate(outset), text, BorderStyle::Solid)
                        .corner_radii(radius + outset),
                );
            }
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{
        look::{Theme, colours},
        testing::Hidden,
    };
    use gpui::{
        AppContext as _, Context, ParentElement, Render, TestSupportExt as _, Window, div, point,
        px, test::TestWindowExt as _,
    };

    struct Row(FocusHandle);

    impl Render for Row {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let c = colours(cx);
            let focus = self.0.clone();
            div()
                .id("row")
                .test_support()
                .track_focus(&focus)
                .relative()
                .ml(px(4.))
                .mt(px(4.))
                .w(px(60.))
                .h(px(28.))
                .bg(c.selected)
                .child("Row")
                .child(focus_ring(px(6.), px(0.), c.text, &focus))
        }
    }

    #[test]
    #[ignore = "requires Metal to check pixels"]
    fn focus_draws_an_edge_and_preserves_every_inner_pixel() {
        let mut hidden = Hidden::open(Theme::Dark, 80., 40., |_, cx| {
            let focus = cx.focus_handle().tab_stop(true);
            cx.new(|_| Row(focus)).into()
        });
        let before = hidden.picture("focus-before");
        let text = hidden.update(|window, cx| {
            window.press("tab", cx);
            assert_eq!(window.find("row").bounds().origin, point(px(4.), px(4.)));
            colours(cx).text
        });
        let after = hidden.picture("focus-after");
        assert_ne!(before.get_pixel(60, 8), after.get_pixel(60, 8));
        assert_eq!(
            after.get_pixel(60, 8).0,
            [
                (text.r * 255.).round() as u8,
                (text.g * 255.).round() as u8,
                (text.b * 255.).round() as u8,
                255,
            ]
        );
        for y in 18..54 {
            for x in 20..112 {
                assert_eq!(before.get_pixel(x, y), after.get_pixel(x, y), "at {x}, {y}");
            }
        }
    }
}
