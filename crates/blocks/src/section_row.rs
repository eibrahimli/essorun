//! Group headings and quiet messages for the left list.

use crate::{
    button::{Click, on_click},
    list_row::{list_button, row_text},
    look::{Icon, TextStyle, colours},
};
use gpui::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled,
    TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};

/// A heading with an optional count or trailing action, or a quiet message.
#[derive(IntoElement)]
pub struct SectionRow {
    id: ElementId,
    title: SharedString,
    count: Option<SharedString>,
    action: Option<AnyElement>,
    quiet: bool,
}

impl SectionRow {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            count: None,
            action: None,
            quiet: false,
        }
    }

    pub fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }

    pub fn count(mut self, count: impl Into<SharedString>) -> Self {
        self.count = Some(count.into());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }
}

impl RenderOnce for SectionRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &colours(cx);
        let (style, colour) = if self.quiet {
            (TextStyle::Text13, c.text_faint)
        } else {
            (TextStyle::Text13Strong, c.text)
        };
        let name = match &self.count {
            Some(count) => format!("{} {count}", self.title).into(),
            None => self.title.clone(),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .min_w_0()
            .h(px(28.))
            .pl(px(14.))
            .pr(px(9.))
            .gap(px(6.))
            .child(
                style
                    .line(self.title, colour)
                    .min_w_0()
                    .id(self.id)
                    .test_support()
                    .role(if self.quiet {
                        Role::Label
                    } else {
                        Role::Heading
                    })
                    .aria_label(name),
            )
            .when_some(self.count, |row, count| {
                row.child(
                    TextStyle::Text13
                        .line(count, c.text_faint)
                        .max_w(gpui::relative(0.5)),
                )
            })
            .when_some(self.action, |row, action| {
                row.child(div().flex_1()).child(action)
            })
    }
}

/// A selectable shortcut between two sections of the list.
#[derive(IntoElement)]
pub struct SectionLink {
    id: ElementId,
    title: SharedString,
    detail: SharedString,
    icon: Icon,
    selected: bool,
    disabled: bool,
    focus: Option<FocusHandle>,
    click: Option<Click>,
}

impl SectionLink {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        icon: Icon,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            detail: detail.into(),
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

impl RenderOnce for SectionLink {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &colours(cx);
        let colour = if self.disabled { c.text_faint } else { c.text };
        let button = list_button(
            self.id,
            self.title.clone(),
            c,
            8.,
            self.selected,
            self.disabled,
        )
        .aria_description(self.detail.clone())
        .when_some(self.focus, |row, focus| row.track_focus(&focus))
        .child(self.icon.at(14., colour))
        .children(row_text(
            TextStyle::Text13Strong,
            self.title,
            colour,
            Some(self.detail),
            c,
            false,
        ));
        div()
            .flex_none()
            .border_y_1()
            .border_color(c.line)
            .py(px(4.))
            .px(px(6.))
            .child(on_click(button, self.click))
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

    struct Sections(Rc<Cell<usize>>);

    impl Render for Sections {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let jobs = self.0.clone();
            div()
                .id("sections")
                .tab_group()
                .child(SectionRow::new("needs-you", "Needs you").count("4"))
                .child(SectionRow::new("nothing-needs-you", "Nothing needs you").quiet(true))
                .child(
                    SectionLink::new("jobs", "Jobs", "next 17:00", Icon::Clock)
                        .on_click(move |_, _, _| jobs.set(jobs.get() + 1)),
                )
                .child(
                    SectionRow::new("projects", "Projects").action(IconButton::new(
                        "add",
                        "Add project",
                        Icon::Plus,
                    )),
                )
                .child(SectionRow::new("no-projects", "No projects yet").quiet(true))
                .child(
                    SectionLink::new("later", "Later", "next 17:00", Icon::Clock)
                        .disabled(true)
                        .on_click(|_, _, _| panic!("disabled link")),
                )
        }
    }

    #[test]
    fn the_jobs_link_sits_between_the_named_sections() {
        let count = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Light, 264., 160., |_, cx| {
            cx.new(|_| Sections(count.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find_by_label("Needs you 4").role(),
                Some(Role::Heading)
            );
            assert_eq!(
                window.find_by_label("No projects yet").role(),
                Some(Role::Label)
            );
            let jobs = window.find_by_label("Jobs");
            assert_eq!(jobs.role(), Some(Role::Button));
            assert_eq!(jobs.bounds().origin, point(px(6.), px(61.)));
            assert_eq!(jobs.bounds().size, size(px(252.), px(28.)));
            assert_eq!(
                window.find_by_label("Add project").bounds().center().x,
                px(243.)
            );
            window.press("tab", cx);
            window.press("enter", cx);
            window.click("jobs", cx);
            assert_eq!(window.find("later").selected(), Some(false));
            window.click("later", cx);
            assert_eq!(count.get(), 2);
        });
    }
}
