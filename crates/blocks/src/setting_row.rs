//! A setting with a title, description and optional control.

use crate::{
    button::Click,
    look::{Icon, TextStyle, colours},
    table_row::{divider, page_button},
};
use gpui::{
    AnyElement, App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, Styled, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px, relative,
};

/// A two-line setting, with an optional icon and a caller-owned control.
#[derive(IntoElement)]
pub struct SettingRow {
    id: ElementId,
    title: SharedString,
    description: SharedString,
    icon: Option<Icon>,
    end_text: Option<SharedString>,
    arrow: bool,
    control: Option<AnyElement>,
    divider: bool,
    disabled: bool,
    click: Option<Click>,
}

impl SettingRow {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: description.into(),
            icon: None,
            end_text: None,
            arrow: false,
            control: None,
            divider: true,
            disabled: false,
            click: None,
        }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn end_text(mut self, text: impl Into<SharedString>) -> Self {
        self.end_text = Some(text.into());
        self
    }

    pub fn arrow(mut self) -> Self {
        self.arrow = true;
        self
    }

    pub fn control(mut self, control: impl IntoElement) -> Self {
        self.control = Some(control.into_any_element());
        self
    }

    pub fn divider(mut self, divider: bool) -> Self {
        self.divider = divider;
        self
    }

    /// Disables the row action. A supplied control owns its own disabled state.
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

impl RenderOnce for SettingRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let focus = self.click.as_ref().map(|_| {
            window
                .use_keyed_state((self.id.clone(), "setting-focus"), cx, |_, cx| {
                    cx.focus_handle()
                })
                .read(cx)
                .clone()
        });
        let keyboard_focus = window.last_input_was_keyboard()
            && focus.as_ref().is_some_and(|focus| focus.is_focused(window));
        let quiet = if self.disabled {
            c.text_faint
        } else {
            c.text_quiet
        };
        let text = if self.disabled { c.text_faint } else { c.text };
        let label = match &self.end_text {
            Some(end) => format!("{}, {}, {end}", self.title, self.description),
            None => format!("{}, {}", self.title, self.description),
        };
        let has_icon = self.icon.is_some();
        let body = div()
            .m(px(-1.))
            .flex()
            .flex_1()
            .h(px(52.))
            .items_center()
            .when_some(self.icon, |row, icon| {
                row.child(
                    div()
                        .w(px(36.))
                        .flex_none()
                        .pl(px(4.))
                        .child(icon.at(18., text)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(if has_icon { 1. } else { 2. }))
                    .child(
                        TextStyle::Text13Medium
                            .line(self.title, text)
                            .id("title")
                            .test_support(),
                    )
                    .child(TextStyle::Text12.line(self.description, quiet)),
            )
            .when_some(self.end_text, |row, text| {
                row.child(
                    TextStyle::Text12
                        .line(text, quiet)
                        .ml(px(10.))
                        .max_w(relative(0.35)),
                )
            })
            .when(self.arrow, |row| {
                row.child(
                    div()
                        .flex_none()
                        .w(px(26.))
                        .pl(px(8.33))
                        .child(Icon::Right.at(16., c.text_faint)),
                )
            });
        div()
            .id(self.id)
            .test_support()
            .relative()
            .flex()
            .items_center()
            .w_full()
            .h(px(52.))
            .when(self.disabled, |row| row.bg(c.selected))
            .child(
                page_button(
                    "row".into(),
                    label.into(),
                    &c,
                    self.disabled,
                    self.click,
                    c.raised,
                )
                .when_some(focus, |row, focus| row.track_focus(&focus))
                .flex_1()
                .h_full()
                .child(body),
            )
            .when_some(self.control, |row, control| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .max_w(relative(0.45))
                        .ml(px(10.))
                        .child(control),
                )
            })
            .when(self.divider && !keyboard_focus, |row| {
                row.child(divider(c.line))
            })
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{button::Button, look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, Role, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Settings(Rc<Cell<u32>>);

    impl Render for Settings {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div()
                .id("settings")
                .tab_group()
                .child(
                    SettingRow::new("vps", "VPS", "On, 2 agents are working")
                        .icon(Icon::Server)
                        .arrow()
                        .end_text("Default")
                        .on_click(move |_, _, _| count.set(count.get() + 1)),
                )
                .child(
                    SettingRow::new(
                        "phone",
                        "Phone",
                        "Last used 2 minutes ago. Added on 24 December",
                    )
                    .icon(Icon::Phone)
                    .control(Button::new("remove", "Remove").on_click(|_, _, _| {}))
                    .divider(false),
                )
                .child(
                    SettingRow::new("disabled", "Mac", "This computer")
                        .disabled(true)
                        .on_click(|_, _, _| panic!("disabled")),
                )
                .child(SettingRow::new(
                    "notification",
                    "A job has failed",
                    "“Your job failed”",
                ))
        }
    }

    #[test]
    fn settings_align_their_trailing_controls_and_only_focus_actions() {
        let count = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Light, 700., 220., |_, cx| {
            cx.new(|_| Settings(count.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let name = "VPS, On, 2 agents are working, Default";
            let vps = window.find_by_label(name);
            assert_eq!(vps.role(), Some(Role::Button));
            assert_eq!(vps.bounds().size, size(px(700.), px(52.)));
            assert_eq!(
                window.within("vps").find("title").bounds().origin.x,
                px(36.)
            );
            assert_eq!(
                window.within("vps").find("divider").bounds().origin.y,
                px(51.)
            );
            assert!(window.within("phone").try_find("divider").is_none());
            assert_eq!(
                window
                    .within("notification")
                    .find("title")
                    .bounds()
                    .origin
                    .x,
                px(0.)
            );
            assert_eq!(
                window.find_by_label("Remove").bounds().origin,
                point(px(624.), px(64.))
            );
            window.press("tab", cx);
            assert_eq!(window.find_by_label(name).focused(), Some(true));
            assert!(window.within("vps").try_find("divider").is_none());
            window.press("space", cx);
            window.within("vps").click("row", cx);
            window.within("disabled").click("row", cx);
            assert_eq!(count.get(), 2);
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Remove").focused(), Some(true));
            assert!(window.within("vps").try_find("divider").is_some());
        });
    }
}
