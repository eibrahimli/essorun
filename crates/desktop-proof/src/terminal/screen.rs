//! Takes a grid snapshot and shapes only rows whose cells have changed.

use super::{
    boxes,
    palette::{self, Palette},
    pty::{CELL_WIDTH_POINTS, ROW_HEIGHT_POINTS, Size},
};
use crate::look::{CODE_FONT, Theme, colours};
use alacritty_terminal::{
    event::EventListener,
    grid::Dimensions,
    index::Point as CellPoint,
    selection::SelectionRange,
    term::{
        Term,
        cell::{Cell, Flags},
        color::{COUNT, Colors},
        point_to_viewport,
    },
    vte::ansi::{CursorShape, NamedColor},
};
use gpui_kit::{
    App, Bounds, Font, FontFeatures, FontId, FontStyle, FontWeight, GlyphId, Pixels, Point, Rgba,
    ShapedLine, TextRun, UnderlineStyle, Window, WindowTextSystem, fill, font, point, px, size,
};
use std::sync::{Arc, LazyLock};

pub(super) const CELL_WIDTH: Pixels = px(CELL_WIDTH_POINTS);
pub(super) const ROW_HEIGHT: Pixels = px(ROW_HEIGHT_POINTS as f32);
pub(super) const FONT_SIZE: Pixels = px(12.);
const PADDING_X: Pixels = px(24.);
pub(super) const PADDING_Y: Pixels = px(18.);
const UNDERLINE_Y: Pixels = px(16.);
const STRIKE_Y: Pixels = px(10.);
const CURSOR_INSET_Y: Pixels = px(3.);

#[derive(Clone, Copy)]
pub(super) struct Area {
    pub origin: Point<Pixels>,
    pub size: Size,
}

impl Area {
    pub fn new(bounds: Bounds<Pixels>) -> Self {
        // The size reply in alacritty_terminal multiplies two u16 values.
        let columns = ((bounds.size.width - 2. * PADDING_X) / CELL_WIDTH) as u16;
        let lines = ((bounds.size.height - 2. * PADDING_Y) / ROW_HEIGHT) as u16;
        Self {
            origin: bounds.origin + point(PADDING_X, PADDING_Y),
            size: Size {
                columns: columns.clamp(2, 8191),
                lines: lines.clamp(1, 3276),
            },
        }
    }

    pub fn cell(self, column: usize, row: usize, width: usize) -> Bounds<Pixels> {
        cell_bounds(
            self.origin + point(px(0.), ROW_HEIGHT * row as f32),
            column,
            width,
        )
    }
}

fn cell_bounds(origin: Point<Pixels>, column: usize, count: usize) -> Bounds<Pixels> {
    let left = origin.x + CELL_WIDTH * column as f32;
    let right = origin.x + CELL_WIDTH * (column + count) as f32;
    Bounds::new(point(left, origin.y), size(right - left, ROW_HEIGHT))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Cursor {
    pub point: CellPoint<usize>,
    shape: CursorShape,
    width: usize,
    pub blinking: bool,
}

#[derive(Default)]
pub(super) struct Screen {
    rows: Vec<Row>,
    pub overrides: Colors,
    pub cursor: Option<Cursor>,
    selection: Option<SelectionRange>,
    display_offset: usize,
    theme: Option<Theme>,
}

impl Screen {
    /// Returns whether any visible content or the cursor changed.
    pub fn read<T: EventListener>(&mut self, term: &Term<T>) -> bool {
        let mut changed = self.rows.len() != term.screen_lines();
        self.rows.resize_with(term.screen_lines(), Row::default);
        let content = term.renderable_content();
        let cursor = point_to_viewport(content.display_offset, content.cursor.point)
            .filter(|p| p.line < term.screen_lines())
            .map(|point| Cursor {
                point,
                shape: content.cursor.shape,
                width: cell_width(&term.grid()[content.cursor.point]),
                blinking: term.cursor_style().blinking,
            });
        changed |= self.cursor != cursor;
        self.cursor = cursor;
        self.selection = content.selection;
        self.display_offset = content.display_offset;
        if (0..COUNT).any(|i| self.overrides[i] != content.colors[i]) {
            self.overrides = *content.colors;
            self.invalidate_rows();
            changed = true;
        }

        for row in &mut self.rows {
            if row.cells.len() != term.columns() {
                row.cells.resize_with(term.columns(), Cell::default);
                row.drawing = None;
                changed = true;
            }
        }
        for item in content.display_iter {
            let Some(point) = point_to_viewport(content.display_offset, item.point) else {
                continue;
            };
            let row = &mut self.rows[point.line];
            let cached = &mut row.cells[point.column.0];
            if *cached != *item.cell {
                *cached = item.cell.clone();
                row.drawing = None;
                changed = true;
            }
        }
        changed
    }

    pub fn prepare(&mut self, palette: &Palette, window: &Window, cx: &App) {
        let theme = colours(cx).theme;
        if self.theme != Some(theme) {
            self.theme = Some(theme);
            self.invalidate_rows();
        }
        for row in &mut self.rows {
            if row.drawing.is_none() {
                row.drawing = Some(Drawing::new(
                    &row.cells,
                    palette,
                    &self.overrides,
                    window.text_system(),
                ));
            }
        }
    }

    fn invalidate_rows(&mut self) {
        for row in &mut self.rows {
            row.drawing = None;
        }
    }

    pub fn paint(
        &self,
        area: Area,
        focused: bool,
        blink_visible: bool,
        palette: &Palette,
        window: &mut Window,
    ) {
        let cursor = self
            .cursor
            .filter(|cursor| {
                cursor.shape != CursorShape::Hidden
                    && (!focused || !cursor.blinking || blink_visible)
            })
            .map(|mut cursor| {
                if !focused {
                    cursor.shape = CursorShape::HollowBlock;
                }
                cursor
            });
        let cursor_colour = palette.resolve(NamedColor::Cursor as usize, &self.overrides);
        for (line, row) in self.rows.iter().enumerate() {
            if let Some(drawing) = &row.drawing {
                let origin = area.cell(0, line, 1).origin;
                let selection = self
                    .selection
                    .map(|s| (s, line as i32 - self.display_offset as i32));
                drawing.paint(
                    origin,
                    selection,
                    cursor
                        .filter(|c| c.point.line == line)
                        .map(|c| (c, cursor_colour)),
                    palette,
                    window,
                );
            }
        }
    }
}

#[derive(Default)]
struct Row {
    cells: Vec<Cell>,
    drawing: Option<Drawing>,
}

struct Drawing {
    glyphs: Vec<Glyph>,
    cells: Vec<Ink>,
    backgrounds: Vec<(usize, usize, Rgba)>,
}

struct Ink {
    fg: Rgba,
    bg: Rgba,
    underline: Option<Rgba>,
    flags: Flags,
    box_char: Option<char>,
}

struct Glyph {
    column: usize,
    offset: Point<Pixels>,
    font: FontId,
    id: GlyphId,
    emoji: bool,
}

impl Drawing {
    fn new(
        cells: &[Cell],
        palette: &Palette,
        overrides: &Colors,
        text_system: &WindowTextSystem,
    ) -> Self {
        let ink = cells
            .iter()
            .map(|cell| {
                let (fg, bg, underline) = palette.cell(cell, overrides);
                let flags = cell.flags;
                let box_char =
                    (boxes::is_box(cell.c) && !flags.contains(Flags::HIDDEN)).then_some(cell.c);
                Ink {
                    fg,
                    bg,
                    underline,
                    flags,
                    box_char,
                }
            })
            .collect::<Vec<_>>();

        let mut backgrounds = Vec::<(usize, usize, Rgba)>::new();
        let blank = palette::background(palette, overrides);
        for (column, cell) in ink.iter().enumerate() {
            if cell.bg == blank {
                continue;
            }
            if let Some((_, end, previous)) = backgrounds.last_mut()
                && *end == column
                && *previous == cell.bg
            {
                *end += 1;
            } else {
                backgrounds.push((column, column + 1, cell.bg));
            }
        }

        let mut text = String::new();
        let mut columns = Vec::new();
        let mut runs = Vec::<TextRun>::new();
        let end = cells.iter().rposition(visible_glyph).map_or(0, |i| i + 1);
        for (column, cell) in cells[..end].iter().enumerate() {
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let start = text.len();
            if visible_glyph(cell) {
                text.push(cell.c);
                if let Some(marks) = cell.zerowidth() {
                    text.extend(marks);
                }
            } else {
                text.push(' ');
            }
            let len = text.len() - start;
            columns.resize(text.len(), column);
            let font = cell_font(cell.flags);
            if let Some(run) = runs.last_mut()
                && run.font == font
            {
                run.len += len;
            } else {
                runs.push(text_run(len, font, palette.foreground));
            }
        }

        let mut glyphs = Vec::new();
        if !text.is_empty() {
            let line = text_system.shape_line(text.into(), FONT_SIZE, &runs, None);
            let regular = text_system.resolve_font(&cell_font(Flags::empty()));
            let baseline = baseline_offset(text_system, regular);
            let mut anchors = vec![None; cells.len()];
            for shaped in line.runs.iter().flat_map(|run| run.glyphs.iter()) {
                if let Some(&column) = columns.get(shaped.index) {
                    let anchor: &mut Option<Pixels> = &mut anchors[column];
                    *anchor = Some(anchor.map_or(shaped.position.x, |x| x.min(shaped.position.x)));
                }
            }
            for run in &line.runs {
                for shaped in &run.glyphs {
                    let Some(&column) = columns.get(shaped.index) else {
                        continue;
                    };
                    if visible_glyph(&cells[column]) {
                        let shift =
                            shaped.position.x - anchors[column].unwrap_or(shaped.position.x);
                        glyphs.push(Glyph {
                            column,
                            offset: point(
                                CELL_WIDTH * column as f32 + shift,
                                baseline + shaped.position.y,
                            ),
                            font: run.font_id,
                            id: shaped.id,
                            emoji: shaped.is_emoji,
                        });
                    }
                }
            }
        }

        Self {
            cells: ink,
            glyphs,
            backgrounds,
        }
    }

    fn paint(
        &self,
        origin: Point<Pixels>,
        selection: Option<(SelectionRange, i32)>,
        cursor: Option<(Cursor, Rgba)>,
        palette: &Palette,
        window: &mut Window,
    ) {
        for &(start, end, bg) in &self.backgrounds {
            rectangle(origin, start, end - start, bg, window);
        }
        if let Some((selection, line)) = selection {
            let start = if selection.is_block || selection.start.line.0 == line {
                selection.start.column.0
            } else {
                0
            };
            let end = if selection.is_block || selection.end.line.0 == line {
                selection.end.column.0 + 1
            } else {
                self.cells.len()
            };
            if (selection.start.line.0..=selection.end.line.0).contains(&line) && start < end {
                let start = if self
                    .cells
                    .get(start)
                    .is_some_and(|cell| cell.flags.contains(Flags::WIDE_CHAR_SPACER))
                {
                    start.saturating_sub(1)
                } else {
                    start
                };
                let end = if self
                    .cells
                    .get(end)
                    .is_some_and(|cell| cell.flags.contains(Flags::WIDE_CHAR_SPACER))
                {
                    end + 1
                } else {
                    end
                };
                rectangle(origin, start, end - start, palette.selection, window);
            }
        }
        if let Some((cursor, c)) = cursor {
            paint_cursor(cursor, origin, c, window);
        }
        let fg = |column: usize| {
            let cell = &self.cells[column];
            if cursor.is_some_and(|(cursor, _)| {
                cursor.shape == CursorShape::Block && cursor.point.column.0 == column
            }) {
                cell.bg
            } else {
                cell.fg
            }
        };
        for glyph in &self.glyphs {
            let at = origin + glyph.offset;
            if glyph.emoji {
                let _ = window.paint_emoji(at, glyph.font, glyph.id, FONT_SIZE);
            } else {
                let _ = window.paint_glyph(
                    at,
                    glyph.font,
                    glyph.id,
                    FONT_SIZE,
                    fg(glyph.column).into(),
                );
            }
        }
        for (column, ink) in self.cells.iter().enumerate() {
            if ink
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::HIDDEN)
            {
                continue;
            }
            let count = 1 + usize::from(ink.flags.contains(Flags::WIDE_CHAR));
            let bounds = cell_bounds(origin, column, count);
            let fg = fg(column);
            if let Some(c) = ink.box_char {
                boxes::paint(c, bounds, fg, window);
            }
            decoration(ink, bounds.origin, bounds.size.width, fg, window);
        }
    }
}

fn decoration(ink: &Ink, origin: Point<Pixels>, width: Pixels, fg: Rgba, window: &mut Window) {
    if ink.flags.intersects(Flags::ALL_UNDERLINES) {
        let y = origin.y + UNDERLINE_Y;
        let colour = ink.underline.unwrap_or(fg);
        let style = UnderlineStyle {
            thickness: px(1.),
            color: Some(colour.into()),
            wavy: ink.flags.contains(Flags::UNDERCURL),
        };
        if ink
            .flags
            .intersects(Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE)
        {
            let count = if ink.flags.contains(Flags::DOTTED_UNDERLINE) {
                4
            } else {
                2
            };
            let step = width / count as f32;
            for i in 0..count {
                window.paint_underline(point(origin.x + step * i as f32, y), step * 0.6, &style);
            }
        } else {
            window.paint_underline(point(origin.x, y), width, &style);
            if ink.flags.contains(Flags::DOUBLE_UNDERLINE) {
                window.paint_underline(point(origin.x, y + px(2.)), width, &style);
            }
        }
    }
    if ink.flags.contains(Flags::STRIKEOUT) {
        window.paint_quad(fill(
            Bounds::new(origin + point(px(0.), STRIKE_Y), size(width, px(1.))),
            fg,
        ));
    }
}

fn rectangle(origin: Point<Pixels>, start: usize, count: usize, colour: Rgba, window: &mut Window) {
    window.paint_quad(fill(cell_bounds(origin, start, count), colour));
}

fn paint_cursor(cursor: Cursor, origin: Point<Pixels>, colour: Rgba, window: &mut Window) {
    let at = origin + point(CELL_WIDTH * cursor.point.column.0 as f32, CURSOR_INSET_Y);
    let height = ROW_HEIGHT - 2. * CURSOR_INSET_Y;
    let width = CELL_WIDTH * cursor.width as f32;
    let mut rect =
        |x, y, w, h| window.paint_quad(fill(Bounds::new(at + point(x, y), size(w, h)), colour));
    let (zero, edge) = (px(0.), px(1.));
    match cursor.shape {
        CursorShape::Block => rect(zero, zero, width, height),
        CursorShape::Beam => rect(zero, zero, px(2.), height),
        CursorShape::Underline => rect(zero, height - px(2.), width, px(2.)),
        CursorShape::HollowBlock => {
            rect(zero, zero, width, edge);
            rect(zero, height - edge, width, edge);
            rect(zero, edge, edge, height - 2. * edge);
            rect(width - edge, edge, edge, height - 2. * edge);
        }
        CursorShape::Hidden => {}
    }
}

fn visible_glyph(cell: &Cell) -> bool {
    !cell
        .flags
        .intersects(Flags::HIDDEN | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        && !cell.c.is_control()
        && !boxes::is_box(cell.c)
        && (cell.c != ' ' || cell.zerowidth().is_some())
}

fn cell_width(cell: &Cell) -> usize {
    1 + usize::from(cell.flags.contains(Flags::WIDE_CHAR))
}

fn baseline_offset(text: &WindowTextSystem, regular: FontId) -> Pixels {
    // GPUI 0.3 expects positive descent here, but the Mac returns it signed.
    let ascent = text.ascent(regular, FONT_SIZE);
    let descent = text.descent(regular, FONT_SIZE).abs();
    (ROW_HEIGHT - ascent - descent) / 2. + ascent
}

fn cell_font(flags: Flags) -> Font {
    static FEATURES: LazyLock<FontFeatures> = LazyLock::new(|| {
        FontFeatures(Arc::new(
            ["liga", "clig", "calt", "dlig"]
                .map(|tag| (tag.into(), 0))
                .to_vec(),
        ))
    });
    Font {
        weight: if flags.contains(Flags::BOLD) {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        },
        style: if flags.contains(Flags::ITALIC) {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        features: FEATURES.clone(),
        ..font(CODE_FONT)
    }
}

fn text_run(len: usize, font: Font, colour: Rgba) -> TextRun {
    TextRun {
        len,
        font,
        color: colour.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

pub(super) fn shape_label(text: &str, colour: Rgba, window: &Window) -> ShapedLine {
    let run = text_run(text.len(), cell_font(Flags::empty()), colour);
    window
        .text_system()
        .shape_line(text.to_owned().into(), FONT_SIZE, &[run], None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};
    use gpui_kit::{TextSystem, rgb};
    use std::borrow::Cow;

    #[test]
    fn fallback_stays_on_the_grid_and_only_changed_rows_lose_their_shapes() {
        let fonts = Arc::new(TextSystem::new(Arc::new(
            gpui_platform_apple::AppleTextSystem::new(),
        )));
        fonts
            .add_fonts(vec![
                Cow::Borrowed(include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf")),
                Cow::Borrowed(include_bytes!("../../assets/fonts/IBMPlexMono-Italic.ttf")),
                Cow::Borrowed(include_bytes!(
                    "../../assets/fonts/IBMPlexMono-SemiBold.ttf"
                )),
            ])
            .unwrap();
        let text = WindowTextSystem::new(fonts);
        let palette = Palette {
            theme: Theme::Dark,
            background: rgb(0x0b0d10),
            foreground: rgb(0xf4f5f6),
            quiet: rgb(0xa3a8b2),
            selection: rgb(0x1f232a),
        };
        let descenders = Drawing::new(
            &[
                Cell {
                    c: 'g',
                    ..Cell::default()
                },
                Cell {
                    c: 'y',
                    ..Cell::default()
                },
            ],
            &palette,
            &Colors::default(),
            &text,
        );
        assert_eq!(descenders.glyphs.len(), 2);
        for glyph in descenders.glyphs {
            assert!((glyph.offset.y - px(14.5)).abs() < px(0.05));
        }
        let mut term = Term::new(
            Config::default(),
            &Size {
                columns: 32,
                lines: 3,
            },
            VoidListener,
        );
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, "A界B😀C əğşe\u{301}\r\n\x1b[3mItalic".as_bytes());

        let mut screen = Screen::default();
        assert!(screen.read(&term));
        assert_eq!(screen.rows[0].cells[1].c, '界');
        assert_eq!(cell_width(&screen.rows[0].cells[1]), 2);
        assert!(
            screen.rows[0].cells[2]
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
        );
        assert_eq!(cell_width(&screen.rows[0].cells[4]), 2);
        assert_eq!(screen.rows[0].cells[11].zerowidth(), Some(&['\u{301}'][..]));
        assert!(screen.rows[1].cells[0].flags.contains(Flags::ITALIC));
        let regular = cell_font(Flags::empty());
        let italic = cell_font(Flags::ITALIC);
        assert_eq!(italic.family.as_ref(), CODE_FONT);
        assert_ne!(text.resolve_font(&regular), text.resolve_font(&italic));

        for row in &mut screen.rows {
            row.drawing = Some(Drawing::new(&row.cells, &palette, &screen.overrides, &text));
        }
        let italics = screen.rows[1].drawing.as_ref().unwrap();
        assert_eq!(italics.glyphs[0].font, text.resolve_font(&italic));
        let drawing = screen.rows[0].drawing.as_ref().unwrap();
        for column in [0, 1, 3, 4, 6, 8, 9, 10, 11] {
            let at = drawing
                .glyphs
                .iter()
                .filter(|glyph| glyph.column == column)
                .map(|glyph| glyph.offset.x)
                .min();
            assert_eq!(at, Some(CELL_WIDTH * column as f32), "column {column}");
        }
        assert!(
            drawing
                .glyphs
                .iter()
                .any(|glyph| glyph.column == 4 && glyph.emoji)
        );

        assert!(!screen.read(&term));
        assert!(screen.rows.iter().all(|row| row.drawing.is_some()));
        parser.advance(&mut term, b"!");
        assert!(screen.read(&term));
        assert!(screen.rows[0].drawing.is_some());
        assert!(screen.rows[1].drawing.is_none());
        assert!(screen.rows[2].drawing.is_some());
    }
}
