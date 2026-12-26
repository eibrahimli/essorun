//! Numbered recovery words and their holding box.

use crate::look::{TextStyle, colours, text::Spacing};
use gpui::{
    App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt as _, TextAlign, Window, div, px,
};

/// A recovery word with its position in the key.
/// The display and accessibility tree need ordinary strings that are not
/// wiped from memory. Drop this block as soon as the page closes.
#[derive(IntoElement)]
pub struct RecoveryWord {
    number: usize,
    word: SharedString,
}

impl RecoveryWord {
    pub fn new(number: usize, word: impl Into<SharedString>) -> Self {
        Self {
            number,
            word: word.into(),
        }
    }
}

impl RenderOnce for RecoveryWord {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        div()
            .id(("word", self.number))
            .test_support()
            .role(Role::ListItem)
            .aria_label(format!("{}, {}", self.number, self.word))
            .min_w(px(130.))
            .flex_none()
            .h(px(30.))
            .flex()
            .items_start()
            .pt(px(7.))
            .gap(px(12.))
            .child(
                TextStyle::Text13
                    .line(self.number.to_string(), c.text_faint)
                    .text_align(TextAlign::Right)
                    .w(px(22.))
                    .flex_none(),
            )
            .child(
                TextStyle::Text13Medium
                    .paragraph(self.word, c.text, Spacing::Normal)
                    .whitespace_nowrap()
                    .id("text")
                    .test_support()
                    .flex_none(),
            )
    }
}

/// How many columns to use in a box of words.
#[derive(Clone, Copy, Default)]
pub enum Columns {
    Three,
    #[default]
    Four,
}

/// The 24 words of a key, read down each column.
/// Columns wrap on narrow pages. Drop this block when the page closes
/// because the strings needed by GPUI are not wiped from memory.
#[derive(IntoElement)]
pub struct RecoveryWords {
    id: ElementId,
    label: SharedString,
    words: [SharedString; 24],
    columns: Columns,
}

impl RecoveryWords {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        words: [impl Into<SharedString>; 24],
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            words: words.map(Into::into),
            columns: Columns::Four,
        }
    }

    pub fn columns(mut self, columns: Columns) -> Self {
        self.columns = columns;
        self
    }
}

impl RenderOnce for RecoveryWords {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let (rows, width) = match self.columns {
            Columns::Three => (8, 440.),
            Columns::Four => (6, 580.),
        };
        div()
            .id(self.id)
            .test_support()
            .role(Role::List)
            .aria_label(self.label)
            .w(px(width))
            .max_w_full()
            .rounded(px(12.))
            .bg(c.raised)
            .flex()
            .flex_wrap()
            .overflow_x_scroll()
            .gap(px(10.))
            .pl(px(14.))
            .pr(px(16.))
            .pt(px(16.))
            .pb(px(11.))
            .children(
                self.words
                    .chunks_exact(rows)
                    .enumerate()
                    .map(|(column, words)| {
                        div()
                            .flex_none()
                            .items_start()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .children(words.iter().enumerate().map(move |(row, word)| {
                                RecoveryWord::new(column * rows + row + 1, word.clone())
                            }))
                    }),
            )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Key(Columns);

    impl Render for Key {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            RecoveryWords::new("words", "Recovery key", ["river"; 24]).columns(self.0)
        }
    }

    #[test]
    fn the_numbering_runs_down_each_column_and_every_word_has_a_name() {
        for (columns, first_in_second, height, width) in [
            (Columns::Four, 7, 212., 580.),
            (Columns::Three, 9, 274., 440.),
        ] {
            let mut hidden = Hidden::layout(Theme::Dark, 600., 300., |_, cx| {
                cx.new(|_| Key(columns)).into()
            });
            hidden.update(|window, cx| {
                window.render_frame(cx);
                let words = window.find_by_label("Recovery key");
                assert_eq!(words.role(), Some(Role::List));
                assert_eq!(words.bounds().size, size(px(width), px(height)));
                let first = window.find_by_label("1, river");
                assert_eq!(first.role(), Some(Role::ListItem));
                assert_eq!(first.bounds().origin, point(px(14.), px(16.)));
                assert_eq!(window.find_by_label("2, river").bounds().origin.y, px(47.));
                assert_eq!(
                    window
                        .find_by_label(&format!("{first_in_second}, river"))
                        .bounds()
                        .origin,
                    point(px(154.), px(16.)),
                );
                let last = window.find_by_label("24, river");
                assert_eq!(words.bounds().bottom() - last.bounds().bottom(), px(11.));
                assert_eq!(
                    window
                        .within(("word", 1_usize))
                        .find("text")
                        .bounds()
                        .origin
                        .x,
                    px(48.)
                );
            });
        }
    }

    #[test]
    fn narrow_boxes_wrap_columns_without_squeezing_words() {
        let mut wide = Hidden::layout(Theme::Dark, 600., 800., |_, cx| {
            cx.new(|_| Key(Columns::Four)).into()
        });
        let word = wide.update(|window, cx| {
            window.render_frame(cx);
            window.within(("word", 1_usize)).find("text").bounds().size
        });
        let mut narrow = Hidden::layout(Theme::Dark, 180., 800., |_, cx| {
            cx.new(|_| Key(Columns::Four)).into()
        });
        narrow.update(|window, cx| {
            window.render_frame(cx);
            let first = window.find_by_label("1, river").bounds();
            let seventh = window.find_by_label("7, river").bounds();
            assert_eq!(seventh.left(), first.left());
            assert!(seventh.top() > first.bottom());
            for number in 1_usize..=24 {
                let text = window.within(("word", number)).find("text").bounds();
                assert_eq!(text.size, word);
                assert!(text.right() < window.find("words").bounds().right());
            }
        });
    }
}
