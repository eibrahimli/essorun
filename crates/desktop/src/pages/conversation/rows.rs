//! How each row of a conversation looks.

use super::{
    ConversationPage, MARGIN, WIDTH, column,
    history::{Part, Prepared, StepBoxes, TextKey},
    markdown,
    questions::answer_words,
};
use essorun_blocks::{
    button::Button,
    command_box::{CommandBox, Kind},
    look::{Icon, TextStyle, VisibleText, colours, focus_ring},
    output_box::{Line, OutputBox, Tone},
    problem::Problem,
    status::{State, Status},
};
use essorun_core::api::{SessionState, ToolState};
use essorun_desktop::{
    conversation::{AgentTurn, Block, Turn, Waits},
    daemon::Key,
    state::{Delivery, Operation},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, InteractiveElement, IntoElement, ParentElement,
    Pixels, Role, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, base,
    base::text::TextViewState, div, prelude::FluentBuilder as _, px,
};
use std::collections::hash_map::Entry;

impl ConversationPage {
    fn agent_turn<'a>(&self, turn: usize, cx: &'a App) -> Option<&'a AgentTurn> {
        match self.turn(turn, cx)? {
            Turn::Agent(turn) => Some(turn),
            Turn::User { .. } => None,
        }
    }

    fn turn<'a>(&self, turn: usize, cx: &'a App) -> Option<&'a Turn> {
        self.state
            .read(cx)
            .conversation(&self.key)?
            .history
            .turns
            .get(turn)
    }

    /// The first row of a turn also has the line above it and the name.
    pub(super) fn row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = self.transcript.rows[index];
        let turn = row.turn;
        let first = index == 0 || self.transcript.rows[index - 1].turn != turn;
        let user = row.part == Part::Message;
        let gap = px(if first { 0. } else { 8. });
        let content = match row.part {
            Part::Message => self.message(turn, cx),
            Part::Summary => self.summary(turn, window, cx).pb(px(1.)),
            Part::Plan => self.plan(turn, cx),
            Part::Step(step) => self.step(turn, step, cx),
            Part::Answer(block, piece) => div()
                .pt(px(2.))
                .pb(px(1.))
                .pr(px(16.))
                .child(self.text((turn, block, piece), cx)),
            Part::Thought(block, piece) => self.thought(turn, block, piece, cx),
            Part::Notice(block) => div().pt(gap).children(self.notice(turn, block, cx)),
            Part::Question(question) => self.question(turn, question, gap, cx),
            Part::Ending => div().pt(gap).child(self.ending(turn, cx)),
            Part::StartProblem => self.start_problem(turn, cx),
        };
        let c = colours(cx);
        let names = match self.agent_id(cx) {
            "claude-code" => 84.,
            "antigravity" | "gemini-cli" => 100.,
            _ => 70.,
        };
        let stacked = self.bounds.size.width > px(0.) && self.bounds.size.width < px(400.);
        let name = (first && row.part != Part::StartProblem).then(|| {
            if user {
                TextStyle::Text12Medium.line("You", c.text)
            } else {
                TextStyle::Text12Medium.line(self.agent(cx), c.text_quiet)
            }
        });
        div()
            .w_full()
            .flex()
            .child(
                column().px(px(MARGIN)).child(
                    div()
                        .id(("row", index))
                        .test_support()
                        .when(first && index > 0, |row| {
                            row.mt(px(6.)).border_t_1().border_color(c.line)
                        })
                        .when(first, |row| row.pt(px(9.)))
                        .flex()
                        .when(stacked, |row| row.flex_col())
                        .when(first || !stacked, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .w(px(names))
                                    .pt(px(if user { 1. } else { 2. }))
                                    .children(name),
                            )
                        })
                        .child(
                            content
                                .min_w_0()
                                .when(stacked, |content| content.w_full())
                                .when(!stacked, |content| content.flex_1()),
                        ),
                ),
            )
            .into_any_element()
    }

    /// The words of the user as they are, without Markdown.
    fn message(&self, turn: usize, cx: &App) -> Div {
        let text = match self.turn(turn, cx) {
            Some(Turn::User { text, .. }) => text.clone(),
            _ => String::new(),
        };
        let c = colours(cx);
        TextStyle::Text13
            .apply(div())
            .pr(px(16.))
            .text_color(c.text)
            .line_height(px(20.))
            .whitespace_normal()
            .child(
                base::SelectableText::new("message", text)
                    .in_paint_order()
                    .selection_color(c.text.opacity(0.2).into()),
            )
    }

    fn text(&mut self, key: TextKey, cx: &mut Context<Self>) -> Div {
        let (turn, block, piece) = key;
        let c = colours(cx);
        let area = TextStyle::Text13
            .apply(div())
            .text_color(c.text)
            .line_height(px(20.));
        let state = self.state.clone();
        let Some((part, source)) = state.read(cx).conversation(&self.key).and_then(|view| {
            let Turn::Agent(turn) = view.history.turns.get(turn)? else {
                return None;
            };
            Some(match turn.blocks.get(block)? {
                Block::Text(passage) => (Part::Answer(block, piece), passage.pieces.get(piece)?),
                Block::Thought(passage) => {
                    (Part::Thought(block, piece), passage.pieces.get(piece)?)
                }
                _ => return None,
            })
        }) else {
            return area;
        };
        let len = source.len();
        let frame = self.transcript.frame;
        let text = match self.transcript.answers.entry(key) {
            Entry::Occupied(mut entry) => {
                let ready = entry.get_mut();
                ready.frame = frame;
                if ready.len != len {
                    // A piece only grows, until its end moves to the next piece.
                    let more = source.get(ready.len..).map(str::to_owned);
                    let all = more.is_none().then(|| source.clone());
                    ready.len = len;
                    ready.text.update(cx, |text, cx| match (more, all) {
                        (Some(more), _) => text.push_str(&more, cx),
                        (None, all) => text.set_text(&all.unwrap_or_default(), cx),
                    });
                }
                ready.text.clone()
            }
            Entry::Vacant(entry) => {
                let source = source.clone();
                let text = cx.new(|cx| TextViewState::markdown(&source, cx));
                let updates = cx.observe(&text, move |page, _, cx| {
                    page.transcript.remeasure(turn, part);
                    cx.notify();
                });
                entry
                    .insert(Prepared {
                        text,
                        len,
                        frame,
                        _updates: updates,
                    })
                    .text
                    .clone()
            }
        };
        area.child(markdown::answer(&text, cx.weak_entity(), cx))
    }

    fn thought(&mut self, turn: usize, block: usize, piece: usize, cx: &mut Context<Self>) -> Div {
        let first = piece == 0
            && self.agent_turn(turn, cx).is_some_and(|turn| {
                !turn.blocks[..block]
                    .iter()
                    .any(|block| matches!(block, Block::Thought(_)))
            });
        div()
            .pl(px(13.))
            .pr(px(16.))
            .when(first, |area| {
                area.pt(px(5.))
                    .child(TextStyle::Text12Strong.line("Thinking", colours(cx).text))
            })
            .child(self.text((turn, block, piece), cx))
    }

    fn summary(&self, turn: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = colours(cx);
        let now = self.state.read(cx).clock().now();
        let Some((words, works)) = self
            .agent_turn(turn, cx)
            .map(|turn| (turn.summary(now), turn.is_working()))
        else {
            return div();
        };
        if works && self.status(cx) == Some(SessionState::Working) {
            return if self.transcript.pinned {
                div()
            } else {
                self.busy_line(words, State::Working, cx)
            };
        }
        let open = self.transcript.is_open(turn);
        let focus = window
            .use_keyed_state("steps-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        div().child(
            base::Button::new(("steps", turn))
                .accessibility_label(format!("Steps. {words}"))
                .aria_expanded(open)
                .track_focus(&focus)
                .relative()
                .h(px(20.))
                .max_w_full()
                .justify_start()
                .gap(px(3.))
                .cursor_pointer()
                .child(focus_ring(px(6.), px(0.), c.text, &focus))
                .child(
                    (if open { Icon::Down } else { Icon::Right })
                        .at(14., c.text_quiet)
                        .flex_none()
                        .ml(px(-4.)),
                )
                .child(TextStyle::Text12.line(words, c.text_faint))
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.transcript.toggle(turn);
                    cx.notify();
                })),
        )
    }

    /// What the session does now, and the button that stops it.
    pub(super) fn busy_line(&self, words: String, state: State, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let delivery = self
            .state
            .read(cx)
            .operation(&Operation::Stop(self.key.clone()));
        let stopping = matches!(delivery, Some(Delivery::Sending | Delivery::Sent));
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(20.))
                    .gap(px(8.))
                    .child(Status::new("busy-mark", words.clone(), state))
                    .child(TextStyle::Text12.line(words, c.text_quiet).flex_1())
                    .child(
                        Button::new("stop", if stopping { "Stopping…" } else { "Stop" })
                            .when(!stopping, |button| button.width(px(60.)))
                            .disabled(stopping)
                            .on_click(cx.listener(|page, _, _, cx| {
                                let key = page.key.clone();
                                page.state.update(cx, |state, cx| state.stop(key, cx));
                            })),
                    ),
            )
            .children(self.failure(delivery, cx).map(|words| {
                TextStyle::Text12
                    .paragraph(words, c.failed, Default::default())
                    .mt(px(8.))
            }))
    }

    fn notice(&self, turn: usize, block: usize, cx: &App) -> Option<Div> {
        let Block::Notice(words) = self.agent_turn(turn, cx)?.blocks.get(block)? else {
            return None;
        };
        let c = colours(cx);
        Some(VisibleText::lines(words).element(TextStyle::Text12, c.text_quiet, c))
    }

    fn question(
        &mut self,
        turn: usize,
        question: usize,
        gap: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = colours(cx);
        let Some(question) =
            (self.agent_turn(turn, cx)).and_then(|turn| turn.questions.get(question))
        else {
            return div();
        };
        if question.answer.is_some() {
            return div()
                .pt(gap)
                .child(VisibleText::new(&answer_words(question)).element(
                    TextStyle::Text12,
                    c.text_faint,
                    c,
                ));
        }
        if self.transcript.pinned {
            return div();
        }
        let number = question.number;
        let width = self.bounds.size.width;
        div()
            .pt(px(14.))
            .pb(px(8.))
            .when(
                width >= px(400.) && width < px(WIDTH + 2. * MARGIN),
                |card| card.pr(px(18.)),
            )
            .child(self.question_cards(number, cx))
    }

    /// Why the agent rests. Only the newest one can still have a message that waits.
    fn ending(&self, turn: usize, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let state = self.state.read(cx);
        let Some(ending) = self
            .agent_turn(turn, cx)
            .and_then(|turn| turn.ending.as_ref())
        else {
            return div();
        };
        let words = ending.text.as_deref().unwrap_or_default();
        let area =
            div().child(VisibleText::lines(words).element(TextStyle::Text12, c.text_quiet, c));
        let Some(waits) = ending
            .waits
            .filter(|_| self.turn(turn + 1, cx).is_none() && self.rests(cx))
        else {
            return area;
        };
        let job = state
            .session(&self.key)
            .is_some_and(|row| row.session.info.run.is_some());
        if job || waits == Waits::Job {
            return area.child(TextStyle::Text12.paragraph(
                "This job is waiting. The app cannot continue jobs yet.",
                c.text_quiet,
                Default::default(),
            ));
        }
        let asked = self
            .asked
            .as_ref()
            .filter(|(of, _)| *of == turn)
            .and_then(|(_, operation)| state.operation(operation));
        if asked == Some(&Delivery::Sent) {
            return area;
        }
        let button = |id, label, operation: fn(Key) -> Operation| {
            Button::new(id, label)
                .disabled(asked == Some(&Delivery::Sending))
                .on_click(cx.listener(move |page, _, _, cx| {
                    let key = page.key.clone();
                    let operation = operation(key.clone());
                    page.asked = Some((turn, operation.clone()));
                    page.state.update(cx, |state, cx| match operation {
                        Operation::Continue(_) => state.continue_session(key, cx),
                        _ => state.drop_waiting(key, cx),
                    });
                }))
        };
        area.child(
            div()
                .flex()
                .gap(px(8.))
                .pt(px(8.))
                .child(button("continue", "Continue", Operation::Continue))
                .child(button("drop", "Drop", Operation::Drop)),
        )
        .children(self.failure(asked, cx).map(|words| {
            TextStyle::Text12
                .paragraph(words, c.failed, Default::default())
                .mt(px(8.))
        }))
    }

    fn start_problem(&self, turn: usize, cx: &Context<Self>) -> Div {
        let state = self.state.read(cx);
        let Some(problem) = state
            .start_problem(&self.key)
            .filter(|problem| problem.turn == turn)
        else {
            return self.ending(turn, cx);
        };
        let agent = self.agent(cx);
        let machine = state.machine(&self.key.machine);
        let name = machine.map_or("this machine", |machine| machine.name.as_str());
        let command = problem.command.unwrap_or_default();
        let reason = if problem.sign_in && !command.is_empty() {
            format!("{agent} is not signed in on {name}. Sign in there, then try again:")
        } else if problem.connector_missing {
            format!("The connector for {agent} is not installed.")
        } else {
            let reason = problem.reason.strip_suffix('.').unwrap_or(problem.reason);
            let reason = if command.is_empty() {
                problem.reason
            } else {
                reason.strip_suffix(command).unwrap_or(reason).trim_end()
            };
            let mut letters = reason.chars();
            letters
                .next()
                .into_iter()
                .flat_map(char::to_uppercase)
                .chain(letters)
                .collect()
        };
        let delivery = state.operation(&Operation::RetryStart(self.key.clone(), problem.entry));
        let sending = matches!(delivery, Some(Delivery::Sending | Delivery::Sent));
        let entry = problem.entry;
        let mut card = Problem::new(
            "agent-start-problem",
            if problem.agent {
                format!("{agent} could not start")
            } else {
                "The session could not start".into()
            },
            reason,
            command,
            if sending {
                "Trying again…"
            } else {
                "Try again"
            },
        )
        .disabled(sending || machine.is_none_or(|machine| !machine.connected))
        .on_retry(cx.listener(move |page, _, _, cx| {
            page.state.update(cx, |state, cx| {
                state.retry_start(page.key.clone(), entry, cx)
            });
        }));
        if let Some(other) = state.other_agent(&self.key, entry) {
            let id = other.id.clone();
            card = card.other(
                Button::new("start-with-agent", format!("Start with {}", other.name)).on_click(
                    cx.listener(move |page, _, _, cx| {
                        page.state.update(cx, |state, cx| {
                            state.start_with(page.key.clone(), entry, &id, cx)
                        });
                    }),
                ),
            );
        }
        let note = if problem.sign_in {
            "Your message is kept. Essorun never sees or stores the login."
        } else {
            "Your message is kept."
        };
        let c = colours(cx);
        div()
            .pt(px(6.))
            .child(card)
            .child(
                VisibleText::new(note)
                    .labelled("agent-start-note", TextStyle::Text12, c.text_faint, c)
                    .test_support()
                    .role(Role::Status)
                    .aria_label(note)
                    .mt(px(10.)),
            )
            .children(self.failure(delivery, cx).map(|words| {
                VisibleText::new(&words)
                    .element(TextStyle::Text12, c.failed, c)
                    .mt(px(8.))
            }))
    }

    fn rests(&self, cx: &App) -> bool {
        self.state.read(cx).session(&self.key).is_some_and(|row| {
            self.state
                .read(cx)
                .conversation(&self.key)
                .is_some_and(|view| {
                    view.history.last_rest().is_some_and(|rest| {
                        rest.number >= row.session.info.newest
                            && rest.number == view.history.newest()
                    })
                })
        }) && matches!(
            self.status(cx),
            Some(SessionState::Ready | SessionState::Interrupted | SessionState::Failed)
        )
    }

    fn plan(&self, turn: usize, cx: &App) -> Div {
        let c = colours(cx);
        let steps = self.agent_turn(turn, cx).map_or(&[][..], |turn| &turn.plan);
        div()
            .pl(px(13.))
            .pr(px(16.))
            .child(TextStyle::Text12Strong.line("Plan", c.text))
            .children(steps.iter().map(|step| {
                let name = if step.done { "Done" } else { "To do" };
                VisibleText::new(&format!("{name} · {}", step.text)).element(
                    TextStyle::Text12,
                    c.text_quiet,
                    c,
                )
            }))
    }

    fn step(&mut self, turn: usize, index: usize, cx: &mut Context<Self>) -> Div {
        let c = colours(cx);
        let state = self.state.clone();
        let Some(step) = state.read(cx).conversation(&self.key).and_then(|view| {
            match view.history.turns.get(turn)? {
                Turn::Agent(turn) => turn.tools.get(index),
                Turn::User { .. } => None,
            }
        }) else {
            return div();
        };
        let tool = &step.tool;
        let mut title = tool
            .title
            .as_ref()
            .or(tool.kind.as_ref())
            .map_or("Step", String::as_str)
            .to_owned();
        if let Some(state) = tool.state {
            title.push_str(match state {
                ToolState::Waiting => " · Waiting",
                ToolState::Running => " · Working",
                ToolState::Done => " · Done",
                ToolState::Failed => " · Failed",
            });
        }
        let body = div()
            .pl(px(13.))
            .pr(px(16.))
            .pt(px(5.))
            .child(VisibleText::new(&title).element(TextStyle::Text12, c.text, c))
            .children(tool.files.iter().map(|file| {
                VisibleText::new(&file.to_string_lossy()).element(
                    TextStyle::Code11,
                    c.text_quiet,
                    c,
                )
            }))
            .children(
                tool.exit
                    .map(|code| TextStyle::Code11.line(format!("Exit code {code}"), c.text_quiet)),
            );
        let (has_command, has_output) = (
            tool.input.as_ref().is_some_and(|input| !input.is_empty()),
            tool.output.is_some(),
        );
        let changed = step.changed;
        let key = (turn, index);
        let known = self.transcript.steps.get(&key);
        let news = known.is_none_or(|boxes| boxes.changed != changed).then(|| {
            let lines: Vec<_> = tool
                .output
                .iter()
                .flat_map(|output| output.split('\n'))
                .map(|line| Line::new(line.to_owned(), Tone::Normal))
                .collect();
            (tool.input.clone().unwrap_or_default(), lines)
        });
        let boxes = self
            .transcript
            .steps
            .entry(key)
            .or_insert_with(|| StepBoxes {
                command: cx.new(|_| {
                    CommandBox::new("tool-command", "", "Copy command", "Copied", Kind::Box)
                }),
                output: cx.new(|_| OutputBox::new("tool-output", "Command output", "", Vec::new())),
                shown: String::new(),
                changed,
                frame: 0,
            });
        boxes.frame = self.transcript.frame;
        if let Some((command, lines)) = news {
            boxes.changed = changed;
            if boxes.shown != command {
                boxes.shown.clone_from(&command);
                boxes
                    .command
                    .update(cx, |view, cx| view.set_text(command, cx));
            }
            boxes
                .output
                .update(cx, |view, cx| view.set_lines(lines, cx));
        }
        let boxed = || div().pt(px(5.));
        body.when(has_command, |row| {
            row.child(boxed().child(boxes.command.clone()))
        })
        .when(has_output, |row| {
            row.child(boxed().child(boxes.output.clone()))
        })
    }

    pub(super) fn failure(&self, delivery: Option<&Delivery>, cx: &App) -> Option<String> {
        match delivery {
            Some(Delivery::NotSent(error)) => {
                Some(self.state.read(cx).failure_words(&self.key.machine, error))
            }
            _ => None,
        }
    }
}
