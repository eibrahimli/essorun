//! Makes text safe for a terminal.
//!
//! A terminal obeys special signs in the text that it shows: they can delete
//! lines, change the title, write into the clipboard or make a dangerous
//! command look harmless. Text from an agent, a project or an error must never
//! be able to do that, so everything that this program prints goes through
//! here. See `screen`.
//!
//! Colour codes are removed as a whole. From other special sequences only the
//! signs themselves are removed, so that nothing is hidden from the user.

/// Keeps line breaks and tabs.
pub fn text(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    while let Some(letter) = rest.next() {
        match letter {
            '\u{1b}' if rest.peek() == Some(&'[') => {
                rest.next();
                skip_colour(&mut rest);
            }
            '\u{9b}' => skip_colour(&mut rest),
            // Windows ends a line with both signs. Alone, this one would go back
            // to the beginning of the line and write over it.
            '\r' => {
                if rest.peek() != Some(&'\n') {
                    clean.push('\n');
                }
            }
            letter if is_bad(letter) => {}
            letter => clean.push(letter),
        }
    }
    clean
}

/// The same, on one line.
pub fn line(one: &str) -> String {
    text(one).replace(['\n', '\t'], " ")
}

/// JSON has its own way to write such signs, so nothing is lost. They can only
/// be inside of texts there, never between them.
pub fn json(json: &str) -> String {
    let mut clean = String::with_capacity(json.len());
    for letter in json.chars() {
        if is_bad(letter) {
            clean.push_str(&format!("\\u{:04x}", u32::from(letter)));
        } else {
            clean.push(letter);
        }
    }
    clean
}

fn is_bad(letter: char) -> bool {
    match letter {
        '\n' | '\t' => false,
        // These change the direction of the text, or end a line in a hidden way.
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
            true
        }
        letter => letter.is_control(),
    }
}

/// Skips the numbers and the last letter, such as `31m`. A broken sequence ends
/// where it breaks.
fn skip_colour(rest: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while rest.next_if(|letter| matches!(letter, ' '..='?')).is_some() {}
    rest.next_if(|letter| matches!(letter, '@'..='~'));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_text_stays_as_it_is() {
        let normal = "Grüße 👩‍👩‍👧 こんにちは\n\tlet a = [1; 3];\n";
        assert_eq!(text(normal), normal);
        assert_eq!(json(normal), normal);
    }

    #[test]
    fn colours_are_removed_completely() {
        assert_eq!(text("\u{1b}[1;31mred\u{1b}[0m \u{9b}2Kline"), "red line");
        assert_eq!(text("\u{1b}[3"), "");
        assert_eq!(text("\u{1b}[\u{1b}[31mx"), "x");
    }

    #[test]
    fn other_sequences_lose_their_power_but_hide_nothing() {
        assert_eq!(text("\u{1b}]0;title\u{7}after"), "]0;titleafter");
        assert_eq!(text("\u{1b}]52;c;endless"), "]52;c;endless");
        assert_eq!(text("a\u{8}\u{7f}\u{0}\u{85}b"), "ab");
        assert_eq!(text("\u{1b}\u{1b}c"), "c");
        assert_eq!(text("safe\u{202e}evil\u{2066}"), "safeevil");
    }

    #[test]
    fn nothing_can_write_over_a_line() {
        assert_eq!(text("rm -rf /\rls\r\nend"), "rm -rf /\nls\nend");
        assert_eq!(line("a\nb\tc\rd"), "a b c d");
    }

    #[test]
    fn json_keeps_everything_in_another_way() {
        let value = serde_json::json!({ "text": "\u{1b}\u{9b}\u{7f}\u{202e}" });
        let safe = json(&value.to_string());
        assert!(safe.is_ascii());
        let back: serde_json::Value = serde_json::from_str(&safe).unwrap();
        assert_eq!(back, value);
    }
}
