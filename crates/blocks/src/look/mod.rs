//! The shared look and the surface behind every page.

mod assets;
pub mod colours;
mod fonts;
pub mod icon;
pub mod text;

pub use assets::Assets;
pub use colours::{Colours, Theme, colours};
pub use fonts::{CODE_FONT, TEXT_FONT};
pub use icon::{Icon, Logo};
pub use text::TextStyle;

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
}

impl Surface {
    pub fn new(page: AnyView, window: &mut Window, cx: &Context<Self>) -> Self {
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
        Self {
            page,
            _appearance: appearance,
            _activation: activation,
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
