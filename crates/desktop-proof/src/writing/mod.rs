//! The message box.

use gpui_kit::{
    App, Context, EventEmitter, Image, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div, px,
};
use std::sync::Arc;

pub fn init(_: &mut App) {}

/// What the user sent. The box tells it to whoever subscribes to it.
#[derive(Clone, Debug)]
pub struct Message {
    pub text: String,
    pub pictures: Vec<Arc<Image>>,
}

pub struct MessageBox {
    placeholder: SharedString,
}

impl EventEmitter<Message> for MessageBox {}

impl MessageBox {
    pub fn new(
        placeholder: impl Into<SharedString>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Self {
        Self {
            placeholder: placeholder.into(),
        }
    }
}

impl Render for MessageBox {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().p(px(40.)).child(self.placeholder.clone())
    }
}
