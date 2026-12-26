use super::{app::Example, drawings::Drawing};
use essorun_blocks::look::{Icon, Logo, TextStyle, colours, text::Spacing};
use gpui_kit::{App, ParentElement, Styled, Window, div, px};

pub fn examples(_: &mut Window, _: &mut App) -> Vec<Example> {
    let mut examples = vec![
        Example::new("Colours", None, |_, cx| {
            let c = colours(cx);
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .w(px(700.))
                .max_w_full()
                .children(c.swatches().into_iter().map(|(name, colour)| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .w(px(124.))
                        .child(
                            div()
                                .w_full()
                                .h(px(20.))
                                .bg(colour)
                                .border_1()
                                .border_color(c.line),
                        )
                        .child(TextStyle::Text12.line(name, c.text))
                }))
        }),
        Example::new("Text styles", None, |_, cx| {
            let c = colours(cx);
            div()
                .flex()
                .flex_col()
                .gap_1()
                .children(TextStyle::ALL.map(|style| style.line(style.name(), c.text)))
        }),
        Example::new(
            "Wrapping text",
            Drawing::Screen("remove-a-device", 524, 356, 392, 36),
            |_, cx| {
                TextStyle::Text13.paragraph(
                "It can’t send commands or read new messages any more. Your other devices change to a new main key by themselves.",
                colours(cx).text,
                Spacing::Loose,
            ).w(px(392.))
            },
        ),
        Example::new("Icons", None, |_, cx| {
            let c = colours(cx);
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .w(px(690.))
                .max_w_full()
                .children(Icon::ALL.map(|icon| {
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .w(px(64.))
                        .child(
                            div()
                                .flex()
                                .justify_center()
                                .items_center()
                                .h(px(22.))
                                .child(icon.draw(c.text_quiet)),
                        )
                        .child(TextStyle::Text11.line(icon.name(), c.text))
                }))
        }),
    ];
    examples.extend([
        Example::new(
            "Welcome logo",
            Drawing::Screen("first-start", 500, 226, 92, 56),
            |_, cx| Logo::Welcome.draw(cx),
        ),
        Example::new(
            "Quiet logo",
            Drawing::Screen("no-projects-yet", 612, 268, 64, 39),
            |_, cx| Logo::Quiet.draw(cx),
        ),
    ]);
    examples
}
