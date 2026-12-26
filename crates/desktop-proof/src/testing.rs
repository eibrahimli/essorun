//! Pages in a hidden window. Nothing appears on the screen of the Mac.

use crate::app::{self, HEIGHT, Options, WIDTH};
use crate::look::{Assets, Surface, Theme};
use gpui_kit::{
    AnyView, AnyWindowHandle, App, AppContext as _, HeadlessAppContext, Window, px, size,
};
use std::{path::PathBuf, sync::Arc};

/// A page of the app in a hidden window with the size of the drawings.
pub struct Hidden {
    pub cx: HeadlessAppContext,
    pub window: AnyWindowHandle,
}

impl Hidden {
    pub fn page(options: Options) -> Self {
        Self::open(options.theme, WIDTH, HEIGHT, move |window, cx| {
            app::page(&options, window, cx)
        })
    }

    pub fn open(
        theme: Theme,
        width: f32,
        height: f32,
        build: impl FnOnce(&mut Window, &mut App) -> AnyView,
    ) -> Self {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_platform_apple::AppleTextSystem::new()),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| app::prepare(theme, cx));
        let window = cx
            .open_window(size(px(width), px(height)), |window, cx| {
                let view = build(window, cx);
                let surface = cx.new(|_| Surface::new(view));
                cx.new(|cx| gpui_kit::base::Root::new(surface, window, cx))
            })
            .expect("a hidden window can always open")
            .into();
        cx.run_until_parked();
        Self { cx, window }
    }

    /// Runs `action` in the window, then waits until everything is drawn.
    pub fn update<R>(&mut self, action: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let result = self
            .cx
            .update_window(self.window, |_, window, cx| action(window, cx))
            .expect("the hidden window is open");
        self.cx.run_until_parked();
        result
    }

    /// Saves a picture as `<name>.png` in the folder that the variable
    /// `ESSORUN_PICTURES` names. Without it, only the drawing is tried.
    pub fn picture(&mut self, name: &str) -> image::RgbaImage {
        use gpui_kit::test::TestWindowExt as _;
        self.update(|window, cx| window.render_frame(cx));
        let picture = self
            .cx
            .capture_screenshot(self.window)
            .expect("the graphics of this Mac can draw a hidden window");
        if let Some(folder) = std::env::var_os("ESSORUN_PICTURES") {
            let file = PathBuf::from(folder).join(format!("{name}.png"));
            picture.save(&file).expect("the folder exists");
        }
        picture
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Page;

    #[test]
    fn every_page_is_drawn_in_a_hidden_window() {
        for page in [Page::Window, Page::Terminal, Page::Writing] {
            for theme in [Theme::Dark, Theme::Light] {
                let mut hidden = Hidden::page(Options {
                    page,
                    theme,
                    ..Options::default()
                });
                let picture = hidden.picture(&format!("{page:?}-{theme:?}").to_lowercase());
                assert_eq!(picture.width(), 2 * WIDTH as u32);
                assert_eq!(picture.height(), 2 * HEIGHT as u32);
            }
        }
    }
}
