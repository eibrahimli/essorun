//! The Mac text styles and their line spacing.

use super::{CODE_FONT, TEXT_FONT};
use gpui::{
    Div, Font, FontWeight, Hsla, ParentElement, Pixels, SharedString, Styled, TextRun, Window, div,
    font, px,
};

fn single_line(text: SharedString) -> SharedString {
    if text.contains(['\n', '\r']) {
        text.replace("\r\n", " ").replace(['\n', '\r'], " ").into()
    } else {
        text
    }
}

/// The text styles used in the drawings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextStyle {
    Text11,
    Text12,
    Text12Medium,
    Text12Strong,
    Text13,
    Text13Medium,
    Text13Strong,
    Heading16,
    Title20,
    Code11,
    Code12,
    Code13,
}

/// Line spacing for a paragraph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Spacing {
    /// The usual line height of the text style.
    #[default]
    Normal,
    /// Two extra points for description text and three for conversation text.
    Loose,
}

impl TextStyle {
    pub const ALL: [Self; 12] = [
        Self::Text11,
        Self::Text12,
        Self::Text12Medium,
        Self::Text12Strong,
        Self::Text13,
        Self::Text13Medium,
        Self::Text13Strong,
        Self::Heading16,
        Self::Title20,
        Self::Code11,
        Self::Code12,
        Self::Code13,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Text11 => "Text 11",
            Self::Text12 => "Text 12",
            Self::Text12Medium => "Text 12 medium",
            Self::Text12Strong => "Text 12 strong",
            Self::Text13 => "Text 13",
            Self::Text13Medium => "Text 13 medium",
            Self::Text13Strong => "Text 13 strong",
            Self::Heading16 => "Heading 16",
            Self::Title20 => "Title 20",
            Self::Code11 => "Code 11",
            Self::Code12 => "Code 12",
            Self::Code13 => "Code 13",
        }
    }

    fn points(self) -> f32 {
        match self {
            Self::Text11 | Self::Code11 => 11.,
            Self::Text12 | Self::Text12Medium | Self::Text12Strong | Self::Code12 => 12.,
            Self::Text13 | Self::Text13Medium | Self::Text13Strong | Self::Code13 => 13.,
            Self::Heading16 => 16.,
            Self::Title20 => 20.,
        }
    }

    pub fn size(self) -> Pixels {
        px(self.points())
    }

    pub fn font(self) -> Font {
        let family = match self {
            Self::Code11 | Self::Code12 | Self::Code13 => CODE_FONT,
            _ => TEXT_FONT,
        };
        let weight = match self {
            Self::Text12Medium | Self::Text13Medium => FontWeight::MEDIUM,
            Self::Text12Strong | Self::Text13Strong | Self::Heading16 | Self::Title20 => {
                FontWeight::SEMIBOLD
            }
            _ => FontWeight::NORMAL,
        };
        Font {
            weight,
            ..font(family)
        }
    }

    /// The line box height, rounded to the point grid used in the drawings.
    pub fn line_height(self, spacing: Spacing) -> Pixels {
        let height = (self.points() * 1.3).round();
        let extra = match spacing {
            Spacing::Normal => 0.,
            Spacing::Loose if self.points() >= 13. => 3.,
            Spacing::Loose => 2.,
        };
        px(height + extra)
    }

    /// Applies inherited typography to a control such as a text field.
    pub fn apply<E: Styled>(self, element: E) -> E {
        element
            .font(self.font())
            .text_size(self.size())
            .line_height(self.line_height(Spacing::Normal))
    }

    /// A single line. Given a limited width, long text ends in an ellipsis.
    pub fn line(self, text: impl Into<SharedString>, colour: impl Into<Hsla>) -> Div {
        self.text_box(single_line(text.into()), colour.into(), Spacing::Normal)
            .truncate()
    }

    /// The space a single line needs before it is shortened.
    pub fn line_width(self, text: impl Into<SharedString>, window: &Window) -> Pixels {
        let text = single_line(text.into());
        if text.is_empty() {
            return px(0.);
        }
        let run = TextRun {
            len: text.len(),
            font: self.font(),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(text, self.size(), &[run], None)
            .width()
            .ceil()
    }

    /// Text that wraps at the available width.
    pub fn paragraph(
        self,
        text: impl Into<SharedString>,
        colour: impl Into<Hsla>,
        spacing: Spacing,
    ) -> Div {
        self.text_box(text.into(), colour.into(), spacing)
            .whitespace_normal()
    }

    fn text_box(self, text: SharedString, colour: Hsla, spacing: Spacing) -> Div {
        let line_height = self.line_height(spacing);
        // Figma aligns the first baseline to a whole point. GPUI centres the
        // Plex ascent (1.025 em) and descent (0.275 em) inside the line box.
        let baseline = match self.points() as u8 {
            11 => 11.,
            12 | 13 => 13.,
            16 => 17.,
            _ => 21.,
        };
        let centred = (line_height + self.size() * 0.75) / 2.;
        self.apply(div())
            .min_w_0()
            .relative()
            .top(px(baseline) - centred)
            .line_height(line_height)
            .text_color(colour)
            .child(text)
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{
        look::{Theme, colours},
        testing::Hidden,
    };
    use gpui::{
        App, AppContext as _, Context, InteractiveElement as _, IntoElement, Render,
        TestSupportExt as _, TextRun, Window,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct TypeSample;

    impl Render for TypeSample {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let colour = colours(cx).text;
            let text = "The first line.\nThe second line.";
            div()
                .flex()
                .flex_col()
                .items_start()
                .child(
                    TextStyle::Text13
                        .line(text, colour)
                        .id("line")
                        .test_support()
                        .w(px(100.)),
                )
                .child(
                    TextStyle::Text13
                        .paragraph(text, colour, Spacing::Loose)
                        .id("conversation")
                        .test_support()
                        .w(px(100.)),
                )
                .child(
                    TextStyle::Text12
                        .paragraph(text, colour, Spacing::Loose)
                        .id("dialog")
                        .test_support()
                        .w(px(100.)),
                )
        }
    }

    fn width(window: &Window, cx: &App, style: TextStyle, text: &'static str) -> Pixels {
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color: colours(cx).text.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(text.into(), style.size(), &[run], None)
            .width()
    }

    #[test]
    fn plex_shapes_like_the_drawings_and_paragraphs_keep_their_spacing() {
        let mut hidden = Hidden::layout(Theme::Dark, 140., 130., |_, cx| {
            cx.new(|_| TypeSample).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            for (style, text, drawn) in [
                (
                    TextStyle::Text13,
                    "How does the login work in this project?",
                    232.,
                ),
                (TextStyle::Text12Medium, "Codex", 35.),
                (TextStyle::Text12Strong, "shop", 27.),
                (TextStyle::Code11, "fix-login-clock", 99.),
            ] {
                assert!(
                    (width(window, cx, style, text) - px(drawn)).abs() <= px(1.),
                    "{text}"
                );
            }
            let elements = window.elements();
            for (id, height) in [("line", 17.), ("conversation", 40.), ("dialog", 36.)] {
                let element = elements
                    .iter()
                    .find(|element| element.path().last() == Some(&id.into()))
                    .unwrap();
                assert_eq!(element.bounds().size.height, px(height));
                assert_eq!(element.bounds().size.width, px(100.));
            }
        });
    }
}
