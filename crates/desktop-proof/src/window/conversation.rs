//! A conversation of any length. Only the entries that can be seen are drawn,
//! and only they keep a prepared answer.

use super::blocks::{Mark, button, icon, text};
use super::sessions::Agent;
use super::story::{self, Entry, Question, State, Turn};
use crate::look::{CODE_FONT, colours};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FollowMode, FontWeight, HighlightStyle,
    IntoElement, ListAlignment, ListState, ParentElement, Pixels, Render, SharedString,
    StyleRefinement, Styled, Subscription, Task, TestSupportExt as _, Window,
    base::{
        ElementExt as _,
        text::{TextView, TextViewState, TextViewStyle},
    },
    div, list,
    prelude::*,
    px, rems,
};
use std::{collections::HashMap, time::Duration};

/// The conversation is not wider than this.
pub const WIDTH: f32 = 710.;

/// The room on both sides of the conversation.
pub const MARGIN: f32 = 16.;

/// How far beyond the visible part the heights are measured.
const BEYOND: f32 = 400.;
/// About how high an entry is until it is measured.
const USUAL_HEIGHT: f32 = 90.;
/// An answer that was not drawn for so many frames is prepared again later.
const KEEP_FRAMES: usize = 60;
/// About 30 pieces in each second.
const WRITE_EVERY: Duration = Duration::from_millis(33);
const LETTERS_AT_ONCE: usize = 9;

pub struct Conversation {
    seed: usize,
    agent: Agent,
    pub(super) entries: Vec<Entry>,
    pub(super) list: ListState,
    pub(super) answers: HashMap<usize, Answer>,
    pub(super) frame: usize,
    /// How wide the list was drawn last.
    width: Pixels,
    pub(super) writer: Option<Writer>,
}

/// An answer that is understood as Markdown and ready to be drawn.
pub(super) struct Answer {
    pub(super) text: Entity<TextViewState>,
    drawn_in: usize,
    /// The library understands new text in the background. Only when that has
    /// happened, the answer has another height.
    _understood: Subscription,
}

/// An agent that writes all the time.
pub(super) struct Writer {
    pub(super) turns: usize,
    /// What it will still write in this turn.
    pub(super) rest: String,
    _task: Task<()>,
}

impl Conversation {
    pub fn new(seed: usize, agent: Agent, entries: Vec<Entry>) -> Self {
        let list = ListState::new(entries.len(), ListAlignment::Top, px(BEYOND))
            .with_uniform_item_height(px(USUAL_HEIGHT));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            seed,
            agent,
            entries,
            list,
            answers: HashMap::new(),
            frame: 0,
            width: px(0.),
            writer: None,
        }
    }

    pub fn push(&mut self, entry: Entry, cx: &mut Context<Self>) {
        let end = self.entries.len();
        self.entries.push(entry);
        self.list.splice(end..end, 1);
        cx.notify();
    }

    /// Adds what the user wrote and shows it.
    pub fn say(&mut self, words: String, cx: &mut Context<Self>) {
        self.push(Entry::You(words.into()), cx);
        self.list.set_follow_mode(FollowMode::Tail);
    }

    /// Says whether there was anything left to scroll.
    pub fn scroll(&mut self, distance: Pixels, cx: &mut Context<Self>) -> bool {
        let place = |list: &ListState| {
            let top = list.logical_scroll_top();
            (top.item_ix, top.offset_in_item)
        };
        let before = place(&self.list);
        if distance > px(0.) && self.list.is_following_tail() {
            return false;
        }
        self.list.scroll_by(distance);
        cx.notify();
        before != place(&self.list)
    }

    /// Lets the agent write until somebody stops it.
    pub fn start_writing(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |conversation, cx| {
            loop {
                cx.background_executor().timer(WRITE_EVERY).await;
                let written = conversation.update(cx, |conversation, cx| conversation.write(cx));
                if written.is_err() {
                    break;
                }
            }
        });
        self.writer = Some(Writer {
            turns: 0,
            rest: String::new(),
            _task: task,
        });
        self.push(Entry::You("Please go on.".into()), cx);
        self.begin_turn(cx);
    }

    fn begin_turn(&mut self, cx: &mut Context<Self>) {
        let Some(writer) = &mut self.writer else {
            return;
        };
        writer.turns += 1;
        writer.rest = story::written(self.seed, writer.turns);
        let minutes = writer.turns;
        let entry = Entry::Agent(Turn {
            summary: format!("Working for {minutes} min, changing session.ts").into(),
            state: State::Working,
            ..Turn::default()
        });
        self.push(entry, cx);
    }

    /// Writes one small piece. After the last piece of a turn, a new message
    /// and the next turn begin.
    pub(super) fn write(&mut self, cx: &mut Context<Self>) {
        let Some(writer) = &mut self.writer else {
            return;
        };
        // The user can write a message in the meantime, so the turn is not
        // always the last entry.
        let Some(index) = self.entries.iter().rposition(is_working) else {
            return;
        };
        if writer.rest.is_empty() {
            let turns = writer.turns;
            self.finish(index, format!("Worked for {turns} min, changed 1"), cx);
            self.push(Entry::You("Good. Please go on.".into()), cx);
            self.begin_turn(cx);
            return;
        }
        let end = writer
            .rest
            .char_indices()
            .nth(LETTERS_AT_ONCE)
            .map_or(writer.rest.len(), |(end, _)| end);
        let piece: String = writer.rest.drain(..end).collect();
        let mut is_first = false;
        if let Entry::Agent(turn) = &mut self.entries[index] {
            is_first = turn.answer.is_empty();
            turn.answer.push_str(&piece);
        }
        if let Some(answer) = self.answers.get(&index) {
            answer.text.update(cx, |text, cx| text.push_str(&piece, cx));
        } else if is_first {
            self.changed(index, cx);
        } else {
            // Nobody sees it, so nothing has to be drawn.
            self.list.remeasure_items(index..index + 1);
        }
    }

    fn finish(&mut self, index: usize, summary: String, cx: &mut Context<Self>) {
        if let Entry::Agent(turn) = &mut self.entries[index] {
            turn.summary = summary.into();
            turn.steps = story::steps(index, 5);
            turn.state = State::Done;
        }
        self.changed(index, cx);
    }

    /// The height of this entry may be another one now.
    fn changed(&mut self, index: usize, cx: &mut Context<Self>) {
        self.list.remeasure_items(index..index + 1);
        cx.notify();
    }

    fn stop(&mut self, index: usize, cx: &mut Context<Self>) {
        self.writer = None;
        self.finish(index, "Stopped".into(), cx);
    }

    fn answer_question(&mut self, index: usize, allow: bool, cx: &mut Context<Self>) {
        if let Entry::Agent(turn) = &mut self.entries[index]
            && let State::Asks(question) = &turn.state
        {
            let answer = if allow { "Allowed once" } else { "Denied" };
            let command = question.command;
            turn.state = State::Answered(format!("{answer}: {command}").into());
            self.changed(index, cx);
        }
    }

    pub(super) fn toggle_steps(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Entry::Agent(turn) = &mut self.entries[index] {
            turn.steps_open ^= true;
            // The line that was clicked stays where it is.
            self.list.pause_following_tail();
            self.changed(index, cx);
        }
    }

    fn prepared(&mut self, index: usize, cx: &mut Context<Self>) -> Option<Entity<TextViewState>> {
        let Entry::Agent(turn) = &self.entries[index] else {
            return None;
        };
        if turn.answer.is_empty() {
            return None;
        }
        let answer = self.answers.entry(index).or_insert_with(|| {
            let text = cx.new(|cx| TextViewState::markdown(&turn.answer, cx));
            let _understood = cx.observe(&text, move |conversation, _, cx| {
                conversation.changed(index, cx);
            });
            Answer {
                text,
                drawn_in: 0,
                _understood,
            }
        });
        answer.drawn_in = self.frame;
        Some(answer.text.clone())
    }

    fn entry(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colours = colours(cx);
        let answer = self.prepared(index, cx);
        // Only "Claude Code" does not fit into the usual width.
        let names = if self.agent == Agent::ClaudeCode {
            84.
        } else {
            70.
        };
        let entry = &self.entries[index];
        let (name, name_colour) = match entry {
            Entry::You(_) => ("You", colours.text),
            Entry::Agent(_) => (self.agent.name(), colours.text_quiet),
        };
        let is_agent = matches!(entry, Entry::Agent(_));
        let content = match entry {
            Entry::You(words) => div()
                .relative()
                .top(px(-1.))
                .pr(px(18.))
                .line_height(px(20.))
                .child(words.clone())
                .into_any_element(),
            Entry::Agent(turn) => self.turn(index, turn, answer, cx).into_any_element(),
        };
        div()
            .w_full()
            .px(px(MARGIN))
            .flex()
            .justify_center()
            .child(
                div()
                    .id(("entry", index))
                    .test_support()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(WIDTH))
                    .pt(px(if is_agent { 10. } else { 9. }))
                    .pb(px(6.))
                    .when(index > 0, |entry| {
                        entry.border_t_1().border_color(colours.line)
                    })
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .w(px(names))
                            .h(px(20.))
                            .child(
                                text(12., name_colour, name)
                                    .font_weight(FontWeight::MEDIUM)
                                    .top(px(-0.5)),
                            ),
                    )
                    .child(div().flex_1().min_w_0().child(content)),
            )
            .into_any_element()
    }

    fn turn(
        &self,
        index: usize,
        turn: &Turn,
        answer: Option<Entity<TextViewState>>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colours = colours(cx);
        let line = |line: SharedString| {
            div()
                .flex()
                .items_center()
                .h(px(20.))
                .pl(px(13.))
                .child(text(12., colours.text_faint, line))
        };
        let head = if turn.state == State::Working {
            div()
                .relative()
                .flex()
                .items_center()
                .h(px(20.))
                .gap(px(8.))
                .child(div().relative().top(px(-2.)).child(Mark::Working))
                .child(text(12., colours.text_quiet, turn.summary.clone()).top(px(-0.5)))
                .child(
                    button(("stop", index), "Stop", 60., false, cx)
                        .test_support()
                        .absolute()
                        .top(px(-6.))
                        .right_0()
                        .on_click(cx.listener(move |conversation, _, _, cx| {
                            conversation.stop(index, cx);
                        })),
                )
                .into_any_element()
        } else {
            let chevron = if turn.steps_open {
                "chevron-down"
            } else {
                "chevron-right"
            };
            div()
                .id(("steps", index))
                .test_support()
                .flex()
                .items_center()
                .h(px(20.))
                .cursor_pointer()
                .child(
                    icon(chevron, 14., colours.text_quiet)
                        .relative()
                        .top(px(-0.5))
                        .ml(px(-4.)),
                )
                .child(
                    text(12., colours.text_faint, turn.summary.clone())
                        .top(px(-0.5))
                        .ml(px(3.)),
                )
                .on_click(cx.listener(move |conversation, _, _, cx| {
                    conversation.toggle_steps(index, cx);
                }))
                .into_any_element()
        };
        div()
            .child(head)
            .when(turn.steps_open, |content| {
                content.children(turn.steps.iter().cloned().map(line))
            })
            .children(answer.map(|answer| {
                div()
                    .id(("answer", index))
                    .test_support()
                    .pt(px(2.))
                    .pb(px(1.))
                    // 18 in the drawing. The library also needs room for the
                    // space at the end of a line.
                    .pr(px(16.))
                    .line_height(px(20.))
                    .child(TextView::new(&answer).style(answer_style(cx)))
            }))
            .map(|content| match &turn.state {
                State::Asks(question) => content.child(self.question(index, question, cx)),
                State::Answered(answer) => content.child(
                    text(12., colours.text_faint, answer.clone())
                        .font_family(CODE_FONT)
                        .mt(px(8.)),
                ),
                State::Done | State::Working => content,
            })
    }

    fn question(
        &self,
        index: usize,
        question: &Question,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colours = colours(cx);
        let title = format!("{} needs your permission", self.agent.name());
        div()
            .id(("question", index))
            .test_support()
            .relative()
            .mt(px(14.))
            .mb(px(8.))
            .when(self.width < px(WIDTH + 2. * MARGIN), |question| {
                question.mr(px(18.))
            })
            .h(px(102.))
            .rounded(px(10.))
            .border_1()
            .border_color(colours.needs_you)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(20.))
                    .mt(px(9.))
                    .pl(px(13.))
                    .pr(px(15.))
                    .child(div().mt(px(-3.)).child(Mark::NeedsYou))
                    .child(
                        text(12., colours.needs_you_text, title)
                            .font_weight(FontWeight::MEDIUM)
                            .ml(px(9.)),
                    )
                    .child(div().flex_1())
                    .child(text(12., colours.text_quiet, "More choices"))
                    .child(icon("chevron-down-12", 12., colours.text_quiet).ml(px(3.3))),
            )
            .child(
                text(13., colours.text, question.text)
                    .font_weight(FontWeight::SEMIBOLD)
                    .pl(px(13.))
                    .mt(px(5.5)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(60.))
                    .left_0()
                    .right_0()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pl(px(13.))
                    .pr(px(13.))
                    .child(text(12., colours.text, question.command).font_family(CODE_FONT))
                    .child(div().flex_1())
                    .child(
                        button(("deny", index), "Deny", 76., false, cx)
                            .test_support()
                            .on_click(cx.listener(move |conversation, _, _, cx| {
                                conversation.answer_question(index, false, cx);
                            })),
                    )
                    .child(
                        button(("allow", index), "Allow", 76., true, cx)
                            .test_support()
                            .on_click(cx.listener(move |conversation, _, _, cx| {
                                conversation.answer_question(index, true, cx);
                            })),
                    ),
            )
    }
}

fn is_working(entry: &Entry) -> bool {
    matches!(entry, Entry::Agent(turn) if turn.state == State::Working)
}

/// How the Markdown of an answer looks.
fn answer_style(cx: &gpui_kit::App) -> TextViewStyle {
    let colours = colours(cx);
    let selection = gpui_kit::Hsla::from(colours.text).opacity(0.2);
    TextViewStyle::default()
        .with_foreground(colours.text.into())
        .with_muted_foreground(colours.text_quiet.into())
        .with_link(colours.text.into())
        .with_selection(selection)
        .with_code_background(colours.raised.into())
        .with_border(colours.line.into())
        .with_paragraph_gap(rems(0.5))
        .with_inline_code(HighlightStyle {
            background_color: Some(colours.raised.into()),
            ..HighlightStyle::default()
        })
        .with_inline_code_style(
            StyleRefinement::default()
                .font_family(CODE_FONT)
                .text_size(px(12.))
                .px(px(4.5))
                .py(px(1.))
                .rounded(px(4.)),
        )
        .with_code_block(
            StyleRefinement::default()
                .font_family(CODE_FONT)
                .text_size(px(12.))
                .p(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(colours.line),
        )
}

impl Render for Conversation {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.frame += 1;
        let frame = self.frame;
        self.answers
            .retain(|_, answer| frame - answer.drawn_in <= KEEP_FRAMES);
        let conversation = cx.weak_entity();
        div()
            .id("conversation")
            .test_support()
            .size_full()
            .on_prepaint(move |bounds, window, cx| {
                let width = bounds.size.width;
                let conversation = conversation.clone();
                window.defer(cx, move |_, cx| {
                    _ = conversation.update(cx, |conversation, cx| {
                        if conversation.width != width {
                            conversation.width = width;
                            // With another width, the list forgets all heights.
                            // Without any, it could not scroll far.
                            conversation.list = conversation
                                .list
                                .clone()
                                .with_uniform_item_height(px(USUAL_HEIGHT));
                            cx.notify();
                        }
                    });
                });
            })
            .child(
                list(self.list.clone(), cx.processor(Self::entry))
                    .size_full()
                    .pt(px(6.)),
            )
    }
}
