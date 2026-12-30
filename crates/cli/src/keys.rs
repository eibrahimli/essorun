//! Finds pieces of server keys in a text that is about to be printed.
//!
//! A server line is `address/server key/door key`. Each key is seven groups of
//! four letters, such as `0w3g-e1r7-...`. A user can paste it into a wrong place
//! or lose a part of it, and most errors repeat what was typed.
//!
//! Known shapes: groups with hyphens, spaces or line breaks between them, also
//! with a few faults or an end that is missing; a key without any hyphens; and
//! the first group after `address:port/`. The rest is only a guess, so that names
//! of folders and IDs stay visible: one or two groups on their own, and a short
//! piece without digits, look like any other word.

use std::ops::Range;

use essorun_core::pairing::PairingCode;

/// A run of letters and digits, and the signs between it and the last one.
struct Token<'a> {
    at: Range<usize>,
    text: &'a str,
    before: &'a str,
}

impl Token<'_> {
    fn has_digit(&self) -> bool {
        self.text.bytes().any(|byte| byte.is_ascii_digit())
    }

    /// Keys never have i, l, o and u.
    fn has_key_letters(&self) -> bool {
        self.text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() && !b"ilouILOU".contains(&byte))
    }

    fn is_group(&self) -> bool {
        self.text.len() == 4 && self.has_key_letters()
    }

    /// A key without hyphens. Hashes have only the letters a to f, and an ID has
    /// 16 letters.
    fn is_whole_key(&self) -> bool {
        let digits = self.text.bytes().filter(u8::is_ascii_digit).count();
        (17..=36).contains(&self.text.len())
            && self.has_key_letters()
            && digits >= 2
            && !self.text.bytes().all(|byte| byte.is_ascii_hexdigit())
            && (self.text == self.text.to_ascii_lowercase()
                || self.text == self.text.to_ascii_uppercase())
    }
}

/// The text without the words that hold a piece of a key, or `None` when it
/// holds none.
pub fn hide(text: &str) -> Option<String> {
    let tokens = tokens(text);
    let mut found = Vec::new();
    // Tokens with hyphens between them are one word.
    let words: Vec<_> = tokens.chunk_by(|_, next| next.before == "-").collect();
    for (place, word) in words.iter().enumerate() {
        let after_port = word[0].before.starts_with('/')
            && place > 0
            && words[place - 1].last().is_some_and(|port| {
                port.before == ":" && port.text.bytes().all(|byte| byte.is_ascii_digit())
            });
        let beside_a_key = word[0].before.trim() == "/"
            && place > 0
            && has_key_length(word)
            && has_key_length(words[place - 1]);
        if holds_key(word) || after_port && starts_key(word) || beside_a_key {
            found.push(range(word));
        }
        if beside_a_key {
            found.push(range(words[place - 1]));
        }
    }
    // The hyphens can be lost, for example in a line that was copied from a page.
    let loose = |sign: &str| sign.chars().count() <= 3 && !sign.contains(['/', ':']);
    for run in
        tokens.chunk_by(|last, next| last.is_group() && next.is_group() && loose(next.before))
    {
        // With hyphens only, it is one of the words above.
        let lost_hyphens = run[1..].iter().any(|token| token.before != "-");
        if lost_hyphens
            && run.len() >= 4
            && run.iter().filter(|token| token.has_digit()).count() >= 2
        {
            found.push(range(run));
        }
    }
    if found.is_empty() {
        return None;
    }

    let start = text.as_ptr() as usize;
    let words: Vec<_> = text
        .split_whitespace()
        .map(|word| {
            let at = word.as_ptr() as usize - start;
            at..at + word.len()
        })
        .collect();
    let mut hidden: Vec<_> = words
        .iter()
        .map(|word| {
            found
                .iter()
                .any(|one| one.start < word.end && word.start < one.end)
        })
        .collect();
    // A line can also break inside of a group. Its other half is the next word.
    let is_rest = |word: &Range<usize>| {
        let word = &text[word.clone()];
        word.contains('-') && !word.starts_with("--") && has_group(word)
    };
    for place in 1..words.len() {
        hidden[place] |= hidden[place - 1] && is_rest(&words[place]);
    }
    for place in (1..words.len()).rev() {
        hidden[place - 1] |= hidden[place] && is_rest(&words[place - 1]);
    }
    let mut shown = String::with_capacity(text.len());
    let mut end = 0;
    for (place, word) in words.iter().enumerate().filter(|(place, _)| hidden[*place]) {
        if place == 0 || !hidden[place - 1] {
            shown.push_str(&text[end..word.start]);
            shown.push_str("...");
        }
        end = word.end;
    }
    shown.push_str(&text[end..]);
    Some(shown)
}

/// Could this be one more piece of a key that was found next to it?
pub fn has_group(text: &str) -> bool {
    tokens(text).iter().any(Token::is_group)
}

fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut rest = 0;
    while let Some(start) = text[rest..].find(char::is_alphanumeric) {
        let start = rest + start;
        let end = text[start..]
            .find(|letter: char| !letter.is_alphanumeric())
            .map_or(text.len(), |length| start + length);
        tokens.push(Token {
            at: start..end,
            text: &text[start..end],
            before: &text[rest..start],
        });
        rest = end;
    }
    tokens
}

fn range(tokens: &[Token]) -> Range<usize> {
    tokens[0].at.start..tokens[tokens.len() - 1].at.end
}

fn holds_key(word: &[Token]) -> bool {
    let lengths = || word.iter().map(|token| token.text.len());
    // The code that adds a device looks the same, but its check letters differ.
    // The other one is a UUID, which some programs use for folders.
    let joined = word.iter().map(|token| token.text).collect::<String>();
    if PairingCode::from_text(&joined).is_ok() || lengths().eq([8, 4, 4, 4, 12]) {
        return false;
    }
    let groups = word.iter().filter(|token| token.is_group());
    let with_digits = groups.clone().filter(|token| token.has_digit()).count();
    let groups = groups.count();
    groups >= 5
        || groups >= 4 && with_digits >= 2
        || word.iter().any(Token::is_whole_key)
        || word
            .chunk_by(|last, next| last.is_group() && next.is_group())
            .any(|run| run.len() >= 3 && run.iter().any(Token::has_digit))
}

/// After the port of an address one group is enough.
fn starts_key(word: &[Token]) -> bool {
    word.iter().any(Token::is_group)
        || word[0].text.len() > 4 && word[0].has_key_letters() && word[0].has_digit()
}

/// Whatever the letters are, two of them in a row are the keys of a line.
fn has_key_length(word: &[Token]) -> bool {
    let length: usize = word.iter().map(|token| token.text.chars().count()).sum();
    (27..=29).contains(&length) && word.iter().any(Token::has_digit)
}

#[cfg(test)]
mod tests {
    use essorun_core::address::{DoorKey, ServerAddress, ServerKey};

    use super::*;

    /// Different keys, but the same ones in each run.
    fn lines() -> impl Iterator<Item = (String, String)> {
        (1..100_u128).map(|number| {
            let bytes = |factor: u128| number.wrapping_mul(factor).to_be_bytes();
            let line = "relay.example:443"
                .parse::<ServerAddress>()
                .unwrap()
                .with_keys(
                    ServerKey::from_bytes(bytes(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c835)),
                    DoorKey::from_bytes(bytes(0xd1b5_4a32_d192_ed03_a2f9_836e_4e44_1529)),
                )
                .to_secret_text();
            let (address, door) = line.rsplit_once('/').unwrap();
            (address.to_owned(), door.to_owned())
        })
    }

    #[track_caller]
    fn check(typed: &str, server: &str, door: &str) {
        let text = format!("error: unexpected argument '{typed}' found\n\nUsage: essorun setup");
        let shown = hide(&text).unwrap_or(text);
        let server = server.split_once('/').unwrap().1;
        for group in server.split('-').chain(door.split('-')) {
            assert!(!shown.contains(group), "{group} of {typed} in {shown}");
        }
        assert!(shown.starts_with("error: unexpected argument ... found\n\nUsage: essorun"));
    }

    #[test]
    fn no_group_of_a_line_with_faults_is_left() {
        for (server, door) in lines() {
            let without = |sign: &str| door.replace('-', sign);
            for typed in [
                format!("{server}/{door}"),
                format!("https://{server}/{door}:"),
                format!("{server} /{door}"),
                format!("{server}/\n{door}"),
                format!("{server}%2F{door}"),
                format!("{server}/{}", without(" ")),
                format!("{server}/{}", without("\n")),
                format!("{server}/{}", without("")),
                format!("{}/{door}", server.replace('-', " ")),
                server.clone(),
                door.clone(),
                format!("/{door}"),
                without(" "),
                without(""),
                door.to_uppercase(),
                format!("{door}ab"),
                door[..door.len() - 3].to_owned(),
                format!("{server}/{}", &door[..9]),
                format!("{server}/{} {}", &door[..17], &door[17..]),
                format!("{server}/{}\n{}", &door[..16], &door[16..]),
                format!("relay.example:443/{}", &door[..9]),
                format!("relay.example:443/{}", &door[..4]),
                format!("{server}/{}u{}", &door[..11], &door[12..]),
                format!("{}{}", &door[..11], &door[12..]),
                format!("--{server}/{door}"),
            ] {
                check(&typed, &server, &door);
            }
        }
    }

    #[test]
    fn ids_folders_and_other_codes_stay() {
        for text in [
            "The saved ID is 0123456789abcdef. Use essorun --machine fedcba9876543210 retry-saved 0123456789abcdef",
            "0123456789abcdef 0123456789abcdef 0123456789abcdef",
            "/tmp/this-is-a-very-long-file-name-ok-abc/this-is-a-very-long-file-name-ok-abc",
            "/tmp/550e8400-e29b-41d4-a716-446655440000/2026-12-30",
            "commit da39a3ee5e6b4b0d3255bfef95601890afd80709",
            "test-base-deep-path and http://localhost:3000/docs/v1",
            "on 2026-12-30 at 07:15, then 1000 more",
            &format!(
                "unrecognized subcommand '{}'",
                *PairingCode::random().to_secret_text()
            ),
        ] {
            assert_eq!(hide(text), None, "{text}");
        }
    }

    #[test]
    fn everything_around_a_key_stays() {
        let (server, door) = lines().next().unwrap();
        assert_eq!(
            hide(&format!(
                "It may have arrived: essorun start --project {server}/{door} --repeat 0123456789abcdef"
            ))
            .unwrap(),
            "It may have arrived: essorun start --project ... --repeat 0123456789abcdef"
        );
    }
}
