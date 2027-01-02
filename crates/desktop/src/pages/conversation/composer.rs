//! Drafts and the controls below the message box.

use super::{
    ConversationPage, MARGIN, column, draft_key,
    queue::{tile, tile_id},
};
use crate::pages::machine_icon;
use essorun_blocks::{
    attachments::{self, Attachment},
    button::Button,
    look::{Icon, TextStyle, colours},
    menu::{Menu, MenuRow, MenuSide, MenuState},
    message_box::{Labels, Layout, MessageBox, MessageEvent, PrimaryAction},
    row_button::RowButton,
};
use essorun_core::api::{SessionState, Setting};
use essorun_desktop::{
    daemon::{Failure, Key},
    state::{AppState, Delivery, MODEL, Operation, REASONING},
};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Role, StatefulInteractiveElement as _, Styled, Subscription, Task,
    TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use std::time::Duration;

const ACTION_PAUSE: Duration = Duration::from_millis(500);

pub(super) struct Composer {
    input: Entity<MessageBox>,
    menu: Entity<MenuState>,
    enabled: bool,
    action: Option<PrimaryAction>,
    action_pause: Option<Task<()>>,
    knows_agent: bool,
    placeholder: String,
    _input: Subscription,
    _menu: Subscription,
}

impl Composer {
    pub fn new(
        state: &Entity<AppState>,
        key: &Key,
        window: &mut Window,
        cx: &mut Context<ConversationPage>,
    ) -> Self {
        let input = cx.new(|cx| {
            MessageBox::new(
                "message-box",
                Layout::Conversation,
                "Message",
                "Write a message",
                labels("Send"),
                window,
                cx,
            )
        });
        let saved = state.read(cx).draft(&draft_key(key)).to_owned();
        let files = tiles(state.read(cx), key);
        let held = state.read(cx).unconfirmed(&draft_key(key)).is_some();
        input.update(cx, |input, cx| {
            input.set_attachments_enabled(false, cx);
            input.set_text(saved, window, cx);
            input.set_attachments(files, cx);
            if held {
                input.hold_for_reply(window, cx);
            }
        });
        let changes = cx.subscribe_in(
            &input,
            window,
            |page, input, event, window, cx| match event {
                MessageEvent::Changed => {
                    let text = input.read(cx).draft(cx).text;
                    let key = draft_key(&page.key);
                    page.state
                        .update(cx, |state, cx| state.set_draft(key, text, cx));
                }
                MessageEvent::Send(draft) => {
                    if !page.send(draft.text.clone(), false, cx) {
                        page.composer.restore(&page.state, &page.key, window, cx);
                    }
                }
                MessageEvent::Queue(draft) => {
                    if !page.queue(draft.text.clone(), cx) {
                        page.composer.restore(&page.state, &page.key, window, cx);
                    }
                }
                MessageEvent::Removed(file) => {
                    if let Some(file) = tile_id(file) {
                        let key = draft_key(&page.key);
                        page.state
                            .update(cx, |state, cx| state.remove_draft_file(&key, &file, cx));
                    }
                }
                MessageEvent::Stop => page.stop(cx),
                _ => {}
            },
        );
        let menu = cx.new(|cx| MenuState::new(cx));
        let menu_updates = cx.observe(&menu, |_, _, cx| cx.notify());
        Self {
            input,
            menu,
            enabled: true,
            action: None,
            action_pause: None,
            knows_agent: false,
            placeholder: String::new(),
            _input: changes,
            _menu: menu_updates,
        }
    }

    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    pub fn restore(
        &self,
        state: &Entity<AppState>,
        key: &Key,
        window: &mut Window,
        cx: &mut Context<ConversationPage>,
    ) {
        let files = tiles(state.read(cx), key);
        let key = draft_key(key);
        let draft = state.read(cx).draft(&key);
        if draft.is_empty()
            && files.is_empty()
            && state.read(cx).delivery(&key) == Some(&Delivery::Sent)
        {
            self.input.update(cx, |input, cx| {
                input.sent(window, cx);
                if !input.draft(cx).text.is_empty() {
                    input.set_text("", window, cx);
                }
            });
        } else {
            let text = draft.to_owned();
            let held = state.read(cx).unconfirmed(&key).is_some();
            self.input.update(cx, |input, cx| {
                input.failed(cx);
                if input.draft(cx).text != text {
                    input.set_text(text, window, cx);
                }
                input.set_attachments(files, cx);
                if held {
                    input.hold_for_reply(window, cx);
                }
            });
        }
    }
}

fn tiles(state: &AppState, key: &Key) -> Vec<Attachment> {
    let files = state.draft_files(&draft_key(key));
    files.iter().map(tile).collect()
}

pub(super) fn labels(send: &str) -> Labels {
    Labels {
        add_attachment: "Add pictures and files".into(),
        send: send.to_owned().into(),
        shelf: "Pictures and files".into(),
        attachments: attachments::Labels {
            picture: "Picture".into(),
            unavailable: "Picture unavailable".into(),
            remove_picture: "Remove picture".into(),
            remove_file: "Remove file".into(),
        },
    }
}

impl ConversationPage {
    fn can_send(&self, retry: bool, cx: &App) -> bool {
        let checking = retry
            && self
                .state
                .read(cx)
                .unconfirmed(&draft_key(&self.key))
                .is_some();
        self.composer.enabled
            && (checking
                || retry && self.retries_queue(cx)
                || self.primary_action(cx) == PrimaryAction::Send)
    }

    /// Whether the message was refused by the queue and the agent still works.
    fn retries_queue(&self, cx: &App) -> bool {
        let state = self.state.read(cx);
        state.draft_for_queue(&draft_key(&self.key)) && state.works(&self.key)
    }

    fn send(&self, text: String, retry: bool, cx: &mut Context<Self>) -> bool {
        if !self.can_send(retry, cx) {
            return false;
        }
        let key = self.key.clone();
        let queue = retry && self.retries_queue(cx);
        self.state.update(cx, |state, cx| {
            if queue {
                state.queue(key, text, cx);
            } else {
                state.say(key, text, cx);
            }
        });
        true
    }

    /// Cmd+Return. The agent can have finished since the box was drawn.
    fn queue(&self, text: String, cx: &mut Context<Self>) -> bool {
        if !self.state.read(cx).works(&self.key) {
            return self.send(text, false, cx);
        }
        let key = self.key.clone();
        let enabled = self.composer.enabled;
        if enabled {
            self.state
                .update(cx, |state, cx| state.queue(key, text, cx));
        }
        enabled
    }

    fn stop(&self, cx: &mut Context<Self>) {
        if self.composer.action_pause.is_none() && self.primary_action(cx) == PrimaryAction::Stop {
            let key = self.key.clone();
            self.state.update(cx, |state, cx| state.stop(key, cx));
        }
    }

    fn primary_action(&self, cx: &App) -> PrimaryAction {
        let state = self.state.read(cx);
        let stopping = matches!(
            state.operation(&Operation::Stop(self.key.clone())),
            Some(Delivery::Sending | Delivery::Sent)
        );
        if stopping {
            return PrimaryAction::Stopping;
        }
        let can_stop = match self.status(cx) {
            Some(SessionState::Preparing | SessionState::Waiting | SessionState::Working) => true,
            Some(SessionState::NeedsYou) => state
                .conversation(&self.key)
                .and_then(|view| view.history.open_question())
                .is_none_or(|question| question.choices.iter().all(|choice| choice.allows)),
            _ => false,
        };
        if can_stop {
            PrimaryAction::Stop
        } else {
            PrimaryAction::Send
        }
    }

    pub(super) fn sync_composer_action(&mut self, cx: &mut Context<Self>) {
        let action = self.primary_action(cx);
        if let Some(before) = self.composer.action.replace(action)
            && (before == PrimaryAction::Send) != (action == PrimaryAction::Send)
        {
            let timer = cx.background_executor().timer(ACTION_PAUSE);
            self.composer.action_pause = Some(cx.spawn(async move |entity, cx| {
                timer.await;
                let _ = entity.update(cx, |page, cx| {
                    page.composer.action_pause = None;
                    page.sync_composer_action(cx);
                    cx.notify();
                });
            }));
        }
        let paused = self.composer.action_pause.is_some();
        let queue = self.state.read(cx).works(&self.key);
        self.composer.input.update(cx, |input, cx| {
            input.set_primary_action(action, paused, cx);
            input.set_queue(queue);
        });
    }

    /// Return does nothing while the button shows Stop, so the box names the keys
    /// that do.
    pub(super) fn sync_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let words = if self.primary_action(cx) == PrimaryAction::Send {
            match self.agent_name(cx) {
                Some(name) => format!("Write to {name}"),
                None => "Write a message".into(),
            }
        } else {
            "⌘⏎ to queue".into()
        };
        if self.composer.placeholder != words {
            self.composer.placeholder.clone_from(&words);
            self.composer
                .input
                .update(cx, |input, cx| input.set_placeholder(words, window, cx));
        }
    }

    pub(super) fn composer_view(
        &mut self,
        short: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let queue = self.queue_view(short, window, cx);
        let state = self.state.read(cx);
        let draft = draft_key(&self.key);
        let delivery = state.delivery(&draft).cloned();
        let stop_error = self.failure(state.operation(&Operation::Stop(self.key.clone())), cx);
        let error = if delivery == Some(Delivery::Sending) {
            None
        } else if state.unconfirmed(&draft).is_some() {
            Some("The machine did not confirm the message. Try again: it arrives only once.".into())
        } else {
            self.failure(delivery.as_ref(), cx)
                .map(|reason| format!("Not sent. {reason}"))
                .or_else(|| state.draft_not_sent(&draft).then(|| "Not sent.".into()))
        }
        .filter(|_| state.has_draft(&draft));
        let machine = state.machine(&self.key.machine);
        let machine_symbol = machine_icon(machine);
        let machine = machine.map_or_else(|| "Machine".to_owned(), |machine| machine.name.clone());
        let info = state.session(&self.key).map(|row| &row.session.info);
        let values = info.map(|info| &info.settings);
        let offered = state.agent_settings(&self.key.machine, self.agent_id(cx));
        let settings = offered.and_then(|result| result.as_ref().ok());
        let value = |category: &str| {
            let setting = settings.and_then(|settings| {
                settings
                    .iter()
                    .find(|setting| setting.category.as_deref() == Some(category))
            });
            let id = values
                .and_then(|values| values.get(setting.map_or(category, |setting| &setting.id)));
            let label = id
                .or_else(|| setting.map(|setting| &setting.current))
                .map(|id| {
                    setting
                        .and_then(|setting| setting.choices.iter().find(|choice| &choice.id == id))
                        .map_or_else(|| id.clone(), |choice| choice.name.clone())
                });
            (setting, label)
        };
        let (model, model_name) = value(MODEL);
        let (reasoning, effort) = value(REASONING);
        let mode = state
            .session(&self.key)
            .and_then(|row| row.session.mode.clone());
        let machine_room = if mode.is_some() { 76. } else { 40. };
        let pending = [model, reasoning].into_iter().flatten().any(|setting| {
            state.operation(&Operation::Set(self.key.clone(), setting.id.clone()))
                == Some(&Delivery::Sending)
        });
        let setting_error = [model, reasoning]
            .into_iter()
            .flatten()
            .find_map(|setting| {
                let result = state.operation(&Operation::Set(self.key.clone(), setting.id.clone()));
                match result {
                    Some(Delivery::NotSent(Failure::NoAnswer)) => {
                        Some("The change was not confirmed.".into())
                    }
                    _ => self
                        .failure(result, cx)
                        .map(|reason| format!("Setting kept. {reason}")),
                }
            });
        let enabled = !pending
            && delivery != Some(Delivery::Sending)
            && info.is_some()
            && !state.edits_waiting(&self.key);
        let fallback_model = model_name.clone().unwrap_or_else(|| "Model".into());
        let opened = self.composer.menu.read(cx).is_open();
        let mut menu = None;
        if opened {
            let mut rows = Menu::new("model-menu", "Model and reasoning", px(263.));
            if let Some(model) = model {
                rows = rows.heading(format!(
                    "Models that {} offers on {machine}",
                    self.agent(cx)
                ));
                rows = self.setting_rows(rows, model, cx);
            }
            if let Some(reasoning) = reasoning {
                rows = rows.divider().heading("How much it thinks first");
                rows = self.setting_rows(rows, reasoning, cx);
            }
            if settings.is_none() {
                let message = offered
                    .and_then(|reply| reply.as_ref().err())
                    .map_or_else(|| "Loading models…".into(), ToString::to_string);
                rows = rows.heading(message);
                if offered.is_some() {
                    rows = rows.row(
                        MenuRow::new("retry-models", "Try again")
                            .on_click(cx.listener(|page, _, _, cx| page.get_models(cx))),
                    );
                }
            }
            menu = Some(rows.overlay(&self.composer.menu));
        }
        if self.composer.enabled != enabled {
            self.composer.enabled = enabled;
            self.composer
                .input
                .update(cx, |input, cx| input.set_send_enabled(enabled, cx));
        }
        let c = colours(cx);
        let narrow = self.bounds.size.width > px(0.) && self.bounds.size.width < px(400.);
        let trigger = RowButton::new("conversation-model", fallback_model.clone())
            .when_some(effort, RowButton::detail)
            .prioritise_detail(narrow)
            .open(opened)
            .disabled(pending)
            .on_click(cx.listener(|page, _, window, cx| {
                page.get_models(cx);
                page.composer.menu.update(cx, |menu, cx| {
                    menu.open_below(MenuSide::Right, px(6.), window, cx)
                });
            }));
        column()
            .id("conversation-composer")
            .test_support()
            .flex()
            .flex_col()
            .flex_none()
            .px(px(MARGIN))
            .pb(px(if short { 0. } else { 22. }))
            .gap(px(if short { 0. } else { 8. }))
            .when_some(stop_error, |footer, reason| {
                footer.child(
                    TextStyle::Text12
                        .paragraph(reason.clone(), c.failed, Default::default())
                        .id("stop-error")
                        .role(Role::Status)
                        .aria_label(reason)
                        .test_support(),
                )
            })
            .when_some(error, |footer, reason| {
                footer.child(self.message_problem(reason, cx))
            })
            .when(delivery == Some(Delivery::Sending), |footer| {
                footer.child(TextStyle::Text12.line("Sending…", c.text_quiet))
            })
            .when_some(setting_error, |footer, reason| {
                footer.child(TextStyle::Text12.paragraph(reason, c.failed, Default::default()))
            })
            .children(self.reason_drafts(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(queue)
                    .child(self.composer.input.clone()),
            )
            .child(
                div()
                    .id("conversation-options")
                    .test_support()
                    .flex()
                    .h(px(24.))
                    .gap(px(12.))
                    .justify_between()
                    .min_w_0()
                    .px(px(14.))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .gap(px(18.))
                            .when(narrow, |left| {
                                left.flex_grow(1.)
                                    .flex_shrink_0()
                                    .flex_basis(px(machine_room))
                            })
                            .child(RowButton::new("machine", machine).icon(machine_symbol))
                            .when_some(mode, |left, mode| {
                                let icon = if mode == "YOLO" {
                                    Icon::Unlock
                                } else {
                                    Icon::Lock
                                };
                                left.child(
                                    RowButton::new("permission-mode", mode)
                                        .icon(icon)
                                        .icon_only(narrow)
                                        .open(false)
                                        .disabled(true),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .min_w_0()
                            .child(self.composer.menu.read(cx).anchor(trigger).min_w_0()),
                    ),
            )
            .children(menu)
    }

    fn set_choice(&self, setting: &Setting, choice: String, cx: &mut Context<Self>) {
        let key = self.key.clone();
        self.state
            .update(cx, |state, cx| state.set(key, setting, choice, cx));
    }

    fn setting_rows(&self, mut menu: Menu, setting: &Setting, cx: &Context<Self>) -> Menu {
        let selected = self
            .state
            .read(cx)
            .session(&self.key)
            .and_then(|row| row.session.info.settings.get(&setting.id))
            .unwrap_or(&setting.current);
        for (index, choice) in setting.choices.iter().enumerate() {
            let value = choice.id.clone();
            let which = setting.clone();
            menu = menu.row(
                MenuRow::new(format!("{}-{index}", setting.id), choice.name.clone())
                    .selected(&value == selected)
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.set_choice(&which, value.clone(), cx)
                    })),
            );
        }
        menu
    }

    /// The names of the agents come with the news of the machine, often after
    /// the page is there. The row below the box also needs what the agent offers.
    pub(super) fn meet_agent(&mut self, cx: &mut Context<Self>) {
        if !self.composer.knows_agent && self.agent_name(cx).is_some() {
            self.composer.knows_agent = true;
            self.get_models(cx);
        }
    }

    fn get_models(&self, cx: &mut Context<Self>) {
        let agent = self.agent_id(cx).to_owned();
        let machine = self.key.machine.clone();
        self.state
            .update(cx, |state, cx| state.ask_agent_settings(machine, agent, cx));
    }

    fn message_problem(&self, reason: String, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                TextStyle::Text12
                    .paragraph(reason, c.failed, Default::default())
                    .flex_1(),
            )
            .child(
                Button::new("retry-message", "Try again")
                    .disabled(!self.can_send(true, cx))
                    .on_click(cx.listener(|page, _, _, cx| {
                        let text = page.state.read(cx).draft(&draft_key(&page.key)).to_owned();
                        page.send(text, true, cx);
                    })),
            )
    }
}
