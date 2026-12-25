//! The name of a device or a machine, as people see it.

use std::fmt;

use serde::{Deserialize, Serialize};

/// 1 to 100 letters of any language, and at least one of them can be seen.
///
/// A name is shown in a terminal and next to the question "remove this
/// device?". So it has nothing that clears a screen, turns the direction of the
/// text around, or cannot be seen. Spaces at both ends are left out.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Name(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a name needs 1 to 100 letters that can be seen")]
pub struct BadName;

impl Name {
    /// Letters and not bytes, because some languages need more bytes for one.
    pub const MOST_LETTERS: usize = 100;

    pub fn new(text: &str) -> Result<Self, BadName> {
        let text = text
            .chars()
            .map(|letter| if is_space(letter) { ' ' } else { letter })
            .collect::<String>();
        let text = text.trim_matches(' ');
        let good = text.chars().count() <= Self::MOST_LETTERS
            && !text.chars().any(is_hidden)
            && text.chars().any(|letter| letter != ' ' && !joins(letter));
        good.then(|| Self(text.to_owned())).ok_or(BadName)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The spaces of all languages, but no line breaks.
fn is_space(letter: char) -> bool {
    matches!(
        letter,
        '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// These cannot be seen alone, but some languages and emojis need them inside.
fn joins(letter: char) -> bool {
    matches!(letter, '\u{200c}' | '\u{200d}' | '\u{fe0f}')
}

/// Control characters, line breaks, letters without a picture, and signs that
/// change the direction of the text.
fn is_hidden(letter: char) -> bool {
    letter.is_control()
        || matches!(
            letter,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'
                | '\u{200e}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0e}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl TryFrom<String> for Name {
    type Error = BadName;

    fn try_from(text: String) -> Result<Self, BadName> {
        Self::new(&text)
    }
}

impl From<Name> for String {
    fn from(name: Name) -> Self {
        name.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_names_of_all_languages_count() {
        let long = "Рабочий ноутбук Александры Константиновны Преображенской";
        for name in [
            "a",
            "Büro VPS",
            long,
            "我的手机",
            "Mein ❤️ Handy",
            "👨‍👩‍👧",
            "می‌خواهم",
        ] {
            assert_eq!(Name::new(name).unwrap().as_str(), name);
        }
        assert!(Name::new(&"я".repeat(100)).is_ok());
        assert!(Name::new(&"😀".repeat(100)).is_ok());
        assert_eq!(Name::new("  my\u{a0}phone ").unwrap().as_str(), "my phone");
    }

    #[test]
    fn a_name_that_cannot_be_seen_or_plays_tricks_is_refused() {
        for name in [
            "",
            "   ",
            "\u{200b}",
            "\u{200d}\u{fe0f}",
            "\u{3164}",
            "a\u{2028}b",
            "phone\u{200f}",
            "\u{e0041}",
            "a\nb",
            "a\tb",
            "a\0",
            "\u{1b}[2J",
            "a\u{202e}b",
            &"a".repeat(101),
            &"я".repeat(101),
        ] {
            assert_eq!(Name::new(name), Err(BadName), "{name:?}");
        }
    }

    #[test]
    fn a_name_in_json_is_checked_too() {
        let name = Name::new("phone").unwrap();
        let json = serde_json::to_string(&name).unwrap();
        assert_eq!(json, "\"phone\"");
        assert_eq!(serde_json::from_str::<Name>(&json).unwrap(), name);
        assert!(serde_json::from_str::<Name>("\"\"").is_err());
    }
}
