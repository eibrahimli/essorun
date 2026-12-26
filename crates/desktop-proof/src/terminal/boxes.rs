//! Draws box characters up to cell edges, including at fractional scales.

use gpui_kit::{Bounds, PathBuilder, Pixels, Rgba, Window, fill, point, px, size};

// U+2500 through U+257F. Each digit gives the stroke reaching towards
// the top, right, bottom or left: 0 none, 1 light, 2 heavy, 3 double.
const ARMS: [u16; 128] = [
    0x0101, 0x0202, 0x1010, 0x2020, 0x0101, 0x0202, 0x1010, 0x2020, 0x0101, 0x0202, 0x1010, 0x2020,
    0x0110, 0x0210, 0x0120, 0x0220, 0x0011, 0x0012, 0x0021, 0x0022, 0x1100, 0x1200, 0x2100, 0x2200,
    0x1001, 0x1002, 0x2001, 0x2002, 0x1110, 0x1210, 0x2110, 0x1120, 0x2120, 0x2210, 0x1220, 0x2220,
    0x1011, 0x1012, 0x2011, 0x1021, 0x2021, 0x2012, 0x1022, 0x2022, 0x0111, 0x0112, 0x0211, 0x0212,
    0x0121, 0x0122, 0x0221, 0x0222, 0x1101, 0x1102, 0x1201, 0x1202, 0x2101, 0x2102, 0x2201, 0x2202,
    0x1111, 0x1112, 0x1211, 0x1212, 0x2111, 0x1121, 0x2121, 0x2112, 0x2211, 0x1122, 0x1221, 0x2212,
    0x1222, 0x2122, 0x2221, 0x2222, 0x0101, 0x0202, 0x1010, 0x2020, 0x0303, 0x3030, 0x0310, 0x0130,
    0x0330, 0x0013, 0x0031, 0x0033, 0x1300, 0x3100, 0x3300, 0x1003, 0x3001, 0x3003, 0x1310, 0x3130,
    0x3330, 0x1013, 0x3031, 0x3033, 0x0313, 0x0131, 0x0333, 0x1303, 0x3101, 0x3303, 0x1313, 0x3131,
    0x3333, 0x0110, 0x0011, 0x1001, 0x1100, 0x0000, 0x0000, 0x0000, 0x0001, 0x1000, 0x0100, 0x0010,
    0x0002, 0x2000, 0x0200, 0x0020, 0x0201, 0x1020, 0x0102, 0x2010,
];

pub(super) fn is_box(c: char) -> bool {
    ('\u{2500}'..='\u{257f}').contains(&c)
}

pub(super) fn paint(c: char, bounds: Bounds<Pixels>, colour: Rgba, window: &mut Window) {
    let index = c as usize - 0x2500;
    let left = bounds.left();
    let top = bounds.top();
    let right = bounds.right();
    let bottom = bounds.bottom();
    let centre = bounds.center();
    if (0x6d..=0x73).contains(&index) {
        let edges = [
            point(centre.x, top),
            point(right, centre.y),
            point(centre.x, bottom),
            point(left, centre.y),
        ];
        let mut path = PathBuilder::stroke(px(1.));
        if index <= 0x70 {
            let code = ARMS[index];
            let mut ends = edges
                .into_iter()
                .enumerate()
                .filter(|(direction, _)| code & (0xf000 >> (direction * 4)) != 0)
                .map(|(_, p)| p);
            if let (Some(a), Some(b)) = (ends.next(), ends.next()) {
                let corner = point(
                    if a.y == centre.y { a.x } else { b.x },
                    if a.x == centre.x { a.y } else { b.y },
                );
                let start = centre + (a - centre) * 0.6;
                let end = centre + (b - centre) * 0.6;
                path.move_to(a);
                path.line_to(start);
                path.curve_to(
                    end,
                    point(
                        corner.x + (centre.x - corner.x) * 0.4,
                        corner.y + (centre.y - corner.y) * 0.4,
                    ),
                );
                path.line_to(b);
            }
        } else {
            if index != 0x72 {
                path.move_to(point(left, bottom));
                path.line_to(point(right, top));
            }
            if index != 0x71 {
                path.move_to(point(left, top));
                path.line_to(point(right, bottom));
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, colour);
        }
        return;
    }

    let dashes = match index {
        0x04..=0x07 => 3,
        0x08..=0x0b => 4,
        0x4c..=0x4f => 2,
        _ => 0,
    };
    if dashes != 0 {
        let vertical = index & 2 != 0;
        let thickness = px(if index & 1 == 0 { 1. } else { 2. });
        let (start, end, cross) = if vertical {
            (top, bottom, centre.x)
        } else {
            (left, right, centre.y)
        };
        let period = (end - start) / dashes as f32;
        for i in 0..dashes {
            let a = start + period * (i as f32 + 0.12);
            let b = a + period * 0.76;
            stroke(vertical, a, b, cross, thickness, colour, window);
        }
        return;
    }

    let arms = ARMS[index];
    let weights = [arms >> 12, (arms >> 8) & 15, (arms >> 4) & 15, arms & 15];
    let extend = |weight| match weight {
        3 => px(1.5),
        2 => px(1.),
        1 => px(0.5),
        _ => px(0.),
    };
    for (direction, weight) in weights.into_iter().enumerate() {
        let vertical = direction % 2 == 0;
        let (mid, cross, edge) = match direction {
            0 => (centre.y, centre.x, top),
            1 => (centre.x, centre.y, right),
            2 => (centre.y, centre.x, bottom),
            _ => (centre.x, centre.y, left),
        };
        let overlap = extend(weights[(direction + 1) % 4].max(weights[(direction + 3) % 4]));
        let tip = if edge < mid {
            mid + overlap
        } else {
            mid - overlap
        };
        let (start, end) = (edge.min(tip), edge.max(tip));
        match weight {
            1 | 2 => stroke(
                vertical,
                start,
                end,
                cross,
                px(f32::from(weight)),
                colour,
                window,
            ),
            3 => {
                // In a corner, stop each parallel rail at its matching rail.
                let at_turn = weights[(direction + 2) % 4] == 0
                    && weights[(direction + 1) % 4].max(weights[(direction + 3) % 4]) == 3;
                for offset in [-1., 1.] {
                    let tip = if at_turn {
                        let cross_positive = weights[if vertical { 1 } else { 2 }] == 3;
                        let edge_positive = edge > mid;
                        let sign = if cross_positive == edge_positive {
                            1.
                        } else {
                            -1.
                        };
                        mid + px(sign * offset) + if edge_positive { px(-0.5) } else { px(0.5) }
                    } else {
                        tip
                    };
                    stroke(
                        vertical,
                        edge.min(tip),
                        edge.max(tip),
                        cross + px(offset),
                        px(1.),
                        colour,
                        window,
                    );
                }
            }
            _ => {}
        }
    }
}

fn stroke(
    vertical: bool,
    a: Pixels,
    b: Pixels,
    cross: Pixels,
    thickness: Pixels,
    colour: Rgba,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    let snap = |p: Pixels| px((f32::from(p) * scale).round() / scale);
    let cross = snap(cross - thickness / 2.);
    let (a, b) = (snap(a), snap(b));
    let bounds = if vertical {
        Bounds::new(point(cross, a), size(thickness, b - a))
    } else {
        Bounds::new(point(a, cross), size(b - a, thickness))
    };
    window.paint_quad(fill(bounds, colour));
}
