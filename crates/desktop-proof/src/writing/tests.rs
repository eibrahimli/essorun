use super::*;
use crate::look;
use gpui_kit::{
    App, ClipboardItem, ElementInputHandler, ExternalPaths, ImageFormat, InputHandler,
    TestAppContext, WindowHandle,
    base::Root,
    size,
    test::{TestInput, TestQueryExt as _, TestWindowExt as _},
};
use std::{cell::RefCell, io::Cursor, path::PathBuf, rc::Rc, time::Instant};

pub(super) const LETTERS: &str = "ə ğ ş ı İ ö ç ü ß  •  zażółć gęślą jaźń  •  z\u{307}  •  tiếng Việt\n\
    Привет  •  Γεια σου\n\
    العربية\n\
    עברית\n\
    中文  •  日本語  •  한글  •  👍🏽 👩‍👩‍👧‍👦";

struct Page {
    composer: Entity<MessageBox>,
    _subscription: Subscription,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(Button::new("before").h(px(24.)).child("Before"))
            .child(self.composer.clone())
            .child(Button::new("after").h(px(24.)).child("After"))
    }
}

struct Fixture {
    window: WindowHandle<Root>,
    composer: Entity<MessageBox>,
    text: Entity<TextareaState>,
    sent: Rc<RefCell<Vec<Message>>>,
}

impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        cx.update(|cx| {
            gpui_kit::init(cx);
            look::init(Theme::Dark, cx);
            init(cx);
        });
        let sent = Rc::new(RefCell::new(Vec::new()));
        let mut composer = None;
        let window = cx.open_window(size(px(770.), px(450.)), |window, cx| {
            let input = cx.new(|cx| MessageBox::new("Write to Codex", window, cx));
            composer = Some(input.clone());
            let sent = sent.clone();
            let page = cx.new(|cx| Page {
                _subscription: cx.subscribe(&input, move |_, _, message, _| {
                    sent.borrow_mut().push(message.clone());
                }),
                composer: input,
            });
            Root::new(page, window, cx)
        });
        let composer = composer.unwrap();
        let text = cx.update(|cx| composer.read(cx).text.clone());
        let fixture = Self {
            window,
            composer,
            text,
            sent,
        };
        fixture.in_window(cx, |window, cx| {
            window.render_frame(cx);
            window.click("input-state", cx);
        });
        fixture
    }

    fn in_window(&self, cx: &mut TestAppContext, action: impl FnOnce(&mut Window, &mut App)) {
        cx.update_window(self.window.into(), |_, window, cx| action(window, cx))
            .unwrap();
    }

    fn value(&self, cx: &App) -> SharedString {
        self.text.read(cx).value()
    }

    fn select(&self, range: std::ops::Range<usize>, cx: &mut App) {
        self.text
            .update(cx, |state, cx| state.set_selected_range(range, cx));
    }

    fn handler(&self, cx: &App) -> ElementInputHandler<TextareaState> {
        ElementInputHandler::new(self.text.read(cx).input_bounds(), self.text.clone())
    }

    fn input<'a>(&self, window: &'a mut Window, cx: &App) -> TestInput<'a> {
        TestInput::new(self.handler(cx), window)
    }
}

#[gpui_kit::test]
fn return_sends_only_a_nonempty_draft_and_keeps_focus(cx: &mut TestAppContext) {
    let test = Fixture::new(cx);
    test.in_window(cx, |window, cx| {
        assert_eq!(window.find_by_label("Send message").disabled(), Some(true));
        window.press("enter", cx);
        window.input("   ", cx);
        window.press("enter", cx);
        assert_eq!(test.value(cx), "   ");
        assert_eq!(window.find_by_label("Send message").disabled(), Some(true));
    });
    assert!(test.sent.borrow().is_empty());
    test.in_window(cx, |window, cx| {
        window.input("One", cx);
        window.press("shift-enter", cx);
        window.input("Two", cx);
        window.press("alt-enter", cx);
        window.input("Three", cx);
        assert_eq!(test.value(cx), "   One\nTwo\nThree");
        assert_ne!(window.find_by_label("Send message").disabled(), Some(true));

        window.press("enter", cx);
        assert_eq!(test.value(cx), "");
        assert_eq!(window.find_by_label("Message").focused(), Some(true));
        window.press("cmd-z", cx);
        assert_eq!(test.value(cx), "");

        window.input("Another", cx);
        window.click("send-message", cx);
        assert_eq!(test.value(cx), "");
        assert_eq!(window.find_by_label("Message").focused(), Some(true));
    });
    let sent = test.sent.borrow();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].text, "   One\nTwo\nThree");
    assert_eq!(sent[1].text, "Another");
}

#[gpui_kit::test]
fn keyboard_traversal_and_accessible_names(cx: &mut TestAppContext) {
    let test = Fixture::new(cx);
    test.in_window(cx, |window, cx| {
        assert_eq!(
            window.find_by_label("Message").role(),
            Some(Role::MultilineTextInput)
        );
        let add = window.find_by_label("Add attachment");
        assert_eq!(add.role(), Some(Role::Button));
        assert_eq!(add.disabled(), Some(true));
        assert_eq!(
            window.find_by_label("Send message").role(),
            Some(Role::Button)
        );
        window.click("add-attachment", cx);
        assert_eq!(test.value(cx), "");

        window.press("tab", cx);
        assert_eq!(window.find("after").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find_by_label("Message").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find("before").focused(), Some(true));
        window.press("tab", cx);
        window.input("A draft", cx);
        window.press("escape", cx);
        assert_eq!(test.value(cx), "A draft");

        window.press("tab", cx);
        assert_eq!(window.find_by_label("Send message").focused(), Some(true));
        window.press("enter", cx);
        assert_eq!(window.find_by_label("Message").focused(), Some(true));
    });
    assert_eq!(test.sent.borrow()[0].text, "A draft");
}

#[gpui_kit::test]
fn box_grows_to_ten_visual_rows_and_keeps_the_buttons_below_the_text(cx: &mut TestAppContext) {
    let test = Fixture::new(cx);
    test.in_window(cx, |window, cx| {
        let bounds = |window: &Window| window.find("message-box").bounds();
        assert_eq!(bounds(window).size, size(px(710.), px(46.)));
        assert_eq!(
            window.find("send-message").bounds().size,
            size(px(26.), px(24.))
        );

        test.input(window, cx).commit_text(&"word ".repeat(35), cx);
        assert!(test.text.read(cx).display_map().wrap_row_count() > 1);
        assert!(bounds(window).size.height > px(46.));

        window.press("cmd-a", cx);
        test.input(window, cx)
            .commit_text(&"A line\n".repeat(25), cx);
        let full = bounds(window);
        let text = test.text.read(cx);
        assert_eq!(text.input_bounds().size.height, px(180.));
        assert!(text.content_height_f64() > 180.);
        let button = window.find("send-message").bounds();
        assert_eq!(button.bottom(), full.bottom() - px(11.));
        assert_eq!(
            window.find("add-attachment").bounds().bottom(),
            button.bottom()
        );

        window.press("cmd-down", cx);
        assert!(test.text.read(cx).scroll_y_f64() < 0.);
        window.press("cmd-up", cx);
        assert_eq!(test.text.read(cx).scroll_y_f64(), 0.);
        assert_eq!(bounds(window), full);
        assert_eq!(window.find("send-message").bounds(), button);
    });
}

#[gpui_kit::test]
fn unicode_text_survives_copy_cut_paste_and_history(cx: &mut TestAppContext) {
    let test = Fixture::new(cx);
    test.in_window(cx, |window, cx| {
        test.input(window, cx).commit_text(LETTERS, cx);
        assert_eq!(test.value(cx), LETTERS);
        window.press("cmd-a", cx);
        window.press("cmd-c", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(LETTERS)
        );
        window.press("cmd-x", cx);
        assert_eq!(test.value(cx), "");
        window.press("cmd-z", cx);
        assert_eq!(test.value(cx), LETTERS);
        window.press("cmd-shift-z", cx);
        assert_eq!(test.value(cx), "");
        window.press("cmd-v", cx);
        assert_eq!(test.value(cx), LETTERS);
        window.press("enter", cx);
    });
    assert_eq!(test.sent.borrow()[0].text, LETTERS);
}

#[gpui_kit::test]
fn arrows_edit_and_select_whole_clusters(cx: &mut TestAppContext) {
    let test = Fixture::new(cx);
    test.in_window(cx, |window, cx| {
        for cluster in ["z\u{307}", "ế", "한", "한", "👍🏽", "👩‍👩‍👧‍👦"]
        {
            let value = format!("a{cluster}b");
            let cluster_end = value.len() - 1;
            test.text
                .update(cx, |state, cx| state.set_value(value.clone(), window, cx));
            test.select(cluster_end..cluster_end, cx);
            window.press("left", cx);
            assert_eq!(test.text.read(cx).cursor(), 1);
            window.press("right", cx);
            assert_eq!(test.text.read(cx).cursor(), cluster_end);
            window.press("shift-left", cx);
            assert_eq!(test.text.read(cx).selected_value(), cluster);
            window.press("cmd-c", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(cluster)
            );
            test.select(cluster_end..cluster_end, cx);
            window.press("backspace", cx);
            assert_eq!(test.value(cx), "ab");
            window.press("cmd-z", cx);
            assert_eq!(test.value(cx), value);
            test.select(1..1, cx);
            window.press("delete", cx);
            assert_eq!(test.value(cx), "ab");
        }
    });
}

#[gpui_kit::test]
fn word_movement_and_logical_arrows_in_rtl_text(cx: &mut TestAppContext) {
    let test = Fixture::new(cx);
    test.in_window(cx, |window, cx| {
        for word in ["z\u{307}aba", "tiếng", "👍🏽", "👩‍👩‍👧‍👦"] {
            test.text.update(cx, |state, cx| {
                state.set_value(format!("  {word} "), window, cx);
            });
            window.press("alt-right", cx);
            assert_eq!(test.text.read(cx).cursor(), 2 + word.len());
            window.press("alt-shift-left", cx);
            assert_eq!(test.text.read(cx).selected_value(), word);
        }
        for cluster in ["שָׁ", "عَ"] {
            test.text.update(cx, |state, cx| {
                state.set_value(format!("{cluster}{cluster}"), window, cx)
            });
            // The engine follows logical order in an LTR interface.
            window.press("right", cx);
            assert_eq!(test.text.read(cx).cursor(), cluster.len());
            window.press("shift-right", cx);
            assert_eq!(test.text.read(cx).selected_value(), cluster);
            window.press("backspace", cx);
            assert_eq!(test.value(cx), cluster);
        }
    });
}

#[gpui_kit::test]
fn marked_text_blocks_send_and_accepts_middle_and_dictation_replacements(cx: &mut TestAppContext) {
    let test = Fixture::new(cx);
    test.in_window(cx, |window, cx| {
        test.input(window, cx)
            .compose_text(None, "ni", Some(2..2), cx);
        assert_eq!(test.input(window, cx).marked_text_range(cx), Some(0..2));
        assert_eq!(window.find_by_label("Send message").disabled(), Some(true));
        window.press("enter", cx);
        window.press("shift-enter", cx);
        window.press("alt-enter", cx);
        assert_eq!(test.value(cx), "ni");
    });
    assert!(test.sent.borrow().is_empty());
    test.in_window(cx, |window, cx| {
        let mut input = test.input(window, cx);
        input.compose_text(None, "你好", Some(1..2), cx);
        assert_eq!(input.selected_text_range(cx).unwrap().range, 1..2);
        input.commit_text("你好", cx);
        assert_eq!(input.marked_text_range(cx), None);
        window.press("enter", cx);
    });
    assert_eq!(test.sent.borrow()[0].text, "你好");
    test.in_window(cx, |window, cx| {
        test.input(window, cx).commit_text("👍🏽 went home", cx);
        // TestInput commits the dictation. AppKit can then correct a committed
        // UTF-16 range directly through the same handler.
        test.handler(cx)
            .replace_text_in_range(Some(5..9), "walked", window, cx);
        assert_eq!(test.value(cx), "👍🏽 walked home");

        let mut input = test.input(window, cx);
        input.compose_text(Some(5..11), "かえ", Some(2..2), cx);
        assert_eq!(input.marked_text_range(cx), Some(5..7));
        input.commit_text("帰った", cx);
        assert_eq!(test.value(cx), "👍🏽 帰った home");

        test.select(0..0, cx);
        let mut input = test.input(window, cx);
        input.compose_text(None, "e", Some(1..1), cx);
        input.compose_text(None, "é", Some(1..1), cx);
        input.unmark_text(cx);
        assert_eq!(test.value(cx), "é👍🏽 帰った home");
    });
}

pub(super) fn picture(format: ImageFormat, width: u32, height: u32, colour: [u8; 3]) -> Image {
    let encoding = match format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Tiff => image::ImageFormat::Tiff,
        _ => unreachable!("only the three screenshot formats are tested"),
    };
    let buffer = image::RgbImage::from_pixel(width, height, image::Rgb(colour));
    let mut bytes = Cursor::new(Vec::new());
    buffer.write_to(&mut bytes, encoding).unwrap();
    Image::from_bytes(format, bytes.into_inner())
}

#[gpui_kit::test]
fn pasting_images_keeps_the_text_and_sends_only_remaining_originals(cx: &mut TestAppContext) {
    let pictures = [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Tiff]
        .map(|format| picture(format, 88, 56, [224, 88, 30]));
    let test = Fixture::new(cx);
    test.in_window(cx, |window, cx| {
        window.input("Draft", cx);
        window.press("cmd-a", cx);
        for picture in &pictures {
            cx.write_to_clipboard(ClipboardItem::new_image(picture));
            window.press("cmd-v", cx);
        }
        assert_eq!(test.value(cx), "Draft");
        assert_eq!(test.text.read(cx).selected_value(), "Draft");
        assert_eq!(window.find("message-box").bounds().size.height, px(112.));
    });
    cx.run_until_parked();
    test.in_window(cx, |window, cx| {
        for attachment in &test.composer.read(cx).attachments {
            let Content::Picture { preview, .. } = &attachment.content else {
                panic!("expected picture");
            };
            assert_eq!(
                preview.as_ref().unwrap().size(0),
                size(176.into(), 112.into())
            );
        }
        let remove = window.find_by_label("Remove picture 2");
        assert_eq!(remove.role(), Some(Role::Button));
        window
            .within(("attachment", 1_usize))
            .click("remove-attachment", cx);
        window.press("enter", cx);
        assert!(test.composer.read(cx).attachments.is_empty());
    });
    let sent = test.sent.borrow();
    assert_eq!(sent[0].text, "Draft");
    assert_eq!(
        sent[0]
            .pictures
            .iter()
            .map(|image| image.as_ref())
            .collect::<Vec<_>>(),
        [&pictures[0], &pictures[2]]
    );
}

#[gpui_kit::test]
fn picture_only_and_mixed_clipboards(cx: &mut TestAppContext) {
    let test = Fixture::new(cx);
    let picture = picture(ImageFormat::Png, 8, 8, [224, 88, 30]);
    test.in_window(cx, |window, cx| {
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![picture.clone().into(), String::from("Caption").into()],
        });
        window.press("cmd-v", cx);
        assert_eq!(test.value(cx), "Caption");
        assert!(test.composer.read(cx).attachments.is_empty());

        window.press("cmd-a", cx);
        window.press("backspace", cx);
        cx.write_to_clipboard(ClipboardItem::new_image(&picture));
        window.press("cmd-v", cx);
        assert_ne!(window.find_by_label("Send message").disabled(), Some(true));
        window.press("enter", cx);
        assert!(test.composer.read(cx).attachments.is_empty());
    });
    let sent = test.sent.borrow();
    assert!(sent[0].text.is_empty());
    assert_eq!(sent[0].pictures[0].as_ref(), &picture);
}

#[gpui_kit::test]
fn finder_paths_become_removable_file_chips(cx: &mut TestAppContext) {
    let test = Fixture::new(cx);
    test.in_window(cx, |window, cx| {
        let path = PathBuf::from("/example/form-texts.pdf");
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![
                ClipboardEntry::ExternalPaths(ExternalPaths([path.clone()].into_iter().collect())),
                String::from("form-texts.pdf").into(),
            ],
        });
        window.press("cmd-v", cx);
        assert_eq!(test.value(cx), "");
        assert!(matches!(
            &test.composer.read(cx).attachments[0].content,
            Content::File(actual) if *actual == path
        ));
        assert_eq!(window.find_by_label("Send message").disabled(), Some(true));
        assert_eq!(
            window.find_by_label("Remove file form-texts.pdf").role(),
            Some(Role::Button)
        );
        window
            .within(("attachment", 0_usize))
            .click("remove-attachment", cx);
        assert!(test.composer.read(cx).attachments.is_empty());
        assert_eq!(window.find_by_label("Message").focused(), Some(true));
    });
}

#[gpui_kit::test]
fn large_picture_leaves_the_composer_editable_while_the_preview_loads(cx: &mut TestAppContext) {
    let large = picture(ImageFormat::Png, 5000, 3000, [224, 88, 30]);
    let test = Fixture::new(cx);
    let start = Instant::now();
    test.in_window(cx, |window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_image(&large));
        window.press("cmd-v", cx);
        assert!(matches!(
            test.composer.read(cx).attachments[0].content,
            Content::Picture { preview: None, .. }
        ));
        window.input("Still here", cx);
        assert_eq!(test.value(cx), "Still here");
    });
    let interaction = start.elapsed();
    cx.run_until_parked();
    test.in_window(cx, |_, cx| {
        let Content::Picture {
            preview: Some(preview),
            ..
        } = &test.composer.read(cx).attachments[0].content
        else {
            panic!("expected a ready preview");
        };
        let size = preview.size(0);
        assert_eq!(u32::from(size.width), 176);
        assert_eq!(u32::from(size.height), 106);
    });
    eprintln!(
        "5000 × 3000 PNG, test-platform paste and typing {interaction:?}, preview ready by {:?}",
        start.elapsed()
    );
}
