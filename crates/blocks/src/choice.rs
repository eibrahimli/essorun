//! Bordered menu buttons for a short value.

use crate::{
    button::{Click, on_click},
    look::{Icon, TextStyle, colours, focus_border},
};
use gpui::{
    App, ClickEvent, Div, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    Rgba, SharedString, StatefulInteractiveElement as _, Styled, Window, base, div,
    prelude::FluentBuilder as _, px,
};

/// Shows the current value and asks the caller to open its menu.
#[derive(IntoElement)]
pub struct Choice {
    id: ElementId,
    label: SharedString,
    name: Option<SharedString>,
    icon: Option<Icon>,
    strong: bool,
    free: bool,
    open: bool,
    disabled: bool,
    click: Option<Click>,
}

impl Choice {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            name: None,
            icon: None,
            strong: false,
            free: false,
            open: false,
            disabled: false,
            click: None,
        }
    }

    /// Give a short value, such as a number, a name with more context.
    pub fn accessibility_label(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Use the brighter border and stronger text.
    pub fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    /// Full access is yellow. Nothing else uses this.
    pub fn full_access(mut self) -> Self {
        self.strong = true;
        self.free = true;
        self
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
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

impl RenderOnce for Choice {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let number = self.icon.is_none();
        let style = if self.strong {
            TextStyle::Text12Strong
        } else {
            TextStyle::Text12
        };
        let text = if self.disabled {
            c.text_faint
        } else if self.free {
            c.needs_you_text
        } else {
            c.text
        };
        let edge = if self.disabled {
            c.line
        } else if self.strong {
            c.text
        } else if number {
            c.text_faint
        } else {
            c.line
        };
        let symbol = if self.disabled || self.strong {
            text
        } else {
            c.text_quiet
        };
        let arrow = if number && !self.disabled {
            c.text_quiet
        } else {
            c.text_faint
        };
        let (height, padding, gap, arrow_size, arrow_width) = if number {
            (26., 9., 8., 12., 6.)
        } else {
            (24., 8., 6., 11., 5.5)
        };
        let button = menu_trigger(
            base::Button::new(self.id)
                .accessibility_label(self.name.unwrap_or_else(|| self.label.clone())),
            self.open,
        )
        .disabled(self.disabled)
        .h(px(height))
        .min_w_0()
        .max_w_full()
        .px(px(padding))
        .gap(px(gap))
        .rounded(px(7.))
        .border_1()
        .border_color(edge)
        .when(!self.disabled, |b| {
            focus_border(
                b.cursor_pointer().hover(move |style| style.bg(c.selected)),
                c.text,
            )
        })
        .when_some(self.icon, |b, icon| b.child(control_icon(icon, symbol)))
        .child(style.line(self.label, text))
        .child(tight_icon(Icon::Down, arrow_size, arrow_width, arrow));
        on_click(button, self.click)
    }
}

pub(crate) fn menu_trigger(button: base::Button, open: bool) -> base::Button {
    button
        .aria_description("Opens a menu")
        .aria_expanded(open)
        .a11y_synthetic_children(|builder| {
            builder
                .parent_node()
                .set_has_popup(gpui::accesskit::HasPopup::Menu);
        })
}

// The drawings place the gap after the shape, rather than after its SVG canvas.
pub(crate) fn tight_icon(icon: Icon, size: f32, width: f32, colour: Rgba) -> Div {
    div()
        .w(px(width))
        .h(px(size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .child(icon.at(size, colour).flex_none())
}

pub(crate) fn control_icon(icon: Icon, colour: Rgba) -> Div {
    tight_icon(icon, icon.size(), control_icon_width(icon), colour)
}

pub(crate) fn control_icon_width(icon: Icon) -> f32 {
    match icon {
        Icon::Agent | Icon::Server => 9.33,
        Icon::Cube => 8.75,
        Icon::Effort => 8.17,
        Icon::Files => 7.29,
        Icon::Folder | Icon::Terminal => 10.5,
        Icon::Laptop => 11.08,
        Icon::Lock => 7.,
        Icon::Unlock => 9.92,
        _ => icon.size(),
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

    struct Choices(bool);

    impl Render for Choices {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let toggle = cx.listener(|state, _: &ClickEvent, _, cx| {
                state.0 = !state.0;
                cx.notify();
            });
            div()
                .id("choices")
                .tab_group()
                .flex()
                .gap(px(4.))
                .child(
                    Choice::new("agent", "Codex")
                        .icon(Icon::Agent)
                        .open(self.0)
                        .on_click(toggle),
                )
                .child(Choice::new("limit", "3").accessibility_label("Agents at the same time, 3"))
                .child(
                    Choice::new("permission", "YOLO")
                        .icon(Icon::Unlock)
                        .strong()
                        .disabled(true)
                        .on_click(|_, _, _| panic!("disabled")),
                )
        }
    }

    #[test]
    fn choice_announces_the_menu_and_leaves_opening_it_to_the_caller() {
        let mut hidden = Hidden::layout(Theme::Dark, 250., 40., |_, cx| {
            cx.new(|_| Choices(false)).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let agent = window.find_by_label("Codex");
            assert_eq!(agent.role(), Some(Role::Button));
            assert_eq!(agent.description(), Some("Opens a menu"));
            assert_eq!(agent.expanded(), Some(false));
            assert_eq!(agent.bounds().size.height, px(24.));
            assert!((agent.bounds().size.width - px(78.83)).abs() <= px(1.));
            let limit = window.find_by_label("Agents at the same time, 3");
            let drawn = size(px(42.), px(26.));
            assert!((limit.bounds().size.width - drawn.width).abs() <= px(1.));
            assert_eq!(limit.bounds().size.height, drawn.height);
            window.press("tab", cx);
            assert_eq!(window.find("agent").focused(), Some(true));
            window.press("enter", cx);
            assert_eq!(window.find("agent").expanded(), Some(true));
            window.click("agent", cx);
            assert_eq!(window.find("agent").expanded(), Some(false));
            window.click("permission", cx);
            assert_eq!(window.find("permission").disabled(), Some(true));
        });
    }
}
