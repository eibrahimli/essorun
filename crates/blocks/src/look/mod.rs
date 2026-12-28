//! The shared look and the surface behind every page.

mod assets;
pub mod colours;
mod focus;
mod fonts;
pub mod icon;
pub mod text;
mod tooltip;
mod visible;

pub use assets::Assets;
pub use colours::{Colours, Theme, colours};
pub use focus::{focus_border, focus_ring};
pub use fonts::{CODE_FONT, TEXT_FONT};
pub use icon::{Icon, Logo};
pub use text::TextStyle;
pub use tooltip::TextTooltip;
pub use visible::VisibleText;

use gpui::{
    AnyView, App, Context, Global, IntoElement, ParentElement, Render, Styled, Subscription,
    Window, WindowAppearance, div,
};

/// How the app chooses its colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    Dark,
    Light,
    #[default]
    System,
}

impl From<Theme> for ThemePreference {
    fn from(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self::Dark,
            Theme::Light => Self::Light,
        }
    }
}

impl Global for ThemePreference {}

/// Installs the fonts, controls and colours before the first window opens.
pub fn init(theme: impl Into<ThemePreference>, cx: &mut App) {
    gpui_kit::init(cx);
    fonts::init(cx);
    set_theme(theme, cx);
}

/// The choice from the Look settings.
pub fn theme_preference(cx: &App) -> ThemePreference {
    *cx.global::<ThemePreference>()
}

/// Changes the app and native window chrome to the chosen look.
pub fn set_theme(preference: impl Into<ThemePreference>, cx: &mut App) {
    let preference = preference.into();
    cx.set_global(preference);
    let appearance = match preference {
        ThemePreference::Dark => Some(WindowAppearance::Dark),
        ThemePreference::Light => Some(WindowAppearance::Light),
        ThemePreference::System => None,
    };
    cx.set_window_appearance(appearance);
    apply_appearance(appearance.unwrap_or_else(|| cx.window_appearance()), cx);
}

fn apply_appearance(appearance: WindowAppearance, cx: &mut App) {
    let theme = match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Theme::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => Theme::Light,
    };
    if cx
        .try_global::<Colours>()
        .is_some_and(|colours| colours.theme == theme)
    {
        return;
    }
    let colours = Colours::new(theme);
    cx.set_global(colours);
    colours::tell_library(&colours, cx);
    cx.refresh_windows();
}

/// Gives a page its background and default text and follows Mac appearance changes.
pub struct Surface {
    page: AnyView,
    _appearance: Subscription,
    _activation: Subscription,
    _visibility: Subscription,
}

impl Surface {
    pub fn new(page: AnyView, window: &mut Window, cx: &mut Context<Self>) -> Self {
        if theme_preference(cx) == ThemePreference::System {
            apply_appearance(window.appearance(), cx);
        }
        let appearance = cx.observe_window_appearance(window, |_, window, cx| {
            if theme_preference(cx) == ThemePreference::System {
                apply_appearance(window.appearance(), cx);
            }
            gpui::base::apply_system_reduce_motion(cx);
        });
        let activation = cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                gpui::base::apply_system_reduce_motion(cx);
            }
        });
        let visibility = cx.observe_window_visibility(window, |_, visibility, window, _| {
            if visibility.is_visible() {
                window.refresh();
            }
        });
        Self {
            page,
            _appearance: appearance,
            _activation: activation,
            _visibility: visibility,
        }
    }
}

impl Render for Surface {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        TextStyle::Text13
            .apply(div())
            .size_full()
            .bg(colours.background)
            .text_color(colours.text)
            .child(self.page.clone())
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::testing::Hidden;
    use gpui::{AppContext as _, TestAppContext, WindowVisibility};
    use std::{cell::Cell, rc::Rc};

    struct Page(Rc<Cell<usize>>);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            div()
        }
    }

    #[test]
    fn a_new_system_surface_reads_the_current_window_appearance() {
        let expected = Cell::new(Theme::Dark);
        let mut hidden = Hidden::layout(ThemePreference::System, 80., 60., |window, cx| {
            let (current, old) = match window.appearance() {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => {
                    (Theme::Dark, Theme::Light)
                }
                WindowAppearance::Light | WindowAppearance::VibrantLight => {
                    (Theme::Light, Theme::Dark)
                }
            };
            expected.set(current);
            cx.set_global(Colours::new(old));
            cx.new(|_| Page(Rc::default())).into()
        });
        hidden.update(|_, cx| assert_eq!(colours(cx).theme, expected.get()));
    }

    #[gpui::test]
    fn becoming_visible_rebuilds_cached_views(cx: &mut TestAppContext) {
        struct Cached(AnyView);

        impl Render for Cached {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui_kit::base::cached_unless_a11y(self.0.clone(), Default::default(), window)
            }
        }

        let draws = Rc::new(Cell::new(0));
        cx.update(|cx| set_theme(Theme::Dark, cx));
        let handle = cx.add_window(|window, cx| {
            let page = cx.new(|_| Page(draws.clone())).into();
            let cached = cx.new(|_| Cached(page)).into();
            Surface::new(cached, window, cx)
        });
        let draw = |cx: &mut TestAppContext| {
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
        };
        draw(cx);
        let before = draws.get();
        cx.simulate_window_visibility_change(handle.into(), WindowVisibility::Hidden);
        draw(cx);
        assert_eq!(draws.get(), before);
        cx.simulate_window_visibility_change(handle.into(), WindowVisibility::Visible);
        draw(cx);
        assert_eq!(draws.get(), before + 1);
    }
}
