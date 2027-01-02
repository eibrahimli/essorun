//! The form of a new job, or of one that is edited.

mod status;
#[cfg(all(test, feature = "example"))]
mod tests;
mod view;
mod when;

use super::{
    Caption, Page,
    new_session::{
        choices::{Choices, recent_project},
        menus::{Pick, Picks},
    },
};
use essorun_blocks::{
    attachments,
    dialog::DialogState,
    field::{Field, FieldEvent},
    list_row::Symbol,
    look::Icon,
    menu::MenuState,
    message_box::{Labels, Layout, MessageBox, MessageEvent},
};
use essorun_core::{
    api::{AgentStatus, JobSettings, Moment, Problem},
    id::Id,
    permission::{Permission, usual},
    schedule::{Day, Repeat, Wrong},
};
use essorun_desktop::{
    daemon::{Failure, Job, Key, MachineId},
    job_words,
    memory::{JobDraftKey, JobForm, Repeats, When},
    state::{AppState, Change, Delivery, MODEL, REASONING},
};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, Global, KeyBinding, NoAction,
    Pixels, ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};

/// The controls that the keyboard can reach, and that the page then scrolls to.
/// A choice in the message box is a menu too.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Spot {
    Project,
    Machine,
    Agent,
    Model,
    Reasoning,
    Permission,
    Task,
    Name,
    Kind,
    Time,
    Check,
    Result,
    Status,
    End,
}

const MENUS: usize = Spot::Task as usize;
const SPOTS: usize = Spot::End as usize + 1;

struct FormKeys;

impl Global for FormKeys {}

fn init_keys(cx: &mut App) {
    if !cx.has_global::<FormKeys>() {
        cx.set_global(FormKeys);
        // The key event tells us whether Return is held.
        let context = Some("JobForm > Input");
        cx.bind_keys([KeyBinding::new("cmd-enter", NoAction, context)]);
    }
}

const LONGEST_NAME: usize = 64;

type Place = (FocusHandle, Rc<Cell<Bounds<Pixels>>>);

pub struct JobFormPage {
    state: Entity<AppState>,
    key: JobDraftKey,
    message: Entity<MessageBox>,
    name: Entity<Field>,
    date: Entity<Field>,
    time: Entity<Field>,
    hours: Entity<Field>,
    /// What a new job shows until the user decides.
    project: Option<String>,
    last_agent: String,
    remembered: BTreeMap<String, BTreeMap<String, String>>,
    menus: [Entity<MenuState>; MENUS],
    discard: Entity<DialogState>,
    full_access: Entity<DialogState>,
    /// What the user reads about in the question before Full access.
    asked: Option<Request>,
    scroll: ScrollHandle,
    places: [Place; SPOTS],
    focused: Option<FocusHandle>,
    /// The sentence about this time is wrong once it is over.
    due: Option<(Moment, Task<()>)>,
    _subscriptions: Vec<Subscription>,
}

/// What goes to which machine.
type Request = (MachineId, JobSettings);

/// The choices in the message box. They belong to the page.
struct ChoiceRow(WeakEntity<JobFormPage>);

/// What the form shows, and what it would save.
struct Plan<'a> {
    /// The form, or the one that was sent when its answer is missing.
    form: JobForm,
    /// The job that is edited.
    job: Option<&'a Job>,
    choices: Choices<'a>,
    /// The check command of the project on the chosen machine.
    command: Option<&'a str>,
    when: Result<when::Plan, Wrong>,
    /// A request waits for its answer, or got none.
    held: bool,
    /// It was sent before, and the user has agreed to it.
    again: bool,
    /// What is wrong with the name.
    name_problem: Option<String>,
    /// `None` while something is missing or wrong.
    request: Option<Request>,
}

impl Page for JobFormPage {
    type Key = JobDraftKey;

    fn new(
        state: Entity<AppState>,
        key: JobDraftKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        init_keys(cx);
        let choices = cx.weak_entity();
        let choices = cx.new(|_| ChoiceRow(choices));
        let message = cx.new(|cx| {
            let none = SharedString::default;
            let mut message = MessageBox::new(
                "job-task",
                Layout::Task(choices.into()),
                "Task",
                "Write a task",
                // This box has neither files nor a button to send.
                Labels {
                    add_attachment: none(),
                    send: none(),
                    shelf: none(),
                    attachments: attachments::Labels {
                        picture: none(),
                        unavailable: none(),
                        remove_picture: none(),
                        remove_file: none(),
                    },
                },
                window,
                cx,
            );
            message.set_attachments_enabled(false, cx);
            message
        });
        let name = cx.new(|cx| Field::new("job-name-field", "Name", "", window, cx).small());
        let mut field = |id, label, example: &'static str, width: Option<Pixels>| {
            cx.new(|cx| {
                let mut field = Field::new(id, label, "", window, cx).time();
                field.set_placeholder(example, window, cx);
                width.into_iter().fold(field, Field::width)
            })
        };
        let date = field("job-date", "Date", "Date", Some(gpui_kit::px(96.)));
        let time = field("job-time", "Time", "Time", None);
        let hours = field("job-hours", "Number of hours", "1–24", None);
        let mut subscriptions = vec![
            cx.subscribe_in(&state, window, Self::state_changed),
            cx.subscribe(&message, |page, message, event, cx| {
                if let MessageEvent::Changed = event {
                    let task = message.read(cx).draft(cx).text;
                    page.change(cx, |form| form.task = task);
                }
            }),
            cx.subscribe(&name, |page, _, event, cx| {
                if let FieldEvent::Change(text) = event {
                    page.change(cx, |form| form.name = text.to_string());
                }
            }),
            cx.subscribe(&date, |page, _, event, cx| {
                page.written(event, |when| &mut when.date, cx)
            }),
            cx.subscribe(&time, |page, _, event, cx| {
                page.written(event, |when| &mut when.time, cx);
                if let FieldEvent::Blur(_) = event {
                    page.complete_time(cx);
                }
            }),
            cx.subscribe(&hours, |page, _, event, cx| {
                page.written(event, |when| &mut when.every, cx)
            }),
        ];
        let menus: [_; MENUS] = std::array::from_fn(|_| cx.new(|cx| MenuState::new(cx)));
        subscriptions.extend(
            menus
                .iter()
                .map(|menu| cx.observe(menu, |_, _, cx| cx.notify())),
        );
        let discard = cx.new(|cx| DialogState::new(cx));
        let full_access = cx.new(|cx| DialogState::new(cx));
        for dialog in [&discard, &full_access] {
            subscriptions.push(cx.observe(dialog, |_, _, cx| cx.notify()));
        }
        cx.defer_in(window, |page, window, cx| {
            page.state.update(cx, |state, cx| state.follow_zone(cx));
            page.ask(cx);
            page.sync(window, cx);
        });
        let memory = state.read(cx).memory();
        Self {
            last_agent: memory.last_agent.clone(),
            remembered: memory.agent_settings.clone(),
            project: recent_project(state.read(cx)),
            state,
            key,
            message,
            name,
            date,
            time,
            hours,
            menus,
            discard,
            full_access,
            asked: None,
            scroll: ScrollHandle::new(),
            places: std::array::from_fn(|_| (cx.focus_handle(), Rc::default())),
            focused: None,
            due: None,
            _subscriptions: subscriptions,
        }
    }

    fn caption(key: &JobDraftKey, state: &AppState) -> Caption {
        let title = match key {
            JobDraftKey::New(_) => "New job".into(),
            JobDraftKey::Edit(job) => {
                let began = || state.job_draft(key)?.began.as_ref();
                let job = state.job(job).map(|job| &job.info.job).or_else(began);
                job.map_or_else(|| "Edit job".into(), |job| format!("Edit “{}”", job.name))
            }
        };
        Caption {
            symbol: Symbol::icon(Icon::Clock, title.clone()),
            title,
        }
    }

    fn focus(&self, cx: &App) -> FocusHandle {
        self.message.read(cx).focus_handle(cx)
    }
}

impl JobFormPage {
    fn plan<'a>(&self, state: &'a AppState) -> Option<Plan<'a>> {
        let draft = state.job_draft(&self.key)?;
        let attempt = draft.attempt.as_ref();
        let held = state.job_draft_held(&self.key);
        let edited = self.edited();
        let job = edited.and_then(|key| state.job(key));
        // What was sent stays on the page, whatever the choices are now.
        let mut form = attempt.map_or_else(
            || draft.form.clone(),
            |attempt| JobForm::of(&attempt.machine, &attempt.job),
        );
        let fixed = attempt
            .map(|attempt| &attempt.machine)
            .or(edited.map(|key| &key.machine));
        let none = BTreeMap::new();
        if form.project.is_none() {
            form.project.clone_from(&self.project);
        }
        let mut choices = Choices::read(
            state,
            form.project.as_deref(),
            &form.choices,
            &self.last_agent,
            if fixed.is_some() {
                &none
            } else {
                &self.remembered
            },
            fixed,
        );
        let began = draft.began.as_ref();
        // An older daemon names no modes. Then a job keeps the one that it has.
        let kept = |agent: &AgentStatus, mode| {
            agent.permissions.is_empty()
                && began.is_some_and(|job| job.agent == agent.id && job.permission == Some(mode))
        };
        if let Some(agent) = choices.agent
            && let Some(mode) = form.permissions.get(&agent.id)
            && !agent.permissions.contains(mode)
            && !kept(agent, *mode)
        {
            let gone = "The previous permission mode is no longer offered here.";
            choices.changes.push(gone.into());
        }
        let projects = choices.machine.map_or(&[][..], |machine| &machine.projects);
        let command = projects
            .iter()
            .find(|project| Some(project.name.as_str()) == choices.project)
            .and_then(|project| project.check.as_deref());
        let when = when::plan(&form.when, job.map(|job| &job.info), state.clock());
        let mut plan = Plan {
            form,
            job,
            choices,
            command,
            when,
            held,
            again: attempt.is_some(),
            name_problem: None,
            request: None,
        };
        if !held {
            let refused = match state.job_delivery(&self.key) {
                Some(Delivery::NotSent(Failure::Refused(problem))) => Some(problem),
                _ => None,
            };
            plan.name_problem = plan.check_name(edited, refused);
        }
        let connected = plan
            .choices
            .machine
            .is_some_and(|machine| machine.connected);
        if !connected || state.job_delivery(&self.key) == Some(&Delivery::Sending) {
            return Some(plan);
        }
        plan.request = match attempt {
            Some(attempt) => Some((attempt.machine.clone(), attempt.job.clone())),
            None if state.job_conflict(&self.key).is_some() => None,
            None => plan.settings(draft.began.as_ref(), edited),
        };
        Some(plan)
    }

    fn edited(&self) -> Option<&Key> {
        match &self.key {
            JobDraftKey::New(_) => None,
            JobDraftKey::Edit(key) => Some(key),
        }
    }

    /// Asks for the models of the chosen agent.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if self.project.is_none() {
            self.project = recent_project(state);
        }
        if let Some((machine, agent)) = self.plan(state).and_then(|plan| plan.choices.to_ask()) {
            self.state
                .update(cx, |state, cx| state.ask_agent_settings(machine, agent, cx));
        }
    }

    fn state_changed(
        &mut self,
        _: &Entity<AppState>,
        change: &Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            Change::Catalogue => self.ask(cx),
            // The form can have another agent now.
            Change::JobDraft(key) if *key == self.key => self.ask(cx),
            Change::Settings(..) | Change::Time => {}
            _ => return,
        }
        self.sync(window, cx);
    }

    /// Puts the form into the fields that hold a text of their own.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        // The user reads about one job. Another one needs another question.
        if self.asked.is_some() && self.asked != self.to_ask(self.state.read(cx)) {
            self.asked = None;
            self.full_access
                .update(cx, |dialog, cx| dialog.close(window, cx));
        }
        let Some(Plan {
            form,
            held,
            when,
            name_problem,
            ..
        }) = self.plan(self.state.read(cx))
        else {
            return;
        };
        let example = match job_words::name_from(&form.task) {
            name if name.is_empty() => "Name".into(),
            name => name,
        };
        self.name.update(cx, |field, cx| {
            if field.value(cx) != form.name {
                field.set_value(form.name, window, cx);
            }
            field.set_placeholder(example, window, cx);
            field.set_disabled(held, cx);
            field.set_error(name_problem.map(Into::into), cx);
        });
        self.message.update(cx, |message, cx| {
            message.failed(cx);
            message.set_text(form.task, window, cx);
            if held {
                message.hold_for_reply(window, cx);
            }
        });
        let wrong = when.err();
        let once = form.when.repeats == Repeats::Once;
        for (field, text, mine) in [
            (&self.time, form.when.time, wrong == Some(Wrong::Clock)),
            (
                &self.date,
                form.when.date,
                once && matches!(wrong, Some(Wrong::Date | Wrong::Over)),
            ),
            (&self.hours, form.when.every, wrong == Some(Wrong::Hours)),
        ] {
            let error = wrong.as_ref().filter(|_| mine);
            field.update(cx, |field, cx| {
                if field.value(cx) != text {
                    field.set_value(text, window, cx);
                }
                field.set_disabled(held, cx);
                field.set_error(error.map(|wrong| when::wrong(wrong).into()), cx);
            });
        }
    }

    /// The one way in which the user changes the form.
    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut JobForm)) {
        let Some(draft) = self.state.read(cx).job_draft(&self.key) else {
            return;
        };
        let began = draft.began.as_ref().map(|job| When::from(&job.schedule));
        let mut form = draft.form.clone();
        change(&mut form);
        if form == draft.form {
            return;
        }
        if form.project.is_none() {
            form.project.clone_from(&self.project);
        }
        if form.when != draft.form.when {
            when::keep_zone(&draft.form.when, &mut form.when, began.as_ref());
        }
        self.state
            .update(cx, |state, cx| state.set_job_form(&self.key, form, cx));
    }

    fn written(
        &mut self,
        event: &FieldEvent,
        field: impl FnOnce(&mut When) -> &mut String,
        cx: &mut Context<Self>,
    ) {
        if let FieldEvent::Change(text) = event {
            self.change(cx, |form| *field(&mut form.when) = text.to_string());
        }
    }

    fn complete_time(&mut self, cx: &mut Context<Self>) {
        self.change(cx, |form| form.when.time = when::full_time(&form.when.time));
    }

    fn choose_kind(&mut self, repeats: Repeats, cx: &mut Context<Self>) {
        let clock = self.state.read(cx).clock().clone();
        self.change(cx, |form| {
            form.when.repeats = repeats;
            if repeats == Repeats::Once && form.when.date.is_empty() {
                form.when.date = when::first_date(&form.when, &clock).unwrap_or_default();
            }
        });
    }

    fn choose_day(&mut self, day: Day, on: bool, cx: &mut Context<Self>) {
        self.change(cx, |form| {
            let days = &mut form.when.days;
            days.retain(|one| *one != day);
            if on {
                days.push(day);
                days.sort_by_key(|day| *day as u8);
            }
        });
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.complete_time(cx);
        self.state.update(cx, |state, cx| state.follow_zone(cx));
        self.asked = self.to_ask(self.state.read(cx));
        if self.asked.is_some() {
            self.full_access
                .update(cx, |dialog, cx| dialog.open(window, cx));
        } else {
            self.send(cx);
        }
    }

    /// The user agreed to Full access for the job in the question.
    fn save_with_full_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.full_access
            .update(cx, |dialog, cx| dialog.close(window, cx));
        let asked = self.asked.take();
        if asked.is_some() && asked == self.to_ask(self.state.read(cx)) {
            self.send(cx);
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let request = self.plan(self.state.read(cx)).and_then(|plan| plan.request);
        if let Some((machine, job)) = request {
            self.state.update(cx, |state, cx| {
                state.save_job(self.key.clone(), machine, job, cx)
            });
        } else {
            // The time can be over by now.
            cx.notify();
        }
    }

    /// The request that needs a Yes first, without the parts that are made anew
    /// each time somebody looks.
    fn to_ask(&self, state: &AppState) -> Option<Request> {
        let plan = self.plan(state)?;
        let (machine, mut job) = plan.request?;
        if plan.again || job.mode() != Permission::FullAccess {
            return None;
        }
        job.id = match &self.key {
            JobDraftKey::New(id) => id.clone(),
            JobDraftKey::Edit(key) => key.id.clone(),
        };
        let restarts = plan.when.is_ok_and(|when| when.restarts);
        if let Repeat::Hours { start, .. } = &mut job.schedule.repeat
            && restarts
        {
            *start = Moment(0);
        }
        Some((machine, job))
    }

    fn choose_mode(&mut self, agent: String, mode: Permission, cx: &mut Context<Self>) {
        let plan = self.plan(self.state.read(cx));
        let chosen = plan.and_then(|plan| plan.choices.agent);
        if chosen.is_some_and(|one| one.id == agent && one.permissions.contains(&mode)) {
            self.change(cx, |form| {
                form.permissions.insert(agent, mode);
            });
        }
    }

    /// Closes a form without changes. Otherwise the user has to agree first.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let draft = state.job_draft(&self.key);
        if draft.is_none_or(|draft| draft.is_untouched()) {
            self.put_away(cx);
        } else if !state.job_draft_held(&self.key) {
            self.discard
                .update(cx, |dialog, cx| dialog.open(window, cx));
        }
    }

    fn put_away(&mut self, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.cancel_job_draft(&self.key, cx));
    }

    fn settle(&mut self, take: bool, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.settle_job_conflict(&self.key, take, cx)
        });
    }

    /// Looks at the sentence about the next run again when its time has come.
    fn watch_time(&mut self, next: Option<Moment>, cx: &mut Context<Self>) {
        let clock = self.state.read(cx).clock();
        let now = clock.now();
        let next = next.filter(|next| *next > now && !clock.is_manual());
        if self.due.as_ref().map(|(at, _)| *at) == next {
            return;
        }
        self.due = next.map(|at| {
            let wait = Duration::from_millis(at.0.abs_diff(now.0));
            let timer = cx.background_executor().timer(wait);
            let task = cx.spawn(async move |page, cx| {
                timer.await;
                let _ = page.update(cx, |page, cx| {
                    page.due = None;
                    cx.notify();
                });
            });
            (at, task)
        });
    }

    /// Brings the control with the focus into view.
    fn reveal_focus(&mut self, window: &Window, cx: &App) {
        let focused = window.focused(cx);
        let same = self.focused == focused;
        self.focused = focused;
        if same || !window.last_input_was_keyboard() {
            return;
        }
        let Some((_, place)) = self
            .places
            .iter()
            .find(|(focus, _)| focus.contains_focused(window, cx))
        else {
            return;
        };
        let (place, view) = (place.get(), self.scroll.bounds());
        let mut offset = self.scroll.offset();
        if place.top() < view.top() {
            offset.y += view.top() - place.top();
        } else if place.bottom() > view.bottom() {
            // The top of something large matters more than its end.
            offset.y -= (place.bottom() - view.bottom()).min(place.top() - view.top());
        } else {
            return;
        }
        self.scroll.set_offset(offset);
    }
}

impl Plan<'_> {
    fn checks(&self) -> bool {
        self.command.is_some() && self.form.check.unwrap_or(true)
    }

    fn settings(
        &self,
        began: Option<&JobSettings>,
        edited: Option<&Key>,
    ) -> Option<(MachineId, JobSettings)> {
        let machine = self.choices.machine?;
        let project = self.choices.project?;
        let schedule = &self.when.as_ref().ok()?.schedule;
        let name = self.form.job_name();
        if self.form.task.trim().is_empty() || self.name_is_wrong(edited) {
            return None;
        }
        let (agent, settings) = if let Some(target) = self.choices.target() {
            let mut all = self.other_settings(&target.agent);
            all.extend(target.settings);
            (target.agent, all)
        } else {
            // The agent and its models cannot be asked now. Other changes still work.
            let (key, job) = edited.zip(began)?;
            let same = self.form.choices == JobForm::of(&key.machine, job).choices;
            same.then(|| (job.agent.clone(), job.settings.clone()))?
        };
        let mut job = began.cloned().unwrap_or_else(|| JobSettings {
            id: Id::random(),
            name: String::new(),
            project: String::new(),
            agent: String::new(),
            message: String::new(),
            settings: BTreeMap::new(),
            schedule: schedule.clone(),
            result: self.form.result(),
            check: false,
            permission: None,
        });
        job.permission = self.permission_to_send(&agent, began);
        job.name = name;
        job.project = project.into();
        job.agent = agent;
        job.message = self.form.task.clone();
        job.settings = settings;
        job.schedule = schedule.clone();
        job.result = self.form.result();
        job.check = self.checks();
        Some((machine.id.clone(), job))
    }

    /// The settings of the job that this form has no control for.
    fn other_settings(&self, agent: &str) -> BTreeMap<String, String> {
        let mut all = self
            .form
            .choices
            .settings
            .get(agent)
            .cloned()
            .unwrap_or_default();
        let shown = [&self.choices.model, &self.choices.reasoning];
        all.retain(|id, _| {
            ![MODEL, REASONING].contains(&id.as_str())
                && shown.iter().all(|value| {
                    value
                        .as_ref()
                        .is_none_or(|value| value.setting.id.as_str() != id)
                })
        });
        all
    }

    /// The mode that the form shows. `None` when the machine does not say which
    /// ones the agent offers.
    fn permission(&self) -> Option<Permission> {
        let agent = self.choices.agent?;
        let offered = |mode: &Permission| agent.permissions.contains(mode);
        let chosen = self.form.permissions.get(&agent.id).copied();
        chosen
            .filter(offered)
            .or_else(|| Some(usual(&agent.id)).filter(offered))
            .or_else(|| agent.permissions.first().copied())
    }

    /// Always what the form shows. Without a mode, the daemon would keep the one
    /// that the job has by then, and that can be another one than here.
    fn permission_to_send(&self, agent: &str, began: Option<&JobSettings>) -> Option<Permission> {
        let own = began.filter(|job| job.agent == agent);
        self.permission()
            .or_else(|| own.and_then(|job| job.permission))
    }

    /// Another job on the chosen machine has this name.
    fn name_is_used(&self, edited: Option<&Key>) -> bool {
        let name = self.form.job_name();
        let jobs = self.choices.machine.into_iter().flat_map(|one| &one.jobs);
        jobs.filter(|(id, _)| edited.is_none_or(|key| key.id != **id))
            .any(|(_, job)| job.info.job.name == name)
    }

    fn name_is_wrong(&self, edited: Option<&Key>) -> bool {
        let length = self.form.job_name().chars().count();
        length == 0 || length > LONGEST_NAME || self.name_is_used(edited)
    }

    /// What the user reads at the name. The machine can know more than the app.
    fn check_name(&self, edited: Option<&Key>, refused: Option<&Problem>) -> Option<String> {
        let name = self.form.job_name();
        if name.is_empty() {
            return (!self.form.task.trim().is_empty()).then(|| "Write a name.".into());
        }
        if name.chars().count() > LONGEST_NAME {
            return Some(format!("Write at most {LONGEST_NAME} letters."));
        }
        let used = Problem::Exists {
            what: "job".into(),
            name,
        };
        if refused == Some(&used) || self.name_is_used(edited) {
            return job_words::problem(&used);
        }
        None
    }
}

impl Picks for JobFormPage {
    fn pick(&mut self, pick: &Pick, cx: &mut Context<Self>) {
        let Some(plan) = self.plan(self.state.read(cx)).filter(|plan| !plan.held) else {
            return;
        };
        if let Pick::RetrySettings(machine, agent) = pick {
            if plan.choices.can_retry(machine, agent) {
                self.state.update(cx, |state, cx| {
                    state.ask_agent_settings(machine.clone(), agent.clone(), cx)
                });
                cx.notify();
            }
            return;
        }
        let (mut project, mut picks) = (plan.form.project.clone(), plan.form.choices.clone());
        if plan.choices.take(pick, &mut project, &mut picks) {
            self.change(cx, |form| {
                form.project = project;
                form.choices = picks;
            });
            self.ask(cx);
        }
    }
}
