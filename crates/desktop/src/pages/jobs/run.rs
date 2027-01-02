//! The details of one run, below its row.

use super::{
    JobsPage,
    detail::{COLUMNS, line},
    once, words,
};
use crate::pages::conversation::web_address;
use essorun_blocks::{
    button::Button,
    look::{Icon, TextStyle, TextTooltip, VisibleText, colours, focus_border},
    output_box::{Line, OutputBox, Tone},
};
use essorun_core::{
    api::{RunInfo, RunState},
    id::Id,
};
use essorun_desktop::{
    daemon::Key,
    state::{AppState, Delivery, Operation},
    tabs::{Place, Tab},
};
use gpui_kit::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, Pixels, Role,
    StatefulInteractiveElement, Styled, TestSupportExt as _, base, div,
    prelude::FluentBuilder as _, px,
};

/// What the check printed. Its end is there only when it says more than a code.
pub(super) fn output_box(command: &str, end: &str, output: &str) -> OutputBox {
    let plain = end.starts_with("It ended with the code") && end.ends_with("Its output:");
    let end = (!plain).then(|| Line::new(end.to_owned(), Tone::Quiet));
    let lines = output.lines().map(|text| {
        let failed = text.trim_start().starts_with(['×', '✗', '✕', '✖', '✘']);
        let tone = if failed { Tone::Failed } else { Tone::Normal };
        Line::new(text.to_owned(), tone)
    });
    OutputBox::new(
        "run-output",
        "What the check said",
        command.to_owned(),
        end.into_iter().chain(lines).collect(),
    )
}

impl JobsPage {
    pub(super) fn run_details(&self, id: &Id, width: Pixels, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let state = self.state.read(cx);
        let Some(job) = self.chosen.0.as_ref() else {
            return div();
        };
        let key = Key {
            machine: job.machine.clone(),
            id: id.clone(),
        };
        let Some(run) = state.find_run(&key) else {
            return div();
        };
        let session = state.run_session(&key);
        let narrow = width < px(COLUMNS);
        let output = self
            .detail
            .output
            .as_ref()
            .map(|output| output.view.clone());
        let hint = hint(state, run, session.as_ref());
        let branch = run.branch.as_deref().filter(|branch| !branch.is_empty());
        let nothing = session.is_none() && hint.is_none() && branch.is_none();
        let mut reason = words::reason(run, narrow);
        // The number of tries stands before the branch where both have room.
        let tries = reason.take_if(|text| {
            !narrow && branch.is_some() && text.starts_with("Tried ") && text.ends_with(" times.")
        });
        let none = (nothing && reason.is_none())
            .then(|| "There is no conversation for this run.".to_owned());
        let words = [
            ("run-reason", reason),
            ("run-hint", hint),
            ("run-none", none),
        ]
        .into_iter()
        .filter_map(|(id, text)| Some((id, text?)))
        .map(|(id, text)| line(id, &text, c.text_quiet, cx));

        let mut operations = vec![Operation::RetryRun(key.clone())];
        operations.extend(session.iter().flat_map(|session| {
            [
                Operation::Continue(session.clone()),
                Operation::Stop(session.clone()),
            ]
        }));
        if self.started_from.as_ref() == Some(id) {
            operations.push(Operation::RunJob(job.clone()));
        }
        let problems = operations
            .iter()
            .filter_map(|operation| words::problem(state, operation))
            .enumerate()
            .map(|(at, text)| line(("run-problem", at), &text, c.failed, cx));

        div()
            .w(width)
            .when(!narrow, |details| details.pl(px(24.)))
            .pt(px(10.))
            .pb(px(12.))
            .border_b_1()
            .border_color(c.line)
            .flex()
            .flex_col()
            .gap(px(10.))
            .children(output)
            .children(words)
            .children(branch.map(|branch| self.branch(run, branch, tries, cx)))
            .children(run.pull_request.as_deref().map(|url| pull_request(url, cx)))
            .children(problems)
            .children(self.run_buttons(&key, run, session, cx))
    }

    fn branch(
        &self,
        run: &RunInfo,
        branch: &str,
        tries: Option<String>,
        cx: &Context<Self>,
    ) -> Div {
        let c = colours(cx);
        let words = if run.commit.is_some() {
            "The work is kept on its own branch:"
        } else {
            "Its own branch:"
        };
        let words = tries.map_or_else(|| words.to_owned(), |tries| format!("{tries} {words}"));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .min_h(px(20.))
            .gap_x(px(7.))
            .child(
                TextStyle::Text12
                    .line(words.clone(), c.text_quiet)
                    .flex_none()
                    .id("run-branch-words")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(words),
            )
            .child(
                VisibleText::new(branch)
                    .labelled("run-branch", TextStyle::Code12, c.text, c)
                    .test_support(),
            )
            .child(self.detail.branch.clone())
    }

    fn run_buttons(
        &self,
        key: &Key,
        run: &RunInfo,
        session: Option<Key>,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let state = self.state.read(cx);
        let machine = state.machine(&key.machine)?;
        let away = !machine.connected;
        let over = run.state.is_over();
        let failed = run.state == RunState::Failed;
        let sent = |operation: Operation| {
            matches!(
                state.operation(&operation),
                Some(Delivery::Sending | Delivery::Sent)
            )
        };
        let mut buttons = Vec::new();
        if let Some(session) = &session {
            let open = |tab: Tab| {
                cx.listener(move |page: &mut Self, _: &_, _, cx| {
                    let tab = tab.clone();
                    page.state
                        .update(cx, |state, cx| state.open_tab(tab, Place::Current, cx));
                })
            };
            let asks = run.state == RunState::NeedsYou;
            buttons.push(
                Button::new("run-conversation", "Conversation")
                    .icon(Icon::Chat)
                    .when(asks, Button::main)
                    .on_click(open(Tab::Session(session.clone()))),
            );
            if state.run_files(key) != Some(0) {
                buttons.push(
                    Button::new("run-files", "Changed files")
                        .icon(Icon::Files)
                        .disabled(away)
                        .on_click(open(Tab::ChangedFiles(session.clone()))),
                );
            }
        }
        if failed {
            let job = self.chosen.0.clone().map(Operation::RunJob);
            let waits = [Some(Operation::RetryRun(key.clone())), job]
                .into_iter()
                .flatten()
                .any(|operation| state.operation(&operation) == Some(&Delivery::Sending));
            buttons.push(
                Button::new("run-again-button", "Run again")
                    .icon(Icon::Again)
                    .disabled(away || waits)
                    .on_click(cx.listener(|page, _, window, cx| page.ask_again(window, cx))),
            );
        }
        if let Some(session) = session {
            if !over && state.works(&session) {
                let run = key.clone();
                buttons.push(
                    Button::new("run-stop", "Stop")
                        .icon(Icon::Stop)
                        .disabled(away || sent(Operation::Stop(session.clone())))
                        .on_click(cx.listener(move |page, event, window, cx| {
                            if once(event) {
                                // The next button here does something else.
                                page.detail.focus_open_run(&page.chosen.1, window, cx);
                                page.state.update(cx, |state, cx| state.stop_run(&run, cx));
                            }
                        })),
                );
            }
            let waits = run.state == RunState::Interrupted;
            if over {
                let info = state.session(&session).map(|row| &row.session.info);
                let agent = info.map_or("the agent", |info| words::agent(machine, &info.agent));
                let tab = Tab::Session(session.clone());
                buttons.push(
                    Button::new("run-write", format!("Write to {agent}"))
                        .icon(Icon::Write)
                        .when(!waits, Button::main)
                        .on_click(cx.listener(move |page, _, _, cx| {
                            let tab = tab.clone();
                            page.state
                                .update(cx, |state, cx| state.open_tab(tab, Place::Current, cx));
                        })),
                );
            }
            if waits {
                let run = key.clone();
                buttons.push(
                    Button::new("run-continue", "Continue")
                        .icon(Icon::Continue)
                        .main()
                        .disabled(away || sent(Operation::Continue(session)))
                        .on_click(cx.listener(move |page, event, window, cx| {
                            if once(event) {
                                page.detail.focus_open_run(&page.chosen.1, window, cx);
                                page.state
                                    .update(cx, |state, cx| state.continue_run(&run, cx));
                            }
                        })),
                );
            }
        }
        (!buttons.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap(px(8.))
                .children(buttons)
        })
    }
}

/// What the user can do about a run that waits.
fn hint(state: &AppState, run: &RunInfo, session: Option<&Key>) -> Option<String> {
    let session = session?;
    match run.state {
        RunState::NeedsYou => {
            Some("The agent waits for your answer. Its question is in the conversation.".into())
        }
        RunState::Interrupted => {
            let goes_on = "Continue lets the run go on to its end, with its commit, and with its \
                           check and its pull request if the job asks for them.";
            let queue = state
                .session(session)
                .map_or(0, |row| row.session.info.queue.waiting);
            Some(if queue > 0 {
                format!("{goes_on} The messages that wait go first. Then continue once more.")
            } else {
                goes_on.into()
            })
        }
        _ => None,
    }
}

/// The whole address is the link, so it is read before it is opened.
fn pull_request(url: &str, cx: &Context<JobsPage>) -> Div {
    let c = colours(cx);
    let shown = VisibleText::new(url);
    let words = shown
        .clone()
        .element(TextStyle::Text12, c.text, c)
        .min_w_0();
    let is_link = web_address(url);
    let address = if is_link {
        let (target, tip) = (url.to_owned(), shown.accessible().clone());
        let link = base::Link::new("run-pull-request")
            .accessibility_label(shown.accessible().clone())
            .href(url.to_owned())
            .open_with(move |_, _, _, cx| cx.open_url(&target))
            .min_w_0()
            .max_w_full()
            .rounded(px(4.))
            .border_1()
            .border_color(c.text.opacity(0.))
            .cursor_pointer()
            .hover(move |style| style.bg(c.selected))
            .tooltip(move |_, cx| TextTooltip::view(tip.clone(), cx))
            .child(words.underline());
        focus_border(link, c.text).into_any_element()
    } else {
        words.into_any_element()
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(7.))
        .child(
            TextStyle::Text12
                .line("Pull request:", c.text_quiet)
                .flex_none(),
        )
        .child(
            div()
                .id(if is_link { "run-link" } else { "run-address" })
                .test_support()
                .min_w_0()
                .child(address),
        )
}
