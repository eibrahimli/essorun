//! Why an agent rested, in words that fit the app.

use essorun_core::api::SessionState;

/// Nothing sends or continues these by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waits {
    Message,
    Job,
}

/// What a turn ended with. `text` is empty after a normal end.
#[derive(Debug, PartialEq, Eq)]
pub struct Ending {
    pub text: Option<String>,
    pub waits: Option<Waits>,
}

/// The daemon ends a reason with what the user can do in a terminal: the words
/// before and after the id of the session, and what waits then.
const COMMANDS: [(&str, &str, Waits); 8] = [
    (
        " Continue to send it now, or cancel to drop it.",
        "",
        Waits::Message,
    ),
    (
        " Continue to send them now, or cancel to drop them.",
        "",
        Waits::Message,
    ),
    (
        " The job goes on when you continue once more after that.",
        "",
        Waits::Job,
    ),
    (
        " Continue to send it now: essorun continue ",
        "",
        Waits::Job,
    ),
    (
        " Run essorun continue ",
        " to go on with it. A message alone does not do that.",
        Waits::Job,
    ),
    (" Run essorun continue ", " to go on with it.", Waits::Job),
    (" Run essorun job retry ", " to go on with it.", Waits::Job),
    (" Try it again with: essorun job retry ", "", Waits::Job),
];

impl Ending {
    /// Takes the terminal commands out of the reason. Only the end of a reason
    /// counts, because the middle can quote a message.
    pub fn new(state: SessionState, reason: Option<String>) -> Self {
        let Some(reason) = reason else {
            let text = match state {
                SessionState::Failed => Some("The agent stopped with an error."),
                SessionState::Interrupted => Some("The agent was interrupted."),
                _ => None,
            };
            return Self {
                text: text.map(str::to_owned),
                waits: None,
            };
        };
        let mut text = reason.as_str();
        let mut waits = None;
        while let Some((rest, what)) = COMMANDS.iter().find_map(|(before, after, what)| {
            let (rest, id) = text.strip_suffix(after)?.rsplit_once(before)?;
            id.chars()
                .all(|letter| letter.is_ascii_alphanumeric())
                .then_some((rest, *what))
        }) {
            text = rest;
            if waits != Some(Waits::Job) {
                waits = Some(what);
            }
        }
        Self {
            text: Some(text.to_owned()),
            waits,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ending(reason: &str) -> (String, Option<Waits>) {
        let ending = Ending::new(SessionState::Ready, Some(reason.into()));
        (ending.text.unwrap(), ending.waits)
    }

    #[test]
    fn names_what_waits_without_the_terminal_commands() {
        let one = "You stopped the agent. The message \"a\" was not sent and still waits.";
        let job = "You stopped the agent. The job waits for you.";
        for (reason, text, waits) in [
            (
                format!("{one} Continue to send it now, or cancel to drop it."),
                one,
                Waits::Message,
            ),
            (
                format!(
                    "{one} Continue to send it now, or cancel to drop it. The job goes on when \
                     you continue once more after that."
                ),
                one,
                Waits::Job,
            ),
            (
                format!(
                    "{job} Run essorun continue 0123abcd to go on with it. A message alone does \
                     not do that."
                ),
                job,
                Waits::Job,
            ),
            (
                format!("{job} Continue to send it now: essorun continue 0123abcd"),
                job,
                Waits::Job,
            ),
            (
                format!(
                    "{job} Try it again with: essorun job retry 0123abcd Continue to send them \
                     now, or cancel to drop them."
                ),
                job,
                Waits::Job,
            ),
        ] {
            assert_eq!(ending(&reason), (text.to_owned(), Some(waits)));
        }
    }

    #[test]
    fn a_quoted_message_offers_nothing() {
        let reason = "You dropped what still waited: \"Stop. Continue to send it now, or cancel \
            to drop it.\".";
        assert_eq!(ending(reason), (reason.to_owned(), None));
    }
}
