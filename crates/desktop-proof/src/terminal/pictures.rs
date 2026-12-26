//! Exercises the terminal in a hidden window with the real Mac text system.

use super::{Start, Terminal, input::NativeInput};
use crate::{
    app::{HEIGHT, WIDTH},
    look::Theme,
    testing::Hidden,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Entity, InputHandler as _, Keystroke, point, px};
use std::{
    cell::OnceCell,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

pub(super) fn open(theme: Theme, script: &str) -> (Hidden, Entity<Terminal>) {
    open_start(
        theme,
        Start {
            program: vec!["/bin/sh".into(), "-c".into(), script.into()],
            folder: Some("/tmp".into()),
        },
    )
}

fn open_start(theme: Theme, start: Start) -> (Hidden, Entity<Terminal>) {
    let terminal = Rc::new(OnceCell::new());
    let capture = terminal.clone();
    let hidden = Hidden::open(theme, WIDTH, HEIGHT, move |window, cx| {
        let entity = cx.new(|cx| Terminal::new(start, window, cx));
        let _ = capture.set(entity.clone());
        entity.into()
    });
    let entity = terminal.get().unwrap().clone();
    (hidden, entity)
}

pub(super) fn wait(hidden: &mut Hidden, mut check: impl FnMut(&mut gpui_kit::App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !hidden.update(|window, cx| {
        window.render_frame(cx);
        check(cx)
    }) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a terminal frame"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn output(terminal: &Entity<Terminal>, cx: &gpui_kit::App) -> String {
    use alacritty_terminal::grid::Dimensions as _;
    let Some(session) = &terminal.read(cx).session else {
        return String::new();
    };
    let term = session.grid.lock();
    let mut text = String::new();
    for row in 0..term.screen_lines() {
        let line = &term.grid()[alacritty_terminal::index::Line(row as i32)];
        for column in 0..term.columns() {
            text.push(line[alacritty_terminal::index::Column(column)].c);
        }
        text.push('\n');
    }
    text
}

const STYLE_SCRIPT: &str = r#"
    printf 'IBM Plex Mono 12  ·  ə ğ ş  ·  界 你好 😀 🚀\n\n'
    printf '\033[1mBold\033[0m  \033[2mDim\033[0m  \033[3mItalic\033[0m  \033[4mUnderline\033[0m  \033[4:3mCurly\033[0m  \033[9mStrike\033[0m  \033[7mInverse\033[0m  |\033[8mHidden\033[0m|\n'
    printf '\033[4:2mDouble\033[0m  \033[4:4mDotted\033[0m  \033[4:5mDashed\033[0m  \033[4:3;58:2::247:98:147mColour underline\033[0m\n\n'
    i=0
    while [ "$i" -lt 256 ]; do
        printf '\033[48;5;%sm  \033[0m' "$i"
        i=$((i + 1))
        if [ $((i % 32)) -eq 0 ]; then printf '\n'; fi
    done
    printf '\n\033[38;2;98;179;244mTrue colour\033[0m  \033[48;2;128;52;94m  True colour  \033[0m\n\n'
    printf '┌───────┬────────┐  ╭──────╮  ╔═══════╗   ┏━━━━━━━┓\n'
    printf '│ A😀B  │ C界D   │  │ əğş  │  ║   ╳   ║   ┃  ─┼─  ┃\n'
    printf '└───────┴────────┘  ╰──────╯  ╚═══════╝   ┗━━━━━━━┛\n'
    printf '▀▁▂▃▄▅▆▇█▉▊▋▌▍▎▏▐░▒▓▔▕▖▗▘▙▚▛▜▝▞▟\n'
    printf '████████  ░░▒▒▓▓\n'
    printf '████████  ░░▒▒▓▓\n'
    printf '\033[6 qReady '
    /bin/cat >/dev/null
"#;

#[test]
fn terminal_styles() {
    for (theme, name) in [
        (Theme::Dark, "terminal-styles"),
        (Theme::Light, "terminal-styles-light"),
    ] {
        let (mut hidden, terminal) = open(theme, STYLE_SCRIPT);
        wait(&mut hidden, |cx| output(&terminal, cx).contains("Ready"));
        let picture = hidden.picture(name);
        assert_eq!((picture.width(), picture.height()), (2880, 1800));
        let bg = picture.get_pixel(4, 4);
        assert!(picture.pixels().any(|pixel| pixel != bg));
    }
}

#[test]
fn glyphs_decorations_and_cursor_fit_the_row() {
    let (mut hidden, terminal) = open(
        Theme::Dark,
        r#"
        printf 'gy\r\n\033[4;9mXX\033[0m\r\n'
        printf '\033[2 q'
        exec /bin/cat
        "#,
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("XX"));
    hidden.update(|_, cx| {
        let area = terminal.read(cx).area.unwrap();
        assert_eq!(area.origin.y, px(18.));
    });
    let picture = hidden.picture("terminal-glyphs");
    let bg = *picture.get_pixel(4, 4);
    let covered = |y| (48..76).any(|x| *picture.get_pixel(x, y) != bg);
    let glyph_rows: Vec<_> = (36..76).filter(|&y| covered(y)).collect();
    let top = *glyph_rows.first().unwrap() - 36;
    let bottom = *glyph_rows.last().unwrap() - 36;
    assert!((7..=16).contains(&top), "glyph top at {top} device pixels");
    assert!(
        (29..=35).contains(&bottom),
        "glyph bottom at {bottom} device pixels"
    );
    assert!(covered(96)); // Strikeout at 10 pt into the second cell.
    assert!(covered(108)); // Underline at 16 pt.
    assert!(!covered(115));
    assert!(!covered(121));
    assert!(covered(122)); // Block cursor starts at 3 pt into the third cell.
    assert!(covered(149));
    assert!(!covered(150));
}

#[test]
fn block_elements_fill_cells_and_rounded_corners_join_straight_lines() {
    let (mut hidden, terminal) = open(
        Theme::Dark,
        r#"
        printf '\033[?25l████░▒▓\r\n████▀▌▗\r\n'
        printf '╭─╮\r\n│ │\r\n╰─╯\r\nready'
        exec /bin/cat
        "#,
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    let picture = hidden.picture("terminal-geometry");
    let pixel = |x, y| picture.get_pixel(x, y).0[0];
    let bg = pixel(4, 4);
    let fg = pixel(48, 36);
    assert!(fg > 200);
    for y in 36..116 {
        for x in 48..106 {
            assert_eq!(pixel(x, y), fg, "seam at ({x}, {y})");
        }
    }
    let shades = [pixel(113, 48), pixel(127, 48), pixel(141, 48)];
    assert!(bg < shades[0] && shades[0] < shades[1] && shades[1] < shades[2] && shades[2] < fg);
    for (x, y, filled) in [
        (110, 82, true),
        (110, 109, false), // Top half.
        (123, 82, true),
        (132, 82, false), // Left half.
        (138, 82, false),
        (144, 110, true), // Lower right quadrant.
    ] {
        assert_eq!(
            pixel(x, y),
            if filled { fg } else { bg },
            "block at ({x}, {y})"
        );
    }
    // The top-left corner turns near the centre, then meets the vertical below.
    assert!(
        pixel(56, 138) > 100,
        "rounded corner should bend towards the centre"
    );
    assert!(
        pixel(54, 155) > 100 && pixel(54, 156) > 100,
        "vertical join"
    );
    assert!(
        pixel(61, 136) > 100 && pixel(62, 136) > 100,
        "horizontal join"
    );
}

#[test]
fn composition_covers_the_terminal_content_under_it() {
    let pixels = |script, name| {
        let (mut hidden, terminal) = open(Theme::Dark, script);
        wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
        let before = *hidden.picture(&format!("{name}-before")).get_pixel(50, 38);
        hidden.update(|window, cx| {
            NativeInput(terminal.clone()).replace_and_mark_text_in_range(
                None,
                "ni",
                Some(2..2),
                window,
                cx,
            );
        });
        let marked = *hidden.picture(name).get_pixel(50, 38);
        (before, marked)
    };
    let (blank, marked_blank) = pixels(
        r"printf '\033[6 q ready\r'; exec /bin/cat",
        "terminal-composition-blank",
    );
    let (block, marked_block) = pixels(
        r"printf '\033[6 q█ready\r'; exec /bin/cat",
        "terminal-composition-block",
    );
    assert_ne!(blank, block);
    assert_ne!(blank, marked_blank);
    assert_eq!(marked_blank, marked_block);
}

#[test]
fn tab_stays_in_the_terminal_and_native_text_is_committed_once() {
    let (mut hidden, terminal) = open(
        Theme::Dark,
        "
        /bin/stty -echo; printf 'ready\\n'
        IFS= read -r line
        printf 'received:[%s]\\n' \"$line\"
    ",
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    let mut input = NativeInput(terminal.clone());
    hidden.update(|window, cx| {
        assert!(window.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx));
        assert!(terminal.read(cx).focus.is_focused(window));
        window.dispatch_keystroke(Keystroke::parse("a").unwrap(), cx);
        input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
        assert_eq!(input.marked_text_range(window, cx), Some(0..2));
        assert_eq!(terminal.read(cx).composition.text, "ni");
        assert!(!output(&terminal, cx).contains("ni"));
    });
    hidden.update(|window, cx| {
        window.render_frame(cx);
        assert!(terminal.read(cx).composition.layout.is_some());
        assert!(input.bounds_for_range(2..2, window, cx).is_some());
        input.replace_text_in_range(None, "你əğş", window, cx);
        assert_eq!(input.marked_text_range(window, cx), None);
        window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
    });
    wait(&mut hidden, |cx| output(&terminal, cx).contains("a你 əğş"));
    hidden.update(|_, cx| {
        let delays = terminal.read(cx).delays();
        assert!(
            delays
                .frames
                .iter()
                .any(|frame| frame.prepare > Duration::ZERO && frame.paint > Duration::ZERO)
        );
    });
}

#[test]
fn replies_to_program_queries_even_when_the_terminal_is_not_painted() {
    struct Covered;
    impl gpui_kit::Render for Covered {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            gpui_kit::div()
        }
    }

    const EXPECTED: &[u8] =
        b"\x1b[?1u\x1b[1;1R\x1b[?6c\x1b[8;43;193t\x1b[4;860;1390t\x1b]10;rgb:1212/3434/5656\x07";
    let script = format!(
        r#"
        /bin/stty raw -echo
        printf 'ready'
        /bin/dd bs=1 count=1 of=/dev/null 2>/dev/null
        printf '\r\033[2K\033[>1u\033[?u\033[6n\033[c\033[18t\033[14t\033]10;#123456\007\033]10;?\007'
        /bin/dd bs=1 count={} 2>/dev/null | /usr/bin/od -An -tx1
        printf '\r\nreplied'
        "#,
        EXPECTED.len()
    );
    let (mut hidden, terminal) = open(Theme::Dark, &script);
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    let initial_frames = hidden.update(|window, cx| {
        window.replace_root(cx, |_, _| Covered);
        terminal
            .read(cx)
            .session
            .as_ref()
            .unwrap()
            .write(vec![b'x']);
        terminal.read(cx).delays().frames.len()
    });
    wait(&mut hidden, |cx| output(&terminal, cx).contains("replied"));
    hidden.update(|_, cx| {
        let text = output(&terminal, cx);
        let bytes: Vec<_> = text
            .split_whitespace()
            .filter_map(|word| u8::from_str_radix(word, 16).ok())
            .collect();
        assert_eq!(bytes, EXPECTED);
        assert_eq!(terminal.read(cx).delays().frames.len(), initial_frames);
    });
}

#[test]
fn samples_typed_input_but_skips_release_and_paste() {
    use gpui_kit::{ClipboardItem, KeyUpEvent, PlatformInput};

    let (mut hidden, terminal) = open(
        Theme::Dark,
        r#"
        /bin/stty raw -echo
        printf '\033[>2uready'
        exec /bin/cat
        "#,
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    thread::sleep(Duration::from_millis(600));
    hidden.update(|window, cx| {
        assert!(window.dispatch_keystroke(Keystroke::parse("x").unwrap(), cx));
    });
    wait(&mut hidden, |cx| {
        super::delays(cx).keys.iter().any(Option::is_some)
    });
    hidden.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::KeyUp(KeyUpEvent {
                keystroke: Keystroke::parse("up").unwrap(),
            }),
            cx,
        );
        let mut input = NativeInput(terminal.clone());
        input.paste(ClipboardItem::new_string("pasted".into()), window, cx);
    });
    wait(&mut hidden, |cx| output(&terminal, cx).contains("pasted"));
    hidden.update(|_, cx| {
        let delays = super::delays(cx);
        assert_eq!(delays.keys.len(), 1);
        assert_eq!(delays.skipped, 0);
        assert_eq!(delays.unanswered, 0);
    });
}

#[test]
fn prepares_and_reads_mode_while_the_grid_is_busy() {
    use alacritty_terminal::{term::TermMode, vte::ansi::Processor};
    use std::sync::mpsc;

    let (mut hidden, terminal) = open(Theme::Dark, "printf 'ready\\n'; exec /bin/cat");
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    let grid = hidden.update(|_, cx| terminal.read(cx).session.as_ref().unwrap().grid.clone());
    for read_mode in [true, false] {
        let grid = grid.clone();
        thread::scope(|scope| {
            let (locked, wait) = mpsc::channel();
            scope.spawn(move || {
                let mut term = grid.lock();
                locked.send(()).unwrap();
                thread::sleep(Duration::from_millis(50));
                let mut parser: Processor = Processor::new();
                parser.advance(&mut *term, b"\x1b[?1hchanged");
            });
            wait.recv().unwrap();
            hidden.update(|window, cx| {
                terminal.update(cx, |terminal, cx| {
                    if read_mode {
                        assert!(terminal.mode().contains(TermMode::APP_CURSOR));
                    } else {
                        terminal.needs_grid = true;
                        let bounds = Bounds::new(
                            point(px(0.), px(0.)),
                            gpui_kit::size(px(WIDTH), px(HEIGHT)),
                        );
                        terminal.prepare(bounds, window, cx);
                        assert!(!terminal.needs_grid);
                    }
                });
            });
        });
    }
}

#[test]
fn view_bounds_resize_the_grid() {
    use alacritty_terminal::grid::Dimensions as _;

    let (mut hidden, terminal) = open(Theme::Dark, "printf 'ready\\n'; exec /bin/cat");
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    hidden.update(|window, cx| {
        terminal.update(cx, |terminal, cx| {
            let bounds = Bounds::new(point(px(0.), px(0.)), gpui_kit::size(px(480.), px(236.)));
            terminal.prepare(bounds, window, cx);
            assert_eq!(
                terminal.area.unwrap().size,
                super::pty::Size {
                    columns: 60,
                    lines: 10
                }
            );
            let grid = terminal.session.as_ref().unwrap().grid.clone();
            let grid = grid.lock();
            assert_eq!((grid.columns(), grid.screen_lines()), (60, 10));
        });
    });
}

#[test]
fn edit_menu_commands_and_shortcuts_reach_the_terminal() {
    use crate::testing::choose_edit;
    use gpui_kit::ClipboardItem;

    let mut terminal = None;
    let mut hidden = Hidden::layout(Theme::Dark, WIDTH, HEIGHT, |window, cx| {
        let start = Start {
            program: vec![
                "/bin/sh".into(),
                "-c".into(),
                "/bin/stty raw -echo; printf 'ready'; exec /bin/cat".into(),
            ],
            folder: Some("/tmp".into()),
        };
        let entity = cx.new(|cx| Terminal::new(start, window, cx));
        terminal = Some(entity.clone());
        entity.into()
    });
    let terminal = terminal.unwrap();
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    hidden.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("menu paste".into()));
        choose_edit("Paste", window, cx);
    });
    wait(&mut hidden, |cx| {
        output(&terminal, cx).contains("menu paste")
    });
    hidden.update(|window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(" key paste".into()));
        assert!(window.dispatch_keystroke(Keystroke::parse("cmd-v").unwrap(), cx));
    });
    wait(&mut hidden, |cx| {
        output(&terminal, cx).contains("key paste")
    });
    for by_menu in [true, false] {
        hidden.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("old clipboard".into()));
            if by_menu {
                choose_edit("Select All", window, cx);
                choose_edit("Copy", window, cx);
            } else {
                for key in ["cmd-a", "cmd-c"] {
                    assert!(window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx));
                }
            }
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let copied = cx.read_from_clipboard().unwrap().text().unwrap();
            assert_eq!(copied, "readymenu paste key paste");
            // Clear the selection before trying the other route.
            terminal.update(cx, |terminal, cx| terminal.scroll_to_input(cx));
            window.render_frame(cx);
        });
    }
}

#[test]
fn copies_a_drag_selection_from_scrollback() {
    use gpui_kit::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta,
        ScrollEvent,
    };

    let (mut hidden, terminal) = open(
        Theme::Dark,
        r#"
        printf 'first line\n'
        i=0
        while [ "$i" -lt 50 ]; do printf 'other line\n'; i=$((i + 1)); done
        printf 'bottom\n'
        /bin/cat >/dev/null
    "#,
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("bottom"));
    let (left, right) = hidden.update(|window, cx| {
        let palette = super::palette::Palette::new(cx);
        assert_eq!(
            palette.selection,
            crate::look::colours(cx).band_middle.opacity(0.45)
        );
        let area = terminal.read(cx).area.unwrap();
        let left = area.cell(0, 0, 1).origin + point(px(1.), px(4.));
        let right = area.cell(4, 0, 1).origin + point(px(6.), px(4.));
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: left,
                delta: ScrollDelta::Lines(point(0., 80.)),
                ..ScrollEvent::default()
            }),
            cx,
        );
        (left, right)
    });
    wait(&mut hidden, |cx| {
        let session = terminal.read(cx).session.as_ref().unwrap();
        session
            .grid
            .try_lock_unfair()
            .is_some_and(|term| term.grid().display_offset() > 0)
    });
    hidden.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: left,
                click_count: 1,
                ..MouseDownEvent::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: right,
                pressed_button: Some(MouseButton::Left),
                ..MouseMoveEvent::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: right,
                click_count: 1,
                ..MouseUpEvent::default()
            }),
            cx,
        );
        assert!(window.dispatch_keystroke(Keystroke::parse("cmd-c").unwrap(), cx));
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("first")
        );
    });
}

#[test]
fn scrolling_the_alternate_screen_sends_application_cursor_keys() {
    use gpui_kit::{PlatformInput, ScrollDelta, ScrollEvent};

    let (mut hidden, terminal) = open(
        Theme::Dark,
        r#"
        /bin/stty raw -echo
        printf '\033[?1049h\033[?1hready'
        reply=$(/bin/dd bs=1 count=3 2>/dev/null)
        if [ "$reply" = "$(printf '\033OA')" ]; then printf '\r\nreceived'; fi
        /bin/cat >/dev/null
    "#,
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    hidden.update(|window, cx| {
        let origin = terminal.read(cx).area.unwrap().origin;
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: origin + point(px(1.), px(1.)),
                delta: ScrollDelta::Lines(point(0., 1.)),
                ..ScrollEvent::default()
            }),
            cx,
        );
    });
    wait(&mut hidden, |cx| output(&terminal, cx).contains("received"));
}
