//! IBM Plex, which is part of the program, so nobody has to install it.

use gpui_kit::App;
use std::borrow::Cow;

pub const TEXT_FONT: &str = "IBM Plex Sans";
pub const CODE_FONT: &str = "IBM Plex Mono";

const FILES: [&[u8]; 6] = [
    include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexMono-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexMono-Italic.ttf"),
];

pub fn init(cx: &mut App) {
    cx.text_system()
        .add_fonts(FILES.map(Cow::Borrowed).to_vec())
        .expect("the fonts are part of the program");
}
