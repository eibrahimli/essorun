//! The label and landing outline for a drag.

use crate::{
    list_row::{Symbol, description},
    look::{TextStyle, colours},
};
use gpui::{
    App, Bounds, Context, ElementId, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    Render, RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled,
    TestSupportExt as _, Window, div, px, relative,
};

/// The small label that follows the pointer during a drag.
pub struct DragLabel {
    title: SharedString,
    symbol: Symbol,
    held_at: Point<Pixels>,
}

impl DragLabel {
    pub fn new(title: impl Into<SharedString>, symbol: Symbol, held_at: Point<Pixels>) -> Self {
        Self {
            title: title.into(),
            symbol,
            held_at,
        }
    }
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        div()
            .flex()
            .pl(self.held_at.x + px(12.))
            .pt(self.held_at.y + px(16.))
            .child(
                div()
                    .id("drag-label")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(self.title.clone())
                    .aria_description(description(self.symbol.name(), None))
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .pl(px(11.))
                    .pr(px(10.))
                    .gap(px(7.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(c.text_faint)
                    .bg(c.selected)
                    .child(self.symbol.clone().draw(c.text_quiet))
                    .child(
                        TextStyle::Text12Medium
                            .line(self.title.clone(), c.text)
                            .max_w(px(192.)),
                    ),
            )
    }
}

/// A translucent outline and centred label in caller-supplied landing bounds.
/// The origin is relative to the parent.
#[derive(IntoElement)]
pub struct DropOutline {
    id: ElementId,
    bounds: Bounds<Pixels>,
    label: SharedString,
}

impl DropOutline {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        bounds: Bounds<Pixels>,
    ) -> Self {
        Self {
            id: id.into(),
            bounds,
            label: label.into(),
        }
    }
}

impl RenderOnce for DropOutline {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        div()
            .id(self.id)
            .test_support()
            .role(Role::Label)
            .aria_label(self.label.clone())
            .absolute()
            .left(self.bounds.origin.x)
            .top(self.bounds.origin.y)
            .w(self.bounds.size.width)
            .h(self.bounds.size.height)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_2()
            .border_color(c.text)
            .bg(c.text.opacity(0.1))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .min_w_0()
                    .max_w(relative(1.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .bg(c.main_button)
                    .child(TextStyle::Text12Medium.line(self.label, c.main_button_text)),
            )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{
        look::{Icon, Theme},
        testing::Hidden,
    };
    use gpui::{
        AppContext as _, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    #[test]
    fn the_drag_label_clears_the_pointer_and_the_outline_takes_the_landing_bounds() {
        let held = point(px(8.), px(9.));
        let landing = Bounds::new(point(px(10.), px(70.)), size(px(587.), px(450.)));
        let mut hidden = Hidden::layout(Theme::Dark, 610., 540., |_, cx| {
            let label = cx.new(|_| {
                DragLabel::new(
                    "Add PDF invoices",
                    Symbol::icon(Icon::Terminal, "Terminal"),
                    held,
                )
            });
            cx.new(|_| Landing(label, landing)).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let ghost = window.find_by_label("Add PDF invoices");
            assert_eq!(ghost.role(), Some(Role::Label));
            assert_eq!(ghost.bounds().origin, point(px(20.), px(25.)));
            assert_eq!(ghost.bounds().size.height, px(30.));
            let outline = window.find_by_label("Split down");
            assert_eq!(outline.role(), Some(Role::Label));
            assert_eq!(outline.bounds(), landing);
        });
    }

    struct Landing(gpui::Entity<DragLabel>, Bounds<Pixels>);

    impl Render for Landing {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(self.0.clone())
                .child(DropOutline::new("split", "Split down", self.1))
        }
    }
}
