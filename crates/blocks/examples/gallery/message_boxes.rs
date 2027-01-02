use super::{app::Example, drawings::Drawing};
use essorun_blocks::{
    attachments::{self, AttachedFile, Attachment, Picture},
    checkbox::Checkbox,
    choice::Choice,
    comment_box::{self, CommentBox, CommentEvent},
    look::{Colours, Icon, Theme},
    message_box::{self, Draft, Layout, MessageBox, MessageEvent, TerminalBox},
    queued_message::QueuedMessage,
    row_button::RowButton,
};
use gpui_kit::{
    App, AppContext as _, Context, Image, ImageFormat, IntoElement, ParentElement, Render, Styled,
    Window, div, px,
};
use std::{io::Cursor, sync::Arc};

const INVOICES: &str = "Show the right month on the invoices page for customers in New York.";
const FORM: &str = "The Send button is red. Make it look like the one in the second picture. The texts are in the file.";
const TASK: &str = "Run the tests. If one fails, find out why and fix it.";
const COMMENT: &str = "Read this number from the settings, please.";

pub fn examples(window: &mut Window, cx: &mut App) -> Vec<Example> {
    let light = Colours::new(Theme::Light);
    let form = sample_picture(Some(light.text));
    let sent = cx.new(|cx| {
        Picture::new(
            sample_picture(None),
            "Form screenshot",
            "Cannot be shown",
            cx,
        )
    });
    let footer = cx.new(|_| TaskChoices);
    let terminal = cx.new(|_| TerminalChoices(true));
    let comment = cx.new(|cx| {
        let mut comment = CommentBox::new(
            "comment",
            "Line comment",
            "Comment",
            comment_labels(),
            window,
            cx,
        );
        comment.set_text(COMMENT, window, cx);
        comment
    });
    let empty_comment = cx.new(|cx| {
        CommentBox::new(
            "empty-comment",
            "Line comment",
            "Comment",
            comment_labels(),
            window,
            cx,
        )
    });
    for comment in [&comment, &empty_comment] {
        window
            .subscribe(comment, cx, |view, event, window, cx| match event {
                CommentEvent::Send(_) => view.update(cx, |this, cx| this.sent(window, cx)),
                CommentEvent::Cancel(_) => {
                    view.update(cx, |this, cx| this.set_text("", window, cx))
                }
                CommentEvent::Changed => {}
            })
            .detach();
    }

    let mut sample = |name, drawing, width, layout, draft, enabled| {
        let message = cx.new(|cx| {
            let placeholder = if matches!(layout, Layout::Task(_)) {
                "Task"
            } else {
                "Write to Codex"
            };
            let mut message = MessageBox::new(
                name,
                layout,
                "Message",
                placeholder,
                message_labels(),
                window,
                cx,
            );
            message.set_draft(draft, window, cx);
            message.set_send_enabled(enabled, cx);
            message
        });
        window
            .subscribe(&message, cx, |view, event, window, cx| match event {
                MessageEvent::Send(_) | MessageEvent::Queue(_) => {
                    view.update(cx, |this, cx| this.sent(window, cx))
                }
                MessageEvent::AddAttachment => view.update(cx, |this, cx| {
                    this.add_attachment(form_file(), cx);
                }),
                MessageEvent::Changed | MessageEvent::Removed(_) | MessageEvent::Stop => {}
            })
            .detach();
        Example::new(name, drawing, move |_, _| {
            div().w(px(width)).child(message.clone())
        })
    };
    let text = |s: &str| Draft {
        text: s.into(),
        ..Draft::default()
    };

    let mut examples = vec![
        sample(
            "Empty, wide",
            Some(Drawing::Part("message-box/width-wide")),
            710.,
            Layout::Conversation,
            Draft::default(),
            true,
        ),
        sample(
            "Empty, narrow",
            Some(Drawing::Part("message-box/width-narrow")),
            556.,
            Layout::Conversation,
            Draft::default(),
            true,
        ),
        sample(
            "Ready to send",
            None,
            710.,
            Layout::Conversation,
            text(FORM),
            true,
        ),
        sample(
            "Pictures and file",
            Some(Drawing::Screen(
                "message-with-pictures-and-a-file",
                497,
                734,
                710,
                112,
            )),
            710.,
            Layout::Conversation,
            Draft {
                text: FORM.into(),
                attachments: vec![
                    Attachment::Picture(sample_picture(Some(light.failed))),
                    Attachment::Picture(form),
                    form_file(),
                ],
            },
            true,
        ),
        Example::view(
            "Picture in a message",
            Drawing::Screen("message-with-pictures-and-a-file", 567, 112, 126, 80),
            sent,
        ),
        sample(
            "New message",
            Some(Drawing::Screen(
                "new-session-choose-model-and-reasoning",
                497,
                282,
                710,
                96,
            )),
            710.,
            Layout::Expanded,
            text(INVOICES),
            true,
        ),
        sample(
            "Task",
            Some(Drawing::Screen("new-job", 532, 138, 640, 108)),
            640.,
            Layout::Task(footer.into()),
            text(TASK),
            true,
        ),
        Example::new("A message that waits", None, |_, _| waiting("Waits", None)),
        Example::new("A message that did not come back", None, |_, _| {
            waiting("Not confirmed", Some("Try again"))
        }),
        Example::new(
            "Terminal",
            Drawing::Screen("new-session-terminal", 497, 282, 710, 40),
            move |_, _| {
                div().w(px(710.)).child(TerminalBox::new(
                    "terminal",
                    terminal.clone(),
                    "Open",
                    true,
                    |_, _, _| {},
                ))
            },
        ),
        Example::new(
            "Comment",
            Drawing::Screen("changed-files", 980, 328, 440, 74),
            move |_, _| div().w(px(440.)).child(comment.clone()),
        ),
        Example::new("Empty comment", None, move |_, _| {
            div().w(px(440.)).child(empty_comment.clone())
        }),
    ];
    examples.extend([
        sample(
            "Sending blocked",
            None,
            710.,
            Layout::Conversation,
            text(INVOICES),
            false,
        ),
        sample(
            "Long text and filename",
            None,
            556.,
            Layout::Conversation,
            Draft {
                text: format!("{FORM}\n").repeat(11),
                attachments: vec![Attachment::File(AttachedFile::new(
                    format!("{}.pdf", "form-texts-".repeat(12)),
                    "240 KB",
                ))],
            },
            true,
        ),
        sample(
            "Keyboard focus (Tab into the field)",
            None,
            556.,
            Layout::Conversation,
            text(FORM),
            true,
        ),
    ]);
    examples
}

fn waiting(state: &'static str, retry: Option<&'static str>) -> impl IntoElement {
    let text = "Also translate the error messages, please.";
    let row = QueuedMessage::new("waits", state, text)
        .on_edit("Edit waiting message", |_, _, _| {})
        .on_remove("Remove waiting message", |_, _, _| {});
    div().w(px(556.)).child(match retry {
        Some(label) => row.detail("2 files").on_retry(label, |_, _, _| {}),
        None => row,
    })
}

fn form_file() -> Attachment {
    Attachment::File(AttachedFile::new("form-texts.pdf", "240 KB"))
}

fn message_labels() -> message_box::Labels {
    message_box::Labels {
        add_attachment: "Add attachment".into(),
        send: "Send message".into(),
        shelf: "Attachments".into(),
        attachments: attachments::Labels {
            picture: "Attached picture".into(),
            unavailable: "Cannot be shown".into(),
            remove_picture: "Remove picture".into(),
            remove_file: "Remove file".into(),
        },
    }
}

fn comment_labels() -> comment_box::Labels {
    comment_box::Labels {
        cancel: "Cancel".into(),
        send: "Send".into(),
    }
}

struct TaskChoices;

impl Render for TaskChoices {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_wrap().gap(px(4.)).children(
            [
                ("shop", Icon::Folder),
                ("VPS", Icon::Server),
                ("Codex", Icon::Agent),
                ("GPT-6.3-Astra", Icon::Cube),
                ("High", Icon::Effort),
                ("Workspace access", Icon::Lock),
            ]
            .into_iter()
            .map(|(label, icon)| Choice::new(label, label).icon(icon).on_click(|_, _, _| {})),
        )
    }
}

struct TerminalChoices(bool);

impl Render for TerminalChoices {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row_button = |label, icon| {
            RowButton::new(label, label)
                .icon(icon)
                .open(false)
                .on_click(|_, _, _| {})
        };
        let view = cx.weak_entity();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(18.))
            .child(row_button("shop", Icon::Folder))
            .child(row_button("VPS", Icon::Server))
            .child(
                Checkbox::new("worktree", "New worktree")
                    .selected(self.0)
                    .on_change(move |checked, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.0 = *checked;
                            cx.notify();
                        });
                    }),
            )
            .child(div().w(px(20.5)).flex_none())
            .child(row_button("Claude Code", Icon::Agent))
            .child(
                RowButton::new("model", "Opus 5.6")
                    .detail("High")
                    .open(false)
                    .on_click(|_, _, _| {}),
            )
            .child(row_button("Accept edits", Icon::Lock))
    }
}

fn sample_picture(button: Option<gpui_kit::Rgba>) -> Arc<Image> {
    let c = Colours::new(Theme::Light);
    let (width, height) = if button.is_some() {
        (176, 112)
    } else {
        (252, 160)
    };
    let mut pixels = image::RgbImage::new(width, height);
    for (x, y, pixel) in pixels.enumerate_pixels_mut() {
        let (x, y) = (x * 100 / width, y * 100 / height);
        let ink = match (x, y) {
            (10..52, 16..24) => c.text_quiet,
            (10..90, 33..43 | 49..59) if button.is_some() => c.selected,
            (10..40, 67..86) if button.is_some() => button.unwrap(),
            (10..90, 31 | 45 | 50 | 64) | (10..43, 69 | 83) => c.text_faint,
            (10 | 89, 32..45 | 51..64) | (10 | 42, 70..83) => c.text_faint,
            _ => c.background,
        };
        *pixel = image::Rgb([ink.r, ink.g, ink.b].map(|channel| (channel * 255.).round() as u8));
    }
    let mut png = Cursor::new(Vec::new());
    pixels
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("encode sample form");
    Arc::new(Image::from_bytes(ImageFormat::Png, png.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_blocks::testing::Hidden;
    use gpui_kit::{
        Role,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    #[test]
    fn task_and_terminal_use_the_drawn_controls_with_room_for_their_text() {
        let mut task = Hidden::layout(Theme::Dark, 616., 100., |_, cx| {
            cx.new(|_| TaskChoices).into()
        });
        task.update(|window, cx| {
            window.render_frame(cx);
            for (name, width) in [("VPS", 66.83), ("Codex", 78.83), ("High", 68.67)] {
                let control = window.find_by_label(name);
                assert_eq!(control.role(), Some(Role::Button));
                assert!((control.bounds().size.width - px(width)).abs() <= px(1.));
                assert_eq!(control.bounds().origin.y, px(0.));
            }
        });

        let mut terminal = Hidden::layout(Theme::Light, 622., 100., |_, cx| {
            cx.new(|_| TerminalChoices(true)).into()
        });
        terminal.update(|window, cx| {
            window.render_frame(cx);
            let model = window.find_by_label("Opus 5.6, High");
            assert!((model.bounds().size.width - px(91.5)).abs() <= px(1.));
            assert_eq!(model.bounds().origin.y, px(0.));
            let worktree = window.find_by_label("New worktree");
            assert_eq!(worktree.role(), Some(Role::CheckBox));
            assert_eq!(worktree.checked(), Some(true));
            window.click("worktree", cx);
            assert_eq!(window.find_by_label("New worktree").checked(), Some(false));
        });
    }
}
