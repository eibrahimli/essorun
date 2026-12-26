//! The list on the left: "Needs you", the jobs, the projects with their
//! sessions, and the machines.

use super::blocks::{Mark, icon, text};
use super::drag::{Dragged, Preview};
use super::sessions::{INVOICES, LOGIN, PROJECTS, SESSIONS, Session};
use crate::look::colours;
use gpui_kit::{
    App, AppContext as _, Context, Div, EventEmitter, FontWeight, IntoElement, ParentElement,
    Render, Styled, TestSupportExt as _, Window, base::dock::AnyDrag, div, prelude::*, px,
};

pub const WIDTH: f32 = 264.;

pub enum Choice {
    Session(usize),
    NewSession,
}

pub struct Sidebar {
    /// The session that the user worked in last.
    pub selected: Option<usize>,
    open_projects: [bool; PROJECTS.len()],
    /// The session whose row is dragged now.
    pub dragged: Option<usize>,
}

impl EventEmitter<Choice> for Sidebar {}

/// A row under "Needs you". The two jobs are not sessions.
struct Need {
    session: Option<usize>,
    title: &'static str,
    mark: Mark,
    since: &'static str,
}

const NEEDS: [Need; 4] = [
    Need {
        session: Some(LOGIN),
        title: SESSIONS[LOGIN].title,
        mark: Mark::NeedsYou,
        since: "2 min",
    },
    Need {
        session: Some(INVOICES),
        title: SESSIONS[INVOICES].title,
        mark: Mark::NeedsYou,
        since: "9 min",
    },
    Need {
        session: None,
        title: "Update packages",
        mark: Mark::Failed,
        since: "failed 04:12",
    },
    Need {
        session: None,
        title: "Run tests and fix errors",
        mark: Mark::Passed,
        since: "passed 07:21",
    },
];

/// The small text in a row.
fn detail(words: &'static str, cx: &App) -> Div {
    text(12., colours(cx).text_faint, words).top(px(-0.5))
}

impl Sidebar {
    pub fn new() -> Self {
        Self {
            selected: None,
            open_projects: [true, true, true, false],
            dragged: None,
        }
    }

    pub fn select(&mut self, session: Option<usize>, cx: &mut Context<Self>) {
        if self.selected != session {
            self.selected = session;
            cx.notify();
        }
    }

    fn row(&self, id: (&'static str, usize)) -> gpui_kit::Stateful<gpui_kit::Div> {
        div()
            .id(id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(28.))
            .mx(px(6.))
            .pr(px(7.5))
            .rounded(px(6.))
            .cursor_pointer()
    }

    fn head(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        div()
            .flex_none()
            .h(px(68.))
            .child(
                // macOS draws its three buttons to the left of this icon.
                div()
                    .relative()
                    .h(px(34.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr(px(14.))
                    .child(crate::app::titlebar_space().absolute().inset_0())
                    .child(icon("list-panel", 16., colours.text_quiet)),
            )
            .child(
                div()
                    .id("new-session")
                    .test_support()
                    .absolute()
                    .top(px(40.))
                    .left(px(8.))
                    .w(px(248.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .pl(px(7.))
                    .pr(px(9.))
                    .border_1()
                    .border_color(colours.line)
                    .rounded(px(8.))
                    .cursor_pointer()
                    .child(icon("plus-small", 14., colours.text))
                    .child(
                        text(13., colours.text, "New session")
                            .font_weight(FontWeight::MEDIUM)
                            .ml(px(7.)),
                    )
                    .child(div().flex_1())
                    .child(text(11., colours.text_faint, "⌘N"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Choice::NewSession))),
            )
    }

    fn needs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        let rows = NEEDS.iter().enumerate().map(|(index, need)| {
            let row = self
                .row(("need", index))
                .test_support()
                .pl(px(8.))
                .child(need.mark)
                .child(text(13., colours.text, need.title).ml(px(7.)))
                .child(div().flex_1())
                .child(detail(need.since, cx));
            match need.session {
                Some(session) => self
                    .draggable(row, session, cx)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Choice::Session(session)))),
                None => row,
            }
        });
        div()
            .flex_none()
            .pt(px(10.))
            .pb(px(7.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .pl(px(14.))
                    .gap(px(7.))
                    .child(text(13., colours.text, "Needs you").font_weight(FontWeight::SEMIBOLD))
                    .child(detail("4", cx)),
            )
            .children(rows)
    }

    fn jobs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        div()
            .flex_none()
            .h(px(38.))
            .py(px(4.))
            .border_y_1()
            .border_color(colours.line)
            .child(
                self.row(("jobs", 0))
                    .pl(px(8.))
                    .child(icon("clock", 14., colours.text))
                    .child(
                        text(13., colours.text, "Jobs")
                            .font_weight(FontWeight::MEDIUM)
                            .ml(px(7.)),
                    )
                    .child(div().flex_1())
                    .child(detail("next 17:00", cx)),
            )
    }

    fn projects(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        let mut rows = Vec::new();
        for (index, project) in PROJECTS.into_iter().enumerate() {
            let open = self.open_projects[index];
            let chevron = if open {
                "chevron-down"
            } else {
                "chevron-right"
            };
            rows.push(
                self.row(("project", index))
                    .test_support()
                    .pl(px(6.))
                    .child(icon(chevron, 14., colours.text_quiet))
                    .child(
                        text(13., colours.text, project)
                            .font_weight(FontWeight::MEDIUM)
                            .ml(px(5.)),
                    )
                    .on_click(cx.listener(move |list, _, _, cx| {
                        list.open_projects[index] ^= true;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if open {
                let sessions = SESSIONS.iter().filter(|session| session.project == project);
                rows.extend(sessions.map(|session| self.session(session, cx).into_any_element()));
            }
        }
        div()
            .id("projects")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pt(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(28.))
                    .pl(px(14.))
                    .pr(px(14.))
                    .child(text(13., colours.text, "Projects").font_weight(FontWeight::SEMIBOLD))
                    .child(icon("plus-small", 14., colours.text_quiet)),
            )
            .children(rows)
    }

    fn session(&self, session: &Session, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colours = colours(cx);
        let id = session.id;
        let dragged = self.dragged == Some(id);
        let title = if session.mark == Mark::Quiet {
            colours.text_quiet
        } else {
            colours.text
        };
        let row = self
            .row(("session", id))
            .test_support()
            .pl(px(25.))
            .when(self.selected == Some(id), |row| row.bg(colours.selected))
            .child(session.mark)
            .child(text(13., title, session.title).ml(px(7.)))
            .child(div().flex_1())
            .child(detail(session.machine, cx))
            .when(dragged, |row| {
                row.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(colours.text_faint),
                )
            });
        self.draggable(row, id, cx)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Choice::Session(id))))
    }

    fn draggable<E: StatefulInteractiveElement>(
        &self,
        row: E,
        session: usize,
        cx: &Context<Self>,
    ) -> E {
        let list = cx.weak_entity();
        row.on_drag(AnyDrag::new(Dragged(session)), move |_, offset, _, cx| {
            _ = list.update(cx, |list, cx| {
                list.dragged = Some(session);
                cx.notify();
            });
            let session = &SESSIONS[session];
            cx.new(|_| Preview::new(Some(session.mark), session.title, offset))
        })
    }

    fn machines(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        let machines = [
            ("machine", "VPS", "2 working"),
            ("computer", "Mac", "1 working"),
        ];
        div()
            .relative()
            .flex_none()
            .h(px(64.))
            .pt(px(3.))
            .border_t_1()
            .border_color(colours.line)
            .children(machines.map(|(kind, name, work)| {
                div()
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .pl(px(14.))
                    .child(icon(kind, 14., colours.text_quiet))
                    .child(text(13., colours.text, name).ml(px(7.)))
                    .child(detail(work, cx).ml(px(7.)))
            }))
            .child(
                icon("settings", 16., colours.text_quiet)
                    .absolute()
                    .top(px(23.))
                    .left(px(233.)),
            )
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.dragged = self.dragged.filter(|_| cx.has_active_drag());
        let colours = colours(cx);
        div()
            .id("list")
            .test_support()
            .relative()
            .flex()
            .flex_col()
            .w(px(WIDTH))
            .h_full()
            .bg(colours.list_background)
            .child(self.head(cx))
            .child(self.needs(cx))
            .child(self.jobs(cx))
            .child(self.projects(cx))
            .child(self.machines(cx))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(1.))
                    .bg(colours.line),
            )
    }
}
