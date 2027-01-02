//! One job: what it does, its buttons and the list of its runs.

use super::{JobsPage, once, words};
use essorun_blocks::{
    button::Button,
    command_box::{CommandBox, Kind},
    fact_row::{FactRow, FactValue},
    list_row::{ListRow, Symbol},
    look::{Icon, TextStyle, VisibleText, colours, text::Spacing},
    menu::{Menu, MenuOverlay, MenuRow, MenuSide},
    notice::Notice,
    output_box::OutputBox,
    status::Status,
    table_row::{TableRow, Tone},
};
use essorun_core::{
    api::{JobResult, RunInfo, RunState},
    id::Id,
    permission::Permission,
    schedule::Repeat,
};
use essorun_desktop::{
    daemon::Key,
    job_words,
    state::{AppState, Delivery, Machine, Operation},
    tabs::Place,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, FocusHandle, InteractiveElement,
    IntoElement, ListAlignment, ListOffset, ListState, ParentElement, Pixels, Rgba, Role, Stateful,
    StatefulInteractiveElement, Styled, TestSupportExt as _, Window, base, div, list,
    prelude::FluentBuilder as _, px,
};
use std::{collections::BTreeMap, rc::Rc};

const MARGIN: f32 = 24.;
/// Below this, a run has one short line instead of columns.
pub(super) const COLUMNS: f32 = 600.;
const RUN: f32 = 32.;
/// Below this, the buttons of a job stand under its name.
const ONE_LINE: f32 = 520.;
/// Below this, only the main button and the three dots fit beside each other.
const ALL_BUTTONS: f32 = 316.;

#[derive(Clone, Copy)]
struct Can {
    delete: bool,
    edit: bool,
    pause: bool,
    run: bool,
    paused: bool,
}

fn pause_or_resume(paused: bool) -> (&'static str, Icon) {
    if paused {
        ("Resume", Icon::Play)
    } else {
        ("Pause", Icon::Pause)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Head,
    Run(Id),
    Details(Id),
    Words(&'static str),
    Failed,
    More,
}

/// The output of the check of the open run.
pub(super) struct Output {
    pub text: (String, String, String),
    pub view: Entity<OutputBox>,
}

pub(super) struct Detail {
    pub scroll: ListState,
    items: Vec<Item>,
    run_focus: BTreeMap<Id, FocusHandle>,
    /// Another page opened a run, so it has to come into view.
    pub reveal: bool,
    whole_task: bool,
    pub output: Option<Output>,
    pub branch: Entity<CommandBox>,
    branch_text: String,
}

impl Detail {
    pub fn new(reveal: bool, cx: &mut Context<JobsPage>) -> Self {
        Self {
            scroll: ListState::new(0, ListAlignment::Top, px(200.)),
            items: Vec::new(),
            run_focus: BTreeMap::new(),
            reveal,
            whole_task: false,
            output: None,
            branch: cx.new(|_| {
                CommandBox::new("run-branch-copy", "", "Copy branch", "Copied", Kind::Inline)
            }),
            branch_text: String::new(),
        }
    }

    pub fn another_job(&mut self) {
        self.whole_task = false;
        self.items.clear();
        self.scroll.reset(0);
    }

    pub fn focus_open_run(
        &self,
        run: &Option<Id>,
        window: &mut Window,
        cx: &mut Context<JobsPage>,
    ) {
        if let Some(focus) = run.as_ref().and_then(|run| self.run_focus.get(run)) {
            focus.focus(window, cx);
        }
    }

    /// Keeps measured rows and the place of the page when runs come and go.
    fn show(&mut self, items: Vec<Item>) {
        let old = &self.items;
        if *old == items {
            return;
        }
        let same = |(a, b): &(&Item, &Item)| a == b;
        let head = old.iter().zip(&items).take_while(same).count();
        let tail = old[head..].iter().rev().zip(items[head..].iter().rev());
        let tail = tail.take_while(same).count();
        let new = items[head..items.len() - tail].iter();
        // A focused row stays when it is scrolled away, and so do its keys.
        let focus = new.map(|item| match item {
            Item::Run(id) => self.run_focus.get(id).cloned(),
            _ => None,
        });
        self.scroll.splice_focusable(head..old.len() - tail, focus);
        let _ = self.scroll.clone().with_uniform_item_height(px(RUN));
        self.items = items;
    }
}

fn items(state: &AppState, job: &Key) -> Vec<Item> {
    let mut items = vec![Item::Head];
    let Some(runs) = state.job_runs() else {
        return items;
    };
    let mut rows: Vec<&RunInfo> = runs.rows.iter().collect();
    // The open run can be newer than these rows, or older than all of them.
    let open = state.chosen_run();
    let found = open.filter(|id| rows.iter().all(|run| run.id != **id));
    let found = found.and_then(|id| {
        let machine = job.machine.clone();
        let id = id.clone();
        state.find_run(&Key { machine, id })
    });
    if let Some(run) = found.filter(|run| run.job == job.id) {
        let at = rows.iter().position(|one| one.created < run.created);
        rows.insert(at.unwrap_or(rows.len()), run);
    }
    for run in &rows {
        items.push(Item::Run(run.id.clone()));
        if open == Some(&run.id) {
            items.push(Item::Details(run.id.clone()));
        }
    }
    if runs.failure.is_some() {
        items.push(Item::Failed);
    } else if runs.loading && runs.rows.is_empty() {
        items.push(Item::Words("Loading runs…"));
    } else if rows.is_empty() {
        items.push(Item::Words("No runs yet."));
    } else if !runs.all {
        items.push(Item::More);
    }
    items
}

impl JobsPage {
    pub(super) fn sync_detail(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let job = self
            .chosen
            .0
            .as_ref()
            .filter(|key| state.job(key).is_some());
        let items = job.map_or_else(Vec::new, |job| items(state, job));
        for item in &items {
            if let Item::Run(id) = item
                && !self.detail.run_focus.contains_key(id)
            {
                self.detail.run_focus.insert(id.clone(), cx.focus_handle());
            }
        }
        self.detail
            .run_focus
            .retain(|id, _| items.contains(&Item::Run(id.clone())));
        self.detail.show(items);
        if self.detail.reveal
            && let Some(run) = &self.chosen.1
            && let Some(at) =
                (self.detail.items.iter()).position(|item| item == &Item::Run(run.clone()))
        {
            self.detail.reveal = false;
            self.detail.scroll.scroll_to(ListOffset {
                item_ix: at,
                offset_in_item: px(0.),
            });
        }
        self.sync_open_run(cx);
    }

    /// Gives the open run its box with output and its branch to copy.
    fn sync_open_run(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let key = self.chosen_run_key(state);
        let run = key.as_ref().and_then(|key| state.find_run(key));
        let branch = run.and_then(|run| run.branch.clone()).unwrap_or_default();
        let output = key.zip(run).and_then(|(key, run)| {
            let check = state.run_check(&key)?;
            let text = (check.command, check.end, check.output);
            words::is_about_check(run)
                .then(|| (text.0.to_owned(), text.1.to_owned(), text.2.to_owned()))
        });
        if branch != self.detail.branch_text {
            self.detail
                .branch
                .update(cx, |copy, cx| copy.set_text(branch.clone(), cx));
            self.detail.branch_text = branch;
        }
        if output.as_ref() != self.detail.output.as_ref().map(|output| &output.text) {
            self.detail.output = output.map(|text| Output {
                view: cx.new(|_| super::run::output_box(&text.0, &text.1, &text.2)),
                text,
            });
        }
    }

    pub(super) fn detail_width(&self) -> Pixels {
        let width = self.bounds.size.width;
        let list = if self.wide() {
            self.list_width()
        } else {
            px(0.)
        };
        (width - list - px(2. * MARGIN)).max(px(0.))
    }

    pub(super) fn detail_pane(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let c = colours(cx);
        let wide = self.wide();
        let scroll = self.detail.scroll.clone();
        let view = div()
            .id("job-detail")
            .test_support()
            .role(Role::ScrollView)
            .aria_label("The chosen job")
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                list(scroll.clone(), cx.processor(Self::item))
                    .size_full()
                    .px(px(MARGIN))
                    .pb(px(12.)),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .min_w_0()
            .when(!wide, |pane| {
                pane.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(37.))
                        .px(px(10.))
                        .border_b_1()
                        .border_color(c.line)
                        .child(
                            Button::new("jobs-back", "Back to all jobs")
                                .small()
                                .track_focus(&self.back)
                                .on_click(
                                    cx.listener(|page, _, window, cx| {
                                        page.back_to_list(window, cx)
                                    }),
                                ),
                        ),
                )
            })
            .child(base::Scrollbar::bind_scroll_parent(
                view,
                Rc::new(scroll),
                base::ScrollbarAxis::Vertical,
            ))
    }

    fn item(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = colours(cx);
        let width = self.detail_width();
        match self.detail.items[index].clone() {
            Item::Head => self.head(width, cx).into_any_element(),
            Item::Run(id) => self.run_row(&id, width, cx),
            Item::Details(id) => self.run_details(&id, width, cx).into_any_element(),
            Item::Words(words) => TextStyle::Text13
                .line(words, c.text_quiet)
                .id("job-runs-words")
                .test_support()
                .role(Role::Status)
                .aria_label(words)
                .py(px(8.))
                .into_any_element(),
            Item::Failed => self.runs_failed(width, cx).into_any_element(),
            Item::More => {
                let loading = (self.state.read(cx).job_runs()).is_some_and(|runs| runs.loading);
                let label = if loading {
                    "Loading older runs…"
                } else {
                    "Show older runs"
                };
                div()
                    .flex()
                    .pt(px(12.))
                    .child(Button::new("older-runs", label).disabled(loading).on_click(
                        cx.listener(|page, _, _, cx| {
                            page.state.update(cx, |state, cx| state.more_runs(cx));
                        }),
                    ))
                    .into_any_element()
            }
        }
    }

    fn runs_failed(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let state = self.state.read(cx);
        let failure = state.job_runs().and_then(|runs| runs.failure);
        let why = failure.zip(state.chosen_job()).map(|(failure, job)| {
            let why = state.failure_words(&job.machine, failure);
            format!("The runs could not be read. {why}")
        });
        div()
            .w(width)
            .pt(px(10.))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            .children(why.map(|why| line("runs-failure", &why, colours(cx).failed, cx)))
            .child(
                Button::new("read-runs-again", "Try again").on_click(cx.listener(
                    |page, _, _, cx| {
                        page.state.update(cx, |state, cx| state.read_runs_again(cx));
                    },
                )),
            )
    }

    fn head(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let state = self.state.read(cx);
        let key = state.chosen_job();
        let found = key.and_then(|key| Some((key, state.job(key)?, state.machine(&key.machine)?)));
        let Some((key, job, machine)) = found else {
            return div();
        };
        let info = &job.info;
        let name = VisibleText::new(&info.job.name);
        let next = job_words::next_sentence(machine, job, state.clock());
        let sentence = match words::active(info) {
            Some(active) => format!("{active} {next}"),
            None => next,
        };
        let compact = width < px(ONE_LINE);
        // What a click did stays beside the buttons.
        let beside_run = self.started_from.is_some() && self.started_from == self.chosen.1;
        let problems = [
            Operation::PauseJob(key.clone()),
            Operation::RemoveJob(key.clone()),
        ]
        .into_iter()
        .chain((!beside_run).then(|| Operation::RunJob(key.clone())))
        .filter_map(|operation| words::problem(state, &operation))
        .enumerate()
        .map(|(at, text)| line(("job-problem", at), &text, c.failed, cx).mt(px(10.)));
        div()
            .w(width)
            .pt(px(if self.wide() { 24. } else { 12. }))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .when(compact, |row| row.flex_col())
                    .child(
                        div()
                            .min_w_0()
                            .max_w_full()
                            .flex_grow(1.)
                            .child(
                                TextStyle::Title20
                                    .line(name.display(), c.text)
                                    .id("job-name")
                                    .test_support()
                                    .role(Role::Heading)
                                    .aria_label(name.accessible().clone()),
                            )
                            .child(
                                TextStyle::Text13
                                    .paragraph(sentence.clone(), c.text_quiet, Spacing::Normal)
                                    .id("job-next")
                                    .test_support()
                                    .role(Role::Status)
                                    .aria_label(sentence)
                                    .mt(px(3.)),
                            ),
                    )
                    .child(
                        self.buttons(key, machine, width, cx)
                            .when(!compact, |row| row.flex_none().mt(px(2.))),
                    ),
            )
            .children(problems)
            .children(self.away(machine, cx))
            .child(self.facts(machine, job, cx))
            .child(
                div()
                    .id("runs-heading")
                    .test_support()
                    .role(Role::Heading)
                    .aria_label("Runs")
                    .pt(px(21.))
                    .child(TextStyle::Text13Strong.line("Runs", c.text).mb(px(7.)))
                    .child(div().h(px(1.)).bg(c.line)),
            )
    }

    /// What the user can do with a job now.
    fn can(&self, key: &Key, machine: &Machine, cx: &Context<Self>) -> Can {
        let state = self.state.read(cx);
        let info = state.job(key).map(|job| &job.info);
        let sending =
            |operation: Operation| state.operation(&operation) == Some(&Delivery::Sending);
        let here = machine.connected;
        let change = here && !sending(Operation::RemoveJob(key.clone()));
        Can {
            delete: here,
            edit: change,
            pause: change && !sending(Operation::PauseJob(key.clone())),
            run: change
                && info.is_some_and(|info| info.active_run.is_none())
                && !sending(Operation::RunJob(key.clone())),
            paused: info.is_some_and(|info| info.paused),
        }
    }

    fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        if let Some(key) = self.chosen.0.clone() {
            self.state
                .update(cx, |state, cx| state.pause_job(key, paused, cx));
        }
    }

    fn edit(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.chosen.0.clone() {
            self.state
                .update(cx, |state, cx| state.edit_job(key, Place::Current, cx));
        }
    }

    fn buttons(&self, key: &Key, machine: &Machine, width: Pixels, cx: &Context<Self>) -> Div {
        let can = self.can(key, machine, cx);
        let (name, icon) = pause_or_resume(can.paused);
        let run = key.clone();
        let more = &self.more;
        let dots = Button::new("job-more", "More actions")
            .icon_only(Icon::More)
            .open(more.read(cx).is_open())
            .on_click(cx.listener(|page, _, window, cx| {
                page.more_of.clone_from(&page.chosen.0);
                page.more.update(cx, |menu, cx| {
                    if menu.is_open() {
                        menu.close(window, cx);
                    } else {
                        menu.open_below(MenuSide::Right, px(4.), window, cx);
                    }
                });
            }));
        div()
            .flex()
            .gap(px(8.))
            .when(width >= px(ALL_BUTTONS), |row| {
                row.child(
                    Button::new("job-pause", name)
                        .icon(icon)
                        .disabled(!can.pause)
                        .on_click(cx.listener(move |page, event, _, cx| {
                            if once(event) {
                                page.set_paused(!can.paused, cx);
                            }
                        })),
                )
                .child(
                    Button::new("job-edit", "Edit")
                        .icon(Icon::Edit)
                        .disabled(!can.edit)
                        .on_click(cx.listener(|page, _, _, cx| page.edit(cx))),
                )
            })
            .child(
                Button::new("job-run", "Run now")
                    .icon(Icon::Play)
                    .main()
                    .disabled(!can.run)
                    .on_click(cx.listener(move |page, event, _, cx| {
                        if once(event) {
                            page.started_from = None;
                            let key = run.clone();
                            page.state.update(cx, |state, cx| state.run_job(key, cx));
                        }
                    })),
            )
            .child(more.read(cx).anchor(dots).flex_none())
    }

    /// The actions behind the three dots. A narrow part has all but one there.
    pub(super) fn more_overlay(&self, cx: &Context<Self>) -> Option<MenuOverlay> {
        let key = self.more_of.as_ref()?;
        if !self.more.read(cx).is_open() || self.chosen.0.as_ref() != Some(key) {
            return None;
        }
        let can = self.can(key, self.state.read(cx).machine(&key.machine)?, cx);
        let row = |id, label: &'static str, icon, able: bool| {
            MenuRow::new(id, label).icon(icon, 14.).disabled(!able)
        };
        let mut menu = Menu::new("job-menu", "Actions of this job", px(184.));
        if self.detail_width() < px(ALL_BUTTONS) {
            let (name, icon) = pause_or_resume(can.paused);
            menu = menu
                .row(
                    row("job-pause", name, icon, can.pause).on_click(
                        cx.listener(move |page, _, _, cx| page.set_paused(!can.paused, cx)),
                    ),
                )
                .row(
                    row("job-edit", "Edit", Icon::Edit, can.edit)
                        .on_click(cx.listener(|page, _, _, cx| page.edit(cx))),
                );
        }
        let delete = key.clone();
        let menu = menu.row(
            row("job-delete", "Delete…", Icon::Trash, can.delete).on_click(cx.listener(
                move |page, _, _, cx| {
                    let key = delete.clone();
                    page.state
                        .update(cx, |state, cx| state.ask_remove_job(key, cx));
                },
            )),
        );
        Some(menu.overlay(&self.more))
    }

    fn away(&self, machine: &Machine, cx: &Context<Self>) -> Option<Div> {
        let title = machine.away()?;
        let id = machine.id.clone();
        Some(
            div()
                .mt(px(12.))
                .child(Notice::new(
                    "job-offline",
                    title,
                    "You see what was known before. Its jobs cannot be changed now.",
                ))
                .when(machine.not_running(), |notice| {
                    notice.child(div().flex().mt(px(8.)).child(
                        Button::new("jobs-reconnect", "Try again").on_click(cx.listener(
                            move |page, _, _, cx| {
                                page.state.update(cx, |state, cx| state.try_again(&id, cx));
                            },
                        )),
                    ))
                }),
        )
    }

    fn facts(
        &self,
        machine: &Machine,
        job: &essorun_desktop::daemon::Job,
        cx: &Context<Self>,
    ) -> Div {
        let state = self.state.read(cx);
        let job = &job.info.job;
        let short = words::short_task(&job.message);
        let task = match &short {
            Some(short) if !self.detail.whole_task => short.clone(),
            _ => job.message.trim().to_owned(),
        };
        let toggle = short.map(|_| {
            let whole = self.detail.whole_task;
            Button::new("whole-task", if whole { "Show less" } else { "Show all" })
                .small()
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.detail.whole_task = !whole;
                    cx.notify();
                }))
        });
        let mut runs = job_words::schedule(&job.schedule);
        if !matches!(job.schedule.repeat, Repeat::Hours { .. }) {
            runs += &format!(", {}", job_words::zone(&job.schedule.zone, state.clock()));
        }
        let project = machine.projects.iter().find(|one| one.name == job.project);
        let check = if !job.check {
            Some(FactValue::Quiet("No check".into()))
        } else {
            project.map(|project| match &project.check {
                Some(command) => FactValue::Code(VisibleText::new(command).display()),
                None => FactValue::Quiet("The project has no check command".into()),
            })
        };
        let result = match job.result {
            JobResult::Commit => "Commit on its own branch",
            JobResult::PullRequest => "Pull request",
        };
        let place = format!("{} on {}", job.project, machine.name);
        let agent = words::agent_fact(state, machine, job);
        let text =
            |id, label, value: String| FactRow::new(id, label, FactValue::Text(value.into()));
        div()
            .mt(px(19.))
            .child(
                FactRow::new(
                    "job-task",
                    "Task",
                    FactValue::Paragraph(VisibleText::lines(&task).display()),
                )
                .when_some(toggle, FactRow::end),
            )
            .child(text("job-when", "Runs", runs))
            .child(text("job-where", "Where", place))
            .child(text("job-agent", "Agent", agent))
            .child(FactRow::new(
                "job-permission",
                "Permission",
                FactValue::element(mode(job.mode(), words::agent(machine, &job.agent), cx)),
            ))
            .children(check.map(|check| FactRow::new("job-check", "Check", check)))
            .child(text("job-result", "Result", result.into()))
    }

    fn run_row(&self, id: &Id, width: Pixels, cx: &Context<Self>) -> AnyElement {
        let c = colours(cx);
        let state = self.state.read(cx);
        let job = self.chosen.0.clone();
        let key = job.map(|job| Key {
            machine: job.machine,
            id: id.clone(),
        });
        let found = key.and_then(|key| Some((state.find_run(&key)?, key)));
        let Some((run, key)) = found else {
            return div().h(px(RUN)).into_any_element();
        };
        let open = self.chosen.1.as_ref() == Some(id);
        let time = job_words::run_time(run, state.clock());
        // Only its conversation has the command that failed.
        let output = self.detail.output.as_ref();
        let output = output.filter(|_| open && words::is_only_check(run));
        let text = match output {
            Some(output) => job_words::failed_check(&output.text.0),
            None => job_words::run(run, state.run_files(&key)),
        };
        let length = state.run_length(&key, run).unwrap_or_default();
        let (name, mark) = (
            job_words::run_state(run.state),
            job_words::run_mark(run.state),
        );
        let focus = &self.detail.run_focus[id];
        let (row, run_id) = (format!("job-run-{id}"), id.clone());
        let toggle = cx.listener(move |page: &mut Self, _: &_, _, cx| {
            if let Some(job) = page.chosen.0.clone() {
                page.choose(job, (!open).then(|| run_id.clone()), cx);
            }
        });
        if width < px(COLUMNS) {
            let spoken = [text.as_str(), &length];
            let spoken: Vec<_> = spoken.into_iter().filter(|part| !part.is_empty()).collect();
            let row = ListRow::new(row, time, Symbol::mark(mark, name))
                .spoken_detail(spoken.join(", "))
                .detail(text)
                .expanded(open)
                .track_focus(focus)
                .on_click(toggle);
            return div()
                .flex()
                .items_center()
                .w(width)
                .h(px(RUN))
                .border_b_1()
                .border_color(c.line)
                .child(row)
                .into_any_element();
        }
        TableRow::new(row, width, [time, text, String::new(), length])
            .mark(Status::new("status", name, mark))
            .tone(match run.state {
                RunState::Failed => Tone::Failed,
                RunState::Finished => Tone::Passed,
                _ => Tone::Quiet,
            })
            .expanded(open)
            .track_focus(focus)
            .on_click(toggle)
            .into_any_element()
    }
}

/// Words that can have several lines and come from a machine.
pub(super) fn line(
    id: impl Into<gpui_kit::ElementId>,
    text: &str,
    colour: Rgba,
    cx: &Context<JobsPage>,
) -> base::ObservedElement<Stateful<Div>> {
    let text = VisibleText::lines(text);
    let name = text.accessible().clone();
    text.labelled(id, TextStyle::Text12, colour, colours(cx))
        .role(Role::Status)
        .aria_label(name)
        .test_support()
}

/// The permission mode with its lock. Full access is yellow and says what it means.
fn mode(mode: Permission, agent: &str, cx: &App) -> impl IntoElement + use<> {
    let c = colours(cx);
    let free = mode == Permission::FullAccess;
    let note = free.then(|| format!("{agent} never asks in this job."));
    let label = match &note {
        Some(note) => format!("{}. {note}", mode.name()),
        None => mode.name().to_owned(),
    };
    let (icon, style, colour) = if free {
        (Icon::Unlock, TextStyle::Text12Strong, c.needs_you_text)
    } else {
        (Icon::Lock, TextStyle::Text12, c.text)
    };
    div()
        .id("job-mode")
        .test_support()
        .role(Role::Label)
        .aria_label(label)
        .flex()
        .items_center()
        .child(icon.at(14., colour).flex_none().ml(px(-2.)).mr(px(4.)))
        .child(style.line(mode.name(), colour).flex_none())
        .children(note.map(|note| TextStyle::Text12.line(note, c.text_faint).ml(px(9.))))
}
