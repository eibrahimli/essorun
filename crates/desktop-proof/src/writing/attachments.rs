//! Attachment chips and small previews.

use super::MessageBox;
use crate::look::colours;
use gpui_kit::{
    Context, Image, IntoElement, ObjectFit, RenderImage, StyledImage, Task, Window, base::Button,
    div, img, prelude::*, px,
};
use std::{path::PathBuf, sync::Arc};

const WIDTH: f32 = 88.;
const HEIGHT: f32 = 56.;

pub(super) struct Attachment {
    pub(super) id: usize,
    pub(super) content: Content,
}

pub(super) enum Content {
    Picture {
        original: Arc<Image>,
        preview: Option<Arc<RenderImage>>,
        _load: Task<()>,
    },
    File(PathBuf),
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
                    *slot = preview;
                    cx.notify();
                }
            });
        });
        Self {
            id,
            content: Content::Picture {
                original,
                preview: None,
                _load: load,
            },
        }
    }

    pub(super) fn original(&self) -> Option<&Arc<Image>> {
        match &self.content {
            Content::Picture { original, .. } => Some(original),
            Content::File(_) => None,
        }
    }

    pub(super) fn take_original(self, window: &mut Window) -> Option<Arc<Image>> {
        match self.content {
            Content::Picture {
                original, preview, ..
            } => {
                if let Some(preview) = preview {
                    let _ = window.drop_image(preview);
                }
                Some(original)
            }
            Content::File(_) => None,
        }
    }

    pub(super) fn render(&self, cx: &Context<MessageBox>) -> impl IntoElement {
        let palette = colours(cx);
        let id = self.id;
        let (content, remove_label) = match &self.content {
            Content::Picture { preview, .. } => (
                div()
                    .w(px(WIDTH))
                    .h(px(HEIGHT))
                    .overflow_hidden()
                    .rounded(px(6.))
                    .bg(palette.selected)
                    .flex()
                    .items_center()
                    .justify_center()
                    .map(|tile| match preview {
                        Some(preview) => tile.child(
                            img(preview.clone())
                                .size_full()
                                .object_fit(ObjectFit::Cover),
                        ),
                        None => tile.child("Picture"),
                    }),
                format!("Remove picture {}", id + 1),
            ),
            Content::File(path) => {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                (
                    div()
                        .w(px(164.))
                        .h(px(HEIGHT))
                        .rounded(px(6.))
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
            .relative()
            .flex_none()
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
    // Keep only a 2× preview on the UI thread and in the texture atlas.
    let mut buffer = decoded.thumbnail(176, 112).into_rgba8();
    for pixel in buffer.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}
