//! A selectable row with a schedule and recent run results.

use crate::{
    button::Click,
    look::{Icon, TextStyle, colours},
    status::{State, Status},
    table_row::page_button,
};
use gpui::{
    App, ClickEvent, ElementId, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px, relative,
};

/// The recent run marks, or the text to show when there are none.
pub enum Runs {
    Marks(Vec<(SharedString, State)>),
    Empty(SharedString),
}

/// A job's title, details, next time and schedule.
#[derive(IntoElement)]
pub struct JobRow {
    id: ElementId,
    title: SharedString,
    details: SharedString,
    next: SharedString,
    schedule: SharedString,
    runs: Runs,
    permission: Option<SharedString>,
    selected: bool,
    disabled: bool,
    click: Option<Click>,
    focus: Option<FocusHandle>,
}

impl JobRow {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        details: impl Into<SharedString>,
        next: impl Into<SharedString>,
        schedule: impl Into<SharedString>,
        runs: Runs,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            details: details.into(),
            next: next.into(),
            schedule: schedule.into(),
            runs,
            permission: None,
            selected: false,
            disabled: false,
            click: None,
            focus: None,
        }
    }

    /// Shows the name of Full access in yellow, with an open lock.
    pub fn open_permission(mut self, permission: impl Into<SharedString>) -> Self {
        self.permission = Some(permission.into());
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Lets the parent list move focus between rows with the arrow keys.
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

impl RenderOnce for JobRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let text = if self.disabled { c.text_faint } else { c.text };
        let free = if self.disabled {
            c.text_faint
        } else {
            c.needs_you_text
        };
        let quiet = if self.disabled {
            c.text_faint
        } else {
            c.text_quiet
        };
        let label = [&self.title, &self.details, &self.next, &self.schedule]
            .into_iter()
            .chain(self.permission.iter())
            .chain(match &self.runs {
                Runs::Marks(marks) => marks.iter().map(|(name, _)| name).collect::<Vec<_>>(),
                Runs::Empty(name) => vec![name],
            })
            .map(|part| part.as_ref())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let runs = div()
            .flex()
            .gap(px(6.))
            .items_center()
            .h(px(14.))
            .min_w_0()
            .overflow_hidden();
        let runs = match self.runs {
            Runs::Marks(marks) => {
                runs.children(marks.into_iter().enumerate().map(|(index, (name, state))| {
                    let state = if self.disabled { State::Quiet } else { state };
                    Status::new(("run", index), name, state)
                }))
            }
            Runs::Empty(message) => runs.child(TextStyle::Text11.line(message, c.text_faint)),
        };
        let background = if self.selected { c.selected } else { c.raised };
        page_button(
            self.id,
            label.into(),
            &c,
            self.disabled,
            self.click,
            background,
        )
        .aria_selected(self.selected)
        .when_some(self.focus, |row, focus| row.track_focus(&focus))
        .when(self.selected, |row| row.bg(c.selected))
        .w_full()
        .h(px(66.))
        .rounded(px(8.))
        .px(px(11.))
        .child(
            div()
                .flex()
                .flex_col()
                .size_full()
                .min_w_0()
                .pt(px(7.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            TextStyle::Text12Medium
                                .line(self.title, text)
                                .id("title")
                                .test_support(),
                        )
                        .child(
                            TextStyle::Text12
                                .line(self.next, text)
                                .max_w(relative(0.45)),
                        ),
                )
                .child(
                    div()
                        .mt(px(1.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(TextStyle::Text12.line(self.details, quiet))
                        .when_some(self.permission, |row, permission| {
                            row.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.))
                                    .min_w_0()
                                    .max_w(relative(0.45))
                                    .child(Icon::Unlock.at(14., free))
                                    .child(
                                        TextStyle::Text12Strong
                                            .line(permission, free)
                                            .id("permission")
                                            .test_support(),
                                    ),
                            )
                        }),
                )
                .child(
                    div()
                        .mt(px(2.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(runs)
                        .child(
                            TextStyle::Text11
                                .line(self.schedule, c.text_faint)
                                .max_w(relative(0.45)),
                        ),
                ),
        )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, Role,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Jobs(Rc<Cell<u32>>);

    impl Render for Jobs {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div()
                .id("jobs")
                .tab_group()
                .child(
                    JobRow::new(
                        "job",
                        "Update packages",
                        "shop, Codex on VPS",
                        "Tomorrow 04:00",
                        "Every day",
                        Runs::Marks(vec![
                            ("Passed".into(), State::Passed),
                            ("Failed".into(), State::Failed),
                        ]),
                    )
                    .selected(true)
                    .open_permission("YOLO")
                    .on_click(move |_, _, _| count.set(count.get() + 1)),
                )
                .child(
                    JobRow::new(
                        "disabled",
                        "Move old invoices",
                        "billing, Codex on VPS",
                        "Tomorrow 22:00",
                        "Once",
                        Runs::Empty("No runs yet".into()),
                    )
                    .disabled(true)
                    .on_click(|_, _, _| panic!("disabled")),
                )
        }
    }

    #[test]
    fn selected_job_names_its_permission_and_runs_and_can_be_opened() {
        let count = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Light, 428., 140., |_, cx| {
            cx.new(|_| Jobs(count.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let job = window.find("job");
            assert_eq!(job.role(), Some(Role::Button));
            assert_eq!(job.selected(), Some(true));
            assert_eq!(job.label(), Some("Update packages, shop, Codex on VPS, Tomorrow 04:00, Every day, YOLO, Passed, Failed"));
            assert_eq!(job.bounds().size.height, px(66.));
            assert_eq!(window.within("job").find("title").bounds().origin.x, px(12.));
            let permission = window.find("permission").bounds().origin;
            assert!((permission.x - px(146.)).abs() <= px(1.), "{permission:?}");
            let passed = window.find_by_label("Passed");
            assert_eq!(passed.role(), Some(Role::Image));
            assert!((passed.bounds().origin.y - px(45.)).abs() <= px(1.));
            assert!((window.find_by_label("Failed").bounds().origin.x - px(32.)).abs() <= px(1.));
            assert!(window.find("disabled").label().unwrap().ends_with("No runs yet"));
            window.press("tab", cx);
            assert!(window.find("job").focused().unwrap());
            window.press("enter", cx);
            window.click("job", cx);
            window.click("disabled", cx);
            assert_eq!(count.get(), 2);
        });
    }
}
