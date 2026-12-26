//! Translates GPUI keys into xterm and kitty input.

use alacritty_terminal::term::TermMode;
use gpui_kit::{Keystroke, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Press,
    Repeat,
    Release,
}

impl Kind {
    fn suffix(self, mode: TermMode) -> &'static str {
        match (mode.contains(TermMode::REPORT_EVENT_TYPES), self) {
            (true, Self::Repeat) => ":2",
            (true, Self::Release) => ":3",
            _ => "",
        }
    }
}

enum Key {
    Control(char),
    Cursor(char),
    Function(u8),
    Tilde(u8),
    Text(char),
}

impl Key {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "enter" => Self::Control('\r'),
            "tab" => Self::Control('\t'),
            "escape" => Self::Control('\x1b'),
            "backspace" => Self::Control('\x7f'),
            "up" => Self::Cursor('A'),
            "down" => Self::Cursor('B'),
            "right" => Self::Cursor('C'),
            "left" => Self::Cursor('D'),
            "end" => Self::Cursor('F'),
            "home" => Self::Cursor('H'),
            "insert" => Self::Tilde(2),
            "delete" => Self::Tilde(3),
            "pageup" => Self::Tilde(5),
            "pagedown" => Self::Tilde(6),
            "space" => Self::Text(' '),
            _ => {
                let mut chars = name.chars();
                let first = chars.next()?;
                if chars.next().is_none() {
                    Self::Text(first)
                } else {
                    Self::Function(
                        name.strip_prefix('f')?
                            .parse()
                            .ok()
                            .filter(|n| (1..=35).contains(n))?,
                    )
                }
            }
        })
    }
}

/// Printable keys use the input handler unless a negotiated mode needs key events.
pub(super) fn encode(
    stroke: &Keystroke,
    kind: Kind,
    mode: TermMode,
    option_as_meta: bool,
) -> Option<String> {
    let key = Key::parse(&stroke.key)?;
    let modifiers = stroke.modifiers;
    if modifiers.platform {
        return None;
    }
    let parameter = modifier_parameter(modifiers);
    let all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let disambiguate = all || mode.contains(TermMode::DISAMBIGUATE_ESC_CODES);
    let suffix = kind.suffix(mode);
    if kind == Kind::Release && suffix.is_empty() {
        return None;
    }

    match key {
        Key::Control(c) => {
            if all
                || (disambiguate && (c == '\x1b' || parameter != 1))
                || (c == '\r'
                    && modifiers.shift
                    && mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL))
            {
                if kind == Kind::Release && !all && matches!(c, '\r' | '\t' | '\x7f') {
                    return None;
                }
                return Some(csi_u(c as u32, parameter, suffix));
            }
            if kind == Kind::Release {
                return None;
            }
            if c == '\t' && modifiers.shift {
                return Some(
                    if modifiers.alt {
                        "\x1b\x1b[Z"
                    } else {
                        "\x1b[Z"
                    }
                    .into(),
                );
            }
            let c = if c == '\x7f' && modifiers.control {
                '\x08'
            } else {
                c
            };
            Some(meta(modifiers.alt || (c == '\r' && modifiers.shift), c))
        }
        Key::Cursor(final_byte) => Some(ending(
            1,
            final_byte,
            parameter,
            suffix,
            mode.contains(TermMode::APP_CURSOR),
        )),
        Key::Tilde(number) => Some(ending(number, '~', parameter, suffix, false)),
        Key::Function(n @ 1..=4) => {
            let final_byte = char::from(b'P' + n - 1);
            // CSI R is also a cursor-position reply.
            if n == 3 && mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL) {
                Some(ending(13, '~', parameter, suffix, false))
            } else {
                Some(ending(1, final_byte, parameter, suffix, true))
            }
        }
        Key::Function(n @ 5..=12) => {
            let number = [15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)];
            Some(ending(number, '~', parameter, suffix, false))
        }
        Key::Function(n) => Some(csi_u(57363 + u32::from(n), parameter, suffix)),
        Key::Text(c) => {
            let meta_key = modifiers.alt && (option_as_meta || modifiers.control);
            if all || (disambiguate && (modifiers.control || meta_key)) {
                let base = c.to_lowercase().next().unwrap_or(c);
                let mut code = (base as u32).to_string();
                let printable = stroke
                    .key_char
                    .as_deref()
                    .filter(|text| !text.is_empty() && text.chars().all(|c| !c.is_control()));
                if mode.contains(TermMode::REPORT_ALTERNATE_KEYS) && modifiers.shift {
                    let shifted = printable.and_then(single_char).or_else(|| {
                        let shifted = base.to_uppercase().next()?;
                        (shifted != base).then_some(shifted)
                    });
                    if let Some(shifted) = shifted {
                        code.push_str(&format!(":{}", shifted as u32));
                    }
                }
                let associated = printable.filter(|_| {
                    kind != Kind::Release
                        && all
                        && !modifiers.control
                        && !meta_key
                        && mode.contains(TermMode::REPORT_ASSOCIATED_TEXT)
                });
                let text = associated.map(encoded_text).unwrap_or_default();
                return Some(format!("\x1b[{code};{parameter}{suffix}{text}u"));
            }
            if kind == Kind::Release {
                return None;
            }
            if modifiers.control {
                return Some(control(c).map_or_else(
                    || csi_u(c as u32, parameter, suffix),
                    |c| meta(modifiers.alt, c),
                ));
            }
            if meta_key {
                return Some(meta(
                    true,
                    if modifiers.shift {
                        c.to_ascii_uppercase()
                    } else {
                        c
                    },
                ));
            }
            None
        }
    }
}

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

fn control(c: char) -> Option<char> {
    Some(match c.to_ascii_lowercase() {
        '@' | ' ' | '2' => '\0',
        'a'..='z' => char::from(c.to_ascii_lowercase() as u8 - b'a' + 1),
        '[' | '3' => '\x1b',
        '\\' | '4' => '\x1c',
        ']' | '5' => '\x1d',
        '^' | '6' => '\x1e',
        '_' | '-' | '/' | '7' => '\x1f',
        '?' | '8' => '\x7f',
        _ => return None,
    })
}

fn modifier_parameter(mods: Modifiers) -> u8 {
    1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.control)
}

fn meta(alt: bool, c: char) -> String {
    if alt { format!("\x1b{c}") } else { c.into() }
}

fn csi_u(code: u32, mods: u8, suffix: &str) -> String {
    if mods == 1 && suffix.is_empty() {
        format!("\x1b[{code}u")
    } else {
        format!("\x1b[{code};{mods}{suffix}u")
    }
}

fn ending(number: u8, end: char, mods: u8, suffix: &str, ss3: bool) -> String {
    if mods != 1 || !suffix.is_empty() {
        format!("\x1b[{number};{mods}{suffix}{end}")
    } else if end == '~' {
        format!("\x1b[{number}~")
    } else if ss3 {
        format!("\x1bO{end}")
    } else {
        format!("\x1b[{end}")
    }
}

fn encoded_text(text: &str) -> String {
    format!(
        ";{}",
        text.chars()
            .map(|c| (c as u32).to_string())
            .collect::<Vec<_>>()
            .join(":")
    )
}

pub(super) fn committed(text: &str, mode: TermMode) -> String {
    if mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC)
        && mode.contains(TermMode::REPORT_ASSOCIATED_TEXT)
    {
        format!("\x1b[0;1{}u", encoded_text(text))
    } else {
        text.into()
    }
}

pub(super) fn paste(text: &str, mode: TermMode) -> String {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        let text = text.replace(['\x1b', '\x03'], "");
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(stroke: &'static str, mode: TermMode) -> Option<String> {
        encode(&Keystroke::parse(stroke).unwrap(), Kind::Press, mode, true)
    }

    #[test]
    fn legacy_xterm_keys() {
        for (input, output) in [
            ("enter", "\r"),
            ("shift-enter", "\x1b\r"),
            ("tab", "\t"),
            ("shift-tab", "\x1b[Z"),
            ("escape", "\x1b"),
            ("backspace", "\x7f"),
            ("ctrl-backspace", "\x08"),
            ("delete", "\x1b[3~"),
            ("insert", "\x1b[2~"),
            ("up", "\x1b[A"),
            ("down", "\x1b[B"),
            ("right", "\x1b[C"),
            ("left", "\x1b[D"),
            ("home", "\x1b[H"),
            ("end", "\x1b[F"),
            ("pageup", "\x1b[5~"),
            ("pagedown", "\x1b[6~"),
            ("f1", "\x1bOP"),
            ("f12", "\x1b[24~"),
            ("ctrl-up", "\x1b[1;5A"),
            ("alt-shift-f5", "\x1b[15;4~"),
            ("ctrl-a", "\x01"),
            ("ctrl-c", "\x03"),
            ("ctrl-space", "\0"),
            ("alt-x", "\x1bx"),
            ("alt-ctrl-x", "\x1b\x18"),
        ] {
            assert_eq!(
                key(input, TermMode::NONE).as_deref(),
                Some(output),
                "{input}"
            );
        }
        assert_eq!(key("up", TermMode::APP_CURSOR).as_deref(), Some("\x1bOA"));
        assert_eq!(
            key("ctrl-up", TermMode::APP_CURSOR).as_deref(),
            Some("\x1b[1;5A")
        );
        assert_eq!(key("a", TermMode::NONE), None);
        let option = Keystroke::parse("alt-e").unwrap();
        assert_eq!(encode(&option, Kind::Press, TermMode::NONE, false), None);
    }

    #[test]
    fn kitty_flags_change_what_the_program_receives() {
        let mode = TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES;
        assert_eq!(key("escape", mode).as_deref(), Some("\x1b[27u"));
        assert_eq!(key("ctrl-i", mode).as_deref(), Some("\x1b[105;5u"));
        assert_eq!(key("enter", mode).as_deref(), Some("\r"));
        assert_eq!(key("shift-enter", mode).as_deref(), Some("\x1b[13;2u"));
        let up = Keystroke::parse("up").unwrap();
        assert_eq!(
            encode(&up, Kind::Repeat, mode, false).as_deref(),
            Some("\x1b[1;1:2A")
        );
        assert_eq!(
            encode(&up, Kind::Release, mode, false).as_deref(),
            Some("\x1b[1;1:3A")
        );
        let mut letter = Keystroke::parse("shift-a").unwrap();
        letter.key_char = Some("A".into());
        let all = mode
            | TermMode::REPORT_ALL_KEYS_AS_ESC
            | TermMode::REPORT_ASSOCIATED_TEXT
            | TermMode::REPORT_ALTERNATE_KEYS;
        assert_eq!(
            encode(&letter, Kind::Press, all, false).as_deref(),
            Some("\x1b[97:65;2;65u")
        );
        assert_eq!(committed("你", all), "\x1b[0;1;20320u");
    }

    #[test]
    fn paste_respects_bracketed_mode() {
        let text = "ə\r\nğ\nş";
        assert_eq!(paste(text, TermMode::NONE), "ə\rğ\rş");
        assert_eq!(
            paste(text, TermMode::BRACKETED_PASTE),
            "\x1b[200~ə\r\nğ\nş\x1b[201~"
        );
        assert_eq!(
            paste("\x1b[201~\x03", TermMode::BRACKETED_PASTE),
            "\x1b[200~[201~\x1b[201~"
        );
    }
}
