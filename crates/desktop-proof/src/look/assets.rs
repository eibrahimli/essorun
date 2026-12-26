//! Icons and status marks, which are SVG files in `assets`.

use gpui_kit::{AssetSource, Result, SharedString};
use rust_embed::RustEmbed;
use std::borrow::Cow;

#[derive(RustEmbed)]
#[folder = "assets"]
#[include = "icons/*.svg"]
#[include = "marks/*.svg"]
struct Files;

/// Gives an icon to the window by its path, such as `icons/plus.svg`.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(Files::get(path).map(|file| file.data))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Files::iter()
            .filter(|file| file.starts_with(path))
            .map(|file| file.into_owned().into())
            .collect())
    }
}
