//! Asks before a job with Full access is saved (decision 0052).

use essorun_blocks::dialog::{Dialog, DialogButton, DialogWidth};
use essorun_desktop::state::Machine;
use gpui_kit::{App, Window};

/// Compare the words with "Full access" in `docs/security.md`.
pub(crate) fn save_with_full_access(
    agent: &str,
    machine: Option<&Machine>,
    save: impl Fn(&mut Window, &mut App) + 'static,
) -> Dialog {
    let name = machine.map_or("the machine", |machine| &machine.name);
    let mut text = format!(
        "{agent} will do everything without asking, every time this job runs. It can change \
         other projects, use the internet, and read your passwords and keys on {name}, also \
         Essorun’s own."
    );
    if machine.is_some_and(Machine::is_this_mac) {
        text += " On a Mac, this can also put the main key of all your sessions at risk.";
    } else {
        // Only its daemon knows whether it has the keys of a computer.
        text += &format!(
            " If {name} is one of your computers, this can also put the main key of all your \
             sessions at risk."
        );
    }
    Dialog::new(
        "save-with-full-access",
        "Save with Full access?",
        DialogWidth::Compact,
    )
    .text(text)
    .quiet("An open lock in the list shows which jobs use Full access.")
    .button(
        DialogButton::new("save-full-access", "Save with Full access")
            .on_click(move |_, window, cx| save(window, cx)),
    )
    .button(DialogButton::new("go-back", "Go back").main().cancel())
}
