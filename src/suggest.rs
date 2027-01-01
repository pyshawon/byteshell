//! Suggests the rest of what you type, from what you ran before. It only reads the history that the
//! shell keeps anyway, and what you run in this app; nothing is written or sent.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor};

/// More than this is not kept, so that a huge history does not take memory.
const MOST: usize = 5_000;

/// Commands you ran, the newest last, each only once.
#[derive(Default)]
pub struct History {
    commands: Vec<String>,
    is_loaded: bool,
}

impl gpui::Global for History {}

/// What our prompt scripts tell the app.
#[derive(Debug, PartialEq)]
pub enum Message<'a> {
    /// The shell waits for a command.
    Prompt,
    /// You ran this.
    Ran(&'a str),
    /// The file with what you ran before. Empty if you keep none.
    File { path: &'a Path, is_zsh: bool },
}

impl<'a> Message<'a> {
    pub fn read(text: &'a str) -> Option<Self> {
        let (kind, rest) = text.split_once(' ').unwrap_or((text, ""));
        Some(match kind {
            "prompt" => Self::Prompt,
            "ran" => Self::Ran(rest),
            "zsh" | "bash" => Self::File { path: Path::new(rest), is_zsh: kind == "zsh" },
            _ => return None,
        })
    }
}

/// Stands for ";" in a message.
pub const SEMICOLON: char = '\u{e000}';

impl History {
    /// Reads the shell's history, once.
    pub fn load(&mut self, file: &Path, is_zsh: bool) {
        if !self.is_loaded
            && file.is_absolute()
            && let Ok(text) = end_of(file)
        {
            self.is_loaded = true;
            let since = std::mem::replace(&mut self.commands, commands(&text, is_zsh));
            since.iter().for_each(|command| self.add(command));
        }
    }

    pub fn add(&mut self, command: &str) {
        let command = command.trim_end();
        // A space in front is how you ask a shell not to remember something.
        if command.is_empty() || command.starts_with(' ') {
            return;
        }
        self.commands.retain(|known| known != command);
        self.commands.push(command.into());
        if self.commands.len() > MOST {
            self.commands.remove(0);
        }
    }

    /// What is missing from the last command that began like this.
    pub fn rest(&self, typed: &str) -> Option<&str> {
        if typed.trim().is_empty() {
            return None;
        }
        self.commands.iter().rev().find_map(|known| known.strip_prefix(typed).filter(|rest| !rest.is_empty()))
    }
}

/// The last part of a file, from the start of a line. A history can be huge, and the newest is at the end.
fn end_of(file: &Path) -> io::Result<Vec<u8>> {
    const MOST_BYTES: u64 = 2_000_000;
    let mut file = fs::File::open(file)?;
    let skipped = file.metadata()?.len().saturating_sub(MOST_BYTES);
    file.seek(SeekFrom::Start(skipped))?;
    let mut text = Vec::new();
    file.take(MOST_BYTES).read_to_end(&mut text)?;
    if skipped > 0 {
        let first = text.iter().position(|&byte| byte == b'\n').map_or(text.len(), |end| end + 1);
        text.drain(..first);
    }
    Ok(text)
}

/// The commands in a history file. Those of several lines are left out: only one line is suggested.
fn commands(text: &[u8], is_zsh: bool) -> Vec<String> {
    let lines: Vec<&[u8]> = text.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()).collect();
    // bash may write a line such as "#1700000000" before each command. What has more than one line
    // until the next of these is one command.
    let is_time = |line: &[u8]| {
        !is_zsh && line.len() > 1 && line[0] == b'#' && line[1..].iter().all(u8::is_ascii_digit)
    };
    let first_time = lines.iter().position(|line| is_time(line)).unwrap_or(lines.len());
    let is_whole = |index: usize| {
        let before = index.checked_sub(1).map(|before| lines[before]);
        let after = lines.get(index + 1);
        if is_zsh {
            !lines[index].ends_with(b"\\") && !before.is_some_and(|before| before.ends_with(b"\\"))
        } else if index > first_time {
            before.is_none_or(is_time) && after.is_none_or(|after| is_time(after))
        } else {
            is_closed(lines[index])
        }
    };
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for index in (0..lines.len()).rev().filter(|&index| !is_time(lines[index]) && is_whole(index)) {
        let line = if is_zsh { plain(lines[index]) } else { lines[index].to_vec() };
        let Ok(line) = String::from_utf8(line) else { continue };
        let command = if is_zsh { without_time(&line) } else { &line }.trim_end();
        if command.is_empty() || command.contains(char::is_control) {
            continue;
        }
        if seen.insert(command.to_string()) {
            found.push(command.to_string());
        }
        if found.len() == MOST {
            break;
        }
    }
    found.reverse();
    found
}

/// Whether every quote that is opened is closed again. If not, it is a part of something longer.
fn is_closed(line: &[u8]) -> bool {
    let mut open = None;
    let mut bytes = line.iter();
    while let Some(byte) = bytes.next() {
        match (open, byte) {
            (None | Some(b'"'), b'\\') if bytes.next().is_none() => return false,
            (None, b'"' | b'\'') => open = Some(*byte),
            (Some(quote), _) if quote == *byte => open = None,
            _ => {}
        }
    }
    open.is_none()
}

/// zsh writes some bytes as 0x83 and then the byte with one bit changed.
fn plain(line: &[u8]) -> Vec<u8> {
    let mut bytes = line.iter();
    std::iter::from_fn(|| match bytes.next()? {
        0x83 => bytes.next().map(|byte| byte ^ 32),
        byte => Some(*byte),
    })
    .collect()
}

/// zsh may write a command as ": 1700000000:0;ls".
fn without_time(line: &str) -> &str {
    let command = line.strip_prefix(": ").and_then(|rest| rest.split_once(';'));
    match command {
        Some((time, command)) if time.bytes().all(|byte| byte.is_ascii_digit() || byte == b':') => command,
        _ => line,
    }
}

/// What is typed after the prompt.
#[derive(Debug, PartialEq)]
pub struct Typed {
    pub text: String,
    /// How many cells are free after it.
    pub room: usize,
}

/// What you have typed, if the cursor is at the end of it and all is on one row.
pub fn typed<T>(screen: &Term<T>, prompt: &str) -> Option<Typed> {
    let grid = screen.grid();
    let cursor = grid.cursor.point;
    let row = &grid[cursor.line];
    // Our prompt has a colour. Without this, text that only looks like it would do, such as the
    // ">" that bash shows for the next line of an open quote.
    if !matches!(row[Column(0)].fg, Color::Named(NamedColor::Blue | NamedColor::Red)) {
        return None;
    }
    let (start, columns) = (cursor.column.0, screen.columns());
    let is_blank = |column: &usize| matches!(row[Column(*column)].c, ' ' | '\0');
    let room = (start..columns).take_while(is_blank).count();
    // Only a second prompt, at the right edge, may come after it.
    if start + room < columns && (room < 2 || (columns - 2..columns).all(|column| is_blank(&column))) {
        return None;
    }
    // Nor anything below, such as a menu, or more lines of the same command.
    let is_empty = |line: i32| {
        let row = &grid[Line(line)];
        (0..columns).all(|column| matches!(row[Column(column)].c, ' ' | '\0'))
    };
    if !(cursor.line.0 + 1..screen.screen_lines() as i32).all(is_empty) {
        return None;
    }
    let mut text = String::new();
    for column in 0..start {
        let cell = &row[Column(column)];
        if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            text.push(cell.c);
            text.extend(cell.zerowidth().into_iter().flatten());
        }
    }
    let text = text.strip_prefix(prompt)?.strip_prefix(' ')?.to_string();
    Some(Typed { text, room })
}

/// What you sent lately, to tell whether the shell has shown all of it yet.
pub struct Sent {
    text: String,
    /// When you last pressed any key.
    last: Instant,
    /// When you last pressed a key that changes the line in a way only the shell knows.
    other: Instant,
    /// The cursor may be before the end of the line. Spaces after it cannot be seen.
    pub moved: bool,
    /// The line when you pressed Tab. Until it changes, the shell may still be looking.
    tab: Option<String>,
}

impl Sent {
    pub fn new() -> Self {
        Self { text: String::new(), last: Instant::now(), other: Instant::now(), moved: false, tab: None }
    }

    pub fn add(&mut self, bytes: &[u8]) {
        self.last = Instant::now();
        match bytes {
            // Deleting, clearing the screen, Tab and pasting leave the cursor where it was in the line.
            b"\x7f" | b"\x08" | b"\x1b\x7f" | b"\x17" | b"\x0b" | b"\x0c" | b"\t" => self.unsure(),
            _ if bytes.starts_with(b"\x1b[200~") => self.unsure(),
            // Enter, deleting all, the end of the line, and another command from the history.
            b"\r" | b"\x15" | b"\x05" | b"\x10" | b"\x0e" => self.start(),
            b"\x1b[F" | b"\x1bOF" | b"\x1b[A" | b"\x1bOA" | b"\x1b[B" | b"\x1bOB" => self.start(),
            _ => match std::str::from_utf8(bytes) {
                Ok(text) if !text.contains(char::is_control) => self.text.push_str(text),
                _ => {
                    self.unsure();
                    self.moved = true;
                }
            },
        }
    }

    fn unsure(&mut self) {
        (self.text, self.other, self.tab) = (String::new(), Instant::now(), None);
    }

    /// The cursor is at the end of the line, as with a new prompt.
    pub fn start(&mut self) {
        self.unsure();
        self.moved = false;
    }

    /// The line once the shell has shown the rest of what you sent.
    pub fn whole(&self, typed: &str) -> String {
        let shown = (0..=self.text.len()).rev().filter(|&end| self.text.is_char_boundary(end));
        let shown = shown.into_iter().find(|&end| typed.ends_with(&self.text[..end])).unwrap_or(0);
        format!("{typed}{}", &self.text[shown..])
    }

    /// You pressed Tab on this line.
    pub fn tab(&mut self, line: Option<String>) {
        self.tab = line;
    }

    pub fn is_completing(&self, typed: &str) -> bool {
        self.tab.as_ref().is_some_and(|line| line.starts_with(typed))
    }

    pub fn is_shown(&self, typed: &str) -> bool {
        // The shell may have changed what you typed, such as "?" to "\?". After a while, what it
        // shows is the line.
        let is_same = typed.ends_with(&self.text) || self.last.elapsed() > Duration::from_secs(1);
        is_same && self.other.elapsed() > Duration::from_millis(150)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_history() {
        let zsh = b": 1700000000:0;git status\nls\necho a\\\nb\ncaf\x83\xe3\x83\x89\nls\n";
        assert_eq!(commands(zsh, true), ["git status", "caf\u{e9}", "ls"]);
        assert_eq!(commands(b"make test\n# note\n#1700000000\nls\n", false), ["make test", "# note", "ls"]);
        // Not the parts of a command of several lines.
        let timed = b"#1700000000\ngit commit -m \"a\nb\"\n#1700000001\nls\n";
        assert_eq!(commands(timed, false), ["ls"]);
        let plain = b"git commit -m \"a\nb\"\necho \"it's\" 'x\\' \\\"\nls\n";
        assert_eq!(commands(plain, false), ["echo \"it's\" 'x\\' \\\"", "ls"]);
    }

    #[test]
    fn reads_only_the_end_of_a_huge_history() {
        let file = std::env::temp_dir().join(format!("byteshell-history-{}", std::process::id()));
        fs::write(&file, "echo old\n".to_string() + &"ls\n".repeat(1_000_000) + "echo new\n").unwrap();
        let text = end_of(&file).unwrap();
        assert!(text.len() <= 2_000_000 && text.starts_with(b"ls\n") && text.ends_with(b"echo new\n"));
        fs::write(&file, "a\nb\n").unwrap();
        assert_eq!(end_of(&file).unwrap(), b"a\nb\n");
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn suggests_the_newest() {
        let mut history = History::default();
        history.add("git status");
        history.add("git push");
        assert_eq!(history.rest("git "), Some("push"));
        assert_eq!(history.rest("git s"), Some("tatus"));
        history.add("git status");
        history.add(" git secret");
        assert_eq!(history.rest("git "), Some("status"));
        assert_eq!(history.rest("git status"), None);
        assert_eq!((history.rest(""), history.rest("  ")), (None, None));
        assert_eq!(history.commands.len(), 2);
    }

    #[test]
    fn finds_what_is_typed() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::vte::ansi::Processor;
        let typed = |text: &str| {
            let size = crate::session::Size { columns: 20, rows: 6, cell: (8, 16) };
            let mut screen = Term::new(Default::default(), &size, VoidListener);
            let mut parser: Processor = Processor::new();
            parser.advance(&mut screen, text.replace('\n', "\r\n").as_bytes());
            typed(&screen, ">")
        };
        let prompt = "\x1b[34m>\x1b[0m ";
        let text = |line: &str| typed(&format!("out\n{prompt}{line}")).map(|typed| typed.text);
        assert_eq!(text("git s").as_deref(), Some("git s"));
        assert_eq!(text("").as_deref(), Some(""));
        assert_eq!(text("echo 日本").as_deref(), Some("echo 日本"));
        // Not in the middle of the line, on a second row, or where there is no prompt of ours.
        assert_eq!(text("git s\x1b[2D"), None);
        assert_eq!(text(&"x".repeat(30)), None);
        assert_eq!(typed("Password: "), None);
        assert_eq!(typed("> in a quote"), None);
        // Nor with a menu below.
        assert_eq!(text("ls\nmenu\x1b[A\x1b[5G"), None);
        // A prompt at the right, but not what another program suggests.
        let right = typed(&format!("{prompt}git s\x1b[15G12:30\x1b[8G"));
        assert_eq!(right, Some(Typed { text: "git s".into(), room: 7 }));
        assert_eq!(text("git status\x1b[5D"), None);
        // zsh fills the row above when what ran did not end its line.
        assert!(typed(&format!("hi%{}\r \r{prompt}ls", " ".repeat(19))).is_some());
    }

    #[test]
    fn waits_for_the_shell() {
        let long_ago = Instant::now() - Duration::from_secs(1);
        let mut sent = Sent { text: String::new(), last: long_ago, other: long_ago, moved: false, tab: None };
        sent.add(b"g");
        sent.add(b"i");
        assert!(!sent.is_shown("g") && sent.is_shown("gi"));
        assert_eq!(
            (sent.whole("g"), sent.whole("gi"), sent.whole("")),
            ("gi".into(), "gi".into(), "gi".into())
        );
        // Shown in another way.
        assert!(!sent.is_shown("g\\i"));
        sent.last = long_ago;
        assert!(sent.is_shown("g\\i"));
        // How the line looks after Tab or a deletion is known only a moment later.
        sent.add(b"\x7f");
        assert!(!sent.is_shown("gi"));
        sent.other = long_ago;
        assert!(sent.is_shown("g") && !sent.moved);
        sent.tab(Some("g".into()));
        assert!(sent.is_completing("g") && sent.is_completing("") && !sent.is_completing("git"));
        sent.add(b"\x0c");
        assert!(!sent.moved);
        sent.add(b"\x1b[D");
        sent.add(b"a");
        assert!(sent.moved);
        sent.add(b"\x1b[F");
        assert!(!sent.moved);
    }
}
