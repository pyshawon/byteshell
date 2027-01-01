//! Turning key presses, mouse events and pastes into the bytes programs expect.

use alacritty_terminal::term::TermMode;
use gpui::{Keystroke, Modifiers};

/// Bytes for a key, or `None` when the key types ordinary text. Ordinary text goes through
/// the system's text input instead, so accents and other languages' keyboards work.
pub fn encode(key: &Keystroke, mode: TermMode, option_as_meta: bool) -> Option<Vec<u8>> {
    let Modifiers { control, alt, shift, platform, .. } = key.modifiers;
    if platform {
        // The Mac habits for moving and deleting by line.
        return match key.key.as_str() {
            "left" => Some(b"\x01".to_vec()),
            "right" => Some(b"\x05".to_vec()),
            "backspace" => Some(b"\x15".to_vec()),
            _ => None,
        };
    }

    let code = 1 + shift as u8 + 2 * alt as u8 + 4 * control as u8;
    let cursor = |letter: char| {
        if code > 1 {
            format!("\x1b[1;{code}{letter}")
        } else if mode.contains(TermMode::APP_CURSOR) {
            format!("\x1bO{letter}")
        } else {
            format!("\x1b[{letter}")
        }
    };
    let tilde = |number: u8| {
        if code > 1 { format!("\x1b[{number};{code}~") } else { format!("\x1b[{number}~") }
    };
    let function = |letter: char| {
        if code > 1 { format!("\x1b[1;{code}{letter}") } else { format!("\x1bO{letter}") }
    };

    let text: String = match key.key.as_str() {
        // Shells and Claude Code read Esc+Enter as "new line, don't run it yet".
        "enter" if shift || alt => "\x1b\r".into(),
        "enter" => "\r".into(),
        "tab" if shift => "\x1b[Z".into(),
        "tab" if !control => "\t".into(),
        "escape" => "\x1b".into(),
        "backspace" if alt => "\x1b\x7f".into(),
        "backspace" if control => "\x08".into(),
        "backspace" => "\x7f".into(),
        "left" if alt && !control && !shift => "\x1bb".into(),
        "right" if alt && !control && !shift => "\x1bf".into(),
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" => function('P'),
        "f2" => function('Q'),
        "f3" => function('R'),
        "f4" => function('S'),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        name if control => {
            return control_byte(name).map(|byte| if alt { vec![0x1b, byte] } else { vec![byte] });
        }
        name if alt && option_as_meta && name.chars().count() == 1 => {
            let name = if shift { name.to_uppercase() } else { name.into() };
            format!("\x1b{name}")
        }
        _ => return None,
    };
    Some(text.into_bytes())
}

fn control_byte(name: &str) -> Option<u8> {
    match name {
        "space" | "@" | "2" => Some(0),
        "[" | "3" => Some(0x1b),
        "\\" | "4" => Some(0x1c),
        "]" | "5" => Some(0x1d),
        "^" | "6" => Some(0x1e),
        "/" | "-" | "_" | "7" => Some(0x1f),
        "?" | "8" => Some(0x7f),
        _ => match name.as_bytes() {
            [letter] if letter.is_ascii_alphabetic() => Some(letter.to_ascii_lowercase() & 0x1f),
            _ => None,
        },
    }
}

/// Mouse button numbers in the terminal protocol.
pub const WHEEL_UP: u8 = 64;
pub const WHEEL_DOWN: u8 = 65;
pub const MOTION: u8 = 32;
pub const NO_BUTTON: u8 = 3;

/// One mouse report. `column` and `row` count from zero.
pub fn mouse(
    button: u8,
    pressed: bool,
    column: usize,
    row: usize,
    modifiers: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let button = button + 4 * modifiers.shift as u8 + 8 * modifiers.alt as u8 + 16 * modifiers.control as u8;
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if pressed { 'M' } else { 'm' };
        return Some(format!("\x1b[<{button};{};{}{end}", column + 1, row + 1).into_bytes());
    }
    if mode.contains(TermMode::UTF8_MOUSE) {
        let button = if pressed { button } else { (button & !3) | 3 };
        let mut report = vec![0x1b, b'[', b'M', button + 32];
        for place in [column, row] {
            // This form has two bytes at most.
            let place = char::from_u32(place as u32 + 33).filter(|place| place.len_utf8() <= 2)?;
            report.extend(place.encode_utf8(&mut [0; 2]).as_bytes());
        }
        return Some(report);
    }
    // The old form has one byte per number, so it cannot reach past column 223.
    let (column, row) = (u8::try_from(column + 33).ok()?, u8::try_from(row + 33).ok()?);
    let button = if pressed { button } else { (button & !3) | 3 };
    Some(vec![0x1b, b'[', b'M', button + 32, column, row])
}

/// A paste, ready to send. Control characters are removed, because Esc or Ctrl+C in the text
/// could end the bracket early and have the rest run as commands.
pub fn paste(text: &str, mode: TermMode) -> Vec<u8> {
    let text = text.replace("\r\n", "\n").replace(|c: char| c.is_control() && !"\t\r\n".contains(c), "");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace('\n', "\r").into_bytes()
    }
}

pub fn has_several_lines(text: &str) -> bool {
    text.trim_end_matches(['\r', '\n']).contains(['\r', '\n'])
}

/// A path as a shell reads it, like the one other terminals type when you drop a file on them.
/// Nothing if its name has a line break or the like, because that could run as a command, or letters
/// that were not text, because then this is not its name.
pub fn shell_path(path: &str) -> Option<String> {
    if path.is_empty() || path.contains(|c: char| c.is_control() || c == '\u{fffd}') {
        return None;
    }
    let mut typed = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_ascii() && !c.is_ascii_alphanumeric() && !"/._-+,:@%".contains(c) {
            typed.push('\\');
        }
        typed.push(c);
    }
    Some(typed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(name: &'static str) -> Option<String> {
        with_mode(name, TermMode::NONE, false)
    }

    fn with_mode(name: &'static str, mode: TermMode, meta: bool) -> Option<String> {
        encode(&Keystroke::parse(name).unwrap(), mode, meta).map(|bytes| String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn keys() {
        for (name, bytes) in [
            ("enter", "\r"),
            ("shift-enter", "\x1b\r"),
            ("shift-tab", "\x1b[Z"),
            ("ctrl-c", "\x03"),
            ("ctrl-space", "\0"),
            ("ctrl-alt-c", "\x1b\x03"),
            ("up", "\x1b[A"),
            ("ctrl-right", "\x1b[1;5C"),
            ("alt-left", "\x1bb"),
            ("alt-backspace", "\x1b\x7f"),
            ("cmd-left", "\x01"),
            ("delete", "\x1b[3~"),
            ("f5", "\x1b[15~"),
        ] {
            assert_eq!(press(name).as_deref(), Some(bytes), "{name}");
        }
        assert_eq!(press("a"), None);
        assert_eq!(press("alt-s"), None, "Option types special characters by default");
        assert_eq!(press("cmd-k"), None);
        assert_eq!(with_mode("up", TermMode::APP_CURSOR, false).as_deref(), Some("\x1bOA"));
        assert_eq!(with_mode("alt-p", TermMode::NONE, true).as_deref(), Some("\x1bp"));
    }

    #[test]
    fn paste_cannot_escape_its_bracket() {
        let bytes = paste("a\x1b[201~\nrm", TermMode::BRACKETED_PASTE);
        assert_eq!(bytes, b"\x1b[200~a[201~\nrm\x1b[201~");
        assert_eq!(paste("a\x03b", TermMode::BRACKETED_PASTE), b"\x1b[200~ab\x1b[201~");
        assert_eq!(paste("a\r\nb\n", TermMode::NONE), b"a\rb\r");
        assert!(!has_several_lines("ls\n"));
        assert!(has_several_lines("ls\npwd"));
    }

    #[test]
    fn mouse_reports() {
        let none = Modifiers::default();
        assert_eq!(mouse(0, true, 4, 2, none, TermMode::SGR_MOUSE).unwrap(), b"\x1b[<0;5;3M");
        assert_eq!(mouse(0, false, 4, 2, none, TermMode::SGR_MOUSE).unwrap(), b"\x1b[<0;5;3m");
        assert_eq!(mouse(0, true, 0, 0, none, TermMode::NONE).unwrap(), b"\x1b[M !!");
        assert_eq!(mouse(0, true, 300, 0, none, TermMode::NONE), None);
        assert_eq!(mouse(0, true, 95, 0, none, TermMode::UTF8_MOUSE).unwrap(), b"\x1b[M \xc2\x80!");
        assert_eq!(mouse(0, true, 300, 0, none, TermMode::UTF8_MOUSE).unwrap(), b"\x1b[M \xc5\x8d!");
        assert_eq!(mouse(0, true, 3000, 0, none, TermMode::UTF8_MOUSE), None);
    }

    #[test]
    fn dropped_paths() {
        assert_eq!(shell_path("/a/b-c_1.txt").as_deref(), Some("/a/b-c_1.txt"));
        assert_eq!(shell_path("/my file $(x)'é").as_deref(), Some("/my\\ file\\ \\$\\(x\\)\\'é"));
        assert_eq!(shell_path("/a\nrm"), None);
        // What a real shell makes of every plain letter.
        let all: String = (' '..='~').collect();
        let echo = format!("printf %s {}", shell_path(&all).unwrap());
        let output = std::process::Command::new("sh").args(["-c", &echo]).output().unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), all);
    }
}
