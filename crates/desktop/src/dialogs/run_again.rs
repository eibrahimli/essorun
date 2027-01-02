//! Asks how a failed run should be done again.

use essorun_blocks::{
    big_choice::BigChoice,
    dialog::{Dialog, DialogButton, DialogWidth},
    look::Icon,
};
use gpui_kit::{
    App, ClickEvent, ParentElement, Styled, Window, div, prelude::FluentBuilder as _, px,
};

/// What is possible for this run now.
pub(crate) struct Ways {
    /// The daemon may know a step that it can repeat.
    pub step: bool,
    /// The work is not committed yet, so a check can come before the commit, and
    /// the agent gets its output when it fails.
    pub uncommitted: bool,
    /// Another run of the job is not over, so no new one can start.
    pub busy: bool,
}

pub(crate) fn run_again(
    job: &str,
    ways: Ways,
    step: impl Fn(&mut Window, &mut App) + 'static,
    all: impl Fn(&mut Window, &mut App) + 'static,
) -> Dialog {
    let choices = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .when(ways.step, |choices| {
            choices.child(
                BigChoice::new(
                    "repeat-step",
                    Icon::Branch,
                    "Only the step that failed",
                    if ways.uncommitted {
                        "The work stays. A check can run first, and the agent can repair it."
                    } else {
                        "The agent’s work stays, and the run goes on from that step."
                    },
                )
                .on_click(once(step)),
            )
        })
        .child(
            BigChoice::new(
                "start-over",
                Icon::Plus,
                "Everything from the beginning",
                if ways.busy {
                    "Not now. Another run of this job is not over yet."
                } else {
                    "A new run starts. This run stays, with its work."
                },
            )
            .disabled(ways.busy)
            .on_click(once(all)),
        );
    Dialog::new(
        "run-again",
        format!("Run “{job}” again?"),
        DialogWidth::Wide,
    )
    .when(!ways.step, |dialog| {
        dialog.text("This run has no single step that can be repeated.")
    })
    .content(choices)
    .button(DialogButton::new("cancel-run-again", "Cancel").cancel())
}

/// The second half of a slow double click was meant for the page.
fn once(
    act: impl Fn(&mut Window, &mut App) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |event, window, cx| {
        if event.click_count() < 2 {
            act(window, cx);
        }
    }
}
