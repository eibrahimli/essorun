//! Selectable answers with local formatting and explicit web links.

use super::ConversationPage;
use essorun_blocks::{
    dialog::{Dialog, DialogButton, DialogOverlay, DialogWidth},
    look::{TextStyle, VisibleText, colours},
};
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, HighlightStyle, ImageSource, IntoElement,
    MouseButton, Overflow, ParentElement, Render, SharedString, StyleRefinement, Styled,
    WeakEntity, Window,
    base::text::{TextView, TextViewState},
    div, px, rems,
};
use std::sync::Arc;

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
        .link_tooltip(|url, _, cx| cx.new(|_| Address(url.clone())).into())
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

struct Address(SharedString);

impl Render for Address {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        div()
            .max_w(px(440.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(c.line)
            .bg(c.raised)
            .child(VisibleText::new(&self.0).element(TextStyle::Text12, c.text, c))
    }
}

/// Keep relative links, local files and ambiguous addresses inactive.
pub(super) fn web_address(address: &str) -> bool {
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
