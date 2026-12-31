//! Lines and blocks (`─ │ ╭ █ ▌`) drawn as shapes. Fonts leave small gaps between these,
//! which breaks up tables, borders and progress bars.

use gpui::{BorderStyle, Bounds, Corners, Edges, Hsla, PaintQuad, Pixels, fill, point, px, quad, size};

/// Weights of the arms going up, down, left and right: 0 none, 1 light, 2 heavy.
/// Starts at U+250C, four digits for each character up to U+254B.
const CORNERS_AND_CROSSES: &str = "\
0101 0102 0201 0202 0110 0120 0210 0220 1001 1002 2001 2002 1010 1020 2010 2020 \
1101 1102 2101 1201 2201 2102 1202 2202 1110 1120 2110 1210 2210 2120 1220 2220 \
0111 0121 0112 0122 0211 0221 0212 0222 1011 1021 1012 1022 2011 2021 2012 2022 \
1111 1121 1112 1122 2111 1211 2211 2121 2112 1221 1212 2122 1222 2221 2212 2222";

fn arms(c: char) -> Option<[u8; 4]> {
    let parse = |text: &str| <[u8; 4]>::try_from(text.as_bytes()).ok().map(|a| a.map(|d| d - b'0'));
    parse(match c {
        '─' | '┄' | '┈' | '╌' => "0011",
        '━' | '┅' | '┉' | '╍' => "0022",
        '│' | '┆' | '┊' | '╎' => "1100",
        '┃' | '┇' | '┋' | '╏' => "2200",
        '╴' => "0010",
        '╵' => "1000",
        '╶' => "0001",
        '╷' => "0100",
        '╸' => "0020",
        '╹' => "2000",
        '╺' => "0002",
        '╻' => "0200",
        '╼' => "0012",
        '╽' => "1200",
        '╾' => "0021",
        '╿' => "2100",
        '┌'..='╋' => {
            let start = (c as usize - '┌' as usize) * 5;
            &CORNERS_AND_CROSSES[start..start + 4]
        }
        _ => return None,
    })
}

/// The parts of the cell a block covers, as `(left, top, right, bottom)` in eighths.
fn blocks(c: char) -> Option<Vec<(u8, u8, u8, u8)>> {
    const UPPER_LEFT: u8 = 1;
    const UPPER_RIGHT: u8 = 2;
    const LOWER_LEFT: u8 = 4;
    const LOWER_RIGHT: u8 = 8;
    let code = c as u32;
    let quarters = match c {
        '▀' => return Some(vec![(0, 0, 8, 4)]),
        '▁'..='█' => return Some(vec![(0, 8 - (code - 0x2580) as u8, 8, 8)]),
        '▉'..='▏' => return Some(vec![(0, 0, 8 - (code - 0x2588) as u8, 8)]),
        '▐' => return Some(vec![(4, 0, 8, 8)]),
        '▔' => return Some(vec![(0, 0, 8, 1)]),
        '▕' => return Some(vec![(7, 0, 8, 8)]),
        '▖' => LOWER_LEFT,
        '▗' => LOWER_RIGHT,
        '▘' => UPPER_LEFT,
        '▙' => UPPER_LEFT | LOWER_LEFT | LOWER_RIGHT,
        '▚' => UPPER_LEFT | LOWER_RIGHT,
        '▛' => UPPER_LEFT | UPPER_RIGHT | LOWER_LEFT,
        '▜' => UPPER_LEFT | UPPER_RIGHT | LOWER_RIGHT,
        '▝' => UPPER_RIGHT,
        '▞' => UPPER_RIGHT | LOWER_LEFT,
        '▟' => UPPER_RIGHT | LOWER_LEFT | LOWER_RIGHT,
        _ => return None,
    };
    let places = [
        (UPPER_LEFT, (0, 0, 4, 4)),
        (UPPER_RIGHT, (4, 0, 8, 4)),
        (LOWER_LEFT, (0, 4, 4, 8)),
        (LOWER_RIGHT, (4, 4, 8, 8)),
    ];
    Some(places.into_iter().filter(|(bit, _)| quarters & bit != 0).map(|(_, part)| part).collect())
}

pub fn is_shape(c: char) -> bool {
    matches!(c, '░' | '▒' | '▓' | '╭'..='╰') || arms(c).is_some() || blocks(c).is_some()
}

/// Draws `c` into `cell`, or adds nothing if it is not one of these characters.
pub fn draw(c: char, cell: Bounds<Pixels>, color: Hsla, scale: f32, out: &mut Vec<PaintQuad>) {
    let snap = |value: Pixels| px((f32::from(value) * scale).round() / scale);
    let (left, top) = (snap(cell.left()), snap(cell.top()));
    let (right, bottom) = (snap(cell.right()), snap(cell.bottom()));
    let mut area = |x0: Pixels, y0: Pixels, x1: Pixels, y1: Pixels, color: Hsla| {
        out.push(fill(Bounds::from_corners(point(x0, y0), point(x1, y1)), color));
    };

    if let Some(shade) = ['░', '▒', '▓'].iter().position(|&s| s == c) {
        return area(left, top, right, bottom, color.opacity(0.25 * (shade + 1) as f32));
    }
    if let Some(parts) = blocks(c) {
        for (x0, y0, x1, y1) in parts {
            let x = |eighth: u8| snap(left + (right - left) * (eighth as f32 / 8.));
            let y = |eighth: u8| snap(top + (bottom - top) * (eighth as f32 / 8.));
            area(x(x0), y(y0), x(x1), y(y1), color);
        }
        return;
    }

    let light = snap((cell.size.width * 0.12).max(px(1.)));
    let thickness = |weight: u8| light * weight as f32;
    let start = |low: Pixels, high: Pixels, weight| snap((low + high - thickness(weight)) / 2.);
    if let Some([up, down, west, east]) = arms(c) {
        // Arms run past the middle by the width of the line they meet, so corners are square.
        let (upright, flat) = (up.max(down), west.max(east));
        let (x, y) = (start(left, right, upright), start(top, bottom, flat));
        let (x_end, y_end) = (x + thickness(upright), y + thickness(flat));
        for (weight, from, to) in [(up, top, y_end), (down, y, bottom)] {
            if weight > 0 {
                let x = start(left, right, weight);
                area(x, from, x + thickness(weight), to, color);
            }
        }
        for (weight, from, to) in [(west, left, x_end), (east, x, right)] {
            if weight > 0 {
                let y = start(top, bottom, weight);
                area(from, y, to, y + thickness(weight), color);
            }
        }
    } else if matches!(c, '╭'..='╰') {
        // Two borders of a rounded box that reaches from the middle to the cell's edges.
        let (x, y) = (start(left, right, 1), start(top, bottom, 1));
        let radius = (right - x).min(bottom - y);
        let (goes_right, goes_down) = (matches!(c, '╭' | '╰'), matches!(c, '╭' | '╮'));
        let (x0, x1) = if goes_right { (x, right) } else { (left, x + light) };
        let (y0, y1) = if goes_down { (y, bottom) } else { (top, y + light) };
        let none = px(0.);
        let corner = |wanted: bool| if wanted { radius } else { none };
        let edge = |wanted: bool| if wanted { light } else { none };
        out.push(quad(
            Bounds::new(point(x0, y0), size(x1 - x0, y1 - y0)),
            Corners {
                top_left: corner(goes_right && goes_down),
                top_right: corner(!goes_right && goes_down),
                bottom_right: corner(!goes_right && !goes_down),
                bottom_left: corner(goes_right && !goes_down),
            },
            gpui::transparent_black(),
            Edges {
                top: edge(goes_down),
                right: edge(!goes_right),
                bottom: edge(!goes_down),
                left: edge(goes_right),
            },
            color,
            BorderStyle::Solid,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables() {
        assert_eq!(CORNERS_AND_CROSSES.split(' ').count(), '╋' as usize - '┌' as usize + 1);
        for (c, expected) in [
            ('┌', [0, 1, 0, 1]),
            ('┘', [1, 0, 1, 0]),
            ('├', [1, 1, 0, 1]),
            ('┤', [1, 1, 1, 0]),
            ('┬', [0, 1, 1, 1]),
            ('┴', [1, 0, 1, 1]),
            ('┼', [1, 1, 1, 1]),
            ('╋', [2, 2, 2, 2]),
        ] {
            assert_eq!(arms(c), Some(expected), "{c}");
        }
        assert_eq!(blocks('█'), Some(vec![(0, 0, 8, 8)]));
        assert_eq!(blocks('▄'), Some(vec![(0, 4, 8, 8)]));
        assert_eq!(blocks('▌'), Some(vec![(0, 0, 4, 8)]));
        assert_eq!(blocks('▏'), Some(vec![(0, 0, 1, 8)]));
        assert!(is_shape('╭') && is_shape('▒') && !is_shape('a') && !is_shape('═'));
    }
}
