//! A question of an agent, and the choice of the user.
//!
//! An answer can allow a command. So every question has a number, which is that
//! of its entry in the history, and after each answer the tool repeats what was
//! answered.

use essorun_core::api::{AnswerChoice, Entry, Item};

use crate::clean;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub number: u64,
    /// One short line.
    pub title: String,
    pub choices: Vec<AnswerChoice>,
}

impl Question {
    /// `None` when the entry is something else.
    pub fn read(entry: &Entry) -> Option<Self> {
        let Item::Question { step, choices } = &entry.item else {
            return None;
        };
        let title = step.title.as_deref().unwrap_or("May I do this?");
        Some(Self {
            number: entry.number,
            title: clean::line(title),
            choices: choices.clone(),
        })
    }

    /// Finds the choice that the user means: its number, its id or its name.
    pub fn choose(&self, typed: &str) -> Option<&AnswerChoice> {
        let typed = typed.trim();
        let number = typed.parse::<usize>().ok();
        let by_number = number.and_then(|number| self.choices.get(number.checked_sub(1)?));
        by_number.or_else(|| {
            let same = |choice: &&AnswerChoice| {
                choice.id == typed || choice.name.to_lowercase() == typed.to_lowercase()
            };
            self.choices.iter().find(same)
        })
    }

    /// "1 (Allow), 2 (Refuse)"
    pub fn all_choices(&self) -> String {
        let all = (1..).zip(&self.choices);
        let all: Vec<String> = all
            .map(|(number, choice)| format!("{number} ({})", clean::line(&choice.name)))
            .collect();
        all.join(", ")
    }

    /// "12 (rm -r build)"
    pub fn named(&self) -> String {
        format!("{} ({})", self.number, self.title)
    }

    pub fn you_answered(&self, choice: &AnswerChoice) -> String {
        format!(
            "You answered question {} with: {}",
            self.named(),
            clean::line(&choice.name)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_has_a_number_an_id_and_a_name() {
        let choice = |id: &str, name: &str| AnswerChoice {
            id: id.into(),
            name: name.into(),
            allows: false,
        };
        let question = Question {
            number: 7,
            title: "rm -r build".into(),
            choices: vec![choice("yes", "Allow once"), choice("no", "Refuse")],
        };
        let find = |typed: &str| question.choose(typed).map(|choice| choice.id.as_str());
        assert_eq!(find("1"), Some("yes"));
        assert_eq!(find(" 2 "), Some("no"));
        assert_eq!(find("no"), Some("no"));
        assert_eq!(find("allow ONCE"), Some("yes"));
        for wrong in ["0", "3", "", "y"] {
            assert_eq!(find(wrong), None, "{wrong}");
        }
        let said = question.you_answered(&question.choices[0]);
        assert_eq!(
            said,
            "You answered question 7 (rm -r build) with: Allow once"
        );
    }
}
