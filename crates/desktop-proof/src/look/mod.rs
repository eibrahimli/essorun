//! What all pages share: the colours, the fonts, the icons, and the surface
//! behind every page.

mod assets;
mod colours;
mod fonts;

pub use assets::Assets;
pub use colours::{Theme, colours};
pub use fonts::{CODE_FONT, TEXT_FONT};

use gpui_kit::{
    AnyView, App, Context, IntoElement, ParentElement, Render, Styled, Window, div, px,
};

pub fn init(theme: Theme, cx: &mut App) {
    fonts::init(cx);
    colours::init(theme, cx);
}

/// The background and the normal text of the app, with one page on it.
pub struct Surface {
    page: AnyView,
}

impl Surface {
    pub fn new(page: AnyView) -> Self {
        Self { page }
    }
}

impl Render for Surface {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        div()
            .size_full()
            .bg(colours.background)
            .text_color(colours.text)
            .font_family(TEXT_FONT)
            .text_size(px(13.))
            .child(self.page.clone())
    }
}
