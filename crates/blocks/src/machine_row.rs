//! The status lines at the bottom of the left list.

use crate::{
    list_row::detail_line,
    look::{Icon, TextStyle, colours},
};
use gpui::{
    AnyElement, App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt as _, Window, div, px,
};

/// An icon, name and a short status on one line.
#[derive(IntoElement)]
pub struct MachineRow {
    id: ElementId,
    icon: Icon,
    name: SharedString,
    detail: SharedString,
}

impl MachineRow {
    pub fn new(
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        icon: Icon,
        detail: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            name: name.into(),
            detail: detail.into(),
        }
    }
}

impl RenderOnce for MachineRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &colours(cx);
        div()
            .id(self.id)
            .test_support()
            .role(Role::Label)
            .aria_label(format!("{}, {}", self.name, self.detail))
            .flex()
            .flex_none()
            .items_center()
            .h(px(28.))
            .min_w_0()
            .overflow_hidden()
            .gap(px(7.))
            .child(self.icon.at(14., c.text_quiet))
            .child(
                TextStyle::Text13
                    .line(self.name, c.text)
                    .max_w(gpui::relative(0.5)),
            )
            .child(detail_line(self.detail, c))
    }
}

/// The status lines with a single shared action beside them.
#[derive(IntoElement)]
pub struct MachineRows {
    rows: Vec<MachineRow>,
    action: AnyElement,
}

impl MachineRows {
    pub fn new(rows: impl IntoIterator<Item = MachineRow>, action: impl IntoElement) -> Self {
        Self {
            rows: rows.into_iter().collect(),
            action: action.into_any_element(),
        }
    }
}

impl RenderOnce for MachineRows {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .border_t_1()
            .border_color(colours(cx).line)
            .pt(px(3.))
            .pb(px(4.))
            .pl(px(14.))
            .pr(px(11.))
            .gap(px(8.))
            .child(div().min_w_0().flex_1().children(self.rows))
            .child(self.action)
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{icon_button::IconButton, look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Machines(Rc<Cell<usize>>);

    impl Render for Machines {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.0.clone();
            div().id("footer").tab_group().child(MachineRows::new(
                [
                    MachineRow::new("vps", "VPS", Icon::Server, "2 working"),
                    MachineRow::new("mac", "Mac", Icon::Laptop, "not reachable"),
                ],
                IconButton::new("gear", "Open settings", Icon::Gear)
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
            ))
        }
    }

    #[test]
    fn machine_statuses_keep_one_shared_settings_action() {
        let clicks = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Dark, 264., 64., |_, cx| {
            cx.new(|_| Machines(clicks.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let first = window.find_by_label("VPS, 2 working");
            let second = window.find_by_label("Mac, not reachable");
            assert_eq!(first.role(), Some(Role::Label));
            assert_eq!(first.bounds().origin, point(px(14.), px(4.)));
            assert_eq!(second.bounds().origin.y, px(32.));
            let gear = window.find_by_label("Open settings");
            assert_eq!(gear.bounds().center(), point(px(241.), px(32.)));
            assert_eq!(gear.bounds().size, size(px(24.), px(24.)));
            window.press("tab", cx);
            window.press("space", cx);
            window.click("gear", cx);
            assert_eq!(clicks.get(), 2);
        });
    }
}
