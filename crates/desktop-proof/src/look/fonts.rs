//! IBM Plex, which is part of the program, so nobody has to install it.

use gpui_kit::App;
use std::borrow::Cow;

pub const TEXT_FONT: &str = "IBM Plex Sans";
pub const CODE_FONT: &str = "IBM Plex Mono";

const FILES: [&[u8]; 6] = [
    include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexMono-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexMono-Italic.ttf"),
];

pub fn init(cx: &mut App) {
    cx.text_system()
        .add_fonts(FILES.map(Cow::Borrowed).to_vec())
        .expect("the fonts are part of the program");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::Options, testing::Hidden};
    use gpui_kit::{Font, FontWeight, Pixels, TextRun, black, font, px};

    /// The widths that the drawings give for these texts.
    #[test]
    fn every_font_and_weight_is_the_one_of_the_drawings() {
        let mut hidden = Hidden::page(Options::default());
        let mut width = |text: &'static str, family: &'static str, weight, size| -> Pixels {
            hidden.update(|window, _| {
                let run = TextRun {
                    len: text.len(),
                    font: Font {
                        weight,
                        ..font(family)
                    },
                    color: black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window
                    .text_system()
                    .shape_line(text.into(), px(size), &[run], None)
                    .width()
            })
        };
        let texts = [
            (
                "How does the login work in this project?",
                TEXT_FONT,
                FontWeight::NORMAL,
                13.,
                232.,
            ),
            ("Codex", TEXT_FONT, FontWeight::MEDIUM, 12., 35.),
            ("shop", TEXT_FONT, FontWeight::SEMIBOLD, 12., 27.),
            ("fix-login-clock", CODE_FONT, FontWeight::NORMAL, 11., 99.),
        ];
        for (text, family, weight, size, drawn) in texts {
            let width = f32::from(width(text, family, weight, size));
            assert!(
                (width - drawn).abs() <= 1.,
                "{text}: {width}, drawn {drawn}"
            );
        }
        // A missing weight would silently use another one.
        let normal = width("Codex", TEXT_FONT, FontWeight::NORMAL, 100.);
        let medium = width("Codex", TEXT_FONT, FontWeight::MEDIUM, 100.);
        let strong = width("Codex", TEXT_FONT, FontWeight::SEMIBOLD, 100.);
        assert!(normal < medium && medium < strong);
    }
}
