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
    fn a_title_is_one_short_line() {
        assert_eq!(title("\n  Fix the bug  \nand more"), "Fix the bug");
        assert_eq!(title("a\u{1b}[31mb"), "a[31mb");
        assert_eq!(title(&"ä".repeat(200)).chars().count(), 81);
        assert_eq!(title(""), "");
    }
}
