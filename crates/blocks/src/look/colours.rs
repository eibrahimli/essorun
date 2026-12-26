//! The colours of the drawings. The [UI page] says what each one is for.
//!
//! [UI page]: ../../../../docs/ui.md

use gpui_kit::{App, Global, Rgba, base, rgb};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

#[derive(Clone, Copy)]
pub struct Colours {
    pub theme: Theme,
    pub background: Rgba,
    pub list_background: Rgba,
    pub line: Rgba,
    pub raised: Rgba,
    pub selected: Rgba,
    pub text: Rgba,
    pub text_quiet: Rgba,
    pub text_faint: Rgba,
    pub main_button: Rgba,
    pub main_button_text: Rgba,
    pub band_off: Rgba,
    pub band_low: Rgba,
    pub band_middle: Rgba,
    pub needs_you_text: Rgba,
    pub needs_you: Rgba,
    pub failed: Rgba,
    pub passed: Rgba,
    pub new_line: Rgba,
    pub removed_line: Rgba,
}

impl Colours {
    /// The named swatches in the same order as in the look.
    pub fn swatches(self) -> [(&'static str, Rgba); 19] {
        [
            ("Background", self.background),
            ("List background", self.list_background),
            ("Line", self.line),
            ("Raised", self.raised),
            ("Selected", self.selected),
            ("Text", self.text),
            ("Text quiet", self.text_quiet),
            ("Text faint", self.text_faint),
            ("Main button", self.main_button),
            ("Main button text", self.main_button_text),
            ("Band off", self.band_off),
            ("Band low", self.band_low),
            ("Band middle", self.band_middle),
            ("Needs you text", self.needs_you_text),
            ("Needs you", self.needs_you),
            ("Failed", self.failed),
            ("Passed", self.passed),
            ("New line", self.new_line),
            ("Removed line", self.removed_line),
        ]
    }
}

impl Global for Colours {}

impl Colours {
    pub fn new(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self {
                theme,
                background: rgb(0x101216),
                list_background: rgb(0x0b0d10),
                line: rgb(0x282c33),
                raised: rgb(0x181b21),
                selected: rgb(0x1f232a),
                text: rgb(0xf4f5f6),
                text_quiet: rgb(0xa3a8b2),
                text_faint: rgb(0x878d98),
                main_button: rgb(0xf4f5f6),
                main_button_text: rgb(0x101216),
                band_off: rgb(0x4a4f59),
                band_low: rgb(0x3a3f48),
                band_middle: rgb(0x8b909a),
                needs_you_text: rgb(0xf2c14b),
                needs_you: rgb(0xf2c14b),
                failed: rgb(0xff7a6e),
                passed: rgb(0x5fcb8b),
                new_line: rgb(0x15291e),
                removed_line: rgb(0x331d1c),
            },
            Theme::Light => Self {
                theme,
                background: rgb(0xffffff),
                list_background: rgb(0xf5f6f7),
                line: rgb(0xdadde2),
                raised: rgb(0xf3f4f6),
                selected: rgb(0xe6e8ec),
                text: rgb(0x101216),
                text_quiet: rgb(0x555b65),
                text_faint: rgb(0x616771),
                main_button: rgb(0x101216),
                main_button_text: rgb(0xffffff),
                band_off: rgb(0xb4b9c1),
                band_low: rgb(0xcdd1d7),
                band_middle: rgb(0x7f858f),
                needs_you_text: rgb(0x8a6000),
                needs_you: rgb(0xc28800),
                failed: rgb(0xc4302b),
                passed: rgb(0x1f7a47),
                new_line: rgb(0xdff3e6),
                removed_line: rgb(0xfbe5e2),
            },
        }
    }
}

/// Scroll bars, selected text and the like are drawn by the library, which
/// has colours of its own.
pub(super) fn tell_library(colours: &Colours, cx: &mut App) {
    let library = base::Theme::global_mut(cx);
    library.appearance = match colours.theme {
        Theme::Dark => base::ThemeAppearance::Dark,
        Theme::Light => base::ThemeAppearance::Light,
    };
    let to = &mut library.tokens.colors;
    to.background = colours.background.into();
    to.foreground = colours.text.into();
    to.muted = colours.raised.into();
    to.muted_foreground = colours.text_faint.into();
    to.border = colours.line.into();
    to.ring = colours.text.into();
    to.selection = colours.band_middle.opacity(0.45).into();
    to.primary = colours.main_button.into();
    to.primary_foreground = colours.main_button_text.into();
    to.accent = colours.selected.into();
    to.accent_foreground = colours.text.into();
    let (rest, used) = (colours.band_off, colours.band_middle);
    library.scrollbar = base::ScrollbarTheme::new().with_styles(
        base::ScrollbarStyles::default()
            .thumb(|thumb| thumb.bg(rest))
            .thumb_hover(|thumb| thumb.bg(used))
            .thumb_active(|thumb| thumb.bg(used)),
    );
}

/// The colours that the app uses now.
pub fn colours(cx: &App) -> Colours {
    *cx.global::<Colours>()
}
