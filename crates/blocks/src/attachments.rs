//! Tiles for attached files and pictures.

use crate::look::{Colours, Icon, TextStyle, Theme, VisibleText, colours, focus_ring};
use gpui::{
    App, Context, Entity, FocusHandle, Global, Image, IntoElement, ObjectFit, Render, RenderImage,
    Role, SharedString, StyledImage, WeakEntity, Window, base, base::TestSupportExt as _, div, img,
    prelude::*, px,
};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, metadata::Orientation};
use std::{collections::VecDeque, io::Cursor, path::PathBuf, sync::Arc};

const DRAFT_WIDTH: u32 = 88;
const PICTURE_WIDTH: u32 = 126;
const PICTURE_HEIGHT: u32 = 80;
const FILE_WIDTH: f32 = 164.;

/// An original picture or a file to pass on with the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attachment {
    Picture(Arc<Image>),
    File(AttachedFile),
}

/// A file path and the size as it should appear on the tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachedFile {
    pub path: PathBuf,
    pub size: SharedString,
}

impl AttachedFile {
    pub fn new(path: impl Into<PathBuf>, size: impl Into<SharedString>) -> Self {
        Self {
            path: path.into(),
            size: size.into(),
        }
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}

/// Labels for attachment tiles and their remove buttons.
pub struct Labels {
    pub picture: SharedString,
    pub unavailable: SharedString,
    pub remove_picture: SharedString,
    pub remove_file: SharedString,
}

/// A draft attachment and its removable tile. Keep it while the draft is open
/// so that the picture is only decoded once.
pub struct Tile {
    pub(crate) data: Attachment,
    pub(crate) id: usize,
    picture: Option<Entity<Picture>>,
    pub(crate) focus: FocusHandle,
}

impl Tile {
    pub fn new(data: Attachment, id: usize, labels: &Labels, cx: &mut App) -> Self {
        let picture = match &data {
            Attachment::Picture(image) => Some(cx.new(|cx| {
                Picture::load(
                    image.clone(),
                    labels.picture.clone(),
                    labels.unavailable.clone(),
                    DRAFT_WIDTH,
                    56,
                    cx,
                )
            })),
            Attachment::File(_) => None,
        };
        Self {
            data,
            id,
            picture,
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    /// Draws the tile with its position in the draft and a remove action.
    pub fn draw(
        &self,
        number: usize,
        labels: &Labels,
        disabled: bool,
        remove: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> impl IntoElement {
        let c = colours(cx);
        let (body, label, width) = match &self.data {
            Attachment::Picture(_) => (
                self.picture
                    .clone()
                    .expect("a picture tile has a preview")
                    .into_any_element(),
                format!("{} {number}", labels.remove_picture),
                DRAFT_WIDTH as f32,
            ),
            Attachment::File(file) => {
                let name = file.name();
                (
                    file_tile(&name, &file.size, cx).w_full().into_any_element(),
                    format!(
                        "{} {}",
                        labels.remove_file,
                        VisibleText::new(&name).accessible()
                    ),
                    FILE_WIDTH,
                )
            }
        };

        div()
            .id(("attachment", self.id))
            .test_support()
            .relative()
            .flex_none()
            .w(px(width + 8.))
            .max_w_full()
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default();
            })
            .pt(px(8.))
            .pr(px(8.))
            .child(body)
            .child(
                base::Button::new("remove-attachment")
                    .accessibility_label(label)
                    .disabled(disabled)
                    .track_focus(&self.focus)
                    .on_click(remove)
                    .absolute()
                    .top_0()
                    .right_0()
                    .size(px(18.))
                    .rounded_full()
                    .bg(if disabled { c.selected } else { c.main_button })
                    .when(!disabled, |button| {
                        button.cursor_pointer().child(focus_ring(
                            px(9.),
                            px(2.),
                            c.text,
                            &self.focus,
                        ))
                    })
                    .child(Icon::CloseBold.draw(if disabled {
                        c.text_faint
                    } else {
                        c.main_button_text
                    })),
            )
    }
}

/// A tile with the file name and size.
pub fn file_tile(name: &str, size: &str, cx: &App) -> impl IntoElement + Styled + use<> {
    let c = colours(cx);
    let name = VisibleText::new(name);
    let size = VisibleText::new(size);
    div()
        .id("attached-file")
        .test_support()
        .role(Role::Group)
        .aria_label(if size.accessible().is_empty() {
            name.accessible().to_string()
        } else {
            format!("{}, {}", name.accessible(), size.accessible())
        })
        .w(px(FILE_WIDTH))
        .max_w_full()
        .h(px(56.))
        .rounded(px(6.))
        .bg(c.selected)
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(px(4.))
        .pr(px(10.))
        .pt(px(2.))
        .child(
            div()
                .w(px(22.))
                .flex_none()
                .ml(px(6.))
                .child(Icon::File.draw(c.text)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    name.element(TextStyle::Text13Medium, c.text, c)
                        .truncate()
                        .line_clamp(1),
                )
                .when(!size.accessible().is_empty(), |body| {
                    body.child(
                        size.element(TextStyle::Text12, c.text_quiet, c)
                            .truncate()
                            .line_clamp(1),
                    )
                }),
        )
}

/// A picture whose preview is missing from the history.
pub fn unavailable_picture(name: &str, note: &str, cx: &App) -> impl IntoElement {
    let c = colours(cx);
    let name = VisibleText::new(name);
    picture_tile(
        PICTURE_WIDTH,
        PICTURE_HEIGHT,
        format!("{}: {note}", name.accessible()).into(),
        c,
    )
    .flex_col()
    .child(
        name.element(TextStyle::Text12, c.text, c)
            .truncate()
            .px(px(8.)),
    )
    .child(TextStyle::Text11.line(note.to_owned(), c.text_faint))
}

fn picture_tile(
    width: u32,
    height: u32,
    label: SharedString,
    c: Colours,
) -> impl IntoElement + ParentElement + Styled + use<> {
    div()
        .id("picture")
        .test_support()
        .role(Role::Image)
        .aria_label(label)
        .w(px(width as f32))
        .max_w_full()
        .h(px(height as f32))
        .flex_none()
        .relative()
        .rounded(px(6.))
        .bg(c.selected)
        .flex()
        .items_center()
        .justify_center()
}

enum Preview {
    Loading,
    Ready(Arc<RenderImage>),
    Unavailable,
}

/// A picture in a sent message. Previews decode one at a time in the background.
/// Pictures over 24 million pixels keep their tile and show the caller's error label.
pub struct Picture {
    label: SharedString,
    unavailable: SharedString,
    width: u32,
    height: u32,
    preview: Preview,
}

impl Picture {
    pub fn new(
        image: Arc<Image>,
        label: impl Into<SharedString>,
        unavailable: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::load(
            image,
            label.into(),
            unavailable.into(),
            PICTURE_WIDTH,
            PICTURE_HEIGHT,
            cx,
        )
    }

    fn load(
        image: Arc<Image>,
        label: SharedString,
        unavailable: SharedString,
        width: u32,
        height: u32,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, cx| {
            if let Preview::Ready(image) = &this.preview {
                cx.drop_image(image.clone(), None);
            }
        })
        .detach();
        let request = PreviewRequest {
            picture: cx.weak_entity(),
            image,
            width,
            height,
        };
        PreviewQueue::push(request, cx);
        Self {
            label,
            unavailable,
            width,
            height,
            preview: Preview::Loading,
        }
    }
}

struct PreviewRequest {
    picture: WeakEntity<Picture>,
    image: Arc<Image>,
    width: u32,
    height: u32,
}

#[derive(Default)]
struct PreviewQueue {
    pending: VecDeque<PreviewRequest>,
    running: bool,
}

impl Global for PreviewQueue {}

impl PreviewQueue {
    fn push(request: PreviewRequest, cx: &mut App) {
        let queue = cx.default_global::<Self>();
        queue.pending.push_back(request);
        if queue.running {
            return;
        }

        queue.running = true;
        cx.spawn(async move |cx| {
            while let Some(request) = cx.update_global::<Self, _>(|queue, _| {
                let next = queue.pending.pop_front();
                queue.running = next.is_some();
                next
            }) {
                let PreviewRequest {
                    picture,
                    image,
                    width,
                    height,
                } = request;
                if picture.upgrade().is_some() {
                    let preview = cx
                        .background_executor()
                        .spawn(async move { thumbnail(&image, width, height) })
                        .await;
                    let _ = picture.update(cx, |picture, cx| {
                        picture.preview = preview.map_or(Preview::Unavailable, Preview::Ready);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}

impl Render for Picture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let edge = match c.theme {
            Theme::Dark => Colours::new(Theme::Light).background,
            Theme::Light => c.line,
        };
        let (label, note) = match self.preview {
            Preview::Loading => (self.label.clone(), None),
            Preview::Unavailable => (
                format!("{}: {}", self.label, self.unavailable).into(),
                Some(self.unavailable.clone()),
            ),
            Preview::Ready(_) => (self.label.clone(), None),
        };
        picture_tile(self.width, self.height, label, c)
            .when_some(note, |tile, note| {
                tile.child(TextStyle::Text11.line(note, c.text_faint))
            })
            .map(|tile| match &self.preview {
                Preview::Ready(preview) => tile
                    .child(
                        img(preview.clone())
                            .size_full()
                            .rounded(px(6.))
                            .object_fit(ObjectFit::Cover),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(edge),
                    ),
                _ => tile,
            })
    }
}

fn thumbnail(source: &Image, tile_width: u32, tile_height: u32) -> Option<Arc<RenderImage>> {
    if source.bytes().len() > 32 * 1024 * 1024 {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(source.bytes()))
        .with_guessed_format()
        .ok()?;
    match reader.format()? {
        image::ImageFormat::Png
        | image::ImageFormat::Jpeg
        | image::ImageFormat::Tiff
        | image::ImageFormat::Gif
        | image::ImageFormat::WebP
        | image::ImageFormat::Bmp => {}
        _ => return None,
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    limits.check_dimensions(width, height).ok()?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 24_000_000 {
        return None;
    }
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    let orientation = decoder.orientation().ok()?;
    let decoded = DynamicImage::from_decoder(decoder).ok()?;
    let (tile_width, tile_height) = match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (tile_height, tile_width),
        _ => (tile_width, tile_height),
    };

    // Fit the tile's shape around the centre of the image before shrinking it.
    let crop_width = width.min((height * tile_width / tile_height).max(1));
    let crop_height = height.min((width * tile_height / tile_width).max(1));
    let cropped = image::imageops::crop_imm(
        &decoded,
        (width - crop_width) / 2,
        (height - crop_height) / 2,
        crop_width,
        crop_height,
    );
    let mut thumbnail = DynamicImage::ImageRgba8(image::imageops::thumbnail(
        &*cropped,
        crop_width.min(2 * tile_width),
        crop_height.min(2 * tile_height),
    ));
    thumbnail.apply_orientation(orientation);
    let mut buffer = thumbnail.into_rgba8();
    for pixel in buffer.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::testing::Hidden;
    use gpui::{
        ImageFormat, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    fn labels() -> Labels {
        Labels {
            picture: "Attached picture".into(),
            unavailable: "Cannot be shown".into(),
            remove_picture: "Remove picture".into(),
            remove_file: "Remove file".into(),
        }
    }

    fn sample(format: image::ImageFormat, width: u32, height: u32) -> Arc<Image> {
        let pixels = image::RgbImage::from_fn(width, height, |_, y| {
            if y >= height / 3 && y < height * 2 / 3 {
                image::Rgb([210, 25, 30])
            } else {
                image::Rgb([20, 120, 75])
            }
        });
        let mut bytes = Cursor::new(Vec::new());
        pixels.write_to(&mut bytes, format).unwrap();
        let kind = match format {
            image::ImageFormat::Png => ImageFormat::Png,
            image::ImageFormat::Jpeg => ImageFormat::Jpeg,
            image::ImageFormat::Tiff => ImageFormat::Tiff,
            _ => unreachable!(),
        };
        Arc::new(Image::from_bytes(kind, bytes.into_inner()))
    }

    #[test]
    fn png_jpeg_and_tiff_previews_crop_the_centre_and_reject_oversized_headers() {
        for format in [
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::Tiff,
        ] {
            let picture = sample(format, 260, 1000);
            let preview = thumbnail(&picture, 88, 56).unwrap();
            assert_eq!(preview.size(0), size(176.into(), 112.into()));
            for pixel in preview.as_bytes(0).unwrap().as_chunks::<4>().0 {
                assert!(pixel[2] > 190 && pixel[1] < 45 && pixel[0] < 50);
            }
            assert!(thumbnail(&sample(format, 8193, 1), 88, 56).is_none());
        }
    }

    #[test]
    fn jpeg_orientation_rotates_the_preview_and_keeps_original_bytes() {
        use image::{ExtendedColorType, ImageEncoder as _, codecs::jpeg::JpegEncoder};

        let pixels = image::RgbImage::from_fn(160, 160, |_, y| {
            image::Rgb(if y < 80 { [220, 30, 30] } else { [20, 130, 70] })
        });
        let mut bytes = Vec::new();
        let mut encoder = JpegEncoder::new(&mut bytes);
        encoder
            .set_exif_metadata(vec![
                b'I', b'I', 42, 0, 8, 0, 0, 0, // TIFF header
                1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, // orientation tag: rotate right
                0, 0, 0, 0,
            ])
            .unwrap();
        encoder
            .write_image(&pixels, 160, 160, ExtendedColorType::Rgb8)
            .unwrap();
        let original = Image::from_bytes(ImageFormat::Jpeg, bytes.clone());
        let preview = thumbnail(&original, 88, 56).unwrap();
        assert_eq!(original.bytes(), bytes);
        let width = preview.size(0).width.0 as usize;
        let height = preview.size(0).height.0 as usize;
        let pixels = preview.as_bytes(0).unwrap().as_chunks::<4>().0;
        assert!(pixels[height / 2 * width + width / 4][1] > 100);
        assert!(pixels[height / 2 * width + width * 3 / 4][2] > 180);
    }

    #[test]
    fn pictures_load_in_the_background_and_keep_their_space_on_failure() {
        let valid = sample(image::ImageFormat::Png, 800, 1500);
        let invalid = Arc::new(Image::from_bytes(ImageFormat::Png, b"broken".to_vec()));
        let mut picture = None;
        let mut hidden = Hidden::layout(Theme::Light, 270., 100., |_, cx| {
            let view = cx.new(|cx| {
                let state = Picture::new(valid, "Screenshot", "Cannot be shown", cx);
                assert!(matches!(state.preview, Preview::Loading));
                state
            });
            picture = Some(view.clone());
            let broken =
                cx.new(|cx| Picture::new(invalid, "Broken picture", "Cannot be shown", cx));
            cx.new(|_| PicturePair(view, broken)).into()
        });
        let picture = picture.unwrap();
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let shown = window.find_by_label("Screenshot");
            assert_eq!(shown.role(), Some(Role::Image));
            assert_eq!(shown.bounds().size, size(px(126.), px(80.)));
            let Preview::Ready(preview) = &picture.read(cx).preview else {
                panic!("expected a ready picture");
            };
            assert_eq!(preview.size(0).width, 252.into());
            let shown = window.find_by_label("Broken picture: Cannot be shown");
            assert_eq!(shown.role(), Some(Role::Image));
            assert_eq!(shown.bounds().size, size(px(126.), px(80.)));
        });
    }

    struct PicturePair(Entity<Picture>, Entity<Picture>);

    impl Render for PicturePair {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .gap_1()
                .child(self.0.clone())
                .child(self.1.clone())
        }
    }

    struct FileTile {
        tile: Tile,
        removed: Rc<Cell<usize>>,
    }

    impl Render for FileTile {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let removed = self.removed.clone();
            div().id("files").tab_group().child(self.tile.draw(
                1,
                &labels(),
                false,
                move |_, _, _| removed.set(removed.get() + 1),
                cx,
            ))
        }
    }

    #[test]
    fn file_tile_keeps_its_size_and_full_name_and_has_a_removable_button() {
        let long = format!("{}.pdf", "form-texts-".repeat(12));
        let removed = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Dark, 250., 100., |_, cx| {
            cx.new(|cx| FileTile {
                tile: Tile::new(
                    Attachment::File(AttachedFile::new(&long, "240 KB")),
                    0,
                    &labels(),
                    cx,
                ),
                removed: removed.clone(),
            })
            .into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let tile = window.find(("attachment", 0_usize)).bounds();
            let file = window.find_by_label(&format!("{long}, 240 KB"));
            assert_eq!(file.role(), Some(Role::Group));
            assert_eq!(file.bounds().size, size(px(164.), px(56.)));
            assert_eq!(file.bounds().origin - tile.origin, point(px(0.), px(8.)));
            let name = format!("Remove file {long}");
            let remove = window.find_by_label(&name);
            assert_eq!(remove.role(), Some(Role::Button));
            assert_eq!(remove.bounds().size, size(px(18.), px(18.)));
            assert_eq!(
                remove.bounds().origin - tile.origin,
                point(px(154.), px(0.))
            );
            window.press("tab", cx);
            assert_eq!(window.find_by_label(&name).focused(), Some(true));
            window.press("space", cx);
            window.click("remove-attachment", cx);
            assert_eq!(removed.get(), 2);
        });
    }
}
