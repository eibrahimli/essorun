//! The bordered shortcut at the top of the left list.

use crate::{
    button::{Click, on_click},
    list_row::detail_line,
    look::{Icon, TextStyle, colours, focus_border},
};
use gpui::{
    App, ClickEvent, ElementId, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, base,
    prelude::FluentBuilder as _, px,
};

/// A full-width action with a plus and a visible key shortcut.
#[derive(IntoElement)]
pub struct NewSessionRow {
    id: ElementId,
    label: SharedString,
    shortcut: SharedString,
    disabled: bool,
    focus: Option<FocusHandle>,
    click: Option<Click>,
}

impl NewSessionRow {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        shortcut: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            shortcut: shortcut.into(),
            disabled: false,
            focus: None,
            click: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    pub fn on_click(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for NewSessionRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &colours(cx);
        let colour = if self.disabled { c.text_faint } else { c.text };
        let control = base::Button::new(self.id)
            .accessibility_label(self.label.clone())
            .aria_description(self.shortcut.clone())
            .disabled(self.disabled)
            .justify_start()
            .flex_none()
            .min_w_0()
            .w_full()
            .h(px(28.))
            .rounded(px(8.))
            .border_1()
            .border_color(c.line)
            .pl(px(7.))
            .pr(px(9.))
            .gap(px(7.))
            .hover(|style| style.bg(c.selected))
            .when(self.disabled, |button| button.bg(c.selected))
            .when(!self.disabled, |button| {
                focus_border(button.cursor_pointer(), c.text)
            })
            .when_some(self.focus, |button, focus| button.track_focus(&focus))
            .child(Icon::Plus.draw(colour))
            .child(
                TextStyle::Text13Medium
                    .line(self.label, colour)
                    .min_w_0()
                    .flex_1(),
            )
            .child(
                detail_line(self.shortcut, c)
                    .flex_none()
                    .max_w(gpui::relative(0.5)),
            );
        on_click(control, self.click)
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, Role, div, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Shortcut(Rc<Cell<usize>>);

    impl Render for Shortcut {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div()
                .id("actions")
                .tab_group()
                .px(px(8.))
                .pt(px(40.))
                .child(
                    NewSessionRow::new("new", "New session", "⌘N")
                        .on_click(move |_, _, _| count.set(count.get() + 1)),
                )
                .child(
                    NewSessionRow::new("disabled", "Unavailable", "⌘N")
                        .disabled(true)
                        .on_click(|_, _, _| panic!("disabled")),
                )
        }
    }

    #[test]
    fn new_session_uses_the_whole_row_for_activation() {
        let count = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Light, 264., 100., |_, cx| {
            cx.new(|_| Shortcut(count.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let button = window.find_by_label("New session");
            assert_eq!(button.role(), Some(Role::Button));
            assert_eq!(button.bounds().origin, point(px(8.), px(40.)));
            assert_eq!(button.bounds().size, size(px(248.), px(28.)));
            window.press("tab", cx);
            window.press("space", cx);
            window.click_at("new", point(px(232.), px(14.)), cx);
            window.click("disabled", cx);
            assert_eq!(count.get(), 2);
        });
    }
}
