use super::{app::Example, drawings::Drawing};
use essorun_blocks::status::{State, Status};
use gpui_kit::{App, Window};

pub fn examples(_: &mut Window, _: &mut App) -> Vec<Example> {
    [
        (
            "Working",
            State::Working,
            "status/size-small-state-working",
            "status/size-large-state-working",
        ),
        (
            "Needs you",
            State::NeedsYou,
            "status/size-small-state-needs-you",
            "status/size-large-state-needs-you",
        ),
        (
            "Failed",
            State::Failed,
            "status/size-small-state-failed",
            "status/size-large-state-failed",
        ),
        (
            "Passed",
            State::Passed,
            "status/size-small-state-passed",
            "status/size-large-state-passed",
        ),
        (
            "Finished",
            State::Finished,
            "status/size-small-state-finished",
            "status/size-large-state-finished",
        ),
        (
            "Skipped",
            State::Skipped,
            "status/size-small-state-skipped",
            "status/size-large-state-skipped",
        ),
        (
            "Quiet",
            State::Quiet,
            "status/size-small-state-quiet",
            "status/size-large-state-quiet",
        ),
    ]
    .into_iter()
    .flat_map(|(name, state, small, large)| {
        [
            Example::new(name, Drawing::Part(small), move |_, _| {
                Status::new("small", name, state)
            }),
            Example::new(name, Drawing::Part(large), move |_, _| {
                Status::new("large", name, state).large()
            }),
        ]
    })
    .collect()
}
