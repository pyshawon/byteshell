//! Settings, read at startup from `~/.config/byteshell/config` and saved by the panel.
//! The file is optional. Each line is `name = value`; `#` starts a comment.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::{fs, io};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ThemeChoice {
    Auto,
    Graphite,
    Paper,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub theme: ThemeChoice,
    pub font: String,
    pub font_size: f32,
    /// A shell to run instead of the login shell.
    pub shell: Option<String>,
    pub scrollback: usize,
    /// Shown before each command, or "shell" to keep the shell's own prompt.
    pub prompt: String,
    /// Send Option+key as Esc+key instead of typing a special character.
    pub option_as_meta: bool,
    /// Whether the sidebar's list of servers is unfolded.
    pub show_servers: bool,
    /// Keep the line you type on in view while you look further up.
    pub pin_input: bool,
    pub copy_on_select: bool,
    /// Suggest the rest of a command while you type.
    pub suggestions: bool,
    /// How wide the panels at the sides are.
    pub sidebar_width: f32,
    pub files_width: f32,
}

pub const SIDEBAR: std::ops::RangeInclusive<f32> = 170.0..=480.;
pub const FILES: std::ops::RangeInclusive<f32> = 220.0..=700.;

pub const MIN_FONT: f32 = 9.;
pub const MAX_FONT: f32 = 32.;

impl Default for Config {
    fn default() -> Self {
        let font = if cfg!(target_os = "macos") { "Menlo" } else { "DejaVu Sans Mono" };
        Self {
            theme: ThemeChoice::Auto,
            font: font.into(),
            font_size: 13.,
            shell: None,
            scrollback: 10_000,
            prompt: "$".into(),
            option_as_meta: !cfg!(target_os = "macos"),
            show_servers: false,
            pin_input: true,
            copy_on_select: false,
            suggestions: true,
            sidebar_width: 236.,
            files_width: 300.,
        }
    }
}

/// Where the settings live.
pub fn folder() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
        .map(|base| base.join("byteshell"))
}

/// Changes one setting in the file and leaves the rest of it alone.
pub fn save(name: &str, value: &str) -> io::Result<()> {
    let folder = folder().ok_or_else(|| io::Error::other("no home folder"))?;
    fs::create_dir_all(&folder)?;
    let path = folder.join("config");
    let text = match fs::read_to_string(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        text => text.unwrap_or_default(),
    };
    replace(&path, &with_value(&text, name, value))
}

/// Writes a whole new file and then swaps it in, so a full disk cannot leave half of it.
pub fn replace(path: &Path, text: &str) -> io::Result<()> {
    // Your file may be a link to one kept elsewhere.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let mut new = path.clone().into_os_string();
    static COUNT: AtomicU32 = AtomicU32::new(0);
    new.push(format!(".{}-{}.new", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let written = fs::write(&new, text).and_then(|()| {
        if let Ok(old) = fs::metadata(&path) {
            fs::set_permissions(&new, old.permissions())?;
        }
        fs::rename(&new, &path)
    });
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

/// Takes off one pair of quotes, if there is one.
fn unquote(value: &str) -> &str {
    value.strip_prefix('"').and_then(|value| value.strip_suffix('"')).unwrap_or(value)
}

fn with_value(text: &str, name: &str, value: &str) -> String {
    let is_it = |line: &&str| line.split_once('=').is_some_and(|(found, _)| found.trim() == name);
    // A value that would lose quotes of its own gets another pair.
    let quote = if unquote(value) == value { "" } else { "\"" };
    let new = format!("{name} = {quote}{value}{quote}");
    let mut lines: Vec<&str> = text.lines().collect();
    // If a name is there twice, the last one counts.
    match lines.iter().rposition(is_it) {
        Some(index) => lines[index] = &new,
        None => lines.push(&new),
    }
    lines.join("\n") + "\n"
}

impl Config {
    pub fn load() -> Self {
        folder()
            .and_then(|folder| fs::read_to_string(folder.join("config")).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Unknown names and bad values are reported and skipped, so a typo never stops the app.
    pub fn parse(text: &str) -> Self {
        let mut config = Self::default();
        for (number, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let known = line
                .split_once('=')
                .is_some_and(|(name, value)| config.set(name.trim(), unquote(value.trim())));
            if !known {
                eprintln!("config line {}: ignored: {line}", number + 1);
            }
        }
        config
    }

    /// Returns false, changing nothing, if the name or value makes no sense.
    pub fn set(&mut self, name: &str, value: &str) -> bool {
        match (name, value) {
            ("theme", "auto") => self.theme = ThemeChoice::Auto,
            ("theme", "graphite") => self.theme = ThemeChoice::Graphite,
            ("theme", "paper") => self.theme = ThemeChoice::Paper,
            ("font", value) if !value.is_empty() => self.font = value.into(),
            ("prompt", value) if !value.is_empty() => self.prompt = value.into(),
            ("shell", value) if !value.is_empty() => self.shell = Some(value.into()),
            ("option_as_meta", "true") => self.option_as_meta = true,
            ("option_as_meta", "false") => self.option_as_meta = false,
            ("pin_input", "true") => self.pin_input = true,
            ("pin_input", "false") => self.pin_input = false,
            ("copy_on_select", "true") => self.copy_on_select = true,
            ("copy_on_select", "false") => self.copy_on_select = false,
            ("suggestions", "true") => self.suggestions = true,
            ("suggestions", "false") => self.suggestions = false,
            ("show_servers", "true") => self.show_servers = true,
            ("show_servers", "false") => self.show_servers = false,
            ("sidebar_width" | "files_width", value) => match value.parse::<f32>() {
                Ok(width) if width.is_finite() && name == "files_width" => {
                    self.files_width = width.clamp(*FILES.start(), *FILES.end());
                }
                Ok(width) if width.is_finite() => {
                    self.sidebar_width = width.clamp(*SIDEBAR.start(), *SIDEBAR.end());
                }
                _ => return false,
            },
            ("font_size", value) => match value.parse::<f32>() {
                Ok(size) if size.is_finite() => self.font_size = size.clamp(MIN_FONT, MAX_FONT),
                _ => return false,
            },
            ("scrollback", value) => match value.parse::<usize>() {
                Ok(lines) => self.scrollback = lines.min(100_000),
                _ => return false,
            },
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_keeps_the_rest_of_the_file() {
        assert_eq!(with_value("", "theme", "paper"), "theme = paper\n");
        let text = "# theme = x\ntheme=auto\n\nfont = Menlo";
        assert_eq!(with_value(text, "theme", "paper"), "# theme = x\ntheme = paper\n\nfont = Menlo\n");
        for prompt in ["$", "\"", "\"hi\"", "\"\"", "a = b", "# >"] {
            assert_eq!(Config::parse(&with_value(text, "prompt", prompt)).prompt, prompt);
        }
    }

    #[test]
    fn replacing_a_file() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let folder = std::env::temp_dir().join(format!("byteshell-config-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (real, link) = (folder.join("real"), folder.join("config"));
        fs::write(&real, "old").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&real, &link).unwrap();
        replace(&link, "new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn reads_values_and_skips_mistakes() {
        let config = Config::parse(
            "# mine\ntheme = paper\nfont_size=200\nshell = \"/bin/bash\"\nscrollback = lots\nnope\n",
        );
        assert_eq!(config.theme, ThemeChoice::Paper);
        assert_eq!(config.font_size, MAX_FONT);
        assert_eq!(config.shell.as_deref(), Some("/bin/bash"));
        assert_eq!(config.scrollback, 10_000);
    }
}
