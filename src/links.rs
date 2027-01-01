//! Finds web addresses and paths on the screen.

use std::path::{Path, PathBuf};

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Web(String),
    /// Not known to exist yet.
    Path(String),
}

/// Something on the screen that may be a link, from one cell to another.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub target: Target,
    pub start: Point,
    pub end: Point,
    /// A program can put a link behind any words, so then you should see where it goes.
    pub is_hidden: bool,
}

const WEB: [&str; 3] = ["https://", "http://", "mailto:"];

/// What may be there, the likeliest first. Only the disk can tell which of several paths it is.
pub fn find<T>(screen: &Term<T>, at: Point) -> Vec<Found> {
    find_all(screen, at).unwrap_or_default()
}

/// Spaces without width and marks for the direction of text. They come along when text is copied, and
/// are never meant as a part of a name.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

fn find_all<T>(screen: &Term<T>, at: Point) -> Option<Vec<Found>> {
    let grid = screen.grid();
    let last = Column(screen.columns() - 1);
    if at.line < screen.topmost_line() || at.line > screen.bottommost_line() || at.column > last {
        return None;
    }
    // The whole line, which may take up several rows.
    let continues = |line: Line| grid[line][last].flags.contains(Flags::WRAPLINE);
    let (mut top, mut bottom) = (at.line, at.line);
    // A line can be endless, and this runs whenever the mouse moves.
    while top > screen.topmost_line() && at.line - top < 20 && continues(top - 1) {
        top -= 1;
    }
    while bottom < screen.bottommost_line() && bottom - at.line < 20 && continues(bottom) {
        bottom += 1;
    }
    let mut cells = Vec::new();
    for line in top.0..=bottom.0 {
        for column in 0..=last.0 {
            let cell = &grid[Line(line)][Column(column)];
            if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                cells.push((Point::new(Line(line), Column(column)), cell));
            }
        }
    }
    let here = cells.iter().rposition(|(point, _)| *point <= at)?;

    if let Some(link) = cells[here].1.hyperlink() {
        let same = |(_, cell): &&(Point, _)| {
            let cell: &&alacritty_terminal::term::cell::Cell = cell;
            cell.hyperlink().as_ref() == Some(&link)
        };
        let start = here - cells[..here].iter().rev().take_while(same).count();
        let end = here + cells[here + 1..].iter().take_while(same).count();
        let target = match link.uri().strip_prefix("file://") {
            // The part before the path is this computer's name.
            Some(rest) => Target::Path(decode(&rest[rest.find('/')?..])),
            None if WEB.iter().any(|kind| link.uri().starts_with(kind)) => Target::Web(link.uri().into()),
            None => return None,
        };
        let shown: String = cells[start..=end].iter().map(|(_, cell)| cell.c).collect();
        let real = match &target {
            Target::Web(address) => address.strip_prefix("https://").unwrap_or(address),
            Target::Path(path) => path,
        };
        let shown = shown.trim();
        // Only the whole address will do, because the end of one can be anything.
        let is_hidden = shown.strip_prefix("https://").unwrap_or(shown).trim_end_matches('/')
            != real.trim_end_matches('/');
        return Some(vec![Found { target, start: cells[start].0, end: cells[end].0, is_hidden }]);
    }

    // An accent can be a letter of its own in the same cell.
    let letters = |(index, (_, cell)): (usize, &(Point, &alacritty_terminal::term::cell::Cell))| {
        let more = cell.zerowidth().unwrap_or_default().iter().copied().filter(|&c| !is_invisible(c));
        std::iter::once(cell.c).chain(more).map(|c| (index, c)).collect::<Vec<_>>()
    };
    let (places, text): (Vec<usize>, Vec<char>) = cells.iter().enumerate().flat_map(letters).unzip();
    let here = places.partition_point(|&place| place < here);
    let whole = in_text(&text, here)?;
    let inner = inside(&text, here, &whole);
    let found = [Some(whole), inner].into_iter().flatten();
    let found = found.map(|(start, end, target)| Found {
        target,
        start: cells[places[start]].0,
        end: cells[places[end]].0,
        is_hidden: false,
    });
    Some(found.collect())
}

fn decode(path: &str) -> String {
    let (bytes, mut decoded) = (path.as_bytes(), Vec::new());
    let mut at = 0;
    while at < bytes.len() {
        let code = path.get(at + 1..at + 3).filter(|_| bytes[at] == b'%');
        match code.and_then(|code| u8::from_str_radix(code, 16).ok()) {
            Some(byte) => (decoded.push(byte), at += 3),
            None => (decoded.push(bytes[at]), at += 1),
        };
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// The path in `Read(src/main.rs)` or `--file=src/main.rs`.
fn inside(text: &[char], here: usize, whole: &(usize, usize, Target)) -> Option<(usize, usize, Target)> {
    let (first, last, Target::Path(_)) = whole else { return None };
    let start = (*first..=here).rev().take_while(|&at| !"([{=@,;".contains(text[at])).last()?;
    let end = (here..=*last).take_while(|&at| !")]},;".contains(text[at])).last()?;
    let word: String = text[start..=end].iter().collect();
    let is_path = word.contains(['/', '.']) && word.chars().any(char::is_alphanumeric);
    (is_path && (start, end) != (*first, *last)).then_some((start, end, Target::Path(word)))
}

/// The address or path around one letter of a line, and where it starts and ends.
fn in_text(text: &[char], here: usize) -> Option<(usize, usize, Target)> {
    // `\ ` is a space in a path.
    let ends = |at: usize| {
        let c = text[at];
        let is_escaped = c == ' ' && at > 0 && text[at - 1] == '\\';
        !is_escaped
            && (c.is_whitespace()
                || c == '\0'
                || "\"'`<>|“”‘’«»".contains(c)
                || matches!(c, '\u{2500}'..='\u{259f}'))
    };
    if ends(here) {
        return None;
    }
    let mut start = (0..here).rev().take_while(|&at| !ends(at)).last().unwrap_or(here);
    let mut end = (here..text.len()).take_while(|&at| !ends(at)).last()?;

    // An address may follow other text, as in `[docs](https://…)`, or be a part of another one.
    let mut web = None;
    for at in start..=end {
        let begins = WEB.iter().any(|kind| kind.chars().eq(text[at..=end].iter().copied().take(kind.len())));
        if !begins || (web.is_some() && !"([{,;|)]}".contains(text[at - 1])) {
            continue;
        }
        if at > here {
            end = at - 1;
            break;
        }
        web = Some(at);
    }
    match web {
        Some(at) => start = at,
        None => {
            while start < end && "([{,;:=".contains(text[start]) {
                start += 1;
            }
        }
    }
    let count = |c: char, end: usize| text[start..=end].iter().filter(|&&found| found == c).count();
    while end > start {
        let is_extra = match text[end] {
            '.' | ',' | ';' | ':' | '!' | '?' | '*' | '…' => true,
            ')' => count(')', end) > count('(', end),
            ']' => count(']', end) > count('[', end),
            '}' => count('}', end) > count('{', end),
            _ => false,
        };
        if !is_extra {
            break;
        }
        end -= 1;
    }
    if !(start..=end).contains(&here) {
        return None;
    }
    let word: String = text[start..=end].iter().collect();
    if web.is_some() {
        let has_more = WEB.iter().any(|kind| word.len() > kind.len() && word.starts_with(kind));
        return has_more.then_some((start, end, Target::Web(word)));
    }
    // One plain word is rarely meant as a path, even if a folder has that name.
    let is_path = word.contains(['/', '.']) && word.chars().any(char::is_alphanumeric);
    is_path.then_some((start, end, Target::Path(word)))
}

/// The file or folder that a path on the screen means, if there is one. This looks at the disk.
pub fn locate(path: &str, folder: Option<&Path>) -> Option<PathBuf> {
    let there = |path: &str| {
        let path = match path.strip_prefix("~/") {
            Some(rest) => std::env::home_dir()?.join(rest),
            None if path.starts_with('/') => PathBuf::from(path),
            None => folder?.join(path),
        };
        // A link in the file system may have a harmless name, so what counts is where it leads.
        path.canonicalize().ok()
    };
    let plain = path.replace("\\ ", " ").replace("\\(", "(").replace("\\)", ")");
    // `main.rs:12:5` is a place in a file. git puts `a/` and `b/` before names.
    let mut bare = plain.as_str();
    for _ in 0..2 {
        bare = match bare.rsplit_once(':') {
            Some((name, number)) if number.chars().all(|c| c.is_ascii_digit() || c == '-') => name,
            _ => break,
        };
    }
    let in_git = bare.strip_prefix("a/").or_else(|| bare.strip_prefix("b/"));
    there(&plain).or_else(|| there(bare)).or_else(|| there(in_git?))
}

/// Whether opening this file would run it. Text on the screen can come from anywhere, so such a file
/// is only shown in its folder.
pub fn runs(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    const KINDS: [&str; 23] = [
        "app",
        "command",
        "tool",
        "terminal",
        "workflow",
        "action",
        "scpt",
        "applescript",
        "pkg",
        "mpkg",
        "jar",
        "desktop",
        "appimage",
        "inetloc",
        "fileloc",
        "webloc",
        "url",
        "mobileconfig",
        "prefpane",
        "run",
        "jnlp",
        "class",
        "term",
    ];
    let kind = path.extension().map(|kind| kind.to_string_lossy().to_lowercase());
    kind.is_some_and(|kind| KINDS.contains(&kind.as_str()))
        || path.metadata().is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

/// Python can be set up so that opening a script runs it. A text editor never does.
pub fn is_script(path: &Path) -> bool {
    path.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("py") || kind.eq_ignore_ascii_case("pyw"))
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::Processor;

    use super::*;
    use crate::session::Size;

    /// What is found at the `^` below the text.
    fn at(text: &str, mark: &str) -> Option<String> {
        let text: Vec<char> = text.chars().collect();
        in_text(&text, mark.chars().position(|c| c == '^').unwrap()).map(|(_, _, target)| match target {
            Target::Web(address) => format!("web {address}"),
            Target::Path(path) => format!("path {path}"),
        })
    }

    #[test]
    fn addresses_and_paths_in_text() {
        let found =
            |text, mark, wanted: &str| assert_eq!(at(text, mark).unwrap_or_default(), wanted, "{text}");
        found("see https://a.dev/x?y=1.", "       ^", "web https://a.dev/x?y=1");
        found("(https://a.dev/x_(y))", "     ^", "web https://a.dev/x_(y)");
        found("[docs](https://a.dev).", "          ^", "web https://a.dev");
        found("https:// alone", " ^", "");
        for mark in ["   ^", "                                    ^"] {
            let both = "https://web.archive.org/web/2024/https://example.com/x";
            found(both, mark, &format!("web {both}"));
        }
        found("https://a.dev,https://b.dev", "  ^", "web https://a.dev");
        found("https://a.dev,https://b.dev", "                ^", "web https://b.dev");
        found("at /Users/me/a.md, then", "     ^", "path /Users/me/a.md");
        found("│ src/main.rs:12:5 │", "    ^", "path src/main.rs:12:5");
        found(r"cat my\ notes\ (2).txt now", "        ^", r"path my\ notes\ (2).txt");
        found("file=~/a.txt", "       ^", "path file=~/a.txt");
        let inner = |text: &str, mark: &str| {
            let text: Vec<char> = text.chars().collect();
            let here = mark.chars().position(|c| c == '^').unwrap();
            inside(&text, here, &in_text(&text, here).unwrap()).map(|(_, _, target)| target)
        };
        let path = Some(Target::Path("src/a.rs".into()));
        assert_eq!(inner("Read(src/a.rs)", "       ^"), path);
        assert_eq!(inner("[view](src/a.rs)", "          ^"), path);
        assert_eq!(inner("--file=src/a.rs", "          ^"), path);
        assert_eq!(inner("@src/a.rs", "   ^"), path);
        assert_eq!(inner("see src/a.rs", "      ^"), None);
        found("a word ...", "   ^", "");
        found("a word ...", "        ^", "");
    }

    #[test]
    fn paths_on_disk() {
        let folder = std::env::temp_dir().join(format!("byteshell-links-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("src/a b.rs"), "").unwrap();
        let find = |path: &str| locate(path, Some(&folder)).is_some();
        assert!(
            find("src")
                && find(r"src/a\ b.rs")
                && find("src/a b.rs:12:5")
                && find("src/a b.rs:12-20")
                && find("b/src/a b.rs")
        );
        assert!(find(&folder.to_string_lossy()) && !find("src/missing.rs") && !find("/missing"));
        assert!(locate("src", None).is_none());
        assert!(
            runs(Path::new("/bin/ls")) && runs(Path::new("/x/Evil.APP")) && !runs(&folder.join("src/a b.rs"))
        );
        // A harmless name for something that runs.
        std::fs::write(folder.join("c.command"), "").unwrap();
        std::os::unix::fs::symlink(folder.join("c.command"), folder.join("notes.txt")).unwrap();
        assert!(runs(&locate("notes.txt", Some(&folder)).unwrap()));
        std::fs::create_dir_all(folder.join("x.app/Contents")).unwrap();
        assert!(runs(&locate("x.app/Contents/..", Some(&folder)).unwrap()));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn links_on_the_screen() {
        let mut screen =
            Term::new(Default::default(), &Size { columns: 20, rows: 6, cell: (8, 16) }, VoidListener);
        let mut parser: Processor = Processor::new();
        let text = "go https://example.com/long/path end\r\n\x1b]8;;https://b.dev/\x1b\\here\x1b]8;;\x1b\\ \
            \x1b]8;;file://mac/a%20b\x1b\\it\x1b]8;;\x1b\\ \x1b]8;;evil:x\x1b\\no\x1b]8;;\x1b\\";
        parser.advance(&mut screen, text.as_bytes());
        let point = |line, column| Point::new(Line(line), Column(column));
        let wrapped = find(&screen, point(1, 2)).remove(0);
        assert_eq!(wrapped.target, Target::Web("https://example.com/long/path".into()));
        assert_eq!((wrapped.start, wrapped.end), (point(0, 3), point(1, 11)));
        let hidden = find(&screen, point(2, 1)).remove(0);
        assert_eq!((hidden.target, hidden.is_hidden), (Target::Web("https://b.dev/".into()), true));
        assert_eq!((hidden.start, hidden.end), (point(2, 0), point(2, 3)));
        assert_eq!(find(&screen, point(2, 5)).remove(0).target, Target::Path("/a b".into()));
        assert!(find(&screen, point(2, 8)).is_empty());
        assert!(find(&screen, point(9, 0)).is_empty());
        // An accent of its own belongs to the name.
        parser.advance(&mut screen, b"\r\n./Cafe\xcc\x81.txt (./b.txt)");
        let accent = find(&screen, point(3, 3)).remove(0);
        assert_eq!(accent.target, Target::Path("./Cafe\u{301}.txt".into()));
        assert_eq!((accent.start, accent.end), (point(3, 0), point(3, 9)));
        let after = find(&screen, point(3, 14));
        let after = after.iter().find(|found| found.target == Target::Path("./b.txt".into())).unwrap();
        assert_eq!((after.start, after.end), (point(3, 12), point(3, 18)));
        parser.advance(&mut screen, "\r\n./c.txt\u{200e} \u{200b}".as_bytes());
        assert_eq!(find(&screen, point(4, 2)).remove(0).target, Target::Path("./c.txt".into()));
        // The end of an address can be made to look like another one.
        let sly = |shown: &str, address: &str| {
            let mut screen =
                Term::new(Default::default(), &Size { columns: 60, rows: 2, cell: (8, 16) }, VoidListener);
            let mut parser: Processor = Processor::new();
            parser.advance(&mut screen, format!("\x1b]8;;{address}\x1b\\{shown}\x1b]8;;\x1b\\").as_bytes());
            find(&screen, point(0, 1)).remove(0).is_hidden
        };
        assert!(sly("google.com", "https://evil.dev/google.com") && sly("b.dev", "http://b.dev"));
        assert!(!sly("b.dev", "https://b.dev/") && !sly("https://b.dev/x", "https://b.dev/x"));
    }
}
