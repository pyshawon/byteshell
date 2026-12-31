//! Small one-colour pictures, drawn for this app. The ones for programs only hint at their logos.

use gpui::prelude::*;
use gpui::{Div, Hsla, Rems, Svg, div, svg};

use crate::theme::{Theme, hsla, ui};

macro_rules! lines {
    ($body:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" "#,
            r#"stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">"#,
            $body,
            "</svg>"
        )
    };
}

pub const SHELL: &str = lines!(r#"<path d="M5 7l5 5-5 5M13 17h6"/>"#);
pub const SERVER: &str = lines!(
    r#"<rect x="3.5" y="4" width="17" height="7" rx="2"/><rect x="3.5" y="13" width="17" height="7" rx="2"/><path d="M7.5 7.5h.01M7.5 16.5h.01M11 7.5h5.5M11 16.5h5.5"/>"#
);
pub const FOLDER: &str = lines!(
    r#"<path d="M3.5 7.5a2 2 0 0 1 2-2h3.8l2.2 2.5h7a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z"/>"#
);
pub const FILE: &str =
    lines!(r#"<path d="M13.5 3.5h-6a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2v-10zM13.5 3.5v5h5"/>"#);
pub const LINK: &str = lines!(r#"<path d="M8 16l8.5-8.5M9.5 7.5h7v7"/>"#);
pub const PLUS: &str = lines!(r#"<path d="M12 5.5v13M5.5 12h13"/>"#);
pub const SPLIT: &str = lines!(r#"<rect x="3.5" y="5" width="17" height="14" rx="2"/><path d="M12 5v14"/>"#);
pub const CLOSE: &str = lines!(r#"<path d="M7 7l10 10M17 7L7 17"/>"#);
pub const MINIMIZE: &str = lines!(r#"<path d="M6.5 12h11"/>"#);
pub const MAXIMIZE: &str = lines!(r#"<rect x="7" y="7" width="10" height="10" rx="1.5"/>"#);
pub const UP: &str = lines!(r#"<path d="M12 19V5.5M6 11.5l6-6 6 6"/>"#);
pub const DOWN: &str = lines!(r#"<path d="M12 5v13.5M6 12.5l6 6 6-6"/>"#);
pub const RELOAD: &str = lines!(r#"<path d="M19 12a7 7 0 1 1-2.2-5.1M19.5 4v4h-4"/>"#);
pub const OPENED: &str = lines!(r#"<path d="M6 9.5l6 6 6-6"/>"#);
pub const CLOSED: &str = lines!(r#"<path d="M9.5 6l6 6-6 6"/>"#);
pub const SLIDERS: &str = lines!(
    r#"<path d="M4 7.5h8M17.5 7.5H20M4 16.5h2.5M12 16.5h8"/><circle cx="14.8" cy="7.5" r="2.7"/><circle cx="9.2" cy="16.5" r="2.7"/>"#
);
pub const KEYBOARD: &str = lines!(
    r#"<rect x="2.5" y="6" width="19" height="12" rx="2.2"/><path d="M6.5 10h.01M10.2 10h.01M13.8 10h.01M17.5 10h.01M8 14h8"/>"#
);
pub const ABOUT: &str = lines!(r#"<circle cx="12" cy="12" r="8.5"/><path d="M12 11.5v4.5M12 8h.01"/>"#);

const CLAUDE: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" "#,
    r#"stroke-width="2.3" stroke-linecap="round"><path d="M12 9.6V3M13.3 10l3.6-5.4M14.2 11l6-3M14.4 12.3l6.6.7"#,
    r#"M13.8 13.6l5 4.2M12.6 14.4l1.9 6.2M11.2 14.3L8.6 20.4M10 13.5l-5.3 3.8M9.6 12.2L3 12.1M9.9 10.9L4.4 7.2"#,
    r#"M10.8 9.9L8 4.2"/></svg>"#
);
const CODEX: &str = lines!(
    r#"<rect x="8.2" y="2.8" width="7.6" height="18.4" rx="3.8"/><rect x="8.2" y="2.8" width="7.6" height="18.4" rx="3.8" transform="rotate(60 12 12)"/><rect x="8.2" y="2.8" width="7.6" height="18.4" rx="3.8" transform="rotate(120 12 12)"/>"#
);
const ANTIGRAVITY: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" "#,
    r#"stroke-width="3.2" stroke-linecap="round"><path d="M4 19.5C8.3 18 8.7 4.5 12 4.5S15.7 18 20 19.5"/></svg>"#
);
const GEMINI: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" "#,
    r#"d="M12 2c.8 6 4 9.200 10 10-6 .8-9.200 4-10 10-.8-6-4-9.200-10-10 6-.8 9.200-4 10-10z"/></svg>"#
);
const DOCKER: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="black" "#,
    r#"d="M4 9.300h2.700V12H4zM7.300 9.300H10V12H7.300zM10.600 9.300h2.700V12h-2.700zM7.300 6H10v2.700H7.300zM10.600 6h2.700v2.700h-2.700z"#,
    r#"M10.600 2.700h2.700v2.700h-2.700zM13.900 9.300h2.700V12h-2.700zM2 12.800h15.200c1 0 1.800-.4 2.200-1.100-.6-1.200-.4-2.500.4-3.400"#,
    r#" .8.500 1.300 1.300 1.400 2.200.9-.1 1.700 0 2.300.4-.6 1.500-1.900 2.200-3.600 2.200C18.200 17.600 14.700 20 9.800 20 4.800 20 2 17.400 2 12.800z"/></svg>"#
);
const EDITOR: &str =
    lines!(r#"<path d="M4.500 19.500l1-4.500L16 4.500a2 2 0 0 1 3 0l.5.500a2 2 0 0 1 0 3L9 18.500z"/>"#);
const GIT: &str = lines!(
    r#"<circle cx="7" cy="5.500" r="2.300"/><circle cx="7" cy="18.500" r="2.300"/><circle cx="17" cy="8.500" r="2.300"/><path d="M7 8v8M17 11c0 3.500-6 2.500-9.300 5.200"/>"#
);
const DATABASE: &str = lines!(
    r#"<ellipse cx="12" cy="6" rx="7.500" ry="2.700"/><path d="M4.500 6v12c0 1.500 3.300 2.700 7.500 2.700s7.500-1.200 7.500-2.700V6M4.500 12c0 1.500 3.300 2.700 7.500 2.700s7.500-1.200 7.500-2.700"/>"#
);
const CODE: &str = lines!(r#"<path d="M8 6.500L2.800 12 8 17.500M16 6.500l5.200 5.500-5.200 5.500"/>"#);
const CHART: &str = lines!(r#"<path d="M3 12.500h4l2.500-7 5 13 2.500-6h4"/>"#);
const RUNNING: &str = lines!(r#"<path d="M8 5.500l10 6.500-10 6.500z"/>"#);

pub fn icon(picture: &'static str, size: Rems, color: Hsla) -> Svg {
    svg().data(picture.as_bytes()).flex_none().size(size).text_color(color)
}

/// A picture on a small rounded square of its colour, or with only a hint of that.
pub fn tile(picture: &'static str, color: Hsla, is_bright: bool, theme: &Theme) -> Div {
    let (back, front) = if is_bright { (color, hsla(theme.bg)) } else { (color.opacity(0.22), color) };
    let tile = div().flex_none().size(ui(24.)).flex().items_center().justify_center();
    tile.rounded(ui(7.)).bg(back).child(icon(picture, ui(16.), front))
}

/// The picture and colour for a program, by the name [`crate::process`] gives it. Most have the
/// `plain` one.
pub fn program(name: &str, plain: Hsla, theme: &Theme) -> (&'static str, Hsla) {
    // `npm run dev` is one name.
    let first = name.split_whitespace().next().unwrap_or_default();
    match first {
        "Claude" => (CLAUDE, hsla(theme.claude())),
        "Codex" => (CODEX, hsla(theme.ink)),
        "Antigravity" => (ANTIGRAVITY, plain),
        "gemini" => (GEMINI, plain),
        "docker" | "docker-compose" | "lazydocker" | "podman" | "orb" => (DOCKER, plain),
        "ssh" | "sftp" | "scp" | "mosh" | "mosh-client" | "rsync" => (SERVER, plain),
        "vim" | "nvim" | "vi" | "nano" | "emacs" | "hx" | "micro" => (EDITOR, plain),
        "git" | "lazygit" | "tig" | "gh" => (GIT, plain),
        "psql" | "mysql" | "sqlite3" | "redis-cli" | "mongosh" => (DATABASE, plain),
        "top" | "htop" | "btop" => (CHART, plain),
        "node" | "npm" | "npx" | "pnpm" | "yarn" | "bun" | "deno" | "cargo" | "rustc" | "go" | "make"
        | "ruby" | "java" | "php" | "vite" | "next" => (CODE, plain),
        name if name.to_lowercase().starts_with("python") => (CODE, plain),
        _ => (RUNNING, plain),
    }
}
