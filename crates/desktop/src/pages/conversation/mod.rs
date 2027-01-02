//! The page for one session.

mod command;
mod composer;
mod history;
mod markdown;
mod questions;
mod queue;
mod rows;
#[cfg(all(test, feature = "example"))]
mod tests;

use super::{Caption, Page, mark};
use composer::Composer;
use essorun_blocks::{
    button::Button,
    dialog::DialogState,
    look::{Icon, TextStyle, VisibleText, colours},
    status::State,
    tool_button::ToolButton,
};
use essorun_core::api::{RunState, SessionState};
use essorun_desktop::{
    daemon::Key,
    memory::DraftKey,
    state::{AppState, Change, Operation},
    tabs::Place,
};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Div, Entity, FocusHandle, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, Role, SharedString, StatefulInteractiveElement,
    Styled, Subscription, TestSupportExt as _, Window, base::ElementExt as _, div,
    prelude::FluentBuilder as _, px,
};
use history::Transcript;
pub(super) use markdown::web_address;
use questions::Questions;
use queue::QueueView;

const WIDTH: f32 = 710.;
const MARGIN: f32 = 16.;

pub struct ConversationPage {
    state: Entity<AppState>,
    key: Key,
    transcript: Transcript,
    composer: Composer,
    queue: QueueView,
    questions: Questions,
    /// The turn whose waiting message the user continued or dropped.
    asked: Option<(usize, Operation)>,
    link: SharedString,
    link_dialog: Entity<DialogState>,
    bounds: Bounds<Pixels>,
    _updates: Subscription,
}

impl Page for ConversationPage {
    type Key = Key;

    fn new(state: Entity<AppState>, key: Key, window: &mut Window, cx: &mut Context<Self>) -> Self {
        state.update(cx, |state, cx| state.read_history(key.clone(), cx));
        let composer = Composer::new(&state, &key, window, cx);
        let updates = cx.subscribe_in(&state, window, |page, _, change, window, cx| {
            match change {
                Change::History(key, changed) if *key == page.key => {
                    page.transcript.changed(changed);
                    if changed.questions {
                        page.sync_reason_field(cx);
                    }
                }
                Change::Draft(DraftKey::Session(key)) if *key == page.key => {
                    page.composer.restore(&page.state, &page.key, window, cx);
                }
                Change::Draft(DraftKey::Denial(key, _)) if *key == page.key => {
                    page.sync_reason_field(cx);
                }
                Change::Operation(
                    Operation::Stop(key)
                    | Operation::Drop(key)
                    | Operation::Continue(key)
                    | Operation::RetryStart(key, _)
                    | Operation::TakeBack(key, _)
                    | Operation::Answer(key, _)
                    | Operation::Set(key, _),
                ) if *key == page.key => {}
                Change::Session(key) if *key == page.key => page.meet_agent(cx),
                Change::Settings(machine, agent)
                    if *machine == page.key.machine
                        && agent == page.agent_id(cx) => {}
                Change::Layout => {
                    let visible = page.state.read(cx).tabs().tree.parts().any(|part| {
                        matches!(part.active(), essorun_desktop::tabs::Tab::Session(key) if *key == page.key)
                    });
                    if !visible {
                        page.transcript.forget_answers();
                    }
                }
                Change::Catalogue => page.meet_agent(cx),
                _ => return,
            }
            page.sync_composer_action(cx);
            page.sync_placeholder(window, cx);
            cx.notify();
        });
        let mut page = Self {
            state,
            key,
            transcript: Transcript::new(cx),
            composer,
            queue: QueueView::default(),
            questions: Questions::new(cx),
            asked: None,
            link: SharedString::default(),
            link_dialog: cx.new(|cx| DialogState::new(cx)),
            bounds: Bounds::default(),
            _updates: updates,
        };
        page.meet_agent(cx);
        page.sync_composer_action(cx);
        page.sync_placeholder(window, cx);
        page
    }

    fn caption(key: &Key, state: &AppState) -> Caption {
        let session = state.session(key);
        Caption {
            title: state.session_title(key).into(),
            symbol: mark(session.map_or(SessionState::Ready, |row| row.session.info.state)),
        }
    }

    fn focus(&self, cx: &App) -> FocusHandle {
        self.composer.focus(cx)
    }
}

impl ConversationPage {
    fn agent_id<'a>(&self, cx: &'a App) -> &'a str {
        self.state
            .read(cx)
            .session(&self.key)
            .map_or("", |row| row.session.info.agent.as_str())
    }

    fn agent_name<'a>(&self, cx: &'a App) -> Option<&'a str> {
        let id = self.agent_id(cx);
        let status = self
            .state
            .read(cx)
            .machine(&self.key.machine)?
            .status
            .as_ref()?;
        let agent = status.agents.iter().find(|agent| agent.id == id)?;
        Some(&agent.name)
    }

    fn agent(&self, cx: &App) -> String {
        let id = self.agent_id(cx);
        self.agent_name(cx)
            .unwrap_or(if id.is_empty() { "Agent" } else { id })
            .into()
    }

    /// Where the run of this conversation is. Only the page of its job lets it go on.
    fn run_waits(&self, cx: &Context<Self>) -> (&'static str, Option<Button>) {
        let state = self.state.read(cx);
        let found = state.session(&self.key).and_then(|row| {
            let info = &row.session.info;
            let job = state.machine(&self.key.machine)?.job_of(info)?;
            let run = info.run.clone()?;
            Some((job.info.job.id.clone(), job.run(&run)?.state, run))
        });
        let Some((job, run_state, run)) = found else {
            let words = "The app does not know the job of this run. The command-line tool can \
                         let it go on.";
            return (words, None);
        };
        let job = Key {
            machine: self.key.machine.clone(),
            id: job,
        };
        let button =
            Button::new("open-job", "Open the job").on_click(cx.listener(move |page, _, _, cx| {
                let (job, run) = (job.clone(), run.clone());
                page.state.update(cx, |state, cx| {
                    state.open_job(job, Some(run), Place::Current, cx);
                });
            }));
        let words = match run_state {
            RunState::Interrupted => "The run waits. It goes on from the page of its job.",
            RunState::Failed => "The run failed. It can run again from the page of its job.",
            state if state.is_over() => "The run of the job is over.",
            _ => "The run of the job is not over yet.",
        };
        (words, Some(button))
    }

    fn status(&self, cx: &App) -> Option<SessionState> {
        self.state
            .read(cx)
            .session(&self.key)
            .map(|row| row.session.info.state)
    }

    fn measure(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        if self.bounds != bounds {
            if self.bounds.size.width != bounds.size.width {
                self.transcript.resized();
            }
            self.bounds = bounds;
            cx.notify();
        }
    }

    fn header(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        const RIGHT_EDGE: f32 = 10.;
        const TOOL_GAP: f32 = 3.;
        const NAME_GAP: f32 = 4.5;
        const BRANCH_INDENT: f32 = 9.75;
        const BRANCH_ICON: f32 = 12.;

        let c = colours(cx);
        let row = self.state.read(cx).session(&self.key);
        let (project, branch) = row.map_or(("", ""), |row| {
            (
                row.session.info.project.as_str(),
                row.session.info.branch.as_str(),
            )
        });
        let width = self.bounds.size.width;
        let measured = width > px(0.);
        let compact = measured && width <= px(420.);
        let terminal = ToolButton::new("terminal", "Terminal", Icon::Terminal)
            .disabled(true)
            .icon_only(compact);
        use essorun_desktop::tabs::{Axis, Tab};
        let tab = Tab::ChangedFiles(self.key.clone());
        let open = self
            .state
            .read(cx)
            .tabs()
            .tree
            .parts()
            .any(|part| part.active() == &tab);
        let changed = ToolButton::new("changed-files", "Changed files", Icon::Files)
            .open(open)
            .on_click(cx.listener(move |page, _, _, cx| {
                page.state.update(cx, |state, cx| {
                    let part = state
                        .tabs()
                        .location(&Tab::Session(page.key.clone()))
                        .map_or(state.tabs().active, |(part, _)| part);
                    state.open_tab(tab.clone(), Place::Split(part, Axis::Right), cx);
                });
            }))
            .icon_only(compact);
        let changed = match row.and_then(|row| row.session.changed_files) {
            Some(count) => changed.count(count as usize),
            None => changed,
        };
        let project_style = TextStyle::Text12Strong;
        let project = SharedString::from(project.to_owned());
        let branch = SharedString::from(branch.to_owned());
        let branch_space = width
            - terminal.ideal_width(window)
            - changed.ideal_width(window)
            - project_style.line_width(project.clone(), window)
            - px(MARGIN + RIGHT_EDGE + 2. * (TOOL_GAP + NAME_GAP) + BRANCH_INDENT + BRANCH_ICON);
        let show_branch = !branch.is_empty() && (!measured || branch_space >= px(40.));
        div()
            .id("conversation-header")
            .test_support()
            .h(px(37.))
            .flex()
            .flex_none()
            .items_center()
            .pl(px(MARGIN))
            .pr(px(RIGHT_EDGE))
            .gap(px(TOOL_GAP))
            .border_b_1()
            .border_color(c.line)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .gap(px(NAME_GAP))
                    .child(
                        project_style
                            .line(project.clone(), c.text)
                            .flex_none()
                            .max_w_full()
                            .id("conversation-project")
                            .test_support()
                            .role(Role::Label)
                            .aria_label(project),
                    )
                    .when(show_branch, |names| {
                        names
                            .child(
                                Icon::Branch
                                    .at(BRANCH_ICON, c.text_quiet)
                                    .flex_none()
                                    .ml(px(BRANCH_INDENT)),
                            )
                            .child(
                                TextStyle::Code11
                                    .line(branch.clone(), c.text_faint)
                                    .id("conversation-branch")
                                    .test_support()
                                    .role(Role::Label)
                                    .aria_label(branch),
                            )
                    }),
            )
            .child(terminal)
            .child(changed)
    }

    fn state_line(&self, cx: &Context<Self>) -> Option<Div> {
        let state = self.state.read(cx);
        let conversation = state.conversation(&self.key);
        let failure = conversation.and_then(|view| view.failure.as_ref());
        let c = colours(cx);
        let line = || column().flex_none().px(px(MARGIN)).py(px(8.));
        let content = |text: String| {
            line().child(
                VisibleText::new(&text)
                    .labelled("conversation-status", TextStyle::Text12, c.text_quiet, c)
                    .role(Role::Status)
                    .aria_label(text)
                    .test_support(),
            )
        };
        let stopped = state
            .machine(&self.key.machine)
            .is_some_and(|machine| machine.not_running());
        if stopped || failure.is_some() {
            let words = if stopped {
                essorun_desktop::daemon::MAC_NOT_RUNNING.into()
            } else {
                state.failure_words(&self.key.machine, failure?)
            };
            return Some(
                content(words).child(Button::new("retry-history", "Try again").on_click(
                    cx.listener(move |page, _, _, cx| {
                        let key = page.key.clone();
                        page.state.update(cx, |state, cx| {
                            if stopped {
                                state.try_again(&key.machine, cx);
                            } else {
                                state.read_history(key, cx);
                            }
                        });
                        cx.notify();
                    }),
                )),
            );
        }
        let status = self.status(cx);
        let busy = |words: &str| Some(line().child(self.busy_line(words.into(), State::Quiet, cx)));
        let words = match status {
            Some(SessionState::Preparing) => return busy("Preparing the workspace…"),
            Some(SessionState::Waiting) => return busy("Waiting for a free place…"),
            Some(_)
                if state
                    .session(&self.key)
                    .is_some_and(|row| row.session.info.archived) =>
            {
                "This session is archived. Sending a message brings it back."
            }
            Some(_) if conversation.is_none_or(|view| view.history.turns.is_empty()) => {
                let row = state.session(&self.key)?;
                if row.session.info.newest == 0 {
                    "No messages yet."
                } else {
                    "Loading history…"
                }
            }
            None => "Loading history…",
            _ => return None,
        };
        Some(content(words.to_owned()))
    }
}

impl Render for ConversationPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let short = self.bounds.size.height > px(0.) && self.bounds.size.height < px(280.);
        let question = self.open_question_number(cx);
        let status = self.status(cx);
        self.sync_transcript(cx);
        self.sync_questions(cx);
        let working = status == Some(SessionState::Working);
        let state = self.state.read(cx);
        let known = state
            .session(&self.key)
            .map_or(0, |row| row.session.info.newest);
        // After a stop, the history can be ahead of the news that the agent still works.
        let no_working_turn = state.conversation(&self.key).is_none_or(|view| {
            let has_ended = (view.history.last_rest()).is_some_and(|rest| rest.number > known);
            !view.history.is_working() && !has_ended
        });
        let pinned = (short && question.is_some()) || (working && (short || no_working_turn));
        self.transcript.set_pinned(pinned);
        let page = cx.weak_entity();
        let measured = self.bounds;
        let scroll = self.transcript.list.clone();
        let prompt = if pinned && working && question.is_none() {
            Some(self.pinned_work(cx).into_any_element())
        } else {
            question
                .filter(|_| pinned)
                .map(|question| self.question_cards(question, cx))
        };
        div()
            .id("conversation-page")
            .role(Role::Group)
            .aria_label("Conversation")
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .when(short, |page| page.overflow_y_scroll())
            .when(!short, |page| page.overflow_hidden())
            .on_prepaint(move |bounds, window, cx| {
                if bounds == measured {
                    return;
                }
                let page = page.clone();
                window.defer(cx, move |_, cx| {
                    _ = page.update(cx, |page, cx| page.measure(bounds, cx));
                });
            })
            .when(!short, |page| page.child(self.header(window, cx)))
            .children(self.state_line(cx))
            .children(prompt.map(|prompt| {
                // The smallest part has room for the buttons only without the edge.
                let edge = px(
                    if self.bounds.size.height < px(160.) && question.is_some() {
                        0.
                    } else {
                        4.
                    },
                );
                column().flex_none().px(px(MARGIN)).py(edge).child(prompt)
            }))
            .child(self.history_view(scroll, short, cx))
            .child(self.composer_view(short, window, cx))
            .children(self.question_overlays(cx))
            .children(self.link_overlay(cx))
    }
}

/// A column centred on the message box.
fn column() -> Div {
    div()
        .w_full()
        .max_w(px(WIDTH + 2. * MARGIN))
        .min_w_0()
        .mx_auto()
}

fn draft_key(key: &Key) -> DraftKey {
    DraftKey::Session(key.clone())
}
