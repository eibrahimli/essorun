//! Makes hidden characters visible when showing commands and names.

use super::{Colours, TextStyle, text::Spacing};
use gpui::{
    Div, ElementId, HighlightStyle, InteractiveElement, ParentElement, Rgba, Role, SharedString,
    StatefulInteractiveElement as _, Styled, StyledText, div, px,
};
use std::{fmt::Write as _, ops::Range, sync::Arc};

/// Text to review, with visible codes for hidden characters. Keep the original for copying.
#[derive(Clone)]
pub struct VisibleText {
    value: SharedString,
    display: SharedString,
    marks: Arc<[Range<usize>]>,
}

impl VisibleText {
    pub fn new(text: &str) -> Self {
        Self::build(text, true)
    }

    /// For text with several lines, where the end of a line needs no code.
    pub fn lines(text: &str) -> Self {
        Self::build(text, false)
    }

    fn build(text: &str, mark_ends: bool) -> Self {
        let mut value = String::with_capacity(text.len());
        let mut marks = Vec::new();
        let mark = |value: &mut String, marks: &mut Vec<_>, ch: char| {
            let start = value.len();
            write!(value, "⟨U+{:04X}⟩", u32::from(ch)).expect("write to a string");
            marks.push(start..value.len());
        };
        let emoji_base = |ch| {
            matches!(ch,
                '©' | '®' | '\u{203C}' | '\u{2049}' | '\u{2122}' | '\u{2139}' |
                '\u{2194}'..='\u{21FF}' | '\u{2300}'..='\u{23FF}' | '\u{24C2}' |
                '\u{25AA}'..='\u{27BF}' | '\u{2934}'..='\u{2935}' | '\u{2B00}'..='\u{2BFF}' |
                '\u{3030}' | '\u{303D}' | '\u{3297}' | '\u{3299}' | '\u{1F000}'..='\u{1FAFF}'
            )
        };
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if matches!(ch, '0'..='9' | '#' | '*')
                && (chars.peek() == Some(&'\u{20E3}')
                    || (chars.peek() == Some(&'\u{FE0F}')
                        && chars.clone().nth(1) == Some('\u{20E3}')))
            {
                value.push(ch);
                let suffix = if chars.peek() == Some(&'\u{FE0F}') {
                    2
                } else {
                    1
                };
                value.extend(chars.by_ref().take(suffix));
                continue;
            }

            if emoji_base(ch) {
                value.push(ch);
                if ch == '🏴' {
                    for tag in ["gbeng", "gbsct", "gbwls"] {
                        let suffix = tag
                            .chars()
                            .map(|ch| char::from_u32(u32::from(ch) + 0xE0000).unwrap())
                            .chain(['\u{E007F}']);
                        if chars.clone().take(6).eq(suffix) {
                            value.extend(chars.by_ref().take(6));
                            break;
                        }
                    }
                }
                loop {
                    if chars.peek() == Some(&'\u{FE0F}') {
                        value.extend(chars.next());
                    }
                    if matches!(chars.peek(), Some('\u{1F3FB}'..='\u{1F3FF}')) {
                        value.extend(chars.next());
                    }
                    if chars.peek() != Some(&'\u{200D}')
                        || !chars.clone().nth(1).is_some_and(emoji_base)
                    {
                        break;
                    }
                    value.extend(chars.by_ref().take(2));
                }
                continue;
            }

            if ch == '\n' && !mark_ends {
                value.push(ch);
            } else if ch.is_control()
                || (ch.is_whitespace() && ch != ' ')
                || matches!(ch,
                    '⟨' | '⟩' | '\u{AD}' | '\u{34F}' | '\u{600}'..='\u{605}' |
                    '\u{61C}' | '\u{6DD}' | '\u{70F}' | '\u{890}'..='\u{891}' | '\u{8E2}' |
                    '\u{115F}'..='\u{1160}' | '\u{17B4}'..='\u{17B5}' |
                    '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' |
                    '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' |
                    '\u{2800}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' |
                    '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}' | '\u{110BD}' | '\u{110CD}' |
                    '\u{13430}'..='\u{13455}' | '\u{1BCA0}'..='\u{1BCA3}' |
                    '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
            {
                mark(&mut value, &mut marks, ch);
                if matches!(
                    ch,
                    '\n' | '\u{B}' | '\u{C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
                ) || (ch == '\r' && chars.peek() != Some(&'\n'))
                {
                    value.push('\n');
                }
            } else {
                value.push(ch);
            }
        }
        let value = SharedString::from(value);
        let (display, marks) = directed(&value, marks);
        Self {
            value,
            display,
            marks,
        }
    }

    /// The words and visible codes, without display-only direction marks.
    pub fn accessible(&self) -> &SharedString {
        &self.value
    }

    /// The display text, in source order. Use this only for drawing.
    pub fn display(&self) -> SharedString {
        self.display.clone()
    }

    /// Draws the text with a screen-reader value and highlighted codes.
    pub fn labelled(
        self,
        id: impl Into<ElementId>,
        style: TextStyle,
        colour: Rgba,
        c: Colours,
    ) -> gpui::Stateful<Div> {
        let value = self.value.clone();
        self.element(style, colour, c)
            .id(id)
            .role(Role::Label)
            .aria_value(value)
    }

    /// Draws the text and highlights the codes for hidden characters.
    pub fn element(self, style: TextStyle, colour: Rgba, c: Colours) -> Div {
        styled_text(style, colour).child(StyledText::new(self.display).with_highlights(
            self.marks.iter().cloned().map(|range| {
                (
                    range,
                    HighlightStyle {
                        color: Some(c.needs_you_text.into()),
                        ..Default::default()
                    },
                )
            }),
        ))
    }
}

fn directed(value: &SharedString, marks: Vec<Range<usize>>) -> (SharedString, Arc<[Range<usize>]>) {
    if value.is_ascii() {
        return (value.clone(), marks.into());
    }
    let mut text = String::with_capacity(value.len());
    let mut highlights = Vec::with_capacity(marks.len());
    let mut marks = marks.into_iter().peekable();
    let mut start = 0;
    for line in value.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let override_direction = !body.is_ascii();
        if override_direction {
            text.push('\u{202D}');
        }
        let extra = text.len() - start;
        while let Some(mark) = marks.next_if(|mark| mark.start < start + body.len()) {
            highlights.push(mark.start + extra..mark.end + extra);
        }
        text.push_str(body);
        if override_direction {
            text.push('\u{202C}');
        }
        if body.len() < line.len() {
            text.push('\n');
        }
        start += line.len();
    }
    (text.into(), highlights.into())
}

fn styled_text(style: TextStyle, colour: Rgba) -> Div {
    // Match the first baseline used by the shared text styles.
    let baseline = if style == TextStyle::Code11 { 11. } else { 13. };
    let centred = (style.line_height(Spacing::Normal) + style.size() * 0.75) / 2.;
    style
        .apply(div())
        .min_w_0()
        .relative()
        .top(px(baseline) - centred)
        .text_color(colour)
        .whitespace_normal()
}

#[cfg(test)]
mod text_tests {
    use super::*;

    #[test]
    fn lines_end_without_a_code_and_keep_their_other_codes() {
        let text = VisibleText::lines("a\r\nb\u{200b}\n");
        assert_eq!(text.value.as_ref(), "a⟨U+000D⟩\nb⟨U+200B⟩\n");
    }

    #[test]
    fn hidden_characters_are_named_and_literal_markers_are_distinguishable() {
        let text = VisibleText::new("a\t\x1b\u{202e}\u{200b}\u{a0}⟨U+200B⟩");
        assert_eq!(
            text.value.as_ref(),
            "a⟨U+0009⟩⟨U+001B⟩⟨U+202E⟩⟨U+200B⟩⟨U+00A0⟩⟨U+27E8⟩U+200B⟨U+27E9⟩"
        );
        let marks: Vec<_> = text
            .marks
            .iter()
            .map(|range| &text.display[range.clone()])
            .collect();
        assert_eq!(
            marks,
            [
                "⟨U+0009⟩",
                "⟨U+001B⟩",
                "⟨U+202E⟩",
                "⟨U+200B⟩",
                "⟨U+00A0⟩",
                "⟨U+27E8⟩",
                "⟨U+27E9⟩"
            ]
        );
    }

    #[test]
    fn emoji_keeps_its_shape_and_stray_joiners_and_selectors_are_named() {
        let text = VisibleText::new("👩🏽‍💻 ⚙️ 1️⃣ a\u{200D}b \u{FE0F} ⚙️\u{FE0F}");
        assert_eq!(
            text.accessible().as_ref(),
            "👩🏽‍💻 ⚙️ 1️⃣ a⟨U+200D⟩b ⟨U+FE0F⟩ ⚙️⟨U+FE0F⟩"
        );
        let flag = "🏴\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}";
        assert_eq!(VisibleText::new(flag).accessible().as_ref(), flag);
    }

    #[test]
    fn line_breaks_stay_and_regular_unicode_is_kept() {
        let text = VisibleText::new("Łódź  العربية 日本語 café 👍🏽\r\nα\nβ\u{2028}γ\rδ");
        assert_eq!(
            text.value.as_ref(),
            "Łódź  العربية 日本語 café 👍🏽⟨U+000D⟩⟨U+000A⟩\nα⟨U+000A⟩\nβ⟨U+2028⟩\nγ⟨U+000D⟩\nδ"
        );
    }

    #[test]
    fn a_cloned_display_keeps_marks_in_place_across_lines() {
        let text = VisibleText::new("ascii\nأ\u{200b}\nUnicode ⟩").clone();
        assert_eq!(
            text.display().as_ref(),
            "\u{202D}ascii⟨U+000A⟩\u{202C}\n\u{202D}أ⟨U+200B⟩⟨U+000A⟩\u{202C}\n\u{202D}Unicode ⟨U+27E9⟩\u{202C}"
        );
        let marked: Vec<_> = text
            .marks
            .iter()
            .map(|range| &text.display[range.clone()])
            .collect();
        assert_eq!(marked, ["⟨U+000A⟩", "⟨U+200B⟩", "⟨U+000A⟩", "⟨U+27E9⟩"]);
    }

    #[cfg(feature = "testing")]
    #[test]
    fn the_mac_shapes_shell_words_in_source_order() {
        use crate::{look::Theme, testing::Hidden};
        use gpui::{AppContext as _, Context, Render, TextRun};

        struct Page;
        impl Render for Page {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut Context<Self>,
            ) -> impl gpui::IntoElement {
                div()
            }
        }

        let mut hidden = Hidden::layout(Theme::Dark, 120., 60., |_, cx| cx.new(|_| Page).into());
        hidden.update(|window, cx| {
            let style = TextStyle::Code13;
            for line in ["cp א ב", "א=1 rm b", "cp أ ب"] {
                let text = VisibleText::new(line);
                assert_eq!(text.accessible().as_ref(), line);
                let display = text.display();
                let run = TextRun {
                    len: display.len(),
                    font: style.font(),
                    color: super::super::colours(cx).text.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let layout =
                    window
                        .text_system()
                        .shape_line(display.clone(), style.size(), &[run], None);
                let indexes = line
                    .char_indices()
                    .filter(|(_, ch)| *ch != ' ')
                    .map(|(index, _)| layout.x_for_index(index + '\u{202D}'.len_utf8()));
                assert!(indexes.is_sorted(), "{display:?}");
            }
        });
    }
}
