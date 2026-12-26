//! Attachment chips and small previews.

use super::MessageBox;
use crate::look::{Theme, colours};
use gpui_kit::{
    Context, Image, IntoElement, MouseButton, ObjectFit, RenderImage, Role, StyledImage, Task,
    Window,
    base::{Button, TestSupportExt as _},
    div, img,
    prelude::*,
    px,
};
use std::{path::PathBuf, sync::Arc};

const WIDTH: u32 = 88;
const HEIGHT: u32 = 56;
const RADIUS: f32 = 6.;

pub(super) struct Attachment {
    pub(super) id: usize,
    pub(super) content: Content,
}

pub(super) enum Content {
    Picture {
        original: Arc<Image>,
        preview: Preview,
        _load: Task<()>,
    },
    File(PathBuf),
}

pub(super) enum Preview {
    Loading,
    Ready(Arc<RenderImage>),
    Unavailable,
}

impl Attachment {
    pub(super) fn picture(id: usize, original: Arc<Image>, cx: &Context<MessageBox>) -> Self {
        let source = original.clone();
        let decode = cx
            .background_executor()
            .spawn(async move { thumbnail(&source) });
        let load = cx.spawn(async move |this, cx| {
            let preview = decode.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Attachment {
                    content: Content::Picture { preview: slot, .. },
                    ..
                }) = this.attachments.iter_mut().find(|item| item.id == id)
                {
                    *slot = preview.map_or(Preview::Unavailable, Preview::Ready);
                    cx.notify();
                }
            });
        });
        Self {
            id,
            content: Content::Picture {
                original,
                preview: Preview::Loading,
                _load: load,
            },
        }
    }

    pub(super) fn drop_preview(&self, window: &mut Window) {
        if let Content::Picture {
            preview: Preview::Ready(preview),
            ..
        } = &self.content
        {
            let _ = window.drop_image(preview.clone());
        }
    }

    pub(super) fn render(&self, number: usize, cx: &Context<MessageBox>) -> impl IntoElement {
        let palette = colours(cx);
        let id = self.id;
        let (content, remove_label) = match &self.content {
            Content::Picture { preview, .. } => (
                div()
                    .w(px(WIDTH as f32))
                    .h(px(HEIGHT as f32))
                    .relative()
                    .rounded(px(RADIUS))
                    .bg(palette.selected)
                    .flex()
                    .items_center()
                    .justify_center()
                    .map(|tile| match preview {
                        Preview::Ready(preview) => tile
                            .child(
                                img(preview.clone())
                                    .size_full()
                                    .rounded(px(RADIUS))
                                    .object_fit(ObjectFit::Cover),
                            )
                            .when(palette.theme == Theme::Light, |tile| {
                                tile.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .rounded(px(RADIUS))
                                        .border_1()
                                        .border_color(palette.line),
                                )
                            }),
                        Preview::Loading => tile.child("Picture"),
                        Preview::Unavailable => {
                            let label = "Cannot be shown";
                            tile.child(
                                div()
                                    .id("preview-error")
                                    .test_support()
                                    .role(Role::Label)
                                    .aria_label(label)
                                    .child(label),
                            )
                        }
                    }),
                format!("Remove picture {number}"),
            ),
            Content::File(path) => {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                (
                    div()
                        .w(px(164.))
                        .h(px(HEIGHT as f32))
                        .rounded(px(RADIUS))
                        .bg(palette.selected)
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .px(px(14.))
                        .child(
                            div()
                                .w(px(12.))
                                .h(px(16.))
                                .flex_none()
                                .border_1()
                                .border_color(palette.text)
                                .rounded(px(1.)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(name.to_string()))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(palette.text_quiet)
                                        .child("File path"),
                                ),
                        ),
                    format!("Remove file {name}"),
                )
            }
        };

        div()
            .id(("attachment", id))
            .test_support()
            .relative()
            .flex_none()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(content)
            .child(
                Button::new("remove-attachment")
                    .accessibility_label(remove_label)
                    .on_click(cx.listener(move |this, _, window, cx| this.remove(id, window, cx)))
                    .absolute()
                    .top(px(-8.))
                    .right(px(-8.))
                    .size(px(18.))
                    .rounded_full()
                    .bg(palette.main_button)
                    .text_color(palette.main_button_text)
                    .text_size(px(16.))
                    .line_height(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child("×"),
            )
    }
}

fn thumbnail(source: &Image) -> Option<Arc<RenderImage>> {
    let decoded = image::load_from_memory(source.bytes()).ok()?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return None;
    }

    // Crop from the centre before shrinking, so the preview fills the tile.
    let width_for_height = u64::from(height) * u64::from(WIDTH) / u64::from(HEIGHT);
    let (crop_width, crop_height) = if u64::from(width) > width_for_height {
        (width_for_height.max(1) as u32, height)
    } else {
        let height_for_width = u64::from(width) * u64::from(HEIGHT) / u64::from(WIDTH);
        (width, height_for_width.max(1) as u32)
    };
    let cropped = decoded.crop_imm(
        (width - crop_width) / 2,
        (height - crop_height) / 2,
        crop_width,
        crop_height,
    );

    // Keep only a 2× preview on the UI thread and in the texture atlas.
    let mut buffer = cropped
        .thumbnail_exact(crop_width.min(2 * WIDTH), crop_height.min(2 * HEIGHT))
        .into_rgba8();
    for pixel in buffer.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}
