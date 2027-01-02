//! Asks how a failed run should be done again.

use essorun_blocks::{
    big_choice::BigChoice,
    dialog::{Dialog, DialogButton, DialogWidth},
    look::Icon,
};
use gpui_kit::{App, ParentElement, Styled, Window, div, prelude::FluentBuilder as _, px};

/// What is possible for this run now.
pub(crate) struct Ways {
    /// The daemon may know a step that it can repeat.
    pub step: bool,
    /// Another run of the job is not over, so no new one can start.
    pub busy: bool,
}

pub(crate) fn run_again(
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
                    "The agent’s work stays, and the run goes on from that step.",
                )
                .on_click(move |_, window, cx| step(window, cx)),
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
            .on_click(move |_, window, cx| all(window, cx)),
        );
    Dialog::new("run-again", "Run again?", DialogWidth::Wide)
        .when(!ways.step, |dialog| {
            dialog.text("This run has no single step that can be repeated.")
        })
        .content(choices)
        .button(DialogButton::new("cancel-run-again", "Cancel").cancel())
}
