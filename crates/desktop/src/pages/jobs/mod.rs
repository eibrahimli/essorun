//! The page with all jobs, the chosen one and its runs.

mod detail;
mod run;
mod words;

use super::{Caption, Page};
use crate::dialogs::run_again::{Ways, run_again};
use detail::Detail;
use essorun_blocks::{
    button::Button,
    dialog::{DialogOverlay, DialogState},
    job_row::{JobRow, Runs},
    list_row::Symbol,
    look::{Icon, TextStyle, VisibleText, colours},
    menu::MenuState,
};
use essorun_core::{api::RunState, id::Id, permission::Permission};
use essorun_desktop::{
    daemon::{Key, MachineId},
    job_words,
    state::{AppState, Change, Machine},
    tabs::{Place, Tab},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, Div, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, ListAlignment, ListOffset, ListState,
    ParentElement, Pixels, Render, Role, StatefulInteractiveElement, Styled, Subscription,
    TestSupportExt as _, Window,
    base::{self, ElementExt as _},
    div, list,
    prelude::FluentBuilder as _,
    px,
};
use std::{collections::BTreeMap, rc::Rc};

/// In a narrower part, the list and one job take turns.
const SIDE_BY_SIDE: f32 = 720.;
const LIST_WIDTH: f32 = 441.;
const LEAST_LIST: f32 = 280.;
const ROW: f32 = 70.;

#[derive(Clone, PartialEq)]
enum Row {
    Job(Key),
    /// A machine whose jobs nobody knows yet.
    Unknown(MachineId),
}

pub struct JobsPage {
    state: Entity<AppState>,
    focus: FocusHandle,
    new_job: FocusHandle,
    back: FocusHandle,
    scroll: ListState,
    rows: Vec<Row>,
    row_focus: BTreeMap<Key, FocusHandle>,
    detail: Detail,
    /// A narrow part shows the chosen job instead of the list.
    show_detail: bool,
    chosen: (Option<Key>, Option<Id>),
    again: Entity<DialogState>,
    /// The menu behind the three dots, and the job that it belongs to.
    more: Entity<MenuState>,
    more_of: Option<Key>,
    /// The job and the run that the open question is about.
    asks: Option<(Key, Key)>,
    /// The failed run that the user last let start over, for the words beside it.
    started_from: Option<Id>,
    bounds: Bounds<Pixels>,
    _updates: [Subscription; 2],
}

impl Page for JobsPage {
    type Key = ();

    fn new(state: Entity<AppState>, _: (), window: &mut Window, cx: &mut Context<Self>) -> Self {
        let updates = cx.subscribe_in(&state, window, |page, _, change, window, cx| {
            match change {
                Change::Jobs | Change::Catalogue => {
                    page.follow_choice(cx);
                    page.check_question(window, cx);
                }
                Change::Layout => page.check_question(window, cx),
                Change::Operation(_) | Change::Time | Change::Settings(..) => {}
                Change::History(key, _) | Change::Session(key) if page.shows_run_of(key, cx) => {}
                _ => return,
            }
            cx.notify();
        });
        let chosen = choice(state.read(cx));
        let more = cx.new(|cx| MenuState::new(cx));
        let menu = cx.observe(&more, |_, _, cx| cx.notify());
        Self {
            focus: cx.focus_handle().tab_stop(true),
            new_job: cx.focus_handle(),
            back: cx.focus_handle(),
            scroll: ListState::new(0, ListAlignment::Top, px(ROW)),
            rows: Vec::new(),
            row_focus: BTreeMap::new(),
            detail: Detail::new(chosen.1.is_some(), cx),
            show_detail: chosen.1.is_some(),
            chosen,
            again: cx.new(|cx| DialogState::new(cx)),
            more,
            more_of: None,
            asks: None,
            started_from: None,
            bounds: Bounds::default(),
            _updates: [updates, menu],
            state,
        }
    }

    fn caption(_: &(), _: &AppState) -> Caption {
        Caption {
            title: "Jobs".into(),
            symbol: Symbol::icon(Icon::Clock, "Jobs"),
        }
    }

    fn focus(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn choice(state: &AppState) -> (Option<Key>, Option<Id>) {
    (state.chosen_job().cloned(), state.chosen_run().cloned())
}

impl JobsPage {
    fn wide(&self) -> bool {
        self.bounds.size.width >= px(SIDE_BY_SIDE)
    }

    fn list_width(&self) -> Pixels {
        (self.bounds.size.width * 0.375).clamp(px(LEAST_LIST), px(LIST_WIDTH))
    }

    /// Somebody else can choose, such as the list on the left of the window.
    fn follow_choice(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let now = choice(state);
        if now == self.chosen {
            return;
        }
        if now.0 != self.chosen.0 {
            // After a deletion, the next job is chosen, but nobody asked to see it.
            let before = self.chosen.0.as_ref();
            self.show_detail = before.is_some_and(|key| state.job(key).is_some());
            self.detail.another_job();
            self.started_from = None;
        }
        if now.1.is_some() {
            self.show_detail = true;
            self.detail.reveal = true;
        }
        self.chosen = now;
    }

    fn shows_run_of(&self, session: &Key, cx: &App) -> bool {
        let state = self.state.read(cx);
        let run = self.chosen_run_key(state);
        run.and_then(|run| state.run_session(&run)).as_ref() == Some(session)
    }

    fn chosen_run_key(&self, state: &AppState) -> Option<Key> {
        Some(Key {
            machine: state.chosen_job()?.machine.clone(),
            id: state.chosen_run()?.clone(),
        })
    }

    /// The choice of the user on this page, which needs no scrolling.
    fn choose(&mut self, job: Key, run: Option<Id>, cx: &mut Context<Self>) {
        if self.chosen.0.as_ref() != Some(&job) {
            self.detail.another_job();
            self.started_from = None;
        }
        self.chosen = (Some(job.clone()), run.clone());
        self.state
            .update(cx, |state, cx| state.choose_job(job, run, cx));
        cx.notify();
    }

    fn open_job(&mut self, job: Key, window: &mut Window, cx: &mut Context<Self>) {
        if self.chosen.0.as_ref() != Some(&job) {
            self.choose(job, None, cx);
        }
        self.show_detail = true;
        if !self.wide() {
            self.back.focus(window, cx);
        }
        cx.notify();
    }

    fn back_to_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_detail = false;
        if let Some(job) = self.chosen.0.clone() {
            let row = self.row_focus.get(&job).unwrap_or(&self.focus);
            row.focus(window, cx);
            self.choose(job, None, cx);
        }
    }

    fn sync_rows(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let jobs = state.jobs().into_iter().map(|row| Row::Job(row.key));
        let unknown = state
            .machines()
            .iter()
            .filter(|machine| machine.status.is_none() && !machine.asking)
            .map(|machine| Row::Unknown(machine.id.clone()));
        let rows: Vec<_> = jobs.chain(unknown).collect();
        if rows == self.rows {
            return;
        }
        self.row_focus
            .retain(|key, _| rows.contains(&Row::Job(key.clone())));
        let focus: Vec<_> = (rows.iter())
            .map(|row| match row {
                Row::Job(key) => {
                    let handle = self.row_focus.entry(key.clone());
                    Some(handle.or_insert_with(|| cx.focus_handle()).clone())
                }
                Row::Unknown(_) => None,
            })
            .collect();
        let top = self.scroll.logical_scroll_top();
        self.scroll.splice_focusable(0..self.rows.len(), focus);
        let _ = self.scroll.clone().with_uniform_item_height(px(ROW));
        self.scroll.scroll_to(top);
        self.rows = rows;
    }

    fn count(&self) -> usize {
        let jobs = self.rows.iter().filter(|row| matches!(row, Row::Job(_)));
        jobs.count()
    }

    fn list_pane(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = colours(cx);
        let count = self.count();
        let alone = !self.wide() || count == 0;
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(41.))
            .pl(px(18.))
            .pr(px(10.))
            .gap(px(8.))
            .border_b_1()
            .border_color(c.line)
            .child(
                div()
                    .id("jobs-heading")
                    .test_support()
                    .role(Role::Heading)
                    .aria_label(format!("Jobs {count}"))
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .child(TextStyle::Text13Strong.line("Jobs", c.text))
                    .child(TextStyle::Text13.line(count.to_string(), c.text_faint)),
            )
            .child(
                Button::new("jobs-new", "New job")
                    .track_focus(&self.new_job)
                    .on_click(cx.listener(|page, _, _, cx| {
                        page.state.update(cx, |state, cx| {
                            state.new_job(None, Place::Current, cx);
                        });
                    })),
            );
        let rows = div()
            .id("jobs-list")
            .test_support()
            .role(Role::List)
            .aria_label("Jobs")
            .relative()
            .flex_1()
            .min_h_0()
            .on_key_down(cx.listener(Self::move_focus))
            .child(
                list(self.scroll.clone(), cx.processor(Self::row))
                    .size_full()
                    .pt(px(5.))
                    .px(px(6.)),
            );
        div()
            .flex()
            .flex_col()
            .h_full()
            .min_w_0()
            .when(alone, |pane| pane.w_full())
            .when(!alone, |pane| {
                pane.flex_none()
                    .w(self.list_width())
                    .border_r_1()
                    .border_color(c.line)
            })
            .child(header)
            .children((count == 0).then(|| self.no_jobs(cx)))
            .child(base::Scrollbar::bind_scroll_parent(
                rows,
                Rc::new(self.scroll.clone()),
                base::ScrollbarAxis::Vertical,
            ))
    }

    fn no_jobs(&self, cx: &App) -> Div {
        let c = colours(cx);
        let machines = self.state.read(cx).machines();
        let known = machines.iter().any(|machine| machine.status.is_some());
        let asking = machines.iter().any(|machine| machine.asking);
        let (title, more) = if known {
            (
                "No jobs yet.",
                "A job starts an agent at the times that you choose.",
            )
        } else if asking {
            ("Loading jobs…", "")
        } else {
            ("Not connected yet.", "")
        };
        div()
            .flex_none()
            .px(px(18.))
            .pt(px(12.))
            .child(
                TextStyle::Text13
                    .line(title, c.text)
                    .id("no-jobs")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(title),
            )
            .child(
                TextStyle::Text12
                    .paragraph(more, c.text_quiet, Default::default())
                    .mt(px(3.)),
            )
    }

    fn row(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = colours(cx);
        let state = self.state.read(cx);
        let key = match &self.rows[index] {
            Row::Job(key) => key.clone(),
            Row::Unknown(id) => {
                let away = state.machine(id).and_then(Machine::away);
                let text = format!("{} Its jobs are not known.", away.unwrap_or_default());
                return TextStyle::Text12
                    .paragraph(text.clone(), c.text_quiet, Default::default())
                    .id(format!("jobs-unknown-{}", id.0))
                    .test_support()
                    .role(Role::Label)
                    .aria_label(text)
                    .px(px(12.))
                    .py(px(8.))
                    .into_any_element();
            }
        };
        let (Some(job), Some(machine)) = (state.job(&key), state.machine(&key.machine)) else {
            return div().h(px(ROW)).into_any_element();
        };
        let info = &job.info;
        let agent = words::agent(machine, &info.job.agent);
        let mut details = format!("{}, {agent} on {}", info.job.project, machine.name);
        if !machine.connected {
            details += ", not connected";
        }
        let runs = if info.last_runs.is_empty() {
            Runs::Empty("No runs yet".into())
        } else {
            let marks = info.last_runs.iter().rev().map(|run| {
                let name = job_words::run_state(run.state);
                (name.into(), job_words::run_mark(run.state))
            });
            Runs::Marks(marks.collect())
        };
        let chosen = self.chosen.0.as_ref() == Some(&key);
        let row = JobRow::new(
            format!("job-{}-{}", key.machine.0, key.id),
            info.job.name.clone(),
            details,
            job_words::next(machine, job, state.clock()),
            job_words::repeats(&info.job.schedule.repeat),
            runs,
        )
        .when(info.job.mode() == Permission::FullAccess, |row| {
            row.open_permission(Permission::FullAccess.name())
        })
        .selected(chosen)
        .track_focus(&self.row_focus[&key])
        .on_click(cx.listener(move |page, _, window, cx| page.open_job(key.clone(), window, cx)));
        div().pb(px(4.)).child(row).into_any_element()
    }

    fn move_focus(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let Some(focused) = window.focused(cx) else {
            return;
        };
        let keys: Vec<_> = (self.rows.iter().enumerate())
            .filter_map(|(index, row)| match row {
                Row::Job(key) => Some((index, &self.row_focus[key])),
                Row::Unknown(_) => None,
            })
            .collect();
        let Some(at) = keys.iter().position(|(_, focus)| **focus == focused) else {
            return;
        };
        let last = keys.len() - 1;
        let next = match event.keystroke.key.as_str() {
            "down" => (at + 1).min(last),
            "up" => at.saturating_sub(1),
            "home" => 0,
            "end" => last,
            _ => return,
        };
        let (index, focus) = keys[next];
        self.scroll.scroll_to_reveal_item(index);
        focus.focus(window, cx);
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    /// Asks how the open run should be done again.
    fn ask_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let run = self.chosen_run_key(self.state.read(cx));
        self.asks = self.chosen.0.clone().zip(run);
        // The button goes away with the failure, but the row of the run stays.
        self.detail.focus_open_run(&self.chosen.1, window, cx);
        self.again.update(cx, |dialog, cx| dialog.open(window, cx));
        cx.notify();
    }

    /// The question goes away with its run, its job or this page. Otherwise a window
    /// that nobody sees would keep the keys of the app.
    fn check_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let shown = (state.tabs().tree.parts()).any(|part| part.active() == &Tab::Jobs);
        let same = self.more_of == self.chosen.0;
        if self.more.read(cx).is_open() && !(shown && same) {
            self.more.update(cx, |menu, cx| menu.close(window, cx));
        }
        let Some((job, run)) = &self.asks else { return };
        let state = self.state.read(cx);
        let failed = state
            .find_run(run)
            .is_some_and(|run| run.state == RunState::Failed);
        let chosen = self.chosen.0.as_ref() == Some(job) && self.chosen.1.as_ref() == Some(&run.id);
        if !(shown && failed && chosen && state.job(job).is_some()) {
            self.close_question(window, cx);
        }
    }

    fn close_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asks = None;
        self.again.update(cx, |dialog, cx| dialog.close(window, cx));
        cx.notify();
    }

    fn again_overlay(&self, cx: &Context<Self>) -> Option<DialogOverlay> {
        let (job, run) = self.asks.as_ref()?;
        let state = self.state.read(cx);
        let info = state.find_run(run)?;
        let job = state.job(job)?;
        let ways = Ways {
            step: words::can_retry(info) && state.run_session(run).is_some(),
            uncommitted: info.commit.is_none(),
            busy: job.info.active_run.is_some(),
        };
        let answer = |all| {
            let page = cx.weak_entity();
            move |window: &mut Window, cx: &mut App| {
                _ = page.update(cx, |page, cx| page.again(all, window, cx));
            }
        };
        let name = VisibleText::new(&job.info.job.name).display();
        let page = cx.weak_entity();
        let dialog = run_again(&name, ways, answer(false), answer(true));
        let dialog = dialog.on_cancel(move |_, cx| {
            _ = page.update(cx, |page, _| page.asks = None);
        });
        Some(dialog.overlay(&self.again))
    }

    fn again(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        // The window takes only one answer.
        let Some((job, run)) = self.asks.clone() else {
            return;
        };
        self.close_question(window, cx);
        self.started_from = all.then(|| run.id.clone());
        self.state.update(cx, |state, cx| {
            if all {
                state.run_job(job, cx);
            } else {
                state.retry_run(run, cx);
            }
        });
    }
}

/// For buttons that start or stop work. The second half of a double click would
/// press the button that has just taken the place of the first one.
fn once(event: &ClickEvent) -> bool {
    event.click_count() < 2
}

/// Scrolls a list with the keys that move a page.
fn scroll_by_key(scroll: &ListState, key: &str) -> bool {
    let step = (scroll.viewport_bounds().size.height - px(32.)).max(px(32.));
    match key {
        "pageup" => scroll.scroll_by(-step),
        "pagedown" => scroll.scroll_by(step),
        "home" => scroll.scroll_to(ListOffset::default()),
        "end" => scroll.scroll_to_end(),
        "up" => scroll.scroll_by(px(-32.)),
        "down" => scroll.scroll_by(px(32.)),
        _ => return false,
    }
    true
}

impl Render for JobsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_rows(cx);
        self.sync_detail(cx);
        let page = cx.weak_entity();
        let measured = self.bounds;
        let (wide, any) = (self.wide(), self.count() > 0);
        let known = measured.size.width > px(0.);
        let detail = any && (wide || self.show_detail);
        div()
            .id("jobs-page")
            .role(Role::Group)
            .aria_label("Jobs")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .overflow_hidden()
            .on_key_down(cx.listener(move |page, event: &KeyDownEvent, window, cx| {
                let scroll = if detail {
                    &page.detail.scroll
                } else {
                    &page.scroll
                };
                if !event.keystroke.modifiers.modified()
                    && scroll_by_key(scroll, &event.keystroke.key)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_prepaint(move |bounds, window, cx| {
                if bounds == measured {
                    return;
                }
                let page = page.clone();
                window.defer(cx, move |_, cx| {
                    _ = page.update(cx, |page, cx| {
                        page.bounds = bounds;
                        cx.notify();
                    });
                });
            })
            .when(known && (wide || !detail), |view| {
                view.child(self.list_pane(cx))
            })
            .when(known && detail, |view| view.child(self.detail_pane(cx)))
            .children(self.again_overlay(cx))
            .children(self.more_overlay(cx))
    }
}

#[cfg(all(test, feature = "example"))]
mod tests;
