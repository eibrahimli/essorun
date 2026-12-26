//! A large choice with an icon, a title and one line of detail.

use crate::{
    button::{Click, on_click},
    look::{Icon, TextStyle, colours, focus_border},
};
use gpui::{
    App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement, Styled, Window, base, div,
    prelude::FluentBuilder as _, px,
};

/// A large button for moving to the next step.
#[derive(IntoElement)]
pub struct BigChoice {
    id: ElementId,
    icon: Icon,
    title: SharedString,
    detail: SharedString,
    main: bool,
    disabled: bool,
    click: Option<Click>,
}

impl BigChoice {
    pub fn new(
        id: impl Into<ElementId>,
        icon: Icon,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            title: title.into(),
            detail: detail.into(),
            main: false,
            disabled: false,
            click: None,
        }
    }

    pub fn main(mut self) -> Self {
        self.main = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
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

impl RenderOnce for BigChoice {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let disabled = self.disabled || self.click.is_none();
        let text = if disabled { c.text_faint } else { c.text };
        let detail = if disabled { c.text_faint } else { c.text_quiet };
        on_click(
            base::Button::new(self.id)
                .accessibility_label(self.title.clone())
                .aria_description(self.detail.clone())
                .disabled(disabled)
                .w_full()
                .h(px(60.))
                .gap(px(16.))
                .px(px(15.))
                .rounded(px(10.))
                .border_1()
                .border_color(if self.main { c.text_faint } else { c.line })
                .when(self.main, |button| button.bg(c.raised))
                .when(disabled, |button| {
                    button.bg(c.selected).border_color(c.selected)
                })
                .when(!disabled, |button| {
                    focus_border(button.cursor_pointer(), c.text)
                })
                .when(!disabled && !self.main, |button| {
                    button.hover(|style| style.bg(c.selected))
                })
                .child(self.icon.at(20., text))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(2.))
                        .child(TextStyle::Text13Strong.line(self.title, text))
                        .child(TextStyle::Text12.line(self.detail, detail)),
                )
                .child(Icon::Right.at(16., c.text_faint)),
            self.click,
        )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, Role, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Choices(Rc<Cell<usize>>);

    impl Render for Choices {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    BigChoice::new(
                        "setup",
                        Icon::Plus,
                        "Set up Essorun",
                        "This is my first device",
                    )
                    .main()
                    .on_click(move |_, _, _| count.set(count.get() + 1)),
                )
                .child(
                    BigChoice::new(
                        "device",
                        Icon::Phone,
                        "I already use Essorun",
                        "Connect this Mac with a code from my other device",
                    )
                    .disabled(true)
                    .on_click(|_, _, _| panic!("disabled choice opened")),
                )
        }
    }

    #[test]
    fn the_choice_matches_the_drawing_and_works_with_click_and_keys() {
        let count = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Light, 440., 180., |_, cx| {
            cx.new(|_| Choices(count.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let setup = window.find_by_label("Set up Essorun");
            assert_eq!(setup.role(), Some(Role::Button));
            assert_eq!(setup.description(), Some("This is my first device"));
            assert_eq!(setup.bounds().size, size(px(440.), px(60.)));
            let device = window.find("device");
            assert_eq!(device.bounds().origin.y, px(72.));
            assert_eq!(device.disabled(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find("setup").focused(), Some(true));
            window.press("space", cx);
            window.press("enter", cx);
            window.click("setup", cx);
            window.click("device", cx);
            assert_eq!(count.get(), 3);
        });
    }
}
