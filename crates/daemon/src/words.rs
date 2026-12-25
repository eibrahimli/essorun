//! Turns the words of `essorun_agent` into those of `essorun_core::api`, and
//! keeps single texts at a size that a device can handle.

use essorun_agent as agent;
use essorun_core::api::{AnswerChoice, Choice, PlanStep, Setting, ToolState, ToolStep};

/// The most that one field of a step can hold. Longer ones are cut in the middle.
const LONGEST_FIELD: usize = 64 * 1024;

pub fn step(step: agent::ToolStep) -> ToolStep {
    let short = |text: Option<String>| text.map(shorten);
    ToolStep {
        id: step.id,
        title: short(step.title),
        kind: step.kind,
        state: step.state.map(|state| match state {
            agent::ToolState::Waiting => ToolState::Waiting,
            agent::ToolState::Running => ToolState::Running,
            agent::ToolState::Done => ToolState::Done,
            agent::ToolState::Failed => ToolState::Failed,
        }),
        files: step.files,
        input: short(step.input),
        output: short(step.output),
        more_output: step.more_output,
        exit: step.exit,
    }
}

pub fn plan(steps: Vec<(String, bool)>) -> Vec<PlanStep> {
    let step = |(text, done)| PlanStep {
        text: shorten(text),
        done,
    };
    steps.into_iter().map(step).collect()
}

pub fn choices(ask: &agent::PermissionAsk) -> Vec<AnswerChoice> {
    let choice = |choice: &agent::PermissionChoice| AnswerChoice {
        id: choice.id.clone(),
        name: choice.name.clone(),
        allows: choice.kind == agent::PermissionKind::AllowOnce,
    };
    ask.choices.iter().map(choice).collect()
}

pub fn settings(settings: Vec<agent::Setting>) -> Vec<Setting> {
    let choice = |choice: agent::Choice| Choice {
        id: choice.id,
        name: choice.name,
    };
    let setting = |setting: agent::Setting| Setting {
        id: setting.id,
        name: setting.name,
        category: setting.category,
        current: setting.current,
        choices: setting.choices.into_iter().map(choice).collect(),
    };
    settings.into_iter().map(setting).collect()
}

/// Keeps the beginning and the end of a very long text, and says so in between.
pub fn shorten(text: String) -> String {
    if text.len() <= LONGEST_FIELD {
        return text;
    }
    let first = &text[..text.floor_char_boundary(LONGEST_FIELD / 2)];
    let last = &text[text.ceil_char_boundary(text.len() - LONGEST_FIELD / 2)..];
    let left_out = text.len() - first.len() - last.len();
    format!("{first}\n[Essorun left out {left_out} bytes here]\n{last}")
}

/// "1 file", "2 files".
pub fn number_of(count: u32, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        _ => format!("{count} {one}s"),
    }
}

/// The errors begin with a small letter, so that they fit into longer ones. In
/// the history they stand alone.
pub fn sentence(text: &str) -> String {
    let mut letters = text.trim().chars();
    let first = letters.next().map(|first| first.to_uppercase().to_string());
    let text = first.unwrap_or_default() + letters.as_str();
    let is_ended = text.ends_with(['.', '!', '?']);
    if is_ended { text } else { text + "." }
}

/// Names a message in the middle of a sentence.
fn named(message: &str) -> String {
    format!("\"{}\"", title(message))
}

/// Says which messages were not sent and wait now. Nothing sends them by itself.
/// "Continue" and "cancel" are what the user can do, on the command line and in
/// the apps. Empty when none waits.
pub fn still_waiting(messages: &[String]) -> String {
    match messages {
        [] => String::new(),
        [one] => format!(
            " Your message {} was not sent and still waits. It goes to the agent before your next \
             one. Continue to send it now, or cancel to drop it.",
            named(one)
        ),
        many => {
            let names: Vec<String> = many.iter().map(|one| named(one)).collect();
            format!(
                " {} messages were not sent and still wait: {}. They go to the agent before your \
                 next one. Continue to send them now, or cancel to drop them.",
                many.len(),
                names.join(", ")
            )
        }
    }
}

/// Stands between the answers to two messages.
pub fn is_next(message: &str) -> String {
    format!("Now your message {} is sent.", named(message))
}

/// The user dropped these.
pub fn dropped(messages: &[String]) -> String {
    let names: Vec<String> = messages.iter().map(|one| named(one)).collect();
    format!("You dropped what still waited: {}.", names.join(", "))
}

/// Nobody knows how much of `message` was carried out. `why` is a sentence.
pub fn interrupted(why: &str, message: &str, waiting: &[String]) -> String {
    let next = match waiting {
        [] => " Send a new message to go on.".into(),
        waiting => still_waiting(waiting),
    };
    format!(
        "{why} The agent may already have your message {} or a part of it, so it is not sent again \
         by itself. Look at what was done.{next}",
        named(message)
    )
}

/// Essorun was stopped, or found out later that it was.
pub const STOPPED: &str = "Essorun or this machine stopped in the middle of the answer.";

/// The first line of a message, as a name for the session.
pub fn title(message: &str) -> String {
    const LONGEST: usize = 80;
    let mut lines = message.lines().map(str::trim);
    let line = lines.find(|line| !line.is_empty()).unwrap_or_default();
    let mut letters = line.chars().filter(|letter| !letter.is_control());
    let mut title: String = letters.by_ref().take(LONGEST).collect();
    if letters.next().is_some() {
        title.push('…');
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_keeps_its_beginning_and_its_end() {
        assert_eq!(shorten("short".into()), "short");
        let long = format!("begin{}end", "ä€".repeat(100_000));
        let short = shorten(long);
        assert!(short.starts_with("begin") && short.ends_with("end"));
        assert!(short.contains("left out") && short.len() < LONGEST_FIELD + 100);
    }

    #[test]
    fn an_error_becomes_a_sentence() {
        assert_eq!(sentence("it is broken"), "It is broken.");
        assert_eq!(sentence("It works.\n"), "It works.");
        assert_eq!(sentence("ä"), "Ä.");
    }

    #[test]
    fn what_waits_is_always_named() {
        let texts = |all: &[&str]| all.iter().map(|&one| one.into()).collect::<Vec<String>>();
        assert_eq!(still_waiting(&[]), "");
        let one = still_waiting(&texts(&["pay the bill\nand more"]));
        assert!(
            one.contains("Your message \"pay the bill\" was not sent"),
            "{one}"
        );
        let two = still_waiting(&texts(&["a", "b"]));
        assert!(
            two.contains("2 messages") && two.contains("\"a\", \"b\""),
            "{two}"
        );

        let text = interrupted("It stopped.", "one", &[]);
        assert!(
            text.contains("\"one\"") && text.contains("Send a new message"),
            "{text}"
        );
        // "Send a new message" would lead the user to write the second one again.
        let text = interrupted("It stopped.", "one", &texts(&["two"]));
        assert!(
            text.contains("\"two\"") && !text.contains("Send a new"),
            "{text}"
        );
    }

    #[test]
    fn a_title_is_one_short_line() {
        assert_eq!(title("\n  Fix the bug  \nand more"), "Fix the bug");
        assert_eq!(title("a\u{1b}[31mb"), "a[31mb");
        assert_eq!(title(&"ä".repeat(200)).chars().count(), 81);
        assert_eq!(title(""), "");
    }
}
