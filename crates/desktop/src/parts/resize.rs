//! Mouse and keyboard control of the lines between parts.

use super::{Parts, absolutely, extent};
use essorun_blocks::look::{colours, focus_border};
use essorun_desktop::tabs::{Axis, Divider, Rect};
use gpui_kit::{
    Context, CursorStyle, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Role,
    StatefulInteractiveElement, Styled, TestSupportExt as _, Window, canvas,
};

const GRIP: f32 = 4.;
const STEP: f32 = 8.;

pub(super) struct Hold {
    line: Divider,
    offset: f32,
}

impl Parts {
    pub(super) fn divider(
        &self,
        index: usize,
        line: &Divider,
        area: Rect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let c = colours(cx);
        let id = ("part-divider", index);
        let focus = window
            .use_keyed_state(id, cx, |_, cx| cx.focus_handle().tab_stop(true))
            .read(cx)
            .clone();
        let rect = line.bounds;
        let (grip, cursor, name) = match line.axis {
            Axis::Right => {
                let left = (rect.x - GRIP).max(area.x);
                let right = (rect.x + rect.width + GRIP).min(area.x + area.width);
                (
                    Rect {
                        x: left,
                        width: right - left,
                        ..rect
                    },
                    CursorStyle::ResizeLeftRight,
                    "Resize columns",
                )
            }
            Axis::Down => {
                let top = (rect.y - GRIP).max(area.y);
                let bottom = (rect.y + rect.height + GRIP).min(area.y + area.height);
                (
                    Rect {
                        y: top,
                        height: bottom - top,
                        ..rect
                    },
                    CursorStyle::ResizeUpDown,
                    "Resize rows",
                )
            }
        };
        let mouse = line.clone();
        let keys = line.clone();
        focus_border(
            absolutely(grip, area)
                .id(id)
                .test_support()
                .role(Role::Splitter)
                .aria_label(name)
                .aria_description(
                    "Use the arrow keys to resize. Press Enter to make both sides equal.",
                )
                .track_focus(&focus)
                .cursor(cursor)
                .border_1()
                .border_color(c.text.opacity(0.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |parts, event: &MouseDownEvent, window, cx| {
                        if event.click_count == 2 {
                            parts.resize(&mouse, mouse.middle(), window, cx);
                        } else {
                            parts.resizing = Some(Hold {
                                offset: coordinate(mouse.axis, event.position) - mouse.position(),
                                line: mouse.clone(),
                            });
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                    }),
                )
                .on_key_down(cx.listener(
                    move |parts, event: &gpui_kit::KeyDownEvent, window, cx| {
                        let mut modifiers = event.keystroke.modifiers;
                        let step = if modifiers.shift { STEP } else { 1. };
                        modifiers.shift = false;
                        if modifiers.modified() {
                            return;
                        }
                        let at = match (event.keystroke.key.as_str(), keys.axis) {
                            ("left", Axis::Right) | ("up", Axis::Down) => keys.position() - step,
                            ("right", Axis::Right) | ("down", Axis::Down) => keys.position() + step,
                            ("enter" | "space", _) => keys.middle(),
                            _ => return,
                        };
                        parts.resize(&keys, at, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    },
                ))
                .child(
                    absolutely(
                        rect,
                        Rect {
                            x: grip.x + 1.,
                            y: grip.y + 1.,
                            ..grip
                        },
                    )
                    .bg(c.line),
                ),
            c.text,
        )
    }

    fn resize(&self, line: &Divider, at: f32, window: &Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let layout = state.tabs().tree.layout(extent(state, window));
            if let Some(line) = layout.dividers.iter().find(|other| other.same_line(line)) {
                state.update_tabs(|tabs| tabs.resize(line, at), cx);
            }
        });
    }

    pub(super) fn pointer_events(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let parts = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let moving = parts.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase.capture() {
                        let _ = moving.update(cx, |parts, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                if let Some(hold) = &parts.resizing {
                                    let at =
                                        coordinate(hold.line.axis, event.position) - hold.offset;
                                    parts.resize(&hold.line, at, window, cx);
                                }
                            } else {
                                parts.resizing = None;
                            }
                        });
                    }
                });
                let released = parts.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase.capture() && event.button == MouseButton::Left {
                        let _ = released.update(cx, |parts, cx| {
                            if let Some(hold) = parts.resizing.take() {
                                let at = coordinate(hold.line.axis, event.position) - hold.offset;
                                parts.resize(&hold.line, at, window, cx);
                            }
                            if parts.drag.take().is_some() {
                                cx.notify();
                            }
                        });
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                    if phase.capture() {
                        let _ = parts.update(cx, |parts, cx| {
                            if parts.drag.take().is_some() {
                                cx.stop_active_drag(window);
                                cx.notify();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    pub(super) fn listen_for_escape(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.escape.is_none() {
            let id = window.window_handle().window_id();
            let parts = cx.entity().downgrade();
            self.escape = Some(cx.intercept_keystrokes(move |event, window, cx| {
                if event.keystroke.key == "escape"
                    && id == window.window_handle().window_id()
                    && cx.stop_active_drag(window)
                {
                    let _ = parts.update(cx, |parts, cx| {
                        parts.drag = None;
                        cx.notify();
                    });
                    cx.stop_propagation();
                }
            }));
        }
    }
}

fn coordinate(axis: Axis, at: Point<Pixels>) -> f32 {
    f32::from(match axis {
        Axis::Right => at.x,
        Axis::Down => at.y,
    })
}
