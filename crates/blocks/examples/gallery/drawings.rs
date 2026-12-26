//! Loads comparison pictures on demand from the folder given to the gallery.

use gpui_kit::{App, RenderImage, SMOOTH_SVG_SCALE_FACTOR};
use image::Frame;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The place of a block in the drawing exports.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Drawing {
    /// A shared part, such as `button/kind-main-size-small`.
    Part(&'static str),
    /// A rectangle in points from a full screen.
    Screen(&'static str, u32, u32, u32, u32),
}

pub struct Picture {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
}

struct Screen {
    path: PathBuf,
    pixels: image::RgbaImage,
    scale: u32,
}

impl Screen {
    fn open(path: PathBuf) -> Option<Self> {
        let doubled = path.with_file_name(format!("{}@2x.png", path.file_name()?.to_str()?));
        let (image, scale) = match image::open(doubled) {
            Ok(image) => (image, 2),
            Err(_) => (image::open(path.with_extension("png")).ok()?, 1),
        };
        Some(Self {
            path,
            pixels: image.into_rgba8(),
            scale,
        })
    }
}

/// Keeps only the last full screen read for each theme.
#[derive(Default)]
pub struct Drawings {
    screens: [Option<Screen>; 2],
}

impl Drawings {
    pub fn load(
        &mut self,
        root: &Path,
        theme: &str,
        drawing: Drawing,
        cx: &App,
    ) -> Option<Picture> {
        match drawing {
            Drawing::Part(part) => {
                let file = root.join("parts").join(format!("{part}-theme-{theme}.svg"));
                let bytes = fs::read(file).ok()?;
                let image = cx.svg_renderer().render_single_frame(&bytes, 1.).ok()?;
                let size = image.size(0);
                Some(Picture {
                    image,
                    width: size.width.0 as f32 / SMOOTH_SVG_SCALE_FACTOR,
                    height: size.height.0 as f32 / SMOOTH_SVG_SCALE_FACTOR,
                })
            }
            Drawing::Screen(screen, x, y, w, h) => {
                let path = root.join("screens").join(theme).join(screen);
                let cached = &mut self.screens[usize::from(theme == "light")];
                if cached.as_ref().is_none_or(|screen| screen.path != path) {
                    *cached = Screen::open(path);
                }
                let Screen { pixels, scale, .. } = cached.as_ref()?;
                let (x, y, width, height) = (
                    x.checked_mul(*scale)?,
                    y.checked_mul(*scale)?,
                    w.checked_mul(*scale)?,
                    h.checked_mul(*scale)?,
                );
                if x.checked_add(width)? > pixels.width()
                    || y.checked_add(height)? > pixels.height()
                {
                    return None;
                }
                let mut pixels = image::imageops::crop_imm(pixels, x, y, width, height).to_image();
                for pixel in pixels.pixels_mut() {
                    pixel.0.swap(0, 2);
                }
                let image = Arc::new(RenderImage::new([Frame::new(pixels)]));
                Some(Picture {
                    image,
                    width: w as f32,
                    height: h as f32,
                })
            }
        }
    }
}
