//! The page for writing a new session and choosing where it starts.

mod choices;
mod menus;
#[cfg(all(test, feature = "example"))]
mod tests;

use self::{
    choices::{Choices, Target, machine_problem, recent_project},
    menus::{Pick, Picker},
};
use super::{Caption, Page, machine_icon};
use essorun_blocks::{
    attachments,
    button::Button,
    checkbox::Checkbox,
    command_box::{CommandBox, Kind},
    list_row::Symbol,
    look::{Icon, TextStyle, VisibleText, colours},
    menu::MenuState,
    message_box::{Labels, Layout, MessageBox, MessageEvent},
    row_button::RowButton,
    segments::{Segment, Segments},
    status::State,
};
use essorun_core::{api::NewSession, id::Id};
use essorun_desktop::{
    daemon::MachineId,
    memory::{Attempt, DraftKey, NewSessionChoices},
    state::{AppState, Change, Delivery, MODEL, REASONING},
};
use gpui_kit::{
    App, AppContext as _, ClipboardEntry, Context, Div, ElementId, Entity, EntityId, FocusHandle,
    InteractiveElement, IntoElement, ParentElement, Render, RenderOnce, Role, ScrollHandle,
    Stateful, StatefulInteractiveElement, Styled, Subscription, TestSupportExt as _, Window,
    base::input::Paste, div, point, prelude::FluentBuilder as _, px, relative,
};
use std::collections::BTreeMap;

pub struct NewSessionPage {
    key: DraftKey,
    state: Entity<AppState>,
    message: Entity<MessageBox>,
    project: Option<String>,
    picks: NewSessionChoices,
    last_agent: String,
    remembered: BTreeMap<String, BTreeMap<String, String>>,
    reviewed: Option<Target>,
    send_enabled: bool,
    menus: [Entity<MenuState>; 4],
    scroll: ScrollHandle,
    section_focus: [FocusHandle; 4],
    focused: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl Page for NewSessionPage {
    type Key = Id;

    fn new(state: Entity<AppState>, id: Id, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let memory = state.read(cx).memory();
        let project = memory
            .new_projects
            .get(&id)
            .cloned()
            .or_else(|| recent_project(state.read(cx)));
        let picks = memory
            .new_session_choices
            .get(&id)
            .cloned()
            .unwrap_or_default();
        let last_agent = memory.last_agent.clone();
        let remembered = memory.agent_settings.clone();
        let key = DraftKey::NewSession(id);
        let text = state.read(cx).draft(&key).to_owned();
        let held = held(state.read(cx), &key);
        let message = cx.new(|cx| {
            let mut message = MessageBox::new(
                "new-session-message",
                Layout::Expanded,
                "Task",
                "Write a task",
                Labels {
                    add_attachment: "Add pictures and files".into(),
                    send: "Start session".into(),
                    shelf: "Pictures and files".into(),
                    attachments: attachments::Labels {
                        picture: "Picture".into(),
                        unavailable: "Picture unavailable".into(),
                        remove_picture: "Remove picture".into(),
                        remove_file: "Remove file".into(),
                    },
                },
                window,
                cx,
            );
            message.set_attachments_enabled(false, cx);
            message.set_send_enabled(false, cx);
            message.set_text(text, window, cx);
            if held {
                message.hold_for_reply(window, cx);
            }
            message
        });
        let menus = std::array::from_fn(|_| cx.new(|cx| MenuState::new(cx)));
        let scroll = ScrollHandle::new();
        let section_focus = std::array::from_fn(|_| cx.focus_handle());
        let mut subscriptions = vec![
            cx.subscribe_in(&state, window, Self::state_changed),
            cx.subscribe_in(&message, window, Self::message_changed),
        ];
        for menu in &menus {
            subscriptions.push(cx.observe(menu, |_, _, cx| cx.notify()));
        }
        cx.defer_in(window, |page, _, cx| page.ask(cx));
        Self {
            key,
            state,
            message,
            project,
            picks,
            last_agent,
            remembered,
            reviewed: None,
            send_enabled: false,
            menus,
            scroll,
            section_focus,
            focused: None,
            _subscriptions: subscriptions,
        }
    }

    fn caption(_: &Id, _: &AppState) -> Caption {
        Caption {
            title: "New session".into(),
            symbol: Symbol::mark(State::Quiet, "New session"),
        }
    }

    fn focus(&self, cx: &App) -> FocusHandle {
        self.message.read(cx).focus_handle(cx)
    }
}

impl NewSessionPage {
    fn choices<'a>(&self, state: &'a AppState) -> Choices<'a> {
        Choices::read(
            state,
            self.project.as_deref(),
            &self.picks,
            &self.last_agent,
            &self.remembered,
        )
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if state.delivery(&self.key) == Some(&Delivery::Sending)
            && pending(state, &self.key).is_none()
        {
            return;
        }
        if self.project.is_none() {
            self.project = recent_project(state);
        }
        let choices = self.choices(state);
        if let Some((machine, agent)) = choices.pair()
            && choices.failure.is_none()
        {
            let (machine, agent) = (machine.id.clone(), agent.id.clone());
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
            Change::Settings(..) => {}
            Change::Draft(key) if *key == self.key => {
                let state = self.state.read(cx);
                let held = held(state, key);
                let sent = state.delivery(key) == Some(&Delivery::Sent);
                let text = state.draft(key).to_owned();
                self.message.update(cx, |message, cx| {
                    if held {
                        message.hold_for_reply(window, cx);
                    } else if sent && text.is_empty() {
                        message.sent(window, cx);
                    } else {
                        message.failed(cx);
                        message.set_text(text, window, cx);
                    }
                });
            }
            _ => return,
        }
        cx.notify();
    }

    fn message_changed(
        &mut self,
        _: &Entity<MessageBox>,
        event: &MessageEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            MessageEvent::Changed => {
                let text = self.message.read(cx).draft(cx).text;
                let id = self.id().clone();
                self.state.update(cx, |state, cx| {
                    if !text.is_empty() && !state.memory().new_projects.contains_key(&id) {
                        state.remember_new_session_choices(
                            &id,
                            self.project.clone(),
                            self.picks.clone(),
                        );
                    }
                    state.set_draft(self.key.clone(), text, cx);
                });
            }
            MessageEvent::Send(draft) => self.send(draft.text.clone(), window, cx),
            _ => {}
        }
    }

    fn id(&self) -> &Id {
        let DraftKey::NewSession(id) = &self.key else {
            unreachable!()
        };
        id
    }

    fn send(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if held(state, &self.key) {
            return;
        }
        if let Some(target) = self.choices(state).target()
            && self.reviewed.as_ref() == Some(&target)
            && !text.trim().is_empty()
        {
            let id = self.id().clone();
            let request = NewSession {
                permission: None,
                files: Vec::new(),
                new_worktree: true,
                id: id.clone(),
                project: target.project,
                agent: target.agent,
                message: text,
                settings: target.settings,
            };
            self.state
                .update(cx, |state, cx| state.start(id, target.machine, request, cx));
        } else {
            self.message.update(cx, |message, cx| message.failed(cx));
            self.focus(cx).focus(window, cx);
            cx.notify();
        }
    }

    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if state.delivery(&self.key) == Some(&Delivery::Sending) {
            return;
        }
        if let Some((machine, request)) = pending(state, &self.key) {
            if state
                .machine(machine)
                .is_some_and(|machine| machine.connected)
            {
                let (id, machine, request) = (self.id().clone(), machine.clone(), request.clone());
                self.state
                    .update(cx, |state, cx| state.start(id, machine, request, cx));
            }
        } else {
            let text = self.message.read(cx).draft(cx).text;
            self.send(text, window, cx);
        }
    }

    fn pick(&mut self, pick: &Pick, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if held(state, &self.key) {
            return;
        }
        let choices = self.choices(state);
        match pick {
            Pick::Project(name) if choices.projects.iter().any(|project| project.name == name) => {
                self.project = Some(name.clone());
            }
            Pick::Machine(id) if choices.machines.iter().any(|m| &m.id == id && m.connected) => {
                self.picks.machine = Some(id.clone());
            }
            Pick::Agent(id)
                if choices
                    .agents
                    .iter()
                    .any(|a| &a.id == id && a.problem.is_none()) =>
            {
                self.picks.agent = Some(id.clone());
            }
            Pick::Setting(machine, agent, kind, value)
                if choices
                    .pair()
                    .is_some_and(|(m, a)| &m.id == machine && &a.id == agent)
                    && choices::setting(choices.catalogue, kind)
                        .is_some_and(|setting| setting.choices.iter().any(|v| &v.id == value)) =>
            {
                self.picks
                    .settings
                    .entry(agent.clone())
                    .or_default()
                    .insert(kind.to_string(), value.clone());
            }
            Pick::RetrySettings(machine, agent) => {
                if choices.failure.is_some()
                    && choices
                        .pair()
                        .is_some_and(|(m, a)| &m.id == machine && &a.id == agent)
                {
                    self.state.update(cx, |state, cx| {
                        state.ask_agent_settings(machine.clone(), agent.clone(), cx)
                    });
                    cx.notify();
                }
                return;
            }
            _ => return,
        }
        let id = self.id().clone();
        self.state.update(cx, |state, _| {
            state.remember_new_session_choices(&id, self.project.clone(), self.picks.clone());
        });
        self.ask(cx);
        cx.notify();
    }

    fn row(
        &self,
        choices: &Choices,
        attempt: Option<(&MachineId, &NewSession)>,
        cx: &Context<Self>,
    ) -> Div {
        let held = held(self.state.read(cx), &self.key);
        let project = attempt.map_or(choices.project.unwrap_or("Project"), |(_, r)| &r.project);
        let machine = attempt.map_or(choices.machine, |(id, _)| self.state.read(cx).machine(id));
        let machine_name = machine.map_or("Machine", |machine| &machine.name);
        let icon = machine_icon(machine);
        let agent = attempt.map_or_else(
            || choices.agent.map_or("Agent", |agent| agent.name.as_str()),
            |(_, request)| {
                machine
                    .and_then(|m| m.status.as_ref())
                    .and_then(|status| status.agents.iter().find(|a| a.id == request.agent))
                    .map_or("Agent", |agent| &agent.name)
            },
        );
        let previous = |kind| {
            let (machine, request) = attempt?;
            let offered = self
                .state
                .read(cx)
                .agent_settings(machine, &request.agent)?;
            let setting = choices::setting(offered.as_ref().ok()?, kind)?;
            let id = request
                .settings
                .get(&setting.id)
                .unwrap_or(&setting.current);
            let choice = setting.choices.iter().find(|choice| &choice.id == id)?;
            Some(choice.name.as_str())
        };
        let model = if let Some((_, request)) = attempt {
            previous(MODEL).unwrap_or(if request.settings.is_empty() {
                "Agent default"
            } else {
                "Model"
            })
        } else if choices.loading {
            "Loading models…"
        } else if choices.failure.is_some() {
            "Models unavailable"
        } else {
            choices
                .model
                .as_ref()
                .map_or("Agent default", |model| model.name)
        };
        let reasoning = if held {
            previous(REASONING)
        } else {
            choices.reasoning.as_ref().map(|value| value.name)
        };
        let model = RowButton::new("new-session-model", model.to_owned())
            .when_some(reasoning, |button, reasoning| {
                button.detail(reasoning.to_owned())
            });
        let mode = attempt
            .map_or(choices.mode, |(_, request)| {
                machine?.modes.get(&request.agent).map(String::as_str)
            })
            .unwrap_or("Permission mode");

        div()
            .flex()
            .flex_wrap()
            .justify_between()
            .gap_y(px(4.))
            .gap_x(px(18.))
            .px(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .max_w_full()
                    .gap(px(18.))
                    .child(
                        self.trigger(
                            Picker::Project,
                            RowButton::new("new-session-project", project.to_owned())
                                .icon(Icon::Folder),
                            held || choices.projects.is_empty(),
                            cx,
                        ),
                    )
                    .child(self.trigger(
                        Picker::Machine,
                        RowButton::new("new-session-machine", machine_name.to_owned()).icon(icon),
                        held || choices.machines.is_empty(),
                        cx,
                    ))
                    .child(
                        div().flex_none().child(
                            Checkbox::new("new-session-worktree", "New worktree")
                                .selected(true)
                                .disabled(true),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .max_w_full()
                    .min_w_0()
                    .gap_x(px(18.))
                    .gap_y(px(4.))
                    .child(self.trigger(
                        Picker::Agent,
                        RowButton::new("new-session-agent", agent.to_owned()).icon(Icon::Agent),
                        held || choices.agents.is_empty()
                            || choices.machine.is_none_or(|m| !m.connected),
                        cx,
                    ))
                    .child(self.trigger(
                        Picker::Model,
                        model,
                        held || choices.pair().is_none() || choices.loading,
                        cx,
                    ))
                    .child(
                        div().w(px(123.5)).max_w_full().child(
                            RowButton::new("new-session-mode", mode.to_owned())
                                .icon(Icon::Lock)
                                .open(false)
                                .disabled(true),
                        ),
                    ),
            )
    }

    fn sign_in_status(choices: &Choices, cx: &Context<Self>) -> Option<SignIn> {
        let command = choices.sign_in?;
        let (machine, agent) = choices.pair()?;
        let name = &agent.name;
        let reason = if machine.is_this_mac() {
            format!("{name} is not signed in on this Mac. Sign in, then try again:")
        } else {
            format!(
                "{name} is not signed in on {}. Sign in there, then try again:",
                machine.name
            )
        };
        let retry = Pick::RetrySettings(machine.id.clone(), agent.id.clone());
        Some(SignIn {
            page: cx.entity_id(),
            reason,
            command,
            retry: Button::new(
                "new-session-retry-settings",
                if choices.loading {
                    "Trying again…"
                } else {
                    "Try again"
                },
            )
            .main()
            .min_width(px(86.))
            .disabled(choices.loading)
            .on_click(cx.listener(move |page, _, _, cx| page.pick(&retry, cx))),
        })
    }

    fn status(&self, choices: &Choices, state: &AppState, cx: &Context<Self>) -> Option<Div> {
        let delivery = state.delivery(&self.key);
        let held = pending(state, &self.key);
        if held.is_none()
            && delivery != Some(&Delivery::Sending)
            && let Some(status) = Self::sign_in_status(choices, cx)
        {
            return Some(div().child(status));
        }
        let machine = held
            .and_then(|(id, _)| state.machine(id))
            .or(choices.machine);
        let reconnect = machine.filter(|machine| machine.not_running());
        let agent = choices.agent.map_or("The agent", |agent| &agent.name);
        let (title, detail, retry) = match delivery {
            Some(Delivery::Sending) if held.is_none() => (
                "Checking model and reasoning…",
                "The agent is checking what settings it offers.".into(),
                false,
            ),
            Some(Delivery::Sending) => ("Starting session…", String::new(), false),
            _ if held.is_some() => {
                let (machine, request) = held?;
                let name = state
                    .machine(machine)
                    .map_or("the machine", |machine| &machine.name);
                let follow_up = if state.machine(machine).is_some_and(|m| m.connected) {
                    format!("Try again on {name} to check the same request.")
                } else if reconnect.is_some() {
                    "Reconnect to check the same request.".into()
                } else {
                    format!("Reconnect {name} to check the same request.")
                };
                let reason = match delivery {
                    Some(Delivery::NotSent(failure)) => state.failure_words(machine, failure),
                    _ => format!(
                        "The earlier request to start a session in {} may have arrived.",
                        request.project
                    ),
                };
                (
                    "Could not confirm the session",
                    format!("{reason} {follow_up}"),
                    state.machine(machine).is_some_and(|m| m.connected),
                )
            }
            Some(Delivery::NotSent(failure)) => {
                let changes = choices.changes.iter().map(|change| format!(" {change}"));
                let reason = reconnect
                    .or_else(|| match state.machines() {
                        [machine] => Some(machine),
                        _ => None,
                    })
                    .map_or_else(
                        || failure.to_string(),
                        |machine| state.failure_words(&machine.id, failure),
                    );
                (
                    "Not sent",
                    format!(
                        "{reason}{} Check the choices or try again.",
                        changes.collect::<String>()
                    ),
                    choices.target().is_some() && !state.draft(&self.key).trim().is_empty(),
                )
            }
            _ if state.draft_not_sent(&self.key) => (
                "Not sent",
                "Check the choices or try again.".into(),
                choices.target().is_some() && !state.draft(&self.key).trim().is_empty(),
            ),
            _ if choices.projects.is_empty()
                && !state.machines().is_empty()
                && state
                    .machines()
                    .iter()
                    .all(|machine| machine.status.is_none()) =>
            {
                ("Waiting for projects…", String::new(), false)
            }
            _ if choices.projects.is_empty() => (
                "No projects yet",
                "A project is needed to start a session.".into(),
                false,
            ),
            _ if let Some(problem) = choices.machine.and_then(machine_problem) => (
                "Machine unavailable",
                if choices.machine.is_some_and(|machine| machine.is_this_mac()) {
                    problem
                } else {
                    format!("{problem} Choose an available machine.")
                },
                false,
            ),
            _ if choices.pair().is_none() => (
                "No agents available",
                if choices.agents.is_empty() {
                    "This machine has no agents ready to start.".into()
                } else {
                    agent_problems(choices)
                },
                false,
            ),
            _ if choices.chosen && choices.loading => (
                "Checking your model…",
                format!("{agent} is asked whether it still offers it."),
                false,
            ),
            _ if choices.loading => (
                "Loading models…",
                format!("You can keep writing while {agent} answers."),
                false,
            ),
            _ if let Some(failure) = choices.failure => (
                "Models unavailable",
                if choices.chosen {
                    format!("{failure} Open the model menu to try again.")
                } else {
                    format!(
                        "{failure} The session starts with the model that {agent} takes by itself."
                    )
                },
                false,
            ),
            _ if !choices.changes.is_empty() => (
                "Choices updated",
                format!(
                    "{} Check the choices before sending.",
                    choices.changes.join(" ")
                ),
                false,
            ),
            _ => return None,
        };
        let c = colours(cx);
        let detail =
            if reconnect.is_some() && !detail.contains(essorun_desktop::daemon::MAC_NOT_RUNNING) {
                format!("{} {detail}", essorun_desktop::daemon::MAC_NOT_RUNNING)
            } else {
                detail
            };
        let detail = VisibleText::new(&detail).accessible().clone();
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .id("new-session-status")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(title)
                        .aria_description(detail.clone())
                        .min_w_0()
                        .child(TextStyle::Text12Strong.line(title, c.text))
                        .child(TextStyle::Text12.paragraph(
                            detail,
                            c.text_quiet,
                            Default::default(),
                        )),
                )
                .when_some(
                    reconnect.filter(|_| delivery != Some(&Delivery::Sending)),
                    |row, machine| {
                        let id = machine.id.clone();
                        row.child(Button::new("new-session-reconnect", "Try again").on_click(
                            cx.listener(move |page, _, _, cx| {
                                page.state.update(cx, |state, cx| state.try_again(&id, cx));
                            }),
                        ))
                    },
                )
                .when(retry && reconnect.is_none(), |row| {
                    row.child(
                        Button::new("new-session-retry", "Try again")
                            .on_click(cx.listener(|page, _, window, cx| page.retry(window, cx))),
                    )
                }),
        )
    }

    fn section(&self, index: usize, child: impl IntoElement) -> Stateful<Div> {
        div()
            .id(("new-session-section", index))
            .track_focus(&self.section_focus[index])
            .w_full()
            .max_w(px(710.))
            .flex_none()
            .child(child)
    }

    fn reveal_focus(&mut self, window: &Window, cx: &App) {
        let focused = window.focused(cx);
        if self.focused == focused || !window.last_input_was_keyboard() {
            self.focused = focused;
            return;
        }
        self.focused = focused;
        if self.message.read(cx).send_focus_handle().is_focused(window) {
            if let Some(message) = self.scroll.bounds_for_item(1) {
                let viewport = self.scroll.bounds();
                let offset = self.scroll.offset();
                self.scroll.set_offset(point(
                    offset.x,
                    offset.y.min(viewport.bottom() - message.bottom()),
                ));
            }
        } else if let Some(index) = self
            .section_focus
            .iter()
            .position(|section| section.contains_focused(window, cx))
        {
            self.scroll.scroll_to_item(index);
        }
    }
}

impl Render for NewSessionPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reveal_focus(window, cx);
        let state = self.state.read(cx);
        let choices = self.choices(state);
        let attempt = pending(state, &self.key);
        self.reviewed = choices.target();
        let enabled = self.reviewed.is_some() && !held(state, &self.key);

        let heading = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(10.))
            .child(
                div()
                    .id("new-session-title")
                    .test_support()
                    .role(Role::Heading)
                    .aria_label("What should be done?")
                    .child(TextStyle::Title20.line("What should be done?", colours(cx).text)),
            )
            .child(Segments::new(
                "new-session-kind",
                "Session type",
                [
                    Segment::new("Chat", Icon::Chat),
                    Segment::new("Terminal", Icon::Terminal).disabled(true),
                ],
            ));
        let mut status = self.status(&choices, state, cx);
        if choices.pair().is_some() && self.menus[Picker::Agent as usize].read(cx).is_open() {
            let problems = agent_problems(&choices);
            if !problems.is_empty() {
                let c = colours(cx);
                status = Some(
                    div().children(status).child(
                        VisibleText::lines(&problems)
                            .labelled("agent-problems", TextStyle::Text12, c.text_quiet, c)
                            .test_support()
                            .role(Role::Status),
                    ),
                );
            }
        }
        let row = self.row(&choices, attempt, cx);
        let overlays = self.overlays(&choices, cx);
        if self.send_enabled != enabled {
            self.send_enabled = enabled;
            self.message
                .update(cx, |message, cx| message.set_send_enabled(enabled, cx));
        }
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().h(relative(168. / 866.)).max_h(px(168.)).flex_none())
            .child(
                div()
                    .id("new-session-page")
                    .test_support()
                    .role(Role::ScrollView)
                    .aria_label("New session")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .items_center()
                    .px(px(14.))
                    .pb(px(8.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .capture_action(cx.listener(|page, _: &Paste, window, cx| {
                        if page.focus(cx).is_focused(window)
                            && cx.read_from_clipboard().is_some_and(|item| {
                                item.into_entries().any(|entry| {
                                    matches!(
                                        entry,
                                        ClipboardEntry::Image(_) | ClipboardEntry::ExternalPaths(_)
                                    )
                                })
                            })
                        {
                            cx.stop_propagation();
                        }
                    }))
                    .child(self.section(0, heading).pb(px(12.)))
                    .child(self.section(1, self.message.clone()).pb(px(8.)))
                    .child(self.section(2, row))
                    .when_some(status, |page, status| {
                        page.child(self.section(3, status).pt(px(8.)))
                    }),
            )
            .children(overlays)
    }
}

/// A sign-in command and a fresh check for the same agent.
#[derive(IntoElement)]
struct SignIn {
    page: EntityId,
    reason: String,
    command: &'static str,
    retry: Button,
}

impl RenderOnce for SignIn {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = ElementId::from(("new-session-login-command", self.page));
        let command = window.use_keyed_state((id, self.command), cx, |_, _| {
            CommandBox::new(
                "new-session-login-command",
                self.command,
                "Copy command",
                "Copied",
                Kind::Box,
            )
        });
        let c = colours(cx);
        let reason = VisibleText::new(&self.reason);
        let label = reason.accessible().clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                reason
                    .element(TextStyle::Text13Strong, c.text, c)
                    .id("new-session-sign-in")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(label),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(div().min_w_0().flex_1().flex_basis(px(160.)).child(command))
                    .child(self.retry),
            )
    }
}

fn agent_problems(choices: &Choices) -> String {
    choices
        .agents
        .iter()
        .filter_map(|agent| {
            agent
                .problem
                .as_ref()
                .map(|reason| format!("{} · {}", agent.name, reason))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn held(state: &AppState, key: &DraftKey) -> bool {
    state.delivery(key) == Some(&Delivery::Sending) || pending(state, key).is_some()
}

/// A start that may already have reached the machine.
fn pending<'a>(state: &'a AppState, key: &DraftKey) -> Option<(&'a MachineId, &'a NewSession)> {
    match state.unconfirmed(key)? {
        Attempt::Start { machine, request } => Some((machine, request)),
        Attempt::Message { .. } => None,
    }
}
