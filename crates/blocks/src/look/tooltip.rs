//! The tooltip for a short label or a link address.

use super::{TextStyle, VisibleText, colours};
use gpui::{
    AnyView, App, AppContext as _, Context, InteractiveElement, IntoElement, ParentElement, Render,
    Role, SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div,
    px,
};

/// Shows the full text of a control or link under the pointer.
pub struct TextTooltip(SharedString);

impl TextTooltip {
    pub fn view(text: SharedString, cx: &mut App) -> AnyView {
        cx.new(|_| Self(text)).into()
    }
}

impl Render for TextTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        div()
            .id("text-tooltip")
            .role(Role::Tooltip)
            .aria_label(self.0.clone())
            .test_support()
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
