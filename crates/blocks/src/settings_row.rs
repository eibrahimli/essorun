//! An entry in the settings navigation.

use crate::{
    button::{Click, on_click},
    list_row::list_button,
    look::{Icon, TextStyle, colours},
};
use gpui::{
    App, ClickEvent, ElementId, FocusHandle, IntoElement, ParentElement, RenderOnce, SharedString,
    Styled, Window, prelude::FluentBuilder as _, px,
};

/// A 28-point row with a page icon and title.
#[derive(IntoElement)]
pub struct SettingsRow {
    id: ElementId,
    label: SharedString,
    icon: Icon,
    selected: bool,
    disabled: bool,
    focus: Option<FocusHandle>,
    click: Option<Click>,
}

impl SettingsRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: Icon) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon,
            selected: false,
            disabled: false,
            focus: None,
            click: None,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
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

impl RenderOnce for SettingsRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &colours(cx);
        let (style, colour) = if self.disabled {
            (TextStyle::Text12, c.text_faint)
        } else if self.selected {
            (TextStyle::Text12Medium, c.text)
        } else {
            (TextStyle::Text12, c.text_quiet)
        };
        let button = list_button(
            self.id,
            self.label.clone(),
            c,
            10.,
            self.selected,
            self.disabled,
        )
        .when_some(self.focus, |row, focus| row.track_focus(&focus))
        .child(self.icon.at(14., colour))
        .child(style.line(self.label, colour).min_w_0().ml(px(10.)));
        on_click(button, self.click)
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, InteractiveElement, Render, Role, div, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Settings(Rc<Cell<usize>>);

    impl Render for Settings {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div()
                .id("settings")
                .tab_group()
                .w(px(200.))
                .px(px(8.))
                .pt(px(14.))
                .child(
                    SettingsRow::new("machines", "Machines", Icon::Server)
                        .selected(true)
                        .on_click(move |_, _, _| count.set(count.get() + 1)),
                )
                .child(
                    SettingsRow::new("look", "Look", Icon::Contrast)
                        .disabled(true)
                        .on_click(|_, _, _| panic!("disabled")),
                )
        }
    }

    #[test]
    fn settings_exposes_the_selected_page_and_ignores_disabled_pages() {
        let count = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Dark, 200., 100., |_, cx| {
            cx.new(|_| Settings(count.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let page = window.find_by_label("Machines");
            assert_eq!(page.role(), Some(Role::Button));
            assert_eq!(page.bounds().origin, point(px(8.), px(14.)));
            assert_eq!(page.bounds().size, size(px(184.), px(28.)));
            assert_eq!(page.selected(), Some(true));
            window.press("tab", cx);
            window.press("enter", cx);
            window.click("machines", cx);
            window.click("look", cx);
            assert_eq!(count.get(), 2);
        });
    }
}
