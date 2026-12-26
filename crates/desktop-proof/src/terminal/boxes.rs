//! Draws box characters up to cell edges, including at fractional scales.

use gpui_kit::{Bounds, PathBuilder, Pixels, Point, Rgba, Window, fill, point, px, size};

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
    ('\u{2500}'..='\u{259f}').contains(&c)
}

pub(super) fn paint(c: char, bounds: Bounds<Pixels>, colour: Rgba, window: &mut Window) {
    if c >= '\u{2580}' {
        blocks(c, bounds, window.scale_factor(), |bounds, opacity| {
            window.paint_quad(fill(bounds, colour.opacity(opacity)));
        });
        return;
    }
    let index = c as usize - 0x2500;
    let left = bounds.left();
    let top = bounds.top();
    let right = bounds.right();
    let bottom = bounds.bottom();
    let centre = bounds.center();
    if (0x6d..=0x73).contains(&index) {
        let mut path = PathBuilder::stroke(px(1.));
        if index <= 0x70 {
            let [a, start, centre, end, b] = corner(bounds, index, window.scale_factor());
            path.move_to(a);
            path.line_to(start);
            path.curve_to(end, centre);
            path.line_to(b);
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

fn corner(bounds: Bounds<Pixels>, index: usize, scale: f32) -> [Point<Pixels>; 5] {
    let (left, top, right, bottom) = (
        snap(bounds.left(), scale),
        snap(bounds.top(), scale),
        snap(bounds.right(), scale),
        snap(bounds.bottom(), scale),
    );
    let centre = bounds
        .center()
        .map(|p| light_stroke_edge(p, scale) + px(0.5));
    let radius = px(3.6);
    let approach = [
        (
            point(centre.x, top),
            point(centre.x, snap(centre.y - radius, scale).max(top)),
        ),
        (
            point(right, centre.y),
            point(snap(centre.x + radius, scale).min(right), centre.y),
        ),
        (
            point(centre.x, bottom),
            point(centre.x, snap(centre.y + radius, scale).min(bottom)),
        ),
        (
            point(left, centre.y),
            point(snap(centre.x - radius, scale).max(left), centre.y),
        ),
    ];
    let (first, last) = match index {
        0x6d => (1, 2),
        0x6e => (2, 3),
        0x6f => (0, 3),
        _ => (0, 1),
    };
    let (a, start) = approach[first];
    let (b, end) = approach[last];
    [a, start, centre, end, b]
}

// Rectangles use eighths of the cell and do not overlap.
fn blocks(c: char, bounds: Bounds<Pixels>, scale: f32, mut paint: impl FnMut(Bounds<Pixels>, f32)) {
    let at = |x, y| {
        let x = bounds.left() + bounds.size.width * (f32::from(x) / 8.);
        let y = bounds.top() + bounds.size.height * (f32::from(y) / 8.);
        point(snap(x, scale), snap(y, scale))
    };
    let mut rect = |x, y, w, h, opacity| {
        let start = at(x, y);
        let end = at(x + w, y + h);
        paint(Bounds::from_corners(start, end), opacity);
    };
    let index = (c as u32 - 0x2580) as u8;
    match index {
        0 => rect(0, 0, 8, 4, 1.),
        1..=8 => rect(0, 8 - index, 8, index, 1.),
        9..=15 => rect(0, 0, 16 - index, 8, 1.),
        16 => rect(4, 0, 4, 8, 1.),
        17..=19 => rect(0, 0, 8, 8, f32::from(index - 16) / 4.),
        20 => rect(0, 0, 8, 1, 1.),
        21 => rect(7, 0, 1, 8, 1.),
        _ => {
            // Bits are upper left, upper right, lower left and lower right.
            let quadrants = [4, 8, 1, 13, 9, 7, 11, 6, 2, 14][usize::from(index - 22)];
            for quadrant in 0..4 {
                if quadrants & (1 << quadrant) != 0 {
                    rect(quadrant % 2 * 4, quadrant / 2 * 4, 4, 4, 1.);
                }
            }
        }
    }
}

fn snap(p: Pixels, scale: f32) -> Pixels {
    px((f32::from(p) * scale).round() / scale)
}

fn light_stroke_edge(centre: Pixels, scale: f32) -> Pixels {
    snap(centre - px(0.5), scale)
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
    let cross = snap(cross - thickness / 2., scale);
    let (a, b) = (snap(a, scale), snap(b, scale));
    let bounds = if vertical {
        Bounds::new(point(cross, a), size(thickness, b - a))
    } else {
        Bounds::new(point(a, cross), size(b - a, thickness))
    };
    window.paint_quad(fill(bounds, colour));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_corners_use_tangents_that_line_up_with_straight_strokes() {
        let bounds = Bounds::new(point(px(31.2), px(18.)), size(px(7.2), px(20.)));
        for scale in [1., 2.] {
            for index in 0x6d..=0x70 {
                let [a, start, centre, end, b] = corner(bounds, index, scale);
                assert_eq!(centre.x - px(0.5), snap(bounds.center().x - px(0.5), scale));
                assert_eq!(centre.y - px(0.5), snap(bounds.center().y - px(0.5), scale));
                for (edge, tangent) in [(a, start), (b, end)] {
                    if edge.y == centre.y {
                        assert_eq!(edge.y, tangent.y);
                        assert_eq!(edge.x, snap(edge.x, scale));
                        assert_eq!(tangent.x, snap(tangent.x, scale));
                        assert!((edge.x - centre.x).abs() >= (tangent.x - centre.x).abs());
                    } else {
                        assert_eq!(edge.x, tangent.x);
                        assert_eq!(edge.x, centre.x);
                        assert_eq!(edge.y, snap(edge.y, scale));
                        assert_eq!(tangent.y, snap(tangent.y, scale));
                        assert!(((tangent.y - centre.y).abs() - px(3.6)).abs() <= px(0.5));
                    }
                }
            }
        }
    }

    #[test]
    fn block_elements_snap_to_shared_edges_and_keep_shade_opacity() {
        let area = Bounds::new(point(px(24.), px(18.)), size(px(7.2), px(20.)));
        for scale in [1., 2.] {
            let mut last_edge = None;
            for column in 0..192 {
                let left = area.left() + area.size.width * column as f32;
                let right = area.left() + area.size.width * (column + 1) as f32;
                let cell =
                    Bounds::from_corners(point(left, area.top()), point(right, area.bottom()));
                blocks('█', cell, scale, |region, opacity| {
                    assert_eq!(last_edge.unwrap_or(region.left()), region.left());
                    assert_eq!(region.right(), snap(right, scale));
                    assert_eq!(opacity, 1.);
                    last_edge = Some(region.right());
                });
            }
        }

        let area = Bounds::new(point(px(0.), px(0.)), size(px(8.), px(8.)));
        let coverage = [
            32, 8, 16, 24, 32, 40, 48, 56, 64, 56, 48, 40, 32, 24, 16, 8, 32, 64, 64, 64, 8, 8, 16,
            16, 16, 48, 32, 48, 48, 32, 16, 48,
        ];
        for (c, area_covered) in ('\u{2580}'..='\u{259f}').zip(coverage) {
            assert!(is_box(c));
            let mut sum = px(0.);
            let opacity_expected = match c {
                '░' => 0.25,
                '▒' => 0.5,
                '▓' => 0.75,
                _ => 1.,
            };
            blocks(c, area, 1., |region, opacity| {
                sum += region.size.width * f32::from(region.size.height);
                assert_eq!(opacity, opacity_expected, "{c}");
            });
            assert_eq!(sum, px(area_covered as f32), "{c}");
        }
    }
}
