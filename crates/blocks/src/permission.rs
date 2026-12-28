//! A question with the full command and deliberate, single-use answers.

use crate::{
    button::{Button, Click, on_click},
    card::{CARD_WIDTH, CommandReview, actions, card, footer, heading, question},
    look::{Icon, TextStyle, VisibleText, colours, focus_border, text::Spacing},
    problem::Problem,
    status::State,
};
use gpui::{
    App, ClickEvent, Context, ElementId, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Pixels, Point, Render, SharedString, Styled, Window, base, canvas, div,
    prelude::FluentBuilder as _, px, relative,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

const PAUSE: Duration = Duration::from_millis(500);

/// Give every question its own stable ID, including repeated commands.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    id: SharedString,
    title: SharedString,
    question: SharedString,
    command: SharedString,
    folder: Option<SharedString>,
    change: SharedString,
    source: SharedString,
}

impl Request {
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        question: impl Into<SharedString>,
        command: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            question: question.into(),
            command: command.into(),
            folder: None,
            change: SharedString::default(),
            source: SharedString::default(),
        }
    }

    /// The folder shown on its own line after the command.
    pub fn folder(mut self, folder: impl Into<SharedString>) -> Self {
        self.folder = Some(folder.into());
        self
    }

    /// The files and the new text, which the user reads after the command.
    pub fn change(mut self, change: impl Into<SharedString>) -> Self {
        self.change = change.into();
        self
    }

    /// Require a fresh review when the source changes, even if it reads the same.
    pub fn source(mut self, source: impl Into<SharedString>) -> Self {
        self.source = source.into();
        self
    }

    pub fn id(&self) -> &SharedString {
        &self.id
    }

    /// The command as supplied by the caller, including any hidden characters.
    pub fn command(&self) -> &str {
        &self.command
    }
}

/// The decision to send or retry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    Deny,
    Allow,
}

/// What has happened to this request.
#[derive(Clone, PartialEq, Eq)]
pub enum PermissionState {
    Waiting,
    Sending,
    NotSent {
        answer: Answer,
        title: SharedString,
        detail: SharedString,
    },
}

/// The labels for actions and the command review area.
pub struct Labels {
    pub deny: SharedString,
    pub allow: SharedString,
    pub more: SharedString,
    pub retry: SharedString,
    pub command: SharedString,
    pub scroll_hint: SharedString,
}

type SendAnswer = Rc<dyn Fn(&Request, Answer, &mut Window, &mut App)>;
type OpenChoices = Rc<dyn Fn(&Request, &ClickEvent, &mut Window, &mut App)>;

/// A permission card. Answers pause for 500 ms when a question first appears
/// or returns to waiting. Allow, Deny and Try again also wait for the card
/// to stay in place for 500 ms after it moves or reappears. A request without
/// a command and a change cannot be allowed, because there is nothing to read.
/// Use `set_request` to replace the question in this view.
pub struct Permission {
    id: ElementId,
    request: Request,
    labels: Labels,
    deny_description: Option<SharedString>,
    allow_description: Option<SharedString>,
    state: PermissionState,
    answer: SendAnswer,
    only: Option<Answer>,
    nothing_to_read: SharedString,
    more: Option<OpenChoices>,
    revision: usize,
    pause: Pause,
    in_place_since: Rc<Cell<Option<Instant>>>,
    review: Option<CommandReview>,
    focus: Option<CardFocus>,
    full_width: bool,
}

#[derive(PartialEq, Eq)]
enum Pause {
    Ready,
    BeforeFirstFrame,
    Active,
}

struct Position {
    origin: Point<Pixels>,
    since: Instant,
}

struct CardFocus {
    card: FocusHandle,
    revision: usize,
    retrying: bool,
}

impl Permission {
    pub fn new(
        id: impl Into<ElementId>,
        request: Request,
        labels: Labels,
        state: PermissionState,
        answer: impl Fn(&Request, Answer, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            request,
            labels,
            deny_description: None,
            allow_description: None,
            state,
            answer: Rc::new(answer),
            only: None,
            nothing_to_read: SharedString::default(),
            more: None,
            revision: 0,
            pause: Pause::BeforeFirstFrame,
            in_place_since: Rc::default(),
            review: None,
            focus: None,
            full_width: false,
        }
    }

    /// Lets the conversation column set the width of the card.
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// The agent's words for shortened action labels.
    pub fn answer_descriptions(
        mut self,
        deny: Option<SharedString>,
        allow: Option<SharedString>,
    ) -> Self {
        self.deny_description = deny;
        self.allow_description = allow;
        self
    }

    /// The caller opens its menu at the event and closes it on Escape.
    pub fn on_more_choices(
        mut self,
        open: impl Fn(&Request, &ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.more = Some(Rc::new(open));
        self
    }

    /// Show a single choice with the same review and click guards.
    pub fn only(mut self, answer: Answer) -> Self {
        self.only = Some(answer);
        self
    }

    /// The words in place of a command and a change.
    pub fn nothing_to_read(mut self, words: impl Into<SharedString>) -> Self {
        self.nothing_to_read = words.into();
        self
    }

    /// Replace the contents or report the result of sending an answer.
    pub fn set_request(
        &mut self,
        request: Request,
        state: PermissionState,
        cx: &mut Context<Self>,
    ) {
        let state = if self.request != request
            && matches!(
                state,
                PermissionState::NotSent {
                    answer: Answer::Allow,
                    ..
                }
            ) {
            PermissionState::Waiting
        } else {
            state
        };
        if self.request != request
            || (state == PermissionState::Waiting && self.state != PermissionState::Waiting)
        {
            self.request = request;
            self.revision += 1;
            self.pause = Pause::BeforeFirstFrame;
            self.review = None;
        }
        self.state = state;
        cx.notify();
    }

    /// Report a result for the request that was sent. An older result is ignored.
    pub fn set_state(&mut self, request: &Request, state: PermissionState, cx: &mut Context<Self>) {
        if &self.request == request {
            self.set_request(request.clone(), state, cx);
        }
    }

    fn start_pause(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.pause != Pause::BeforeFirstFrame {
            return;
        }

        self.pause = Pause::Active;
        let revision = self.revision;
        let card = cx.weak_entity();
        window.defer(cx, move |_, cx| {
            let pause = cx.background_executor().timer(PAUSE);
            cx.spawn(async move |cx| {
                pause.await;
                let _ = card.update(cx, |card, cx| {
                    if card.revision == revision {
                        card.pause = Pause::Ready;
                        cx.notify();
                    }
                });
            })
            .detach();
        });
    }

    fn can_answer(&self, revision: usize) -> bool {
        self.revision == revision
            && self.pause == Pause::Ready
            && self.state == PermissionState::Waiting
    }

    fn can_retry(&self, answer: Answer, revision: usize, cx: &App) -> bool {
        self.revision == revision
            && self.pause == Pause::Ready
            && matches!(self.state, PermissionState::NotSent { answer: sent, .. } if sent == answer)
            && self.stood_still(cx)
    }

    fn stood_still(&self, cx: &App) -> bool {
        self.in_place_since
            .get()
            .is_some_and(|since| cx.background_executor().now() - since >= PAUSE)
    }

    fn track_position(&self) -> impl IntoElement {
        let in_place_since = self.in_place_since.clone();
        canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                if !bounds.intersects(&window.content_mask().bounds) {
                    in_place_since.set(None);
                    return;
                }
                // GPUI drops the keyed state when the card misses a paint.
                window.with_global_id("position".into(), |id, window| {
                    window.with_element_state(id, |previous: Option<Position>, _| {
                        let position = previous
                            .filter(|previous| previous.origin == bounds.origin)
                            .unwrap_or_else(|| Position {
                                origin: bounds.origin,
                                since: cx.background_executor().now(),
                            });
                        in_place_since.set(Some(position.since));
                        ((), position)
                    });
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .when(!self.full_width, |tracker| tracker.max_w(CARD_WIDTH))
    }

    /// Everything the user must review before allowing the request.
    fn texts(&self) -> Vec<VisibleText> {
        let Request {
            command,
            folder,
            change,
            ..
        } = &self.request;
        let mut texts = Vec::new();
        if !command.trim().is_empty() {
            texts.push(VisibleText::new(command));
        }
        texts.extend(folder.iter().map(|folder| VisibleText::new(folder)));
        if !change.trim().is_empty() {
            texts.push(VisibleText::lines(change));
        }
        texts
    }

    fn answer_button(&self, answer: Answer) -> Button {
        let (id, label, description) = match answer {
            Answer::Deny => ("deny", &self.labels.deny, &self.deny_description),
            Answer::Allow => ("allow", &self.labels.allow, &self.allow_description),
        };
        Button::new(id, label.clone())
            .when_some(description.clone(), Button::description)
            .when(answer == Answer::Allow, Button::main)
    }

    fn command_at_end(&self) -> bool {
        self.review.as_ref().is_some_and(CommandReview::reached_end)
    }

    fn send(&mut self, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        self.state = PermissionState::Sending;
        cx.notify();
        let send = self.answer.clone();
        let request = self.request.clone();
        window.defer(cx, move |window, cx| send(&request, answer, window, cx));
    }

    fn waiting(&self, review: &CommandReview, cx: &Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let revision = self.revision;
        let disabled = self.pause != Pause::Ready || self.state != PermissionState::Waiting;
        let title = VisibleText::new(&self.request.title);
        let texts = self.texts();
        let unreadable = texts.is_empty();
        let more_disabled = disabled || self.more.is_none();
        let more = on_click(
            focus_border(
                base::Button::new("more")
                    .accessibility_label(self.labels.more.clone())
                    .disabled(more_disabled)
                    .max_w(relative(0.5))
                    .h(px(22.))
                    .gap(px(4.))
                    .pl(px(3.))
                    .pr(px(1.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(c.text.opacity(0.)),
                c.text,
            )
            .when(!more_disabled, |button| {
                button.cursor_pointer().hover(|style| style.bg(c.selected))
            })
            .child(TextStyle::Text12.line(
                self.labels.more.clone(),
                if more_disabled {
                    c.text_faint
                } else {
                    c.text_quiet
                },
            ))
            .child(Icon::Down.at(
                12.,
                if more_disabled {
                    c.text_faint
                } else {
                    c.text_quiet
                },
            )),
            self.more.as_ref().map(|_| {
                Box::new(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if this.can_answer(revision)
                        && let Some(open) = &this.more
                    {
                        let open = open.clone();
                        let request = this.request.clone();
                        let event = event.clone();
                        window.defer(cx, move |window, cx| open(&request, &event, window, cx));
                    }
                })) as Click
            }),
        );

        card(
            self.id.clone(),
            title.accessible().clone(),
            State::NeedsYou,
            c,
        )
        .when(self.full_width, |card| card.max_w_full())
        .child(
            div()
                .child(heading(title, State::NeedsYou, c).child(more))
                .child(question(&self.request.question, c))
                .child(
                    footer(if texts.is_empty() {
                        TextStyle::Text12
                            .paragraph(self.nothing_to_read.clone(), c.text_quiet, Spacing::Normal)
                            .flex_1()
                    } else {
                        review.draw(
                            "command",
                            texts,
                            self.labels.command.clone(),
                            Some(&self.labels.scroll_hint),
                            c,
                        )
                    })
                    .child(
                        actions().children(
                            [Answer::Deny, Answer::Allow]
                                .into_iter()
                                .filter(|answer| self.only.is_none_or(|only| only == *answer))
                                .map(|answer| {
                                    self.answer_button(answer)
                                        .disabled(
                                            disabled
                                                || (answer == Answer::Allow
                                                    && (unreadable || !self.command_at_end())),
                                        )
                                        .on_click(cx.listener(
                                            move |this, event: &ClickEvent, window, cx| {
                                                if !event.first_focus()
                                                    && event.click_count() == 1
                                                    && this.can_answer(revision)
                                                    && (answer == Answer::Deny
                                                        || !unreadable && this.command_at_end())
                                                    && this.stood_still(cx)
                                                {
                                                    this.send(answer, window, cx);
                                                }
                                            },
                                        ))
                                }),
                        ),
                    ),
                ),
        )
    }
}

impl Render for Permission {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.start_pause(window, cx);
        let retrying = matches!(self.state, PermissionState::NotSent { .. });
        let focus = self.focus.get_or_insert_with(|| CardFocus {
            card: cx.focus_handle(),
            revision: self.revision,
            retrying,
        });
        if (focus.revision != self.revision || focus.retrying != retrying)
            && focus.card.contains_focused(window, cx)
        {
            // Keep Tab in the card when the focused control is about to disappear.
            focus.card.focus(window, cx);
        }
        focus.revision = self.revision;
        focus.retrying = retrying;
        let card = focus.card.clone();
        self.review.get_or_insert_with(|| CommandReview::new(cx));
        let content = match &self.state {
            PermissionState::Waiting | PermissionState::Sending => self
                .waiting(self.review.as_ref().unwrap(), cx)
                .into_any_element(),
            PermissionState::NotSent {
                answer,
                title,
                detail,
            } => {
                let answer = *answer;
                let revision = self.revision;
                Problem::new(
                    self.id.clone(),
                    self.request.title.clone(),
                    self.request.question.clone(),
                    "",
                    self.labels.retry.clone(),
                )
                .when(self.full_width, Problem::full_width)
                .review_texts(self.texts())
                .command_label(self.labels.command.clone())
                .not_sent(title.clone(), detail.clone())
                .disabled(self.pause != Pause::Ready)
                .when(answer == Answer::Allow && self.only.is_none(), |card| {
                    card.other(
                        self.answer_button(Answer::Deny)
                            .disabled(self.pause != Pause::Ready)
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                if !event.first_focus()
                                    && event.click_count() == 1
                                    && this.can_retry(answer, revision, cx)
                                {
                                    this.send(Answer::Deny, window, cx);
                                }
                            })),
                    )
                })
                .on_retry(cx.listener(move |this, _, window, cx| {
                    if this.can_retry(answer, revision, cx) {
                        this.send(answer, window, cx);
                    }
                }))
                .into_any_element()
            }
        };
        div()
            .id((self.id.clone(), "focus"))
            .track_focus(&card)
            .child(self.track_position())
            .child(div().id(("request", self.revision)).child(content))
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Bounds, Entity, Role, ScrollDelta, StatefulInteractiveElement as _,
        TestSupportExt as _, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::cell::{Cell, RefCell};

    const TITLE: &str = "Codex needs your permission";
    const COMMAND: &str = "git push -u origin fix-login-clock";

    fn request(id: &str, command: &str) -> Request {
        Request::new(id, TITLE, "Push this branch to GitHub?", command)
    }

    #[derive(Default)]
    struct Events {
        answers: RefCell<Vec<(SharedString, Answer)>>,
        choices: Cell<usize>,
    }

    fn labels() -> Labels {
        Labels {
            deny: "Deny".into(),
            allow: "Allow".into(),
            more: "More choices".into(),
            retry: "Try again".into(),
            command: "Command".into(),
            scroll_hint: "Scroll to the end of the command to allow.".into(),
        }
    }

    struct Page {
        width: f32,
        card: Entity<Permission>,
        above: Option<Entity<Permission>>,
        visible: bool,
        scrolls: bool,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("page")
                .test_support()
                .w(px(self.width))
                .when(self.scrolls, |page| page.h_full().overflow_y_scroll())
                .when_some(self.above.clone(), |page, above| {
                    page.child(div().id("above").child(above))
                })
                .child(
                    div()
                        .when(!self.visible, |card| card.invisible())
                        .child(self.card.clone()),
                )
                .when(self.scrolls, |page| page.child(div().h(px(480.))))
        }
    }

    fn permission(request: Request, events: &Rc<Events>, cx: &mut App) -> Entity<Permission> {
        let answers = events.clone();
        let choices = events.clone();
        cx.new(|_| {
            Permission::new(
                "permission",
                request,
                labels(),
                PermissionState::Waiting,
                move |request, answer, _, _| {
                    answers
                        .answers
                        .borrow_mut()
                        .push((request.id().clone(), answer));
                },
            )
            .on_more_choices(move |_, _, _, _| choices.choices.set(choices.choices.get() + 1))
        })
    }

    fn open(width: f32, command: &str) -> (Hidden, Entity<Page>, Rc<Events>) {
        let events = Rc::new(Events::default());
        let mut page = None;
        let hidden = Hidden::layout(Theme::Dark, width, 480., |_, cx| {
            let card = permission(request("first", command), &events, cx);
            let view = cx.new(|_| Page {
                width,
                card,
                above: None,
                visible: true,
                scrolls: false,
            });
            page = Some(view.clone());
            view.into()
        });
        (hidden, page.unwrap(), events)
    }

    fn ready(hidden: &mut Hidden) {
        hidden.update(|window, cx| window.render_frame(cx));
        hidden.cx.background_executor().advance_clock(PAUSE);
        hidden.update(|window, cx| window.render_frame(cx));
    }

    fn first_click(id: &'static str, window: &mut Window, cx: &mut App) {
        mouse_click(window.find(id).bounds().center(), 1, true, window, cx);
    }

    fn mouse_click(
        position: Point<Pixels>,
        click_count: usize,
        first_mouse: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.dispatch_event(
            gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                position,
                button: gpui::MouseButton::Left,
                click_count,
                first_mouse,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                position,
                button: gpui::MouseButton::Left,
                click_count,
                ..Default::default()
            }),
            cx,
        );
    }

    const ACTIONS: [(&str, Answer); 3] = [
        ("allow", Answer::Allow),
        ("deny", Answer::Deny),
        ("retry", Answer::Allow),
    ];

    fn action_state(action: &str) -> PermissionState {
        if action == "retry" {
            PermissionState::NotSent {
                answer: Answer::Allow,
                title: "Not sent".into(),
                detail: "Offline".into(),
            }
        } else {
            PermissionState::Waiting
        }
    }

    fn show_action(card: &Entity<Permission>, action: &str, cx: &mut App) {
        card.update(cx, |card, cx| {
            card.set_request(card.request.clone(), action_state(action), cx);
        });
    }

    #[test]
    fn both_clicks_of_a_window_activation_double_click_are_ignored() {
        for (action, answer) in ACTIONS {
            let (mut hidden, page, events) = open(640., COMMAND);
            hidden.update(|_, cx| show_action(&page.read(cx).card.clone(), action, cx));
            ready(&mut hidden);
            hidden.update(|window, cx| {
                let position = window.find(action).bounds().center();
                first_click(action, window, cx);
                assert!(events.answers.borrow().is_empty());
                mouse_click(position, 2, false, window, cx);
                window.render_frame(cx);
                assert!(events.answers.borrow().is_empty());
                assert_ne!(window.find(action).disabled(), Some(true));
                window.click(action, cx);
            });
            assert_eq!(&*events.answers.borrow(), &[("first".into(), answer)]);
        }
    }

    #[test]
    fn removing_one_card_blocks_clicks_at_the_same_position_on_the_next() {
        for (action, answer) in ACTIONS {
            let (mut hidden, page, events) = open(640., COMMAND);
            hidden.update(|_, cx| {
                let page_to_update = page.downgrade();
                let above = cx.new(|_| {
                    Permission::new(
                        "above-card",
                        request("above", COMMAND),
                        labels(),
                        action_state(action),
                        move |_, _, _, cx| {
                            page_to_update
                                .update(cx, |page, cx| {
                                    page.above = None;
                                    cx.notify();
                                })
                                .unwrap();
                        },
                    )
                });
                show_action(&page.read(cx).card.clone(), action, cx);
                page.update(cx, |page, cx| {
                    page.above = Some(above);
                    cx.notify();
                });
            });
            ready(&mut hidden);
            let position = hidden.update(|window, cx| {
                let buttons = window.find_all(action);
                let position = buttons[0].bounds().center();
                assert!(buttons[1].bounds().center().y > position.y);
                mouse_click(position, 1, false, window, cx);
                position
            });
            hidden.update(|window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find(action).bounds().center(), position);
                mouse_click(position, 2, false, window, cx);
                window.click(action, cx);
                window.render_frame(cx);
                assert_ne!(window.find(action).disabled(), Some(true));
            });
            assert!(events.answers.borrow().is_empty());
            ready(&mut hidden);
            hidden.update(|window, cx| window.click(action, cx));
            assert_eq!(&*events.answers.borrow(), &[("first".into(), answer)]);
        }
    }

    #[test]
    fn scrolling_the_page_restarts_the_wait_without_disabling_the_controls() {
        for (action, answer) in ACTIONS {
            let (mut hidden, page, events) = open(640., COMMAND);
            hidden.update(|_, cx| {
                show_action(&page.read(cx).card.clone(), action, cx);
                page.update(cx, |page, cx| {
                    page.scrolls = true;
                    cx.notify();
                });
            });
            ready(&mut hidden);
            hidden.update(|window, cx| {
                let origin = window.find("permission").bounds().origin;
                window.scroll("page", ScrollDelta::Pixels(point(px(0.), px(-22.))), cx);
                assert!(window.find("permission").bounds().origin.y < origin.y);
            });
            hidden
                .cx
                .background_executor()
                .advance_clock(PAUSE - Duration::from_millis(1));
            hidden.update(|window, cx| {
                window.click(action, cx);
                window.render_frame(cx);
                assert_ne!(window.find(action).disabled(), Some(true));
            });
            assert!(events.answers.borrow().is_empty());
            hidden
                .cx
                .background_executor()
                .advance_clock(Duration::from_millis(1));
            hidden.update(|window, cx| window.click(action, cx));
            assert_eq!(&*events.answers.borrow(), &[("first".into(), answer)]);
        }
    }

    #[test]
    fn reappearing_at_the_same_position_restarts_the_wait() {
        let (mut hidden, page, events) = open(640., COMMAND);
        ready(&mut hidden);
        let origin = hidden.update(|window, _| window.find("permission").bounds().origin);
        for visible in [false, true] {
            hidden.update(|window, cx| {
                page.update(cx, |page, cx| {
                    page.visible = visible;
                    cx.notify();
                });
                window.render_frame(cx);
            });
        }
        hidden.update(|window, cx| {
            assert_eq!(window.find("permission").bounds().origin, origin);
            window.click("allow", cx);
            window.render_frame(cx);
            assert_ne!(window.find("allow").disabled(), Some(true));
        });
        assert!(events.answers.borrow().is_empty());
        ready(&mut hidden);
        hidden.update(|window, cx| window.click("allow", cx));
        assert_eq!(
            &*events.answers.borrow(),
            &[("first".into(), Answer::Allow)]
        );
    }

    #[test]
    fn new_and_reopened_requests_pause_and_ignore_the_window_activation_click() {
        let (mut hidden, page, events) = open(640., COMMAND);
        hidden.update(|window, cx| {
            window.double_click("allow", cx);
            window.click("deny", cx);
            assert!(events.answers.borrow().is_empty());
        });
        ready(&mut hidden);
        hidden.update(|window, cx| {
            first_click("allow", window, cx);
            assert!(events.answers.borrow().is_empty());
            window.click("allow", cx);
        });
        hidden.update(|window, cx| {
            assert_eq!(events.answers.borrow().len(), 1);
            let card = page.read(cx).card.clone();
            card.update(cx, |view, cx| {
                view.set_request(request("first", COMMAND), PermissionState::Waiting, cx);
            });
            window.click("allow", cx);
            assert_eq!(events.answers.borrow().len(), 1);
        });
        ready(&mut hidden);
        hidden.update(|window, cx| window.click("deny", cx));
        assert_eq!(
            &*events.answers.borrow(),
            &[
                ("first".into(), Answer::Allow),
                ("first".into(), Answer::Deny),
            ]
        );
    }

    #[test]
    fn swapping_to_a_fresh_card_at_the_same_place_drops_the_second_click() {
        let (mut hidden, page, events) = open(640., COMMAND);
        ready(&mut hidden);
        hidden.update(|window, cx| window.click("allow", cx));
        hidden.update(|window, cx| {
            let card = permission(request("second", "git status"), &events, cx);
            page.update(cx, |page, cx| {
                page.card = card;
                cx.notify();
            });
            window.click("allow", cx);
        });
        assert_eq!(
            &*events.answers.borrow(),
            &[("first".into(), Answer::Allow)]
        );
        ready(&mut hidden);
        hidden.update(|window, cx| {
            window.press("enter", cx);
            window.click("allow", cx);
        });
        assert_eq!(
            &*events.answers.borrow(),
            &[
                ("first".into(), Answer::Allow),
                ("second".into(), Answer::Allow)
            ]
        );
    }

    #[test]
    fn callers_can_update_the_card_from_each_handler() {
        let slot = Rc::new(RefCell::new(None::<gpui::WeakEntity<Permission>>));
        let answer_slot = slot.clone();
        let more_slot = slot.clone();
        let mut hidden = Hidden::layout(Theme::Dark, 640., 240., |_, cx| {
            let view = cx.new(|_| {
                Permission::new(
                    "card",
                    request("first", COMMAND),
                    labels(),
                    PermissionState::Waiting,
                    move |request, answer, _, cx| {
                        answer_slot
                            .borrow()
                            .as_ref()
                            .unwrap()
                            .update(cx, |view, cx| {
                                view.set_state(
                                    request,
                                    PermissionState::NotSent {
                                        answer,
                                        title: "Not sent".into(),
                                        detail: "Offline".into(),
                                    },
                                    cx,
                                );
                            })
                            .unwrap();
                    },
                )
                .on_more_choices(move |request, _, _, cx| {
                    more_slot
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .update(cx, |view, cx| {
                            view.set_state(request, PermissionState::Sending, cx);
                        })
                        .unwrap();
                })
            });
            slot.replace(Some(view.downgrade()));
            view.into()
        });
        ready(&mut hidden);
        hidden.update(|window, cx| window.click("more", cx));
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("allow").disabled(), Some(true));
            slot.borrow()
                .as_ref()
                .unwrap()
                .update(cx, |view, cx| {
                    view.set_state(&request("first", COMMAND), PermissionState::Waiting, cx);
                })
                .unwrap();
        });
        ready(&mut hidden);
        hidden.update(|window, cx| window.click("allow", cx));
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find_by_label("Not sent").role(), Some(Role::Status));
        });
    }

    #[test]
    fn drawing_sizes_hold_at_both_widths_and_in_between() {
        for width in [468., 554., 640.] {
            let (mut hidden, _, events) = open(width, COMMAND);
            ready(&mut hidden);
            hidden.update(|window, cx| {
                window.render_frame(cx);
                let card = window.find("permission");
                assert_eq!(card.role(), Some(Role::Group));
                assert_eq!(card.label(), Some(TITLE));
                assert_eq!(card.bounds().size, size(px(width), px(102.)));
                assert_eq!(window.find("mark").bounds().origin, point(px(14.), px(14.)));
                for (id, label, left) in [
                    ("deny", "Deny", width - 174.),
                    ("allow", "Allow", width - 90.),
                ] {
                    let button = window.find(id);
                    assert_eq!(button.label(), Some(label));
                    assert_eq!(button.role(), Some(Role::Button));
                    assert_eq!(
                        button.bounds(),
                        Bounds::new(point(px(left), px(61.)), size(px(76.), px(28.)))
                    );
                }
                let command = window.find_by_label("Command");
                assert_eq!(command.description(), Some(COMMAND));
                assert_eq!(command.bounds().origin, point(px(14.), px(67.)));
                window.press("enter", cx);
                assert!(events.answers.borrow().is_empty());
                window.press("tab", cx);
                assert_eq!(window.find_by_label("More choices").focused(), Some(true));
                window.press("space", cx);
            });
            assert_eq!(events.choices.get(), 1);
            hidden.update(|window, cx| {
                window.press("tab", cx);
                window.press("tab", cx);
                assert_eq!(window.find_by_label("Allow").focused(), Some(true));
                window.press("enter", cx);
                window.click("deny", cx);
                window.click("allow", cx);
                assert_eq!(window.find("deny").disabled(), Some(true));
                assert_eq!(window.find("allow").disabled(), Some(true));
            });
            assert_eq!(
                &*events.answers.borrow(),
                &[("first".into(), Answer::Allow)]
            );
        }
    }

    #[test]
    fn a_replacement_drops_old_focus_and_disarms_both_answers_for_half_a_second() {
        let (mut hidden, page, events) = open(468., COMMAND);
        ready(&mut hidden);
        hidden.update(|window, cx| {
            window.press("tab", cx);
            window.press("tab", cx);
            assert_eq!(window.find("deny").focused(), Some(true));
            let card = page.read(cx).card.clone();
            card.update(cx, |view, cx| {
                view.set_request(
                    request("second", "git status"),
                    PermissionState::Waiting,
                    cx,
                );
                view.set_state(&request("first", COMMAND), PermissionState::Sending, cx);
            });
            window.press("enter", cx);
            window.double_click("allow", cx);
            window.click("deny", cx);
            assert!(events.answers.borrow().is_empty());
        });
        hidden
            .cx
            .background_executor()
            .advance_clock(Duration::from_millis(499));
        hidden.update(|window, cx| {
            window.click("allow", cx);
            window.click("deny", cx);
            assert!(events.answers.borrow().is_empty());
        });
        hidden
            .cx
            .background_executor()
            .advance_clock(Duration::from_millis(1));
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.press("enter", cx);
            assert!(events.answers.borrow().is_empty());
            window.click("deny", cx);
        });
        assert_eq!(
            &*events.answers.borrow(),
            &[("second".into(), Answer::Deny)]
        );
    }

    #[test]
    fn long_commands_wrap_and_allow_requires_reaching_the_end() {
        let token = "clock".repeat(45);
        let (mut hidden, page, events) = open(468., &token);
        ready(&mut hidden);
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.find("command").bounds().size.height > px(16.));
            assert_eq!(window.find("command").description(), Some(token.as_str()));
            assert_ne!(window.find("allow").disabled(), Some(true));
            assert!(window.find("permission").bounds().size.height > px(102.));
            let card = page.read(cx).card.clone();
            card.update(cx, |view, cx| {
                view.set_request(
                    request("long", &format!("printf '%s' '{}'", "line\n".repeat(30))),
                    PermissionState::Waiting,
                    cx,
                );
            });
            window.render_frame(cx);
        });
        hidden.cx.background_executor().advance_clock(PAUSE);
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("command").bounds().size.height, px(160.));
            assert_eq!(window.find("allow").disabled(), Some(true));
            assert_ne!(window.find("deny").disabled(), Some(true));
            window.scroll("command", ScrollDelta::Pixels(point(px(0.), px(-22.))), cx);
            window.click("allow", cx);
            assert!(events.answers.borrow().is_empty());
            window.press("tab", cx);
            window.press("tab", cx);
            assert_eq!(window.find("command").focused(), Some(true));
            window.press("end", cx);
            window.render_frame(cx);
            assert_ne!(window.find("allow").disabled(), Some(true));
            window.press("home", cx);
            window.click("allow", cx);
        });
        assert_eq!(&*events.answers.borrow(), &[("long".into(), Answer::Allow)]);
    }

    #[test]
    fn changing_command_width_requires_review_at_the_new_width() {
        let (mut hidden, page, events) = open(640., &"git status\n".repeat(30));
        ready(&mut hidden);
        hidden.update(|window, cx| {
            window.scroll(
                "command",
                ScrollDelta::Pixels(point(px(0.), px(-2_000.))),
                cx,
            );
            window.render_frame(cx);
            assert_ne!(window.find("allow").disabled(), Some(true));
            page.update(cx, |page, cx| {
                page.width = 468.;
                cx.notify();
            });
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("permission").bounds().size.width, px(468.));
            window.render_frame(cx);
            assert_eq!(window.find("allow").disabled(), Some(true));
            window.click("allow", cx);
        });
        assert!(events.answers.borrow().is_empty());
        hidden.update(|window, cx| {
            window.scroll(
                "command",
                ScrollDelta::Pixels(point(px(0.), px(-2_000.))),
                cx,
            );
            window.click("allow", cx);
        });
        assert_eq!(
            &*events.answers.borrow(),
            &[("first".into(), Answer::Allow)]
        );
    }

    #[test]
    fn retry_sends_the_previous_answer_once() {
        let (mut hidden, page, events) = open(640., COMMAND);
        ready(&mut hidden);
        hidden.update(|window, cx| window.click("allow", cx));
        hidden.update(|window, cx| {
            let card = page.read(cx).card.clone();
            card.update(cx, |view, cx| {
                view.set_state(
                    &request("first", COMMAND),
                    PermissionState::NotSent {
                        answer: Answer::Allow,
                        title: "Not sent".into(),
                        detail: "Your answer was Allow".into(),
                    },
                    cx,
                );
            });
            window.render_frame(cx);
            let status = window.find_by_label("Not sent");
            assert_eq!(status.role(), Some(Role::Status));
            assert_eq!(status.description(), Some("Your answer was Allow"));
            first_click("retry", window, cx);
            assert_eq!(events.answers.borrow().len(), 1);
            window.press("shift-tab", cx);
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Try again").focused(), Some(true));
            window.press("enter", cx);
            assert!(window.try_find("retry").is_none());
        });
        assert_eq!(
            &*events.answers.borrow(),
            &[
                ("first".into(), Answer::Allow),
                ("first".into(), Answer::Allow)
            ]
        );
    }

    #[test]
    fn an_allowed_request_that_was_not_sent_can_still_be_denied() {
        let (mut hidden, page, events) = open(640., COMMAND);
        ready(&mut hidden);
        hidden.update(|window, cx| window.click("allow", cx));
        hidden.update(|window, cx| {
            let card = page.read(cx).card.clone();
            let state = PermissionState::NotSent {
                answer: Answer::Allow,
                title: "Not sent".into(),
                detail: "The machine is offline.".into(),
            };
            card.update(cx, |view, cx| {
                view.set_state(&request("first", COMMAND), state, cx)
            });
            window.render_frame(cx);
            window.click("deny", cx);
        });
        assert_eq!(
            events.answers.borrow().last(),
            Some(&("first".into(), Answer::Deny))
        );
    }

    #[test]
    fn a_changed_request_has_to_be_reviewed_before_it_can_be_allowed_again() {
        let (mut hidden, page, events) = open(640., COMMAND);
        ready(&mut hidden);
        hidden.update(|window, cx| window.click("allow", cx));
        hidden.update(|window, cx| {
            let card = page.read(cx).card.clone();
            let state = PermissionState::NotSent {
                answer: Answer::Allow,
                title: "Not sent".into(),
                detail: "The machine is offline.".into(),
            };
            card.update(cx, |view, cx| {
                view.set_state(&request("first", COMMAND), state.clone(), cx);
                view.set_request(
                    request("first", "git status").folder("in /another/folder"),
                    state,
                    cx,
                );
            });
            window.render_frame(cx);
            assert!(window.try_find("retry").is_none());
            assert_eq!(
                window.find("command").description(),
                Some("git status\nin /another/folder")
            );
            window.click("allow", cx);
            assert_eq!(events.answers.borrow().len(), 1);
        });
        ready(&mut hidden);
        hidden.update(|window, cx| window.click("allow", cx));
        assert_eq!(events.answers.borrow().len(), 2);
    }

    #[test]
    fn nothing_to_read_can_only_be_denied() {
        let (mut hidden, _, events) = open(640., " ");
        ready(&mut hidden);
        hidden.update(|window, cx| {
            assert_eq!(window.find("allow").disabled(), Some(true));
            window.click("allow", cx);
            window.click("deny", cx);
        });
        assert_eq!(&*events.answers.borrow(), &[("first".into(), Answer::Deny)]);
    }

    #[test]
    fn the_actions_go_below_the_command_in_a_narrow_card() {
        let (mut hidden, _, _) = open(248., COMMAND);
        ready(&mut hidden);
        hidden.update(|window, _| {
            let command = window.find("command").bounds();
            let (deny, allow) = (window.find("deny").bounds(), window.find("allow").bounds());
            assert!(command.size.width >= px(200.));
            assert!(deny.top() >= command.bottom());
            assert_eq!(deny.top(), allow.top());
        });
    }
}
