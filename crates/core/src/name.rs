//! The name of a device or a machine, as people see it.

use std::fmt;

use serde::{Deserialize, Serialize};

/// 1 to 100 letters, digits, spaces and simple signs, such as `Anna's phone`.
///
/// A name is shown next to the question "remove this device?". So only what can
/// be seen is allowed: letters and digits of all languages, the signs in
/// [`Name::SIGNS`], and single spaces inside. It begins with a letter or digit.
///
/// What this does not do: two different letters can look the same, such as the
/// Latin and the Cyrillic "a". So a name never proves who somebody is.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Name(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "a name has 1 to 100 letters, digits, spaces and simple signs such as - or ', and begins with \
     a letter or a digit"
)]
pub struct BadName;

/// Letters for the standard library, but nothing is shown for them: fillers of
/// Hangul, Khmer and Khitan, and Egyptian blanks.
const EMPTY: [char; 9] = [
    '\u{115f}',
    '\u{1160}',
    '\u{17b4}',
    '\u{17b5}',
    '\u{3164}',
    '\u{ffa0}',
    '\u{13441}',
    '\u{13442}',
    '\u{16fe4}',
];

impl Name {
    /// Letters and not bytes, because some languages need more bytes for one.
    pub const MOST_LETTERS: usize = 100;
    pub const SIGNS: &str = "-_.,'’()+#&!";

    /// Leaves out spaces at both ends and double ones.
    pub fn new(text: &str) -> Result<Self, BadName> {
        // More than enough for a name with many spaces in it.
        if text.len() > 1000 {
            return Err(BadName);
        }
        let text = text.split(' ').filter(|part| !part.is_empty());
        let text = text.collect::<Vec<_>>().join(" ");
        let good = text.chars().count() <= Self::MOST_LETTERS
            && text.chars().all(is_allowed)
            && text.chars().next().is_some_and(stands_alone);
        good.then_some(Self(text)).ok_or(BadName)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Leaves out the name, because `Debug` often ends up in a log.
impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Name(private)")
    }
}

fn is_allowed(letter: char) -> bool {
    letter == ' '
        || Name::SIGNS.contains(letter)
        || (letter.is_alphanumeric() && !EMPTY.contains(&letter))
}

/// Not a sign, and not a part of a letter such as an accent, which the standard
/// library would write as a number.
fn stands_alone(letter: char) -> bool {
    letter.is_alphanumeric() && letter.escape_debug().count() == 1
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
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
    fn good_names_of_many_languages_count() {
        let long = "Рабочий ноутбук Александры Константиновны Преображенской";
        for name in [
            "a",
            "Büro VPS",
            long,
            "我的手机",
            "Anna's phone (2)",
            "7",
            "هاتف",
        ] {
            assert_eq!(Name::new(name).unwrap().as_str(), name);
        }
        assert!(Name::new(&"я".repeat(100)).is_ok());
        assert_eq!(Name::new("  my  phone ").unwrap().as_str(), "my phone");
    }

    #[test]
    fn everything_else_is_refused() {
        for name in [
            "",
            "   ",
            "-",
            "'phone",
            "a\nb",
            "a\tb",
            "\u{1b}[2J",
            "a\u{a0}b",
            "a\u{202e}b",
            "phone\u{200d}",
            "\u{1bca0}",
            "a\u{1bca3}",
            "a\u{3164}",
            "\u{301}a",
            "📱",
            "a/b",
            &"a".repeat(101),
            &" ".repeat(5000),
        ] {
            assert_eq!(Name::new(name), Err(BadName), "{name:?}");
        }
    }

    /// Goes through all of Unicode. The ranges are those that the standard
    /// "Default_Ignorable_Code_Point" names: nothing is shown for them.
    #[test]
    fn no_allowed_letter_is_invisible() {
        let ignorable = [
            0xad..=0xad,
            0x34f..=0x34f,
            0x61c..=0x61c,
            0x115f..=0x1160,
            0x17b4..=0x17b5,
            0x180b..=0x180f,
            0x200b..=0x200f,
            0x202a..=0x202e,
            0x2060..=0x206f,
            0x3164..=0x3164,
            0xfe00..=0xfe0f,
            0xfeff..=0xfeff,
            0xffa0..=0xffa0,
            0xfff0..=0xfff8,
            0x1bca0..=0x1bca3,
            0x1d173..=0x1d17a,
            0xe0000..=0xe0fff,
        ];
        for letter in ignorable.into_iter().flatten().filter_map(char::from_u32) {
            assert!(!is_allowed(letter), "{letter:?}");
        }
        for letter in ('\0'..=char::MAX).filter(|letter| is_allowed(*letter)) {
            assert!(!letter.is_control(), "{letter:?}");
            assert!(letter == ' ' || !letter.is_whitespace(), "{letter:?}");
        }
        for letter in EMPTY {
            assert!(!is_allowed(letter) && Name::new(&format!("a{letter}")).is_err());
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
