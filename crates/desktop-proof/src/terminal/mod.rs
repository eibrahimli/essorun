//! A local program in a pseudo terminal, drawn and operated by GPUI.

mod boxes;
mod input;
mod keys;
mod mouse;
mod palette;
mod pty;
mod screen;
mod timing;

#[cfg(test)]
mod pictures;

use alacritty_terminal::{event::Event, grid::Scroll, term::TermMode};
use futures::StreamExt as _;
use gpui_kit::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, FocusHandle,
    InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, KeyUpEvent, MouseButton,
    NoAction, ParentElement as _, Pixels, Render, Styled as _, StyledText, Task, TextAlign, Window,
    actions, canvas, div, fill, point, px, size,
};
use input::{Composition, NativeInput};
use keys::Kind;
use mouse::SelectionEdit;
use palette::Palette;
use pty::{Notice, Session};
use screen::{Area, FONT_SIZE, ROW_HEIGHT, Screen};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use timing::Timing;
pub use timing::{Delays, FrameTime};

actions!(terminal, [Copy, Paste]);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NoAction, Some("Terminal")),
        KeyBinding::new("shift-tab", NoAction, Some("Terminal")),
        KeyBinding::new("cmd-c", Copy, Some("Terminal")),
        KeyBinding::new("cmd-v", Paste, Some("Terminal")),
    ]);
}

/// What runs in a terminal, and where.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    /// The program and its arguments. When it is empty, the user's shell runs.
    pub program: Vec<String>,
    /// When it is not given, the terminal starts in the home folder.
    pub folder: Option<PathBuf>,
}

pub struct Terminal {
    start: Option<Start>,
    session: Option<Session>,
    focus: FocusHandle,
    _notices: Option<Task<()>>,
    area: Option<Area>,
    screen: Screen,
    needs_grid: bool,
    new_output: bool,
    mode: TermMode,
    replies: Vec<Event>,
    end: Option<String>,
    focused: bool,
    blink_epoch: Instant,
    blink_timer: Option<Task<()>>,
    option_as_meta: bool,
    composition: Composition,
    native_key: Option<Instant>,
    mouse_button: Option<MouseButton>,
    last_mouse_cell: Option<alacritty_terminal::index::Point<usize>>,
    selecting: bool,
    wheel_x: f32,
    wheel_y: f32,
    pending_scroll: i32,
    selection_edits: Vec<SelectionEdit>,
    copy_pending: bool,
    timing: Timing,
}

impl Terminal {
    pub fn new(start: Start, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        focus.focus(window, cx);
        Self {
            start: Some(start),
            session: None,
            focus,
            _notices: None,
            area: None,
            screen: Screen::default(),
            needs_grid: true,
            new_output: false,
            mode: TermMode::NONE,
            replies: Vec::new(),
            end: None,
            focused: false,
            blink_epoch: Instant::now(),
            blink_timer: None,
            option_as_meta: std::env::var_os("ESSORUN_OPTION_AS_META")
                .is_some_and(|value| value == "1"),
            composition: Composition::default(),
            native_key: None,
            mouse_button: None,
            last_mouse_cell: None,
            selecting: false,
            wheel_x: 0.,
            wheel_y: 0.,
            pending_scroll: 0,
            selection_edits: Vec::new(),
            copy_pending: false,
            timing: Timing::default(),
        }
    }

    /// The next painted output change is a proxy for the program's key response.
    #[allow(dead_code, reason = "The proof exposes this for measurements")]
    pub fn delays(&self) -> Delays {
        self.timing.read()
    }

    fn open(&mut self, start: Start, area: Area, cx: &mut Context<Self>) {
        let (session, mut notices) = Session::open(start, area.size);
        self.session = Some(session);
        self._notices = Some(cx.spawn(async move |entity, cx| {
            while let Some(notice) = notices.next().await {
                if entity
                    .update(cx, |terminal, cx| terminal.notice(notice, cx))
                    .is_err()
                {
                    return;
                }
            }
            let _ = entity.update(cx, |terminal, cx| {
                if terminal.end.is_none() {
                    terminal.finish("Could not start the terminal.".into(), cx);
                }
            });
        }));
    }

    fn notice(&mut self, notice: Notice, cx: &mut Context<Self>) {
        match notice {
            Notice::Started => {}
            Notice::Terminal(Event::Wakeup) => {
                if let Some(session) = &self.session {
                    session.read_wakeup();
                }
                self.needs_grid = true;
                self.new_output = true;
                cx.notify();
            }
            Notice::Terminal(Event::ChildExit(status)) => {
                let message = match status.code() {
                    Some(0) => "Program ended.".into(),
                    Some(code) => format!("Program ended with exit code {code}."),
                    None => "Program ended after a signal.".into(),
                };
                self.finish(message, cx);
            }
            Notice::Failed => self.finish("Could not start the terminal.".into(), cx),
            Notice::Stopped if self.end.is_none() => {
                self.finish("The terminal connection closed.".into(), cx)
            }
            Notice::Stopped => {}
            Notice::Terminal(event) => {
                self.replies.push(event);
                self.needs_grid = true;
                cx.notify();
            }
        }
    }

    fn finish(&mut self, message: String, cx: &mut Context<Self>) {
        self.end = Some(message);
        self.composition = Composition::default();
        self.needs_grid = true;
        self.new_output = true;
        cx.notify();
    }

    fn mode(&self) -> TermMode {
        self.session
            .as_ref()
            .and_then(|session| session.grid.try_lock_unfair())
            .map_or(self.mode, |term| *term.mode())
    }

    fn prepare(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Prepared {
        let started = Instant::now();
        let area = Area::new(bounds);
        let palette = Palette::new(cx);
        if let Some(start) = self.start.take() {
            self.open(start, area, cx);
            self.area = Some(area);
        }
        let resized = self.area.is_some_and(|previous| previous.size != area.size);
        let mut response = false;
        let mut focused = self.focus.is_focused(window) && window.is_window_active();
        // Headless windows also retain a logical focus for text and key tests.
        focused |= cfg!(test) && self.focus.is_focused(window);
        if !focused && self.focused {
            self.composition = Composition::default();
        }
        if let Some(session) = &self.session {
            if resized || self.needs_grid || focused != self.focused {
                if let Some(mut term) = session.grid.try_lock_unfair() {
                    if resized {
                        term.resize(area.size);
                        session.resize(area.size);
                    }
                    if self.pending_scroll != 0 {
                        term.scroll_display(Scroll::Delta(std::mem::take(
                            &mut self.pending_scroll,
                        )));
                    }
                    for edit in self.selection_edits.drain(..) {
                        edit.apply(&mut term);
                    }
                    if std::mem::take(&mut self.copy_pending)
                        && let Some(text) = term.selection_to_string()
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                    self.mode = *term.mode();
                    if self.mode.contains(TermMode::FOCUS_IN_OUT) && focused != self.focused {
                        let event = if focused { b"\x1b[I" } else { b"\x1b[O" };
                        session.write(event.to_vec());
                    }
                    if focused != self.focused {
                        self.blink_epoch = started;
                    }
                    self.focused = focused;
                    let changed = self.screen.read(&term);
                    response = self.new_output && changed;
                    self.area = Some(area);
                    self.needs_grid = false;
                    self.new_output = false;
                } else {
                    let view = cx.weak_entity();
                    window.on_next_frame(move |_, cx| {
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                }
            } else {
                self.area = Some(area);
            }

            if !self.needs_grid {
                for reply in self.replies.drain(..) {
                    if let Some(text) =
                        pty::answer(reply, area.size, &palette, &self.screen.overrides)
                    {
                        session.write(text.into_bytes());
                    }
                }
            }
        }
        let blink_visible = self.blink(started, cx);
        self.screen.prepare(&palette, window, cx);
        self.composition.prepare(palette.foreground, window);
        Prepared {
            palette,
            response,
            blink_visible,
            prepare: started.elapsed(),
        }
    }

    fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        prepared: Prepared,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        window.handle_input(&self.focus, NativeInput(cx.entity()), cx);
        let palette = prepared.palette;
        window.paint_quad(fill(
            bounds,
            palette::background(&palette, &self.screen.overrides),
        ));
        if let Some(area) = self.area {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                self.screen
                    .paint(area, self.focused, prepared.blink_visible, &palette, window);
                if let Some(line) = &self.composition.layout
                    && let Some(caret) = self.caret_bounds()
                {
                    let width = line.width().max(caret.size.width);
                    window.paint_quad(fill(
                        Bounds::new(caret.origin, size(width, ROW_HEIGHT)),
                        palette.selection,
                    ));
                    let _ = line.paint(caret.origin, ROW_HEIGHT, TextAlign::Left, None, window, cx);
                    let bar = caret.origin + point(px(0.), ROW_HEIGHT - px(2.));
                    window.paint_quad(fill(
                        Bounds::new(bar, size(width, px(1.))),
                        palette.foreground,
                    ));
                }
            });
        }
        self.timing.painted(
            Instant::now(),
            FrameTime {
                prepare: prepared.prepare,
                paint: started.elapsed(),
            },
            prepared.response,
        );
    }

    fn blink(&mut self, now: Instant, cx: &mut Context<Self>) -> bool {
        if self.end.is_some() || !self.focused || !self.screen.cursor.is_some_and(|c| c.blinking) {
            self.blink_timer = None;
            return true;
        }
        const HALF_PERIOD_MS: u64 = 530;
        let elapsed = now.saturating_duration_since(self.blink_epoch).as_millis() as u64;
        if self.blink_timer.is_none() {
            let delay = Duration::from_millis(HALF_PERIOD_MS - elapsed % HALF_PERIOD_MS);
            let timer = cx.background_executor().timer(delay);
            self.blink_timer = Some(cx.spawn(async move |entity, cx| {
                timer.await;
                let _ = entity.update(cx, |terminal, cx| {
                    terminal.blink_timer = None;
                    cx.notify();
                });
            }));
        }
        (elapsed / HALF_PERIOD_MS).is_multiple_of(2)
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let stroke = &event.keystroke;
        let kind = if event.is_held {
            Kind::Repeat
        } else {
            Kind::Press
        };
        if let Some(text) = keys::encode(stroke, kind, self.mode(), self.option_as_meta) {
            self.native_key = None;
            self.send_key(text, now, cx);
            cx.stop_propagation();
        } else if !stroke.modifiers.platform && !stroke.modifiers.control {
            self.native_key = Some(now);
        }
    }

    fn key_up(&mut self, event: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = keys::encode(
            &event.keystroke,
            Kind::Release,
            self.mode(),
            self.option_as_meta,
        ) {
            self.send_key(text, Instant::now(), cx);
            cx.stop_propagation();
        }
    }

    fn send_key(&mut self, text: String, now: Instant, cx: &mut Context<Self>) {
        if self.send_input(text.into_bytes(), cx) {
            self.timing.key(now);
        }
    }

    fn send_input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        if self.end.is_some() || !session.write(bytes) {
            return false;
        }
        self.scroll_to_input(cx);
        self.blink_epoch = Instant::now();
        self.blink_timer = None;
        true
    }

    fn scroll_to_input(&mut self, cx: &mut Context<Self>) {
        self.pending_scroll = 0;
        if !matches!(self.selection_edits.last(), Some(SelectionEdit::Reset)) {
            self.selection_edits.push(SelectionEdit::Reset);
        }
        self.needs_grid = true;
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        self.copy_pending = true;
        self.needs_grid = true;
        cx.notify();
    }

    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.send_key(keys::paste(text, self.mode()), Instant::now(), cx);
    }
}

struct Prepared {
    palette: Palette,
    response: bool,
    blink_visible: bool,
    prepare: Duration,
}

impl Render for Terminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let paint = view.clone();
        let mut terminal = div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_action(cx.listener(|terminal, _: &Copy, _, cx| terminal.copy(cx)))
            .on_action(cx.listener(|terminal, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    terminal.paste_text(&text, cx);
                }
            }))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll(cx.listener(Self::scroll))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        view.update(cx, |terminal, cx| terminal.prepare(bounds, window, cx))
                    },
                    move |bounds, prepared, window, cx| {
                        paint.update(cx, |terminal, cx| {
                            terminal.paint(bounds, prepared, window, cx)
                        })
                    },
                )
                .size_full(),
            );
        for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            terminal = terminal
                .on_mouse_down(button, cx.listener(Self::mouse_down))
                .on_mouse_up(button, cx.listener(Self::mouse_up))
                .on_mouse_up_out(button, cx.listener(Self::mouse_up));
        }
        if let Some(end) = &self.end {
            let palette = Palette::new(cx);
            terminal = terminal.child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .w_full()
                    .h(ROW_HEIGHT)
                    .px(px(24.))
                    .bg(palette.background)
                    .font_family(crate::look::CODE_FONT)
                    .text_size(FONT_SIZE)
                    .text_color(palette.quiet)
                    .child(StyledText::new(end.clone())),
            );
        }
        terminal
    }
}
