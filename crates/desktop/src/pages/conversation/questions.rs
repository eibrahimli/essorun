//! Permission review and a reason that follows a denial.

use super::{
    ConversationPage,
    command::{Input, distinct_output},
};
use essorun_blocks::{
    button::Button,
    dialog::{Dialog, DialogButton, DialogState, DialogWidth},
    field::{Field, FieldEvent},
    look::{Icon, TextStyle, VisibleText, colours},
    menu::{Menu, MenuRow, MenuState},
    permission::{Answer, Labels, Permission, PermissionState, Request},
    status::State,
};
use essorun_core::api::{AnswerChoice, SessionState};
use essorun_desktop::{
    conversation::Question,
    daemon::Failure,
    memory::DraftKey,
    state::{Delivery, Denial, Operation, ReasonAction},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, Focusable as _, IntoElement,
    ParentElement, Pixels, Styled, Subscription, Window, div, point, prelude::FluentBuilder as _,
    px,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

type CardKey = (u64, usize);

struct Review {
    number: u64,
    title: String,
    command: String,
    change: String,
    source: String,
    choices: Vec<AnswerChoice>,
}

impl Review {
    fn new(question: &Question, workspace: Option<&std::path::Path>) -> Self {
        let step = &question.step;
        let source = step.input.as_deref().unwrap_or_default();
        let input = Input::new(source, workspace);
        let title = match &input.host {
            Some(host) if question.network_access => format!("Connect to {host}?"),
            _ => question_title(question),
        };
        let output = step
            .output
            .as_deref()
            .and_then(|output| distinct_output(step.input.as_deref(), output));
        let change = input
            .fields
            .iter()
            .map(|field| field.text().into())
            .chain(step.files.iter().map(|file| file.to_string_lossy()))
            .chain(output.map(Into::into))
            .collect::<Vec<_>>()
            .join("\n");
        Self {
            number: question.number,
            title,
            command: input.command,
            change,
            source: source.into(),
            choices: question.choices.clone(),
        }
    }

    fn request(&self, index: usize, agent: &str) -> Request {
        Request::new(
            format!("{}/{index}", self.number),
            format!("{agent} needs your permission"),
            self.title.clone(),
            self.command.clone(),
        )
        .change(self.change.clone())
        .source(self.source.clone())
    }
}

struct Card {
    view: Entity<Permission>,
    request: Request,
    state: PermissionState,
}

struct Reason {
    number: u64,
    field: Entity<Field>,
    _edits: Subscription,
}

pub(super) struct Questions {
    cards: BTreeMap<CardKey, Card>,
    menu: Entity<MenuState>,
    menu_question: Option<u64>,
    menu_bounds: BTreeMap<u64, Rc<Cell<Bounds<Pixels>>>>,
    dialog: Entity<DialogState>,
    reason: Option<Reason>,
    choices: BTreeMap<u64, String>,
    _menu: Subscription,
    _dialog: Subscription,
}

impl Questions {
    pub fn new(cx: &mut Context<ConversationPage>) -> Self {
        let menu = cx.new(|cx| MenuState::new(cx));
        let dialog = cx.new(|cx| DialogState::new(cx));
        Self {
            _menu: cx.observe(&menu, |_, _, cx| cx.notify()),
            _dialog: cx.observe(&dialog, |_, _, cx| cx.notify()),
            menu,
            menu_question: None,
            menu_bounds: BTreeMap::new(),
            dialog,
            reason: None,
            cards: BTreeMap::new(),
            choices: BTreeMap::new(),
        }
    }
}

impl ConversationPage {
    pub(super) fn open_question_number(&self, cx: &App) -> Option<u64> {
        self.state
            .read(cx)
            .conversation(&self.key)?
            .history
            .open_question()
            .map(|question| question.number)
    }

    fn is_open(&self, number: u64, cx: &App) -> bool {
        (self.state.read(cx).conversation(&self.key))
            .is_some_and(|view| view.history.question(number).is_some())
    }

    pub(super) fn sync_questions(&mut self, cx: &App) {
        let history = self
            .state
            .read(cx)
            .conversation(&self.key)
            .map(|view| &view.history);
        let open = |number| {
            history
                .and_then(|history| history.question(number))
                .is_some()
        };
        self.questions.cards.retain(|(number, _), _| open(*number));
        self.questions.choices.retain(|number, _| open(*number));
        self.questions.menu_bounds.retain(|number, _| open(*number));
    }

    pub(super) fn question_cards(&mut self, number: u64, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let Some(question) = state
            .read(cx)
            .conversation(&self.key)
            .and_then(|view| view.history.question(number))
        else {
            return div().into_any_element();
        };
        let review = self.review(question, cx);
        let delivery = state
            .read(cx)
            .operation(&Operation::Answer(self.key.clone(), number))
            .cloned();
        let attempted = self.questions.choices.get(&number).cloned();
        let sending = matches!(delivery, Some(Delivery::Sending | Delivery::Sent));
        let c = colours(cx);
        let mut group = div().flex().flex_col().gap(px(8.));
        for (index, pair) in choice_cards(&review.choices).into_iter().enumerate() {
            let (deny, allow) = pair;
            let attempted_answer = attempted.as_ref().and_then(|attempt| {
                if deny.is_some_and(|choice| &choice.id == attempt) {
                    Some(Answer::Deny)
                } else if allow.is_some_and(|choice| &choice.id == attempt) {
                    Some(Answer::Allow)
                } else {
                    None
                }
            });
            let permission = match (delivery.as_ref(), attempted_answer) {
                (Some(Delivery::NotSent(_)), Some(answer)) => PermissionState::NotSent {
                    answer,
                    title: if delivery == Some(Delivery::NotSent(Failure::NoAnswer)) {
                        "Not confirmed"
                    } else {
                        "Not sent"
                    }
                    .into(),
                    detail: self
                        .failure(delivery.as_ref(), cx)
                        .unwrap_or_default()
                        .into(),
                },
                _ if sending => PermissionState::Sending,
                _ => PermissionState::Waiting,
            };
            let view = self.permission(&review, index, pair, permission, cx);
            group = group.child(view);
        }
        let bounds = self
            .questions
            .menu_bounds
            .entry(number)
            .or_default()
            .clone();
        group
            .on_children_prepainted(move |children, _, _| {
                if let Some(first) = children.first() {
                    bounds.set(*first);
                }
            })
            .when(sending, |group| {
                group.child(TextStyle::Text12.line("Sending answer…", c.text_quiet))
            })
            .when(review.choices.is_empty(), |group| {
                group
                    .child(TextStyle::Text13.paragraph(review.title, c.text, Default::default()))
                    .when(!review.command.trim().is_empty(), |group| {
                        group.child(VisibleText::new(&review.command).element(
                            TextStyle::Code12,
                            c.text,
                            c,
                        ))
                    })
                    .when(!review.change.trim().is_empty(), |group| {
                        group.child(VisibleText::lines(&review.change).element(
                            TextStyle::Code12,
                            c.text,
                            c,
                        ))
                    })
                    .child(TextStyle::Text12.line("The agent offered no choices.", c.text_quiet))
            })
            .when(
                self.status(cx) == Some(SessionState::NeedsYou)
                    && self.open_question_number(cx) == Some(number)
                    && review.choices.iter().all(|choice| choice.allows),
                |group| group.child(self.busy_line("Needs you".into(), State::NeedsYou, cx)),
            )
            .into_any_element()
    }

    fn permission(
        &mut self,
        review: &Review,
        index: usize,
        pair: Pair<'_>,
        state: PermissionState,
        cx: &mut Context<Self>,
    ) -> Entity<Permission> {
        let number = review.number;
        let key = (number, index);
        let request = review.request(index, &self.agent(cx));
        let card = self.questions.cards.entry(key).or_insert_with(|| {
            let (deny, allow) = pair;
            let simple = review.choices.len() == 2 && deny.is_some() && allow.is_some();
            let label = |choice: Option<&AnswerChoice>, name: &str| {
                choice
                    .filter(|_| !simple)
                    .map_or_else(|| name.to_owned(), |choice| choice.name.clone())
                    .into()
            };
            let labels = Labels {
                deny: label(deny, "Deny"),
                allow: label(allow, "Allow"),
                more: "More choices".into(),
                retry: "Try again".into(),
                command: "Requested action".into(),
                scroll_hint: "Scroll to read the whole request".into(),
            };
            let deny_id = deny.map(|choice| choice.id.clone());
            let allow_id = allow.map(|choice| choice.id.clone());
            let more = index == 0 && deny.is_some();
            let page = cx.weak_entity();
            let open = page.clone();
            let builder = Permission::new(
                format!("permission-{number}-{index}"),
                request.clone(),
                labels,
                state.clone(),
                move |request, answer, _, cx| {
                    let choice = match answer {
                        Answer::Deny => deny_id.as_ref(),
                        Answer::Allow => allow_id.as_ref(),
                    };
                    if let Some(choice) = choice {
                        _ = page.update(cx, |page, cx| {
                            if answer == Answer::Deny
                                || page.review_matches(number, index, request, cx)
                            {
                                page.answer(number, choice.clone(), cx);
                            }
                        });
                    }
                },
            )
            .full_width()
            .nothing_to_read("The agent did not say what it wants to do, so you cannot allow it.");
            let description = |choice: Option<&AnswerChoice>, label| {
                choice
                    .filter(|choice| simple && choice.name != label)
                    .map(|choice| choice.name.clone().into())
            };
            let builder =
                builder.answer_descriptions(description(deny, "Deny"), description(allow, "Allow"));
            let builder = match (deny, allow) {
                (None, _) => builder.only(Answer::Allow),
                (_, None) => builder.only(Answer::Deny),
                _ => builder,
            };
            let builder = if more {
                builder.on_more_choices(move |_, _, window, cx| {
                    _ = open.update(cx, |page, cx| page.more_choices(number, window, cx));
                })
            } else {
                builder
            };
            Card {
                view: cx.new(|_| builder),
                request: request.clone(),
                state: state.clone(),
            }
        });
        if card.request != request || card.state != state {
            card.view.update(cx, |card, cx| {
                card.set_request(request.clone(), state.clone(), cx)
            });
            card.request = request;
            card.state = state;
        }
        card.view.clone()
    }

    fn review(&self, question: &Question, cx: &App) -> Review {
        let workspace = self
            .state
            .read(cx)
            .session(&self.key)
            .map(|row| row.session.info.workspace.as_path());
        Review::new(question, workspace)
    }

    fn review_matches(&self, number: u64, index: usize, shown: &Request, cx: &App) -> bool {
        self.state
            .read(cx)
            .conversation(&self.key)
            .and_then(|view| view.history.question(number))
            .is_some_and(|question| {
                self.review(question, cx).request(index, &self.agent(cx)) == *shown
            })
    }

    fn answer(&mut self, number: u64, choice: String, cx: &mut Context<Self>) {
        let key = self.key.clone();
        if !self.is_open(number, cx) {
            return;
        }
        self.questions.choices.insert(number, choice.clone());
        self.state
            .update(cx, |state, cx| state.answer(key, number, choice, cx));
    }

    fn more_choices(&mut self, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_open(number, cx) {
            return;
        }
        let Some(bounds) = self
            .questions
            .menu_bounds
            .get(&number)
            .map(|bounds| bounds.get())
        else {
            return;
        };
        self.questions.menu_question = Some(number);
        self.questions.menu.update(cx, |menu, cx| {
            menu.open_at(
                point(
                    (bounds.right() - px(273.5)).max(bounds.left()),
                    bounds.top() + px(34.5),
                ),
                window,
                cx,
            );
        });
    }

    fn edit_reason(&mut self, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        let key = DraftKey::Denial(self.key.clone(), number);
        let state = self.state.read(cx);
        if state.unconfirmed(&key).is_some()
            || state.delivery(&key) == Some(&Delivery::Sending)
            || !matches!(
                state.reason_action(&self.key, number),
                ReasonAction::Send { .. }
            )
        {
            return;
        }
        let text = state.draft(&key).to_owned();
        let field = cx.new(|cx| Field::new("denial-reason", "Reason", text, window, cx));
        let edits = cx.subscribe(&field, move |page, _, event, cx| {
            match event {
                FieldEvent::Change(text) => page.state.update(cx, |state, cx| {
                    state.set_draft(key.clone(), text.to_string(), cx);
                }),
                _ => return,
            }
            cx.notify();
        });
        let focus = field.focus_handle(cx);
        self.questions.reason = Some(Reason {
            number,
            field,
            _edits: edits,
        });
        self.questions
            .dialog
            .update(cx, |dialog, cx| dialog.open_focused(focus, window, cx));
        cx.notify();
    }

    pub(super) fn sync_reason_field(&self, cx: &mut Context<Self>) {
        if let Some(editor) = &self.questions.reason {
            let state = self.state.read(cx);
            let draft = DraftKey::Denial(self.key.clone(), editor.number);
            let disabled = state.unconfirmed(&draft).is_some()
                || state.delivery(&draft) == Some(&Delivery::Sending)
                || !matches!(
                    state.reason_action(&self.key, editor.number),
                    ReasonAction::Send { .. }
                );
            editor
                .field
                .update(cx, |field, cx| field.set_disabled(disabled, cx));
        }
    }

    fn send_reason(&mut self, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.key.clone();
        let deny = (self.state.read(cx).conversation(&key))
            .and_then(|view| choice_pair(&view.history.question(number)?.choices).0)
            .map(|choice| choice.id.clone());
        if let Some(deny) = deny {
            self.questions.choices.insert(number, deny);
        }
        self.questions
            .dialog
            .update(cx, |dialog, cx| dialog.close(window, cx));
        self.state
            .update(cx, |state, cx| state.deny_with_reason(key, number, cx));
    }

    pub(super) fn question_overlays(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut overlays = Vec::new();
        if self.questions.menu.read(cx).is_open()
            && let Some(number) = self.questions.menu_question
        {
            overlays.push(
                Menu::new("more-choices-menu", "More choices", px(263.))
                    .row(
                        MenuRow::new("deny-with-reason", "Deny and say why…")
                            .roomy()
                            .icon(Icon::Edit, 14.)
                            .disabled(!self.is_open(number, cx))
                            .on_click(cx.listener(move |page, _, window, cx| {
                                page.edit_reason(number, window, cx)
                            })),
                    )
                    .row(
                        MenuRow::new("change-mode", "Change the permission mode…")
                            .roomy()
                            .icon(Icon::Lock, 14.)
                            .disabled(true),
                    )
                    .overlay(&self.questions.menu)
                    .into_any_element(),
            );
        }
        if self.questions.dialog.read(cx).is_open()
            && let Some(editor) = &self.questions.reason
        {
            let number = editor.number;
            let state = self.state.read(cx);
            let draft = DraftKey::Denial(self.key.clone(), number);
            let open = self.is_open(number, cx);
            let action = state.reason_action(&self.key, number);
            let stops = action == ReasonAction::Send { stops: true };
            let title = if open {
                "Deny and say why"
            } else {
                "Reason for the denial"
            };
            overlays.push(
                Dialog::new("denial-dialog", title, DialogWidth::Compact)
                    .text(if stops {
                        "The agent stops and reads your reason at once."
                    } else {
                        "Review the reason before you send it."
                    })
                    .content(editor.field.clone())
                    .button(DialogButton::new("cancel-reason", "Cancel").cancel())
                    .button(
                        DialogButton::new(
                            "send-reason",
                            if open {
                                "Deny and send"
                            } else if stops {
                                "Stop and send"
                            } else {
                                "Send reason"
                            },
                        )
                        .main()
                        .disabled(
                            state.draft(&draft).trim().is_empty()
                                || state.unconfirmed(&draft).is_some()
                                || state.delivery(&draft) == Some(&Delivery::Sending)
                                || !matches!(action, ReasonAction::Send { .. }),
                        )
                        .on_click(cx.listener(
                            move |page, _, window, cx| page.send_reason(number, window, cx),
                        )),
                    )
                    .overlay(&self.questions.dialog)
                    .into_any_element(),
            );
        }
        overlays
    }

    pub(super) fn reason_drafts(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let state = self.state.read(cx);
        let c = colours(cx);
        state
            .memory()
            .drafts
            .iter()
            .filter_map(|draft| {
                let DraftKey::Denial(key, number) = &draft.key else {
                    return None;
                };
                if *key != self.key || draft.text.is_empty() {
                    return None;
                }
                let number = *number;
                let delivery = state.delivery(&draft.key);
                let unconfirmed = state.unconfirmed(&draft.key).is_some();
                let sending = delivery == Some(&Delivery::Sending);
                let put_away = state.can_put_away_reason(key, number);
                let words = if unconfirmed && !sending {
                    "The machine did not confirm the reason. Try again: it arrives only once."
                        .into()
                } else if put_away {
                    "This question is closed. Your reason is still here.".into()
                } else {
                    reason_words(state, key, state.denial(key, number), draft.not_sent)
                };
                let retry =
                    unconfirmed || matches!(delivery, Some(Delivery::NotSent(_))) || draft.not_sent;
                let can_review =
                    matches!(state.reason_action(key, number), ReasonAction::Send { .. });
                Some(
                    div()
                        .flex()
                        .when(unconfirmed || put_away, |row| row.flex_col())
                        .when(!unconfirmed && !put_away, |row| row.items_center())
                        .gap(px(8.))
                        .child(
                            TextStyle::Text12
                                .paragraph(words, c.text_quiet, Default::default())
                                .flex_1(),
                        )
                        .when(unconfirmed || put_away, |row| {
                            row.child(TextStyle::Text12.line(draft.text.clone(), c.text_quiet))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(8.))
                                .when(put_away, |actions| {
                                    actions
                                        .child(
                                            Button::new(
                                                ("move-reason", number),
                                                "Move to the message box",
                                            )
                                            .small()
                                            .disabled(
                                                !state
                                                    .draft(&DraftKey::Session(key.clone()))
                                                    .is_empty(),
                                            )
                                            .on_click(
                                                cx.listener(move |page, _, _, cx| {
                                                    page.put_away_reason(number, true, cx)
                                                }),
                                            ),
                                        )
                                        .child(
                                            Button::new(("discard-reason", number), "Discard")
                                                .small()
                                                .on_click(cx.listener(move |page, _, _, cx| {
                                                    page.put_away_reason(number, false, cx)
                                                })),
                                        )
                                })
                                .when(!put_away, |actions| {
                                    actions.child(
                                        Button::new(
                                            ("open-reason", number),
                                            if retry { "Try again" } else { "Review reason" },
                                        )
                                        .small()
                                        .disabled(sending || (!unconfirmed && !can_review))
                                        .on_click(
                                            cx.listener(move |page, _, window, cx| {
                                                let key =
                                                    DraftKey::Denial(page.key.clone(), number);
                                                if page.state.read(cx).unconfirmed(&key).is_some() {
                                                    page.send_reason(number, window, cx);
                                                } else {
                                                    page.edit_reason(number, window, cx);
                                                }
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn put_away_reason(&self, number: u64, move_to_box: bool, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.put_away_reason(self.key.clone(), number, move_to_box, cx);
        });
    }
}

/// Where the reason for a denial is on its way to the agent.
fn reason_words(
    state: &essorun_desktop::state::AppState,
    key: &essorun_desktop::daemon::Key,
    denial: Option<Denial>,
    not_sent: bool,
) -> String {
    match denial {
        Some(Denial::Denying) => "Denying…".into(),
        Some(Denial::Stopping) => "Denied. The agent stops, then it gets your reason…".into(),
        Some(Denial::Sending | Denial::Sent) => "Your reason is on its way…".into(),
        Some(Denial::NotSent(problem)) => format!(
            "Your reason was not sent. {}",
            state.failure_words(&key.machine, &problem)
        ),
        None if not_sent => "Your reason was not sent.".into(),
        None => "Your reason is a draft.".into(),
    }
}

type Pair<'a> = (Option<&'a AnswerChoice>, Option<&'a AnswerChoice>);

/// The first choice that refuses and the first one that allows.
fn choice_pair(choices: &[AnswerChoice]) -> Pair<'_> {
    let first = |allows| choices.iter().find(|choice| choice.allows == allows);
    (first(false), first(true))
}

/// One card for the usual pair, and one for each further choice.
pub(super) fn choice_cards(choices: &[AnswerChoice]) -> Vec<Pair<'_>> {
    let (deny, allow) = choice_pair(choices);
    let mut cards = Vec::new();
    if deny.is_some() || allow.is_some() {
        cards.push((deny, allow));
    }
    for choice in choices {
        if Some(choice) != deny && Some(choice) != allow {
            cards.push(if choice.allows {
                (None, Some(choice))
            } else {
                (Some(choice), None)
            });
        }
    }
    cards
}

fn question_title(question: &Question) -> String {
    question
        .step
        .title
        .clone()
        .unwrap_or_else(|| "Review the requested action.".into())
}

pub(super) fn answer_words(question: &Question) -> String {
    let id = question.answer.as_ref().and_then(Option::as_ref);
    let choice = question
        .choices
        .iter()
        .find(|choice| Some(&choice.id) == id);
    let (deny, allow) = choice_pair(&question.choices);
    let words = match choice {
        None => "Question closed without an answer",
        choice if choice == allow => "Allowed once",
        choice if choice == deny => "Denied",
        Some(choice) => &choice.name,
    };
    let action = if choice.is_some_and(|choice| choice.allows)
        || (choice.is_none() && question.network_access)
    {
        let input = Input::new(question.step.input.as_deref().unwrap_or_default(), None);
        match input.host {
            Some(host) if question.network_access => format!("connect to {host}"),
            _ if !input.command.trim().is_empty() => input.command,
            _ => question_title(question),
        }
    } else {
        question_title(question)
    };
    format!("{words} · {action}")
}
