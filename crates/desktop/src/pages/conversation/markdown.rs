//! Selectable answers with local formatting and explicit web links.

use super::ConversationPage;
use essorun_blocks::{
    dialog::{Dialog, DialogButton, DialogOverlay, DialogWidth},
    look::{TextStyle, TextTooltip, VisibleText, colours},
};
use gpui_kit::{
    App, ClickEvent, Context, Entity, HighlightStyle, ImageSource, MouseButton, Overflow,
    SharedString, StyleRefinement, Styled, Task, WeakEntity, Window,
    base::text::{
        MarkdownExtensions, MarkdownNode, MarkdownParseContext, TextView, TextViewState,
        editor_host::{BlockNode, parse_markdown},
        markdown_ast::Node,
    },
    px, rems,
};
use std::sync::Arc;

pub(super) fn has_line_break(text: &str) -> bool {
    text.trim_end_matches(['\r', '\n']).contains(['\r', '\n'])
}

/// Prepare prose breaks off the window thread as each piece grows.
pub(super) fn set_answer(text: &Entity<TextViewState>, source: String, cx: &mut App) -> Task<()> {
    let prepared = cx
        .background_executor()
        .spawn(async move { keep_line_breaks(source) });
    let text = text.downgrade();
    cx.spawn(async move |cx| {
        let source = prepared.await;
        _ = text.update(cx, |text, cx| text.set_text(&source, cx));
    })
}

fn keep_line_breaks(source: String) -> String {
    let extensions = MarkdownExtensions::default()
        .raw_html(false)
        .block_parser(|node, cx| {
            let mut breaks = Vec::new();
            if matches!(node, Node::Paragraph(_) | Node::Blockquote(_)) {
                prose_breaks(node, cx, &mut breaks);
            }
            Some(MarkdownNode::new("breaks", breaks))
        });
    let Ok(blocks) = parse_markdown(&source, Arc::new(extensions)) else {
        return source;
    };
    let mut breaks = blocks
        .iter()
        .flat_map(|block| match block {
            BlockNode::Custom { node, .. } => node.data::<Vec<usize>>().into_iter().flatten(),
            _ => None.into_iter().flatten(),
        })
        .copied()
        .peekable();
    if breaks.peek().is_none() {
        return source;
    }
    let mut result = String::with_capacity(source.len());
    let mut start = 0;
    for end in breaks {
        result.push_str(&source[start..end]);
        result.push_str("  ");
        start = end;
    }
    result.push_str(&source[start..]);
    result
}

fn prose_breaks(node: &Node, cx: &MarkdownParseContext<'_>, breaks: &mut Vec<usize>) {
    match node {
        Node::Text(text) => {
            let Some((source, position)) = cx.node_source(node).zip(text.position.as_ref()) else {
                return;
            };
            breaks.extend(
                source
                    .match_indices(['\r', '\n'])
                    .filter_map(|(at, newline)| {
                        (newline == "\r" || !source[..at].ends_with('\r'))
                            .then_some(cx.offset() + position.start.offset + at)
                    }),
            );
        }
        Node::List(_) | Node::Table(_) => {}
        _ => {
            if let Some(children) = node.children() {
                for child in children {
                    prose_breaks(child, cx, breaks);
                }
            }
        }
    }
}

pub(super) fn answer(
    state: &gpui_kit::Entity<TextViewState>,
    page: WeakEntity<ConversationPage>,
    cx: &App,
) -> TextView {
    TextView::new(state)
        .style(style(cx))
        .markdown_raw_html(false)
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
        .link(|link, _| web_address(&link.url).then(|| link.clone()))
        .link_tooltip(|url, _, cx| TextTooltip::view(url.clone(), cx))
        .on_link_click(move |url, event, window, cx| {
            if !web_address(url) {
                return;
            }
            if event.is_keyboard() {
                _ = page.update(cx, |page, cx| page.show_link(url.clone(), window, cx));
            } else if matches!(event, ClickEvent::Mouse(click) if click.up.button == MouseButton::Left)
            {
                cx.open_url(url);
            }
        })
}

impl ConversationPage {
    /// The keyboard has no pointer that shows the address, so it is asked first.
    fn show_link(&mut self, url: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.link = url;
        self.link_dialog
            .update(cx, |dialog, cx| dialog.open(window, cx));
        cx.notify();
    }

    pub(super) fn link_overlay(&self, cx: &Context<Self>) -> Option<DialogOverlay> {
        if !self.link_dialog.read(cx).is_open() {
            return None;
        }
        let c = colours(cx);
        Some(
            Dialog::new("link-dialog", "Open this address?", DialogWidth::Compact)
                .content(VisibleText::new(&self.link).element(TextStyle::Text12, c.text, c))
                .button(DialogButton::new("cancel-link", "Cancel").cancel())
                .button(
                    DialogButton::new("open-link", "Open")
                        .main()
                        .on_click(cx.listener(|page, _, window, cx| {
                            cx.open_url(&page.link);
                            page.link_dialog
                                .update(cx, |dialog, cx| dialog.close(window, cx));
                        })),
                )
                .overlay(&self.link_dialog),
        )
    }
}

fn style(cx: &App) -> gpui_kit::base::text::TextViewStyle {
    use gpui_kit::base::text::TextViewStyle;

    let c = colours(cx);
    let code = TextStyle::Code12;
    let mut block = code
        .apply(StyleRefinement::default())
        .whitespace_nowrap()
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(c.line);
    block.overflow.x = Some(Overflow::Scroll);
    let mut table = StyleRefinement::default().border_color(c.line);
    table.overflow.x = Some(Overflow::Scroll);
    TextViewStyle::default()
        .with_foreground(c.text.into())
        .with_muted_foreground(c.text_quiet.into())
        .with_link(c.text.into())
        .with_link_hover(c.text_quiet.into())
        .with_selection(c.text.opacity(0.2).into())
        .with_code_background(c.raised.into())
        .with_border(c.line.into())
        .with_paragraph_gap(rems(0.5))
        .with_heading(|level| {
            if level == 1 {
                TextStyle::Heading16
            } else {
                TextStyle::Text13Strong
            }
            .apply(StyleRefinement::default())
        })
        .with_inline_code(HighlightStyle {
            background_color: Some(c.raised.into()),
            ..HighlightStyle::default()
        })
        .with_inline_code_style(
            code.apply(StyleRefinement::default())
                .px(px(4.5))
                .py(px(1.))
                .rounded(px(4.)),
        )
        .with_code_block(block)
        .with_table(table)
        .with_table_head(TextStyle::Text13Strong.apply(StyleRefinement::default()))
}

/// Keep relative links, local files and ambiguous addresses inactive.
pub(in crate::pages) fn web_address(address: &str) -> bool {
    if address
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\\')
    {
        return false;
    }
    let Some((scheme, rest)) = address.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && !host.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_numbered_answer_keeps_each_line_as_it_arrives() {
        let mut source = String::new();
        let mut lines = Vec::new();
        for number in 1..=400 {
            lines.push(number.to_string());
            source.push_str(&format!("{number}\n"));
            if [12, 100, 400].contains(&number) {
                let ready = keep_line_breaks(source.clone());
                assert_eq!(ready.lines().map(str::trim_end).collect::<Vec<_>>(), lines);
                let blocks = parse_markdown(&ready, Arc::default()).unwrap();
                let [BlockNode::Paragraph(p)] = blocks.as_slice() else {
                    panic!("expected one paragraph");
                };
                let rendered: String = p.children().iter().map(|run| run.text()).collect();
                assert_eq!(rendered.trim_end(), lines.join("\n"));
            }
        }
    }

    #[test]
    fn the_breaks_use_markdown_structure_and_keep_crlf() {
        let code = "```sh\nprintf '%s' \\\n  example\n```";
        let list = "- First\n  continued\n- Second";
        let table = "| Name | Value |\n| --- | --- |\n| Count | 400 |";
        let prose = "**First\r\nsecond**\r\nthird\\\r\nfourth  \r\nfifth";
        let source = format!("{code}\n\n{list}\n\n{table}\n\n{prose}");
        let expected = format!(
            "{code}\n\n{list}\n\n{table}\n\n**First  \r\nsecond**  \r\nthird\\\r\nfourth  \r\nfifth"
        );
        assert_eq!(keep_line_breaks(source), expected);
    }
}
