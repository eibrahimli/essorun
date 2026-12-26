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

fn open(theme: Theme, script: &str) -> (Hidden, Entity<Terminal>) {
    let terminal = Rc::new(OnceCell::new());
    let capture = terminal.clone();
    let script = script.to_owned();
    let hidden = Hidden::open(theme, WIDTH, HEIGHT, move |window, cx| {
        let start = Start {
            program: vec!["/bin/sh".into(), "-c".into(), script],
            folder: Some("/tmp".into()),
        };
        let entity = cx.new(|cx| Terminal::new(start, window, cx));
        let _ = capture.set(entity.clone());
        entity.into()
    });
    let entity = terminal.get().unwrap().clone();
    (hidden, entity)
}

fn wait(hidden: &mut Hidden, mut check: impl FnMut(&mut gpui_kit::App) -> bool) {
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

fn output(terminal: &Entity<Terminal>, cx: &gpui_kit::App) -> String {
    use alacritty_terminal::grid::Dimensions as _;
    let Some(session) = &terminal.read(cx).session else {
        return String::new();
    };
    let Some(term) = session.grid.try_lock_unfair() else {
        return String::new();
    };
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
        let terminal = terminal.read(cx);
        let delays = terminal.delays();
        assert_eq!(delays.keys.len(), 4);
        assert!(delays.keys.iter().any(Option::is_some));
        assert!(
            delays
                .frames
                .iter()
                .any(|frame| frame.prepare > Duration::ZERO && frame.paint > Duration::ZERO)
        );
    });
}

#[test]
fn replies_to_program_queries() {
    // Read exactly the bytes in the expected replies, then display them in hex.
    let (mut hidden, terminal) = open(
        Theme::Dark,
        r#"
        /bin/stty raw -echo
        printf '\033[>1u\033[?u\033[6n\033[c\033[18t\033]10;?\007'
        /bin/dd bs=1 count=51 2>/dev/null | /usr/bin/od -An -tx1
        printf '\r\nreplied'
    "#,
    );
    wait(&mut hidden, |cx| output(&terminal, cx).contains("replied"));
    hidden.update(|_, cx| {
        let text = output(&terminal, cx);
        let bytes: Vec<_> = text
            .split_whitespace()
            .filter_map(|word| u8::from_str_radix(word, 16).ok())
            .collect();
        assert_eq!(
            bytes,
            b"\x1b[?1u\x1b[1;1R\x1b[?6c\x1b[8;43;193t\x1b]10;rgb:f4f4/f5f5/f6f6\x07"
        );
    });
}

#[test]
fn view_bounds_resize_the_grid() {
    let (mut hidden, terminal) = open(Theme::Dark, "printf 'ready\\n'; exec /bin/cat");
    wait(&mut hidden, |cx| output(&terminal, cx).contains("ready"));
    hidden.update(|window, cx| {
        terminal.update(cx, |terminal, cx| {
            let bounds = Bounds::new(point(px(0.), px(0.)), gpui_kit::size(px(480.), px(234.)));
            terminal.prepare(bounds, window, cx);
            assert_eq!(
                terminal.area.unwrap().size,
                super::pty::Size {
                    columns: 60,
                    lines: 10
                }
            );
        });
    });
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
