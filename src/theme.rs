//! The two themes, and turning terminal colours into screen colours.

use std::path::Path;

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui::{App, Hsla, Rems, Rgba, Window, px, rems};

use crate::config::Config;
use crate::servers::Kind;
use crate::view::Look;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub bg: Rgb,
    pub side: Rgb,
    pub active: Rgb,
    pub line: Rgb,
    pub ink: Rgb,
    pub dim: Rgb,
    pub accent: Rgb,
    pub wait: Rgb,
    pub selection: Rgb,
    ansi: [Rgb; 16],
}

const fn hex(value: u32) -> Rgb {
    Rgb { r: (value >> 16) as u8, g: (value >> 8) as u8, b: value as u8 }
}

pub const GRAPHITE: Theme = Theme {
    bg: hex(0x17181b),
    side: hex(0x1f2125),
    active: hex(0x2d3036),
    line: hex(0x30333a),
    ink: hex(0xe8e9ec),
    dim: hex(0x9ca1ab),
    accent: hex(0x9dbbff),
    wait: hex(0xf2b8a0),
    selection: hex(0x3a4766),
    ansi: [
        hex(0x3a3d44),
        hex(0xf28b82),
        hex(0xa5d6a0),
        hex(0xf0d58a),
        hex(0x9dbbff),
        hex(0xd9a8f0),
        hex(0x8fd3dc),
        hex(0xd0d3d9),
        hex(0x7d828d),
        hex(0xffa69e),
        hex(0xbfe8ba),
        hex(0xffe6a3),
        hex(0xbacfff),
        hex(0xe9c4fa),
        hex(0xaee6ed),
        hex(0xffffff),
    ],
};

pub const PAPER: Theme = Theme {
    bg: hex(0xffffff),
    side: hex(0xf1f2f4),
    active: hex(0xdfe2e7),
    line: hex(0xd8dbe0),
    ink: hex(0x1c1e22),
    dim: hex(0x5b616b),
    accent: hex(0x2c56c4),
    wait: hex(0xa8431f),
    selection: hex(0xc9d8fb),
    ansi: [
        hex(0x1c1e22),
        hex(0xb3261e),
        hex(0x23702a),
        hex(0x7d5700),
        hex(0x2c56c4),
        hex(0x8a3aa8),
        hex(0x0b6b78),
        hex(0x5b616b),
        hex(0x6b717c),
        hex(0xc4372e),
        hex(0x2f7f36),
        hex(0x8c6200),
        hex(0x3f69d6),
        hex(0x9c4bbb),
        hex(0x177a88),
        hex(0x3a3d44),
    ],
};

pub fn hsla(color: Rgb) -> Hsla {
    Rgba { r: color.r as f32 / 255., g: color.g as f32 / 255., b: color.b as f32 / 255., a: 1. }.into()
}

pub fn mix(from: Rgb, to: Rgb, amount: f32) -> Rgb {
    let part = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * amount).round() as u8;
    Rgb { r: part(from.r, to.r), g: part(from.g, to.g), b: part(from.b, to.b) }
}

fn luminance(color: Rgb) -> f32 {
    let part = |value: u8| {
        let value = value as f32 / 255.;
        if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * part(color.r) + 0.7152 * part(color.g) + 0.0722 * part(color.b)
}

pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Text below this contrast is hard to read. Programs often pick colours for a dark
/// background, so pale yellow or green on Paper is darkened until it reaches this.
const READABLE: f32 = 3.5;

pub fn readable(fg: Rgb, bg: Rgb) -> Rgb {
    if fg == bg || contrast(fg, bg) >= READABLE {
        return fg;
    }
    let (black, white) = (hex(0x000000), hex(0xffffff));
    let target = if contrast(black, bg) > contrast(white, bg) { black } else { white };
    (1..=10)
        .map(|step| mix(fg, target, step as f32 / 10.))
        .find(|&color| contrast(color, bg) >= READABLE)
        .unwrap_or(target)
}

impl Theme {
    pub fn kind(&self, kind: Kind) -> Rgb {
        match kind {
            Kind::Unmarked => self.dim,
            Kind::Production => self.ansi[1],
            Kind::Testing => self.ansi[3],
            Kind::Personal => self.ansi[2],
        }
    }

    /// Tabs of the same project have the same colour. Red, yellow and green are for servers.
    pub fn project(&self, folder: Option<&Path>) -> Rgb {
        let pink = if self.bg == PAPER.bg { hex(0xa8326e) } else { hex(0xf2a0c4) };
        let colors = [self.accent, self.ansi[5], self.ansi[6], pink];
        let bytes = folder.into_iter().flat_map(|folder| folder.as_os_str().as_encoded_bytes());
        // FNV-1a, which spreads names that are nearly the same.
        let hash = bytes.fold(0x811c9dc5u32, |hash, &byte| (hash ^ byte as u32).wrapping_mul(0x01000193));
        if folder.is_none() { self.accent } else { colors[(hash >> 8) as usize % colors.len()] }
    }

    pub fn claude(&self) -> Rgb {
        if self.bg == PAPER.bg { hex(0xa84b29) } else { hex(0xe08a6b) }
    }

    /// Behind the name of a production server, so you always know where you are typing.
    pub fn warning(&self) -> Rgb {
        mix(self.bg, self.ansi[1], 0.18)
    }

    /// Colours a program set itself (OSC 4, 10, 11) win over the theme.
    pub fn resolve(&self, color: Color, set: &Colors) -> Rgb {
        match color {
            Color::Spec(rgb) => rgb,
            Color::Indexed(index) => set[index as usize].unwrap_or_else(|| self.index(index as usize)),
            Color::Named(name) => set[name].unwrap_or_else(|| self.index(name as usize)),
        }
    }

    /// The engine's colour numbers: 0-15 the palette, 16-255 the fixed cube and greys,
    /// then the named ones.
    pub fn index(&self, index: usize) -> Rgb {
        const FOREGROUND: usize = NamedColor::Foreground as usize;
        const BACKGROUND: usize = NamedColor::Background as usize;
        const CURSOR: usize = NamedColor::Cursor as usize;
        const DIM_BLACK: usize = NamedColor::DimBlack as usize;
        const DIM_WHITE: usize = NamedColor::DimWhite as usize;
        const DIM_FOREGROUND: usize = NamedColor::DimForeground as usize;
        match index {
            0..16 => self.ansi[index],
            16..232 => {
                let cube = index - 16;
                let level = |value: usize| if value == 0 { 0 } else { (55 + value * 40) as u8 };
                Rgb { r: level(cube / 36), g: level(cube / 6 % 6), b: level(cube % 6) }
            }
            232..256 => {
                let grey = (8 + (index - 232) * 10) as u8;
                Rgb { r: grey, g: grey, b: grey }
            }
            BACKGROUND => self.bg,
            CURSOR => self.accent,
            DIM_BLACK..=DIM_WHITE => mix(self.ansi[index - DIM_BLACK], self.bg, 0.35),
            DIM_FOREGROUND => self.dim,
            FOREGROUND => self.ink,
            _ => self.ink,
        }
    }
}

/// A length outside the terminal, as it is with the usual size of the menus.
pub const fn ui(length: f32) -> Rems {
    rems(length / 16.)
}

/// Makes all [`ui`] lengths fit the size of the menus that you chose.
pub fn set_menu_size(window: &mut Window, cx: &App) {
    let config = &cx.global::<Look>().config;
    window.set_rem_size(px(16. * config.menu_size / Config::default().menu_size));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_palettes_are_readable() {
        for theme in [GRAPHITE, PAPER] {
            for color in [theme.ink, theme.dim, theme.accent, theme.wait, theme.claude()] {
                assert!(contrast(color, theme.bg) >= 4.5, "{color:?}");
                assert!(contrast(color, theme.active) >= 4., "{color:?} on active");
            }
            for color in [theme.ink, theme.kind(Kind::Production)] {
                assert!(contrast(color, theme.warning()) >= 4.5, "{color:?} on the warning");
            }
            for color in &theme.ansi[1..8] {
                assert!(contrast(*color, theme.bg) >= 4.5, "{color:?}");
            }
        }
    }

    #[test]
    fn pale_text_is_darkened_on_paper_only() {
        let pale = hex(0xffffaf);
        assert!(contrast(readable(pale, PAPER.bg), PAPER.bg) >= READABLE);
        assert_eq!(readable(pale, GRAPHITE.bg), pale);
        assert_eq!(readable(PAPER.bg, PAPER.bg), PAPER.bg, "hidden text stays hidden");
    }

    #[test]
    fn colour_cube() {
        assert_eq!(GRAPHITE.index(16), hex(0x000000));
        assert_eq!(GRAPHITE.index(231), hex(0xffffff));
        assert_eq!(GRAPHITE.index(196), hex(0xff0000));
        assert_eq!(GRAPHITE.index(255), hex(0xeeeeee));
    }
}
