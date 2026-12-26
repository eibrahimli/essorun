use super::{MessageBox, tests::LETTERS};
use crate::{
    app,
    look::{Theme, colours},
    testing::Hidden,
};
use gpui_kit::{
    App, ClipboardEntry, ClipboardItem, Context, ExternalPaths, Image, ImageFormat, IntoElement,
    Render, Window, div, prelude::*, px, size, test::TestWindowExt as _,
};
use std::io::Cursor;

struct Drawing(gpui_kit::Entity<MessageBox>);

impl Render for Drawing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .pl(px(264.))
            .pb(px(54.))
            .child(self.0.clone())
    }
}

fn open(theme: Theme) -> Hidden {
    Hidden::open(theme, app::WIDTH, app::HEIGHT, |window, cx| {
        let composer = cx.new(|cx| MessageBox::new("Write to Codex", window, cx));
        cx.new(|_| Drawing(composer)).into()
    })
}

fn check_and_save(hidden: &mut Hidden, name: &str, height: Option<f32>) -> image::RgbaImage {
    hidden.update(|window, cx| {
        window.render_frame(cx);
        let bounds = window.find("message-box").bounds();
        assert_eq!(bounds.size.width, px(710.));
        assert_eq!(bounds.left(), px(497.));
        assert_eq!(bounds.bottom(), px(846.));
        if let Some(height) = height {
            assert_eq!(bounds.size.height, px(height));
        }
        assert_eq!(
            window.find("send-message").bounds().size,
            size(px(26.), px(24.))
        );
    });
    let image = hidden.picture(name);
    assert_eq!(image.dimensions(), (2880, 1800));
    image
}

fn paste(window: &mut Window, cx: &mut App, item: ClipboardItem) {
    cx.write_to_clipboard(item);
    window.press("cmd-v", cx);
}

fn form_image(button: [u8; 3]) -> Image {
    let rgb = image::RgbImage::from_fn(176, 112, |x, y| {
        let colour = match (x, y) {
            (18..102, 16..25) => [85, 91, 101],
            (18..158, 34..46 | 52..64) => [226, 229, 233],
            (18..70, 74..96) => button,
            _ => [255, 255, 255],
        };
        image::Rgb(colour)
    });
    let mut bytes = Cursor::new(Vec::new());
    rgb.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    Image::from_bytes(ImageFormat::Png, bytes.into_inner())
}

#[test]
fn writing_empty() {
    check_and_save(&mut open(Theme::Dark), "writing-empty", Some(46.));
}

#[test]
fn writing_one_line() {
    let mut hidden = open(Theme::Dark);
    hidden.update(|window, cx| {
        window.click("input-state", cx);
        window.input("Add a contact form to the website.", cx);
    });
    check_and_save(&mut hidden, "writing-one-line", Some(46.));
}

#[test]
fn writing_many_lines() {
    let mut hidden = open(Theme::Dark);
    hidden.update(|window, cx| {
        window.click("input-state", cx);
        for line in 1..=15 {
            if line > 1 {
                window.press("shift-enter", cx);
            }
            window.input(&format!("Contact form, line {line}"), cx);
        }
    });
    check_and_save(&mut hidden, "writing-many-lines", Some(208.));
}

#[test]
fn writing_all_letters() {
    let mut hidden = open(Theme::Dark);
    hidden.update(|window, cx| {
        window.click("input-state", cx);
        paste(window, cx, ClipboardItem::new_string(LETTERS.into()));
    });
    check_and_save(&mut hidden, "writing-all-letters", None);
}

#[test]
fn writing_pictures_in_dark_and_light() {
    for (theme, name) in [
        (Theme::Dark, "writing-pictures"),
        (Theme::Light, "writing-pictures-light"),
    ] {
        let mut hidden = open(theme);
        hidden.update(|window, cx| {
            window.click("input-state", cx);
            for button in [[218, 66, 57], [16, 18, 22]] {
                paste(window, cx, ClipboardItem::new_image(&form_image(button)));
            }
            paste(
                window,
                cx,
                ClipboardItem {
                    entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                        ["/example/form-texts.pdf".into()].into_iter().collect(),
                    ))],
                },
            );
            window.input(
                "The Send button is red. Make it look like the one in the second picture. The texts are in the file.",
                cx,
            );
        });
        let (origin, corner, edge) = hidden.update(|window, cx| {
            window.render_frame(cx);
            let origin = window.find(("attachment", 0_usize)).bounds().origin;
            let palette = colours(cx);
            let (corner, edge) = match theme {
                Theme::Dark => (rgb(palette.raised), [255, 255, 255, 255]),
                Theme::Light => (rgb(palette.background), rgb(palette.line)),
            };
            (origin, corner, edge)
        });
        let picture = check_and_save(&mut hidden, name, Some(112.));
        let x = (2. * f32::from(origin.x)) as u32;
        let y = (2. * f32::from(origin.y)) as u32;
        assert_eq!(picture.get_pixel(x, y).0, corner);
        assert_eq!(picture.get_pixel(x + 88, y).0, edge);
        assert_eq!(picture.get_pixel(x + 88, y + 4).0, [255, 255, 255, 255]);
    }
}

fn rgb(colour: gpui_kit::Rgba) -> [u8; 4] {
    [colour.r, colour.g, colour.b, colour.a].map(|channel| (channel * 255.).round() as u8)
}
