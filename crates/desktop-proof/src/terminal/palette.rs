//! ANSI colours and the terminal defaults from the app's theme.

use crate::look::{Theme, colours};
use alacritty_terminal::{
    term::{
        cell::{Cell, Flags},
        color::{COUNT, Colors},
    },
    vte::ansi::{Color, NamedColor, Rgb},
};
use gpui_kit::{App, Rgba, rgb};

const DARK: [u32; 16] = [
    0x282c33, 0xd56a61, 0x62af83, 0xcaa651, 0x819bd0, 0xb18cc5, 0x6bb2b5, 0xcdd1d7, 0x878d98,
    0xff7a6e, 0x5fcb8b, 0xf2c14b, 0x9db7ed, 0xd0a6e2, 0x86cdd0, 0xf4f5f6,
];
const LIGHT: [u32; 16] = [
    0x101216, 0xc4302b, 0x1f7a47, 0x8a6000, 0x315eae, 0x784c8e, 0x236e74, 0x616771, 0x555b65,
    0xb53630, 0x248250, 0x956300, 0x3665ba, 0x8a539d, 0x247980, 0x737a85,
];

pub(super) struct Palette {
    pub(super) theme: Theme,
    pub background: Rgba,
    pub foreground: Rgba,
    pub quiet: Rgba,
    pub selection: Rgba,
}

impl Palette {
    pub fn new(cx: &App) -> Self {
        let c = colours(cx);
        Self {
            theme: c.theme,
            background: c.list_background,
            foreground: c.text,
            quiet: c.text_quiet,
            selection: c.band_middle.opacity(0.45),
        }
    }

    pub fn resolve(&self, index: usize, overrides: &Colors) -> Rgba {
        if index < COUNT
            && let Some(colour) = overrides[index]
        {
            return from_rgb(colour);
        }
        match index {
            0..=15 => rgb(match self.theme {
                Theme::Dark => DARK,
                Theme::Light => LIGHT,
            }[index]),
            16..=231 => {
                let cube = index - 16;
                let step = |n: usize| [0, 95, 135, 175, 215, 255][n];
                rgb(step(cube / 36) << 16 | step(cube / 6 % 6) << 8 | step(cube % 6))
            }
            232..=255 => rgb((8 + (index as u32 - 232) * 10) * 0x010101),
            257 => self.background,
            259..=266 => self.dim(self.resolve(index - 259, overrides)),
            268 => self.quiet,
            _ => self.foreground,
        }
    }

    fn colour(&self, colour: Color, overrides: &Colors) -> Rgba {
        match colour {
            Color::Named(name) => self.resolve(name as usize, overrides),
            Color::Indexed(index) => self.resolve(index.into(), overrides),
            Color::Spec(colour) => from_rgb(colour),
        }
    }

    pub fn cell(&self, cell: &Cell, overrides: &Colors) -> (Rgba, Rgba, Option<Rgba>) {
        let fg = match cell.fg {
            Color::Named(name) if cell.flags.contains(Flags::DIM) => {
                self.resolve(name.to_dim() as usize, overrides)
            }
            fg if cell.flags.contains(Flags::DIM) => self.dim(self.colour(fg, overrides)),
            fg => self.colour(fg, overrides),
        };
        let bg = self.colour(cell.bg, overrides);
        let underline = cell
            .underline_color()
            .map(|colour| self.colour(colour, overrides));
        if cell.flags.contains(Flags::INVERSE) {
            (bg, fg, underline)
        } else {
            (fg, bg, underline)
        }
    }

    fn dim(&self, colour: Rgba) -> Rgba {
        let bg = self.background;
        Rgba {
            r: colour.r * 0.62 + bg.r * 0.38,
            g: colour.g * 0.62 + bg.g * 0.38,
            b: colour.b * 0.62 + bg.b * 0.38,
            a: colour.a,
        }
    }
}

fn from_rgb(c: Rgb) -> Rgba {
    rgb(u32::from_be_bytes([0, c.r, c.g, c.b]))
}

pub(super) fn as_rgb(c: Rgba) -> Rgb {
    let channel = |value: f32| (value * 255.).round() as u8;
    Rgb {
        r: channel(c.r),
        g: channel(c.g),
        b: channel(c.b),
    }
}

pub(super) fn background(palette: &Palette, overrides: &Colors) -> Rgba {
    palette.resolve(NamedColor::Background as usize, overrides)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_ansi_cube_greys_truecolour_and_osc_overrides() {
        let mut colours = Colors::default();
        for theme in [Theme::Dark, Theme::Light] {
            let palette = Palette {
                theme,
                background: rgb(0x101010),
                foreground: rgb(0xffffff),
                quiet: rgb(0x888888),
                selection: rgb(0),
            };
            assert_eq!(
                palette.resolve(1, &colours),
                rgb(if theme == Theme::Dark {
                    DARK[1]
                } else {
                    LIGHT[1]
                })
            );
            assert_eq!(palette.resolve(16, &colours), rgb(0));
            assert_eq!(palette.resolve(196, &colours), rgb(0xff0000));
            assert_eq!(palette.resolve(231, &colours), rgb(0xffffff));
            assert_eq!(palette.resolve(255, &colours), rgb(0xeeeeee));
            colours[257] = Some(Rgb { r: 5, g: 6, b: 7 });
            let c = Cell {
                fg: Color::Spec(Rgb { r: 1, g: 2, b: 3 }),
                flags: Flags::INVERSE,
                ..Cell::default()
            };
            assert_eq!(
                palette.cell(&c, &colours),
                (rgb(0x050607), rgb(0x010203), None)
            );
        }
    }
}
