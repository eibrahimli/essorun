//! Hidden windows for layout, input and picture tests.

use crate::look::{self, Assets, Surface, ThemePreference};
use gpui::{
    AnyView, AnyWindowHandle, App, AppContext as _, HeadlessAppContext, Window, point, px, size,
};
use std::{path::PathBuf, sync::Arc};

/// A page of the app in a hidden window of a given size.
pub struct Hidden {
    pub cx: HeadlessAppContext,
    pub window: AnyWindowHandle,
}

impl Hidden {
    /// Opens a hidden window with a graphics renderer.
    pub fn open(
        theme: impl Into<ThemePreference>,
        width: f32,
        height: f32,
        build: impl FnOnce(&mut Window, &mut App) -> AnyView,
    ) -> Self {
        let cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_platform_apple::AppleTextSystem::new()),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        Self::open_with(cx, theme, width, height, build)
    }

    /// Opens a hidden window with fonts and layout only.
    pub fn layout(
        theme: impl Into<ThemePreference>,
        width: f32,
        height: f32,
        build: impl FnOnce(&mut Window, &mut App) -> AnyView,
    ) -> Self {
        let cx = HeadlessAppContext::with_asset_source(
            Arc::new(gpui_platform_apple::AppleTextSystem::new()),
            Arc::new(Assets),
        );
        Self::open_with(cx, theme, width, height, build)
    }

    fn open_with(
        mut cx: HeadlessAppContext,
        theme: impl Into<ThemePreference>,
        width: f32,
        height: f32,
        build: impl FnOnce(&mut Window, &mut App) -> AnyView,
    ) -> Self {
        cx.update(|cx| look::init(theme, cx));
        let window = cx
            .open_window(size(px(width), px(height)), |window, cx| {
                let view = build(window, cx);
                let surface = cx.new(|cx| Surface::new(view, window, cx));
                cx.new(|cx| gpui_kit::base::Root::new(surface, window, cx))
            })
            .expect("a hidden window can always open")
            .into();
        let mut hidden = Self { cx, window };
        // The pointer starts in the top left corner. Outside, nothing is hovered.
        hidden.update(|window, cx| window.simulate_mouse_move(point(px(-1.), px(-1.)), cx));
        hidden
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
            let folder = PathBuf::from(folder);
            std::fs::create_dir_all(&folder).expect("create the picture folder");
            let file = folder.join(format!("{name}.png"));
            picture.save(file).expect("save the picture");
        }
        picture
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        checkbox::Checkbox,
        choice::Choice,
        look::{Icon, Theme, colours},
        look_card::LookCard,
        option::OptionButton,
        segments::{Segment, Segments},
    };
    use gpui::{
        Context, IntoElement, ParentElement, Render, Styled, div,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Unusable;

    impl Render for Unusable {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .child(Segments::new(
                    "mode",
                    "Mode",
                    [
                        Segment::new("Chat", Icon::Chat),
                        Segment::new("Terminal", Icon::Terminal).disabled(true),
                    ],
                ))
                .child(Checkbox::new("worktree", "New worktree").disabled(true))
                .child(Choice::new("permission", "Ask").disabled(true))
                .child(LookCard::new("look", "Look", ThemePreference::Dark).disabled(true))
                .child(OptionButton::new("day", "Mon").disabled(true))
        }
    }

    #[test]
    fn a_control_that_cannot_be_used_does_not_look_chosen() {
        let mut hidden =
            Hidden::layout(Theme::Dark, 800., 200., |_, cx| cx.new(|_| Unusable).into());
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let scale = window.scale_factor();
            let filled = |window: &Window, label: &str| {
                let bounds = window.find_by_label(label).bounds().scale(scale);
                window.painted_quads().iter().any(|quad| {
                    quad.bounds == bounds && quad.background == colours(cx).selected.into()
                })
            };
            assert!(filled(window, "Chat"));
            for label in ["Terminal", "New worktree", "Ask", "Look", "Mon"] {
                assert!(!filled(window, label), "{label}");
            }
        });
    }
}
