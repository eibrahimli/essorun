//! Maps pointer positions to cells and encodes reports requested by a program.

use super::screen::{Area, CELL_WIDTH, ROW_HEIGHT};
use super::{
    Terminal,
    keys::{self, Kind},
    pty::Listener,
};
use alacritty_terminal::{
    grid::{Dimensions as _, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Term, TermMode, cell::LineLength as _, viewport_to_point},
};
use gpui_kit::{
    Context, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point as PixelPoint, ScrollEvent, Window,
};

pub(super) fn cell_at(area: Area, position: PixelPoint<Pixels>) -> (Point<usize>, Side) {
    let relative = position - area.origin;
    let x = relative.x / CELL_WIDTH;
    let y = relative.y / ROW_HEIGHT;
    let row = (y as usize).min(usize::from(area.size.lines) - 1);
    let col = (x as usize).min(usize::from(area.size.columns) - 1);
    let side = if x - col as f32 >= 0.5 {
        Side::Right
    } else {
        Side::Left
    };
    (Point::new(row, Column(col)), side)
}

#[derive(Clone, Copy)]
pub(super) enum Pointer {
    Press(MouseButton),
    Release(MouseButton),
    Motion(Option<MouseButton>),
    Wheel(u8),
}

pub(super) fn report(
    event: Pointer,
    point: Point<usize>,
    modifiers: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    let code = match event {
        Pointer::Press(button) | Pointer::Release(button) => button_code(button)?,
        Pointer::Motion(button) => {
            if !(mode.contains(TermMode::MOUSE_MOTION)
                || mode.contains(TermMode::MOUSE_DRAG) && button.is_some())
            {
                return None;
            }
            32 + button.and_then(button_code).unwrap_or(3)
        }
        Pointer::Wheel(button) => button,
    };
    let mods = 4 * u8::from(modifiers.shift)
        + 8 * u8::from(modifiers.alt)
        + 16 * u8::from(modifiers.control);
    let release = matches!(event, Pointer::Release(_));
    let (x, y) = (point.column.0 + 1, point.line + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let last = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{};{x};{y}{last}", code + mods).into_bytes());
    }
    let code = 32 + mods + if release { 3 } else { code };
    if mode.contains(TermMode::UTF8_MOUSE) {
        if x > 2015 || y > 2015 {
            return None;
        }
        let x = char::from_u32(32 + x as u32)?;
        let y = char::from_u32(32 + y as u32)?;
        return Some(format!("\x1b[M{}{x}{y}", char::from(code)).into_bytes());
    }
    if x > 223 || y > 223 {
        return None;
    }
    Some(vec![27, b'[', b'M', code, 32 + x as u8, 32 + y as u8])
}

fn button_code(button: MouseButton) -> Option<u8> {
    Some(match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        _ => return None,
    })
}

pub(super) enum SelectionEdit {
    Start(SelectionType, Point<usize>, Side),
    Move(Point<usize>, Side),
    All,
    Reset,
}

impl SelectionEdit {
    pub fn apply(self, term: &mut Term<Listener>) {
        let offset = term.grid().display_offset();
        match self {
            Self::Start(kind, at, side) => {
                term.selection = Some(Selection::new(kind, viewport_to_point(offset, at), side));
            }
            Self::Move(at, side) => {
                if let Some(selection) = &mut term.selection {
                    selection.update(viewport_to_point(offset, at), side);
                }
            }
            Self::All => {
                let top = term.topmost_line();
                let last = (top.0..=term.bottommost_line().0)
                    .rev()
                    .map(Line)
                    .find(|&line| term.grid()[line].line_length().0 > 0);
                term.selection = last.map(|line| {
                    let first = Point::new(top, Column(0));
                    let last = Point::new(line, term.last_column());
                    let mut selection = Selection::new(SelectionType::Simple, first, Side::Left);
                    selection.update(last, Side::Right);
                    selection
                });
            }
            Self::Reset => {
                term.scroll_display(Scroll::Bottom);
                term.selection = None;
            }
        }
    }
}

impl Terminal {
    pub(super) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        let Some(area) = self.area else { return };
        let (point, side) = cell_at(area, event.position);
        let mode = self.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            self.mouse_button = Some(event.button);
            self.last_mouse_cell = Some(point);
            self.report(Pointer::Press(event.button), point, event.modifiers, mode);
        } else if event.button == MouseButton::Left {
            let kind = match event.click_count {
                2 => SelectionType::Semantic,
                3.. => SelectionType::Lines,
                _ => SelectionType::Simple,
            };
            self.selection_edits
                .push(SelectionEdit::Start(kind, point, side));
            self.selecting = true;
            self.needs_grid = true;
            cx.notify();
        }
        cx.stop_propagation();
    }

    pub(super) fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(area) = self.area else { return };
        let (point, side) = cell_at(area, event.position);
        if self.selecting && event.dragging() {
            if let Some(edit @ SelectionEdit::Move(..)) = self.selection_edits.last_mut() {
                *edit = SelectionEdit::Move(point, side);
            } else {
                self.selection_edits.push(SelectionEdit::Move(point, side));
            }
            self.needs_grid = true;
            cx.notify();
        } else if self.last_mouse_cell != Some(point) && !event.modifiers.shift {
            self.last_mouse_cell = Some(point);
            self.report(
                Pointer::Motion(self.mouse_button),
                point,
                event.modifiers,
                self.mode(),
            );
        }
    }

    pub(super) fn mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            self.selecting = false;
        }
        if self.mouse_button == Some(event.button)
            && let Some(area) = self.area
        {
            self.mouse_button = None;
            let (point, _) = cell_at(area, event.position);
            self.report(
                Pointer::Release(event.button),
                point,
                event.modifiers,
                self.mode(),
            );
            cx.stop_propagation();
        }
    }

    pub(super) fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(area) = self.area else { return };
        let (point, _) = cell_at(area, event.position);
        let delta = event.delta.pixel_delta(ROW_HEIGHT);
        self.wheel_x += delta.x / ROW_HEIGHT;
        self.wheel_y += delta.y / ROW_HEIGHT;
        let x = self.wheel_x.trunc() as i32;
        let y = self.wheel_y.trunc() as i32;
        self.wheel_x -= x as f32;
        self.wheel_y -= y as f32;

        let mode = self.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            for (count, positive, negative) in [(y, 64, 65), (x, 66, 67)] {
                let code = if count > 0 { positive } else { negative };
                for _ in 0..count.unsigned_abs().min(64) {
                    self.report(Pointer::Wheel(code), point, event.modifiers, mode);
                }
            }
        } else if y != 0 && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let key = if y > 0 { "up" } else { "down" };
            let stroke = Keystroke {
                key: key.into(),
                key_char: None,
                modifiers: Modifiers::default(),
            };
            if let Some(text) = keys::encode(&stroke, Kind::Press, mode, self.option_as_meta) {
                self.send_input(
                    text.repeat(y.unsigned_abs().min(64) as usize).into_bytes(),
                    cx,
                );
            }
        } else if y != 0 {
            self.pending_scroll = self.pending_scroll.saturating_add(y);
            self.needs_grid = true;
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn report(&self, event: Pointer, point: Point<usize>, modifiers: Modifiers, mode: TermMode) {
        if let Some(session) = &self.session
            && let Some(report) = report(event, point, modifiers, mode)
        {
            session.write(report);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn reports_follow_the_requested_mouse_protocol() {
        let at = Point::new(3, Column(7));
        let mods = Modifiers {
            control: true,
            ..Default::default()
        };
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(
            report(Pointer::Press(MouseButton::Left), at, mods, sgr).as_deref(),
            Some(b"\x1b[<16;8;4M".as_slice())
        );
        assert_eq!(
            report(Pointer::Release(MouseButton::Right), at, mods, sgr).as_deref(),
            Some(b"\x1b[<18;8;4m".as_slice())
        );
        assert!(report(Pointer::Motion(None), at, mods, sgr).is_none());
        assert_eq!(
            report(
                Pointer::Motion(Some(MouseButton::Left)),
                at,
                mods,
                sgr | TermMode::MOUSE_DRAG
            )
            .as_deref(),
            Some(b"\x1b[<48;8;4M".as_slice())
        );
        assert_eq!(
            report(Pointer::Wheel(64), at, mods, sgr).as_deref(),
            Some(b"\x1b[<80;8;4M".as_slice())
        );
        let far = Point::new(150, Column(200));
        assert_eq!(
            report(
                Pointer::Press(MouseButton::Left),
                far,
                mods,
                TermMode::MOUSE_REPORT_CLICK
            )
            .unwrap(),
            [27, 91, 77, 48, 233, 183]
        );
    }

    #[test]
    fn pointer_positions_snap_to_columns_and_halves() {
        let area = Area::new(Bounds::new(point(px(0.), px(0.)), size(px(500.), px(400.))));
        let p = area.origin + point(CELL_WIDTH * 3.8, ROW_HEIGHT * 2.2);
        assert_eq!(cell_at(area, p), (Point::new(2, Column(3)), Side::Right));
        assert_eq!(
            cell_at(area, point(px(0.), px(0.))),
            (Point::new(0, Column(0)), Side::Left)
        );
    }
}
