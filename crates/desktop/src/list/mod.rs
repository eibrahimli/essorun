//! The list on the left of the window.

mod actions;
#[cfg(all(test, feature = "example"))]
pub(crate) mod tests;
pub(crate) mod unsent;

use crate::{app::titlebar_space, pages, parts::empty};
use essorun_blocks::{
    drag::DragLabel,
    icon_button::IconButton,
    list_row::{ListRow, Symbol},
    look::{Icon, colours},
    machine_row::{MachineRow, MachineRows},
    menu::MenuState,
    new_session_row::NewSessionRow,
    project_row::ProjectRow,
    section_row::{SectionLink, SectionRow},
};
use essorun_core::{
    api::{RunState, SessionState},
    id::Id,
};
use essorun_desktop::{
    daemon::{Failure, Key},
    job_words,
    local::Local,
    state::{AppState, Change, Machine, Need, Operation, SessionRow},
    tabs::{DragTab, Place, Tab},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, ListAlignment, ListOffset, ListState, ParentElement, Render, Styled,
    Subscription, TestSupportExt as _, WeakEntity, Window, div, list, prelude::FluentBuilder as _,
    px,
};
use std::collections::BTreeMap;

pub const WIDTH: f32 = 264.;
const ROW_HEIGHT: f32 = 28.;
const ROW_INSET: f32 = 6.;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Row {
    Needs,
    NothingNeedsYou,
    NotConnected,
    Need(Key),
    Run { key: Key, job: Id },
    Jobs,
    Projects,
    Empty,
    Project(String),
    Session(Key),
}

impl Row {
    fn session(&self) -> Option<&Key> {
        match self {
            Self::Need(key) | Self::Session(key) => Some(key),
            _ => None,
        }
    }

    fn focusable(&self) -> bool {
        matches!(
            self,
            Self::Need(_) | Self::Session(_) | Self::Project(_) | Self::Run { .. } | Self::Jobs
        )
    }
}

/// What the user has to know after an action in the list.
enum Notice {
    Failed(Operation),
    Deleted(Operation),
}

pub struct List {
    state: Entity<AppState>,
    menu: Entity<MenuState>,
    menu_row: Option<Row>,
    unsent: Entity<unsent::Unsent>,
    rename: Option<actions::Rename>,
    /// The row that the list keeps for the name field.
    renamed: Option<Row>,
    rename_drafts: BTreeMap<Key, String>,
    notice: Option<Notice>,
    dragged: Option<Row>,
    scroll: ListState,
    rows: Vec<Row>,
    focus: BTreeMap<Row, FocusHandle>,
    selected: Option<Key>,
    needs: usize,
    refresh_rows: bool,
    _updates: Subscription,
    _menu_updates: Subscription,
}

impl List {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let updates = cx.subscribe(&state, |this, _, change, cx| {
            match change {
                Change::Catalogue | Change::Time => this.refresh_rows = true,
                Change::Layout => {}
                Change::Operation(operation) => this.operation(operation, cx),
                _ => return,
            }
            cx.notify();
        });
        let menu = cx.new(|cx| MenuState::new(cx));
        let menu_updates = cx.observe(&menu, |_, _, cx| cx.notify());
        let unsent = cx.new(|cx| unsent::Unsent::new(state.clone(), cx));
        Self {
            state,
            menu,
            menu_row: None,
            unsent,
            rename: None,
            renamed: None,
            rename_drafts: BTreeMap::new(),
            notice: None,
            dragged: None,
            scroll: ListState::new(0, ListAlignment::Top, px(ROW_HEIGHT)),
            rows: Vec::new(),
            focus: BTreeMap::new(),
            selected: None,
            needs: 0,
            refresh_rows: true,
            _updates: updates,
            _menu_updates: menu_updates,
        }
    }

    fn update_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.refresh_rows {
            return;
        }
        self.refresh_rows = false;
        self.forget_old_actions(cx);
        let focused = window.focused(cx);
        let mut last = self
            .rows
            .iter()
            .find(|row| focused.is_some() && self.focus.get(row) == focused.as_ref())
            .or(self.menu_row.as_ref())
            .cloned();
        let state = self.state.read(cx);
        if let Some(rename) = self.rename.take_if(|rename| {
            rename
                .row
                .session()
                .is_none_or(|key| state.session(key).is_none())
        }) {
            self.focus[&rename.row].focus(window, cx);
            last = Some(rename.row);
        }
        let renamed = self.rename.as_ref().map(|rename| rename.row.clone());
        let mut rows = self.current_rows(renamed.as_ref(), cx);
        if let Some(row) = renamed.as_ref().filter(|row| !rows.contains(row)) {
            let old = self.rows.iter().position(|item| item == row).unwrap_or(0);
            let before = self.rows[..old]
                .iter()
                .rev()
                .find_map(|row| rows.iter().position(|item| item == row));
            rows.insert(before.map_or(0, |at| at + 1), row.clone());
        }
        if rows == self.rows && renamed == self.renamed {
            return;
        }
        self.renamed = renamed;
        if let Some(key) = &self.selected {
            let selected = Row::Session(key.clone());
            if rows.contains(&selected) && !self.rows.contains(&selected) {
                self.selected = None;
            }
        }
        let at = self.scroll.logical_scroll_top();
        let top = self
            .rows
            .get(at.item_ix)
            .and_then(|row| rows.iter().position(|item| item == row));
        let mut old = std::mem::take(&mut self.focus);
        if let Some(gone) = last.filter(|row| !rows.contains(row))
            && let Some(next) = self.neighbour(&gone, &rows)
            && let Some(focus) = old.remove(&gone)
        {
            old.insert(next, focus);
        }
        self.focus = rows
            .iter()
            .filter(|row| row.focusable())
            .map(|row| {
                let focus = old.remove(row).unwrap_or_else(|| cx.focus_handle());
                (row.clone(), focus)
            })
            .collect();
        let handles = rows.iter().map(|row| match &self.rename {
            Some(rename) if rename.row == *row => Some(rename.focus(cx)),
            _ => self.focus.get(row).cloned(),
        });
        self.scroll.splice_focusable(0..self.rows.len(), handles);
        self.scroll = self.scroll.clone().with_uniform_item_height(px(ROW_HEIGHT));
        if let Some(item_ix) = top {
            self.scroll.scroll_to(ListOffset { item_ix, ..at });
        }
        self.rows = rows;
    }

    fn current_rows(&mut self, renamed: Option<&Row>, cx: &App) -> Vec<Row> {
        let state = self.state.read(cx);
        let needs = state.needs_you();
        self.needs = needs.len();
        let connected = state.machines().iter().all(|machine| machine.connected);
        let asking = state
            .machines()
            .iter()
            .any(|machine| machine.asking && machine.failure.is_none());
        let mut rows = vec![Row::Needs];
        rows.extend(needs.iter().map(|need| match need {
            Need::Session(row) => Row::Need(row.key.clone()),
            Need::Run { machine, job, run } => Row::Run {
                key: Key {
                    machine: machine.id.clone(),
                    id: run.id.clone(),
                },
                job: job.info.job.id.clone(),
            },
        }));
        if needs.is_empty() && !matches!(renamed, Some(Row::Need(_))) {
            if connected {
                rows.push(Row::NothingNeedsYou);
            } else if !asking {
                rows.push(Row::NotConnected);
            }
        }
        rows.extend([Row::Jobs, Row::Projects]);
        let projects = state.projects();
        if projects.is_empty() && connected {
            rows.push(Row::Empty);
        }
        for project in projects {
            rows.push(Row::Project(project.name.to_owned()));
            if !project.folded {
                rows.extend(
                    project
                        .sessions
                        .into_iter()
                        .map(|row| Row::Session(row.key.clone())),
                );
            }
        }
        rows
    }

    /// The nearest row of the list that stays when this one goes.
    fn neighbour(&self, gone: &Row, rows: &[Row]) -> Option<Row> {
        let at = self.rows.iter().position(|row| row == gone)?;
        self.rows[at + 1..]
            .iter()
            .chain(self.rows[..at].iter().rev())
            .find(|row| row.focusable() && rows.contains(row))
            .cloned()
    }

    fn select_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Tab::Session(key) | Tab::ChangedFiles(key)) =
            self.state.read(cx).tabs().active_part().active()
        else {
            self.selected = None;
            return;
        };
        if self.selected.as_ref() != Some(key) {
            self.selected = Some(key.clone());
            if self.scroll.viewport_bounds().size.height > px(0.) {
                self.reveal_selected();
            } else {
                cx.on_next_frame(window, |list, _, cx| {
                    list.reveal_selected();
                    cx.notify();
                });
            }
        }
    }

    fn reveal_selected(&self) {
        if let Some(key) = &self.selected {
            let at = self
                .rows
                .iter()
                .position(|row| matches!(row, Row::Session(id) if id == key))
                .or_else(|| {
                    self.rows
                        .iter()
                        .position(|row| matches!(row, Row::Need(id) if id == key))
                });
            if let Some(index) = at {
                let viewport = self.scroll.viewport_bounds();
                if self.scroll.bounds_for_item(index).is_none_or(|bounds| {
                    bounds.top() < viewport.top() || bounds.bottom() > viewport.bottom()
                }) {
                    self.scroll.scroll_to_reveal_item(index);
                }
            }
        }
    }

    fn move_focus(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let down = match event.keystroke.key.as_str() {
            "down" => true,
            "up" => false,
            _ => return,
        };
        let Some(focused) = window.focused(cx) else {
            return;
        };
        let Some(index) = self
            .rows
            .iter()
            .position(|row| self.focus.get(row) == Some(&focused))
        else {
            return;
        };
        let next = if down {
            (index + 1..self.rows.len()).find(|&at| self.rows[at].focusable())
        } else {
            (0..index).rev().find(|&at| self.rows[at].focusable())
        };
        if let Some(next) = next {
            self.scroll.scroll_to_reveal_item(next);
            self.focus[&self.rows[next]].focus(window, cx);
            cx.notify();
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn session_row(
        &self,
        id: &Row,
        row: &SessionRow,
        title: String,
        detail: String,
        owner: &WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let nested = matches!(id, Row::Session(_));
        let info = &row.session.info;
        let symbol = pages::mark(info.state);
        let tab = Tab::Session(row.key.clone());
        let element = ListRow::new(
            format!(
                "{}-session-{}-{}",
                if nested { "project" } else { "need" },
                row.key.machine.0,
                row.key.id
            ),
            title.clone(),
            symbol.clone(),
        )
        .detail(detail)
        .when(!nested && info.state == SessionState::Failed, |element| {
            element.spoken_detail(row.short_time(self.state.read(cx).clock()))
        })
        .nested(nested)
        .quiet(!row.open() && info.state != SessionState::Failed)
        .selected(nested && self.selected.as_ref() == Some(&row.key))
        .outlined(
            self.dragged.as_ref() == Some(id)
                || (self.menu_row.as_ref() == Some(id) && self.menu.read(cx).is_open()),
        )
        .track_focus(&self.focus[id]);

        if let Some(rename) = self.rename.as_ref().filter(|rename| &rename.row == id) {
            return rename.element();
        }

        let action = self.state.clone();
        let list = owner.clone();
        let menu_list = list.clone();
        let menu_row = id.clone();
        let drag_row = id.clone();
        let drag = DragTab {
            tab: tab.clone(),
            from: None,
        };
        element
            .on_click(move |_, _, cx| {
                action.update(cx, |state, cx| {
                    state.open_tab(tab.clone(), Place::Current, cx)
                });
            })
            .when(info.run.is_none(), |row| {
                row.on_context_menu(move |position, window, cx| {
                    let _ = menu_list.update(cx, |list, cx| {
                        list.open_menu(&menu_row, position, window, cx)
                    });
                })
            })
            .on_drag(drag, move |_, offset, _, cx| {
                let _ = list.update(cx, |list, cx| {
                    list.dragged = Some(drag_row.clone());
                    cx.notify();
                });
                cx.new(|_| DragLabel::new(title.clone(), symbol.clone(), offset))
            })
            .into_any_element()
    }

    fn next_job(&self, cx: &App) -> String {
        let state = self.state.read(cx);
        let machines = state.machines();
        match state.next_job() {
            Some(at) => format!("next {}", state.clock().time(at)),
            None if machines.iter().any(|machine| !machine.jobs.is_empty()) => {
                "none planned".into()
            }
            None if machines.iter().all(|machine| machine.connected) => "none yet".into(),
            None => String::new(),
        }
    }

    fn row(&self, index: usize, owner: &WeakEntity<Self>, cx: &App) -> AnyElement {
        let state = self.state.read(cx);
        let id = &self.rows[index];
        match id {
            Row::Needs => div()
                .pt(px(10.))
                .child(
                    SectionRow::new("needs-you", "Needs you")
                        .when(self.needs > 0, |row| row.count(self.needs.to_string())),
                )
                .into_any_element(),
            Row::NothingNeedsYou => SectionRow::new("nothing-needs-you", "Nothing needs you")
                .quiet(true)
                .into_any_element(),
            Row::NotConnected => SectionRow::new(
                "not-connected",
                if matches!(state.machines(), [mac] if mac.is_mac()) {
                    "This Mac does not answer"
                } else {
                    "Not every machine answers"
                },
            )
            .quiet(true)
            .into_any_element(),
            Row::Jobs => {
                let open = self.state.clone();
                let active = state.tabs().active_part().active();
                div()
                    .pt(px(7.))
                    .child(
                        SectionLink::new("jobs", "Jobs", self.next_job(cx), Icon::Clock)
                            .disabled(empty::page(state).is_some())
                            .selected(matches!(
                                active,
                                Tab::Jobs | Tab::NewJob(_) | Tab::EditJob(_)
                            ))
                            .track_focus(&self.focus[id])
                            .on_click(move |_, _, cx| {
                                open.update(cx, |state, cx| {
                                    state.open_tab(Tab::Jobs, Place::Current, cx)
                                });
                            }),
                    )
                    .into_any_element()
            }
            Row::Projects => div()
                .pt(px(6.))
                .child(SectionRow::new("projects", "Projects").action(
                    IconButton::new("add-project", "Add project", Icon::Plus).disabled(true),
                ))
                .into_any_element(),
            Row::Empty => SectionRow::new("no-projects", "No projects yet")
                .quiet(true)
                .into_any_element(),
            Row::Project(name) => {
                let name = name.clone();
                let fold_name = name.clone();
                let folded = state.memory().folded.contains(&name);
                let open = self.state.clone();
                let fold = self.state.clone();
                div()
                    .px(px(ROW_INSET))
                    .child(
                        ProjectRow::new(format!("project-{name}"), name.clone())
                            .track_focus(&self.focus[id])
                            .open(!folded)
                            .on_open(move |click, _, cx| {
                                open.update(cx, |state, cx| {
                                    if matches!(click, gpui_kit::ClickEvent::Mouse(_))
                                        && click.position().x < px(28.)
                                    {
                                        state.set_folded(name.clone(), !folded, cx);
                                    } else {
                                        state.open_tab(
                                            Tab::Project(name.clone()),
                                            Place::Current,
                                            cx,
                                        );
                                    }
                                });
                            })
                            .on_change(move |open, _, cx| {
                                fold.update(cx, |state, cx| {
                                    state.set_folded(fold_name.clone(), !*open, cx)
                                });
                            }),
                    )
                    .into_any_element()
            }
            Row::Need(key) | Row::Session(key) => {
                let Some(row) = state.session(key) else {
                    return div().h(px(ROW_HEIGHT)).into_any_element();
                };
                let info = &row.session.info;
                let machine = state.machine(&key.machine);
                let job = machine.and_then(|machine| machine.job_of(info));
                let title = job.map_or(&info.title, |job| &job.info.job.name).clone();
                let detail = match id {
                    Row::Need(_) => Need::Session(row).time(state.clock()),
                    _ => machine.map_or_else(String::new, |machine| machine.name.clone()),
                };
                div()
                    .px(px(ROW_INSET))
                    .child(self.session_row(id, row, title, detail, owner, cx))
                    .into_any_element()
            }
            Row::Run { key, job } => {
                let found = state.machine(&key.machine).and_then(|machine| {
                    let (job, run) = machine.run(job, &key.id)?;
                    Some((machine, job, run))
                });
                let Some((machine, job, run)) = found else {
                    return div().h(px(ROW_HEIGHT)).into_any_element();
                };
                let need = Need::Run { machine, job, run };
                let label = match run.state {
                    RunState::FinishedNotChecked => "Finished",
                    state => job_words::run_state(state),
                };
                let owner = owner.clone();
                let row = id.clone();
                div()
                    .px(px(ROW_INSET))
                    .child(
                        ListRow::new(
                            format!("run-{}", run.id),
                            job.info.job.name.clone(),
                            Symbol::mark(job_words::run_mark(run.state), label),
                        )
                        .detail(need.time(state.clock()))
                        .track_focus(&self.focus[id])
                        .on_click(move |_, _, cx| {
                            let _ = owner.update(cx, |list, cx| list.open_run(&row, cx));
                        }),
                    )
                    .into_any_element()
            }
        }
    }
}

impl Render for List {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_rows(window, cx);
        self.select_current(window, cx);
        if !cx.has_active_drag() {
            self.dragged = None;
        }
        let c = colours(cx);
        let weak = cx.weak_entity();
        let hide = self.state.clone();
        let new = self.state.clone();
        let notice = self.notice(cx);
        let state = self.state.read(cx);
        let machines = state.machines();
        div()
            .id("left-list")
            .tab_group()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(WIDTH))
            .h_full()
            .bg(c.list_background)
            .on_key_down(cx.listener(Self::move_focus))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(34.))
                    .flex_none()
                    .pr(px(10.))
                    .child(titlebar_space().flex_1().h_full())
                    .child(
                        IconButton::new("hide-list", "Hide list", Icon::List).on_click(
                            move |_, _, cx| {
                                hide.update(cx, |state, cx| state.set_list_visible(false, cx));
                            },
                        ),
                    ),
            )
            .child(
                div().flex_none().px(px(8.)).pt(px(6.)).child(
                    NewSessionRow::new("new", "New session", "⌘N")
                        .disabled(empty::page(state).is_some())
                        .on_click(move |_, _, cx| {
                            new.update(cx, |state, cx| {
                                if empty::page(state).is_none() {
                                    state.new_tab(Place::Current, cx);
                                }
                            });
                        }),
                ),
            )
            .child(
                div()
                    .id("list-scroll")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .child(
                        list(self.scroll.clone(), move |index, _, cx| {
                            weak.upgrade().map_or_else(
                                || div().into_any_element(),
                                |view| view.read(cx).row(index, &weak, cx),
                            )
                        })
                        .size_full(),
                    ),
            )
            .children(notice)
            .child(self.unsent.clone())
            .child(MachineRows::new(
                machines.iter().map(|machine| {
                    MachineRow::new(
                        format!("machine-{}", machine.id.0),
                        machine.name.clone(),
                        pages::machine_icon(Some(machine)),
                        machine_detail(machine),
                    )
                }),
                IconButton::new("gear", "Open settings", Icon::Gear).on_click(cx.listener(
                    |list, _, _, cx| {
                        list.state.update(cx, empty::open_settings);
                    },
                )),
            ))
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .w(px(1.))
                    .bg(c.line),
            )
            .children(self.session_menu(cx))
    }
}

fn machine_detail(machine: &Machine) -> String {
    if machine.not_running() {
        return "not running".into();
    }
    match &machine.failure {
        Some(Failure::Offline) => "off".into(),
        Some(Failure::NoAnswer) => "no answer".into(),
        Some(Failure::UnexpectedReply) => "unexpected reply".into(),
        Some(failure) if Local::is_older(failure) => "update needed".into(),
        Some(Failure::Refused(_)) => "connection refused".into(),
        None if machine.asking => "Connecting…".into(),
        None => match machine.working() {
            0 => "ready".into(),
            count => format!("{count} working"),
        },
    }
}
