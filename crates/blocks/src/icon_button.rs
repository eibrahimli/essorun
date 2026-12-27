//! A button with only an icon and a name for the screen reader.

use crate::{
    button::{Click, on_click},
    look::{Icon, colours, focus_border},
};
use gpui::{
    App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement, Pixels, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, Window, base,
    prelude::FluentBuilder as _, px,
};

/// An icon action that can be pressed with the mouse or keyboard.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    label: SharedString,
    icon: Icon,
    icon_size: f32,
    width: Pixels,
    height: Pixels,
    disabled: bool,
    open: Option<bool>,
    click: Option<Click>,
}

impl IconButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: Icon) -> Self {
        let side = if matches!(icon, Icon::Close | Icon::CloseBold) {
            16.
        } else {
            24.
        };
        Self {
            id: id.into(),
            label: label.into(),
            icon,
            icon_size: icon.size(),
            width: px(side),
            height: px(side),
            disabled: false,
            open: None,
            click: None,
        }
    }

    /// Sets the whole clickable area.
    pub fn size(mut self, width: Pixels, height: Pixels) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    pub fn icon_size(mut self, size: f32) -> Self {
        self.icon_size = size;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Reports whether the menu or panel opened by this button is visible.
    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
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

impl RenderOnce for IconButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let colour = if self.disabled || self.icon == Icon::Close {
            c.text_faint
        } else {
            c.text_quiet
        };
        let control = base::Button::new(self.id)
            .accessibility_label(self.label)
            .disabled(self.disabled)
            .when_some(self.open, |button, open| button.aria_expanded(open))
            .flex_none()
            .w(self.width)
            .h(self.height)
            .rounded(px(6.))
            .border_1()
            .border_color(c.text.opacity(0.))
            .when(self.open == Some(true), |button| button.bg(c.selected))
            .when(!self.disabled, |button| {
                focus_border(
                    button.cursor_pointer().hover(|style| style.bg(c.selected)),
                    c.text,
                )
            })
            .child(self.icon.at(self.icon_size, colour));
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

    #[derive(Default)]
    struct Tools(usize);

    impl Render for Tools {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("tools")
                .tab_group()
                .flex()
                .items_center()
                .h(px(34.))
                .child(
                    IconButton::new("list", "Show list", Icon::List)
                        .on_click(cx.listener(|this, _, _, _| this.0 += 1)),
                )
                .child(
                    IconButton::new("close", "Close tab", Icon::Close)
                        .disabled(true)
                        .on_click(|_, _, _| panic!("disabled icon")),
                )
        }
    }

    #[test]
    fn an_icon_button_has_a_name_and_a_centred_click_area() {
        let mut entity = None;
        let mut hidden = Hidden::layout(Theme::Light, 80., 40., |_, cx| {
            let tools = cx.new(|_| Tools::default());
            entity = Some(tools.clone());
            tools.into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let button = window.find_by_label("Show list");
            assert_eq!(button.role(), Some(Role::Button));
            assert_eq!(button.bounds().origin, point(px(0.), px(5.)));
            assert_eq!(button.bounds().size, size(px(24.), px(24.)));
            window.press("tab", cx);
            window.press("space", cx);
            window.click_at("list", point(px(1.), px(1.)), cx);
            window.click("close", cx);
            assert_eq!(entity.unwrap().read(cx).0, 2);
            assert_eq!(
                window.find_by_label("Close tab").bounds().size,
                size(px(16.), px(16.))
            );
        });
    }
}
