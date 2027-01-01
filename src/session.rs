//! One running shell and the screen it draws on.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{fs, io};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{self, TermMode};
use alacritty_terminal::tty::{self, Shell};
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, Processor};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::config::{self, Config};
use crate::reflow;
use crate::servers::{self, Connection, Login, Secret, Server};
use crate::suggest;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub columns: usize,
    pub rows: usize,
    /// One cell, in whole pixels. Only programs that draw pictures ask for this.
    pub cell: (u16, u16),
}

impl Default for Size {
    fn default() -> Self {
        Self { columns: 100, rows: 30, cell: (8, 17) }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

impl From<Size> for WindowSize {
    fn from(size: Size) -> Self {
        let most = u16::MAX as usize;
        Self {
            num_lines: size.rows as u16,
            num_cols: size.columns as u16,
            // The whole window in pixels has to fit too. Zero means that it is not known.
            cell_width: if size.columns * size.cell.0 as usize > most { 0 } else { size.cell.0 },
            cell_height: if size.rows * size.cell.1 as usize > most { 0 } else { size.cell.1 },
        }
    }
}

/// Carries events from the shell's thread to the window. Output can arrive thousands of
/// times a second, so only the first wake-up is sent until the window has caught up.
#[derive(Clone)]
pub struct Events {
    sender: UnboundedSender<Event>,
    awake: Arc<AtomicBool>,
}

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        if matches!(event, Event::Wakeup) && self.awake.swap(true, Ordering::AcqRel) {
            return;
        }
        // This fails only when the tab is already gone.
        let _ = self.sender.unbounded_send(event);
    }
}

pub struct Session {
    pub screen: Arc<FairMutex<Term<Events>>>,
    pub size: Size,
    pub terminal: Arc<OwnedFd>,
    pub shell: u32,
    /// Where `sftp` can join, if this is a server.
    pub control: Option<PathBuf>,
    secret: Option<Secret>,
    /// What the messages of the prompt begin with.
    mark: Option<String>,
    events: Events,
    input: EventLoopSender,
    /// While the program is told that the window is taller than it is.
    before: Option<reflow::Before>,
    history_limit: usize,
}

impl Session {
    pub fn start(
        config: &Config,
        folder: Option<PathBuf>,
        size: Size,
    ) -> io::Result<(Self, UnboundedReceiver<Event>)> {
        let shell = shell(config);
        // Mac apps start without your PATH, and a login shell is what sets it up. On Linux the
        // desktop session already has it, and a login bash would skip `.bashrc`.
        let mut args = if cfg!(target_os = "macos") { vec!["-l".into()] } else { vec![] };
        let mut env = environment();
        if let Err(error) = prepare(&shell, config, &mut args, &mut env) {
            eprintln!("the prompt and aliases could not be set: {error}");
        }
        // Random, so that nothing you run can pretend to be the prompt. Only our scripts hide it again.
        let mark = env.get("BYTESHELL_PROMPT").is_some_and(|prompt| !prompt.is_empty()).then(|| {
            let mark = format!("byteshell-{:016x}:", RandomState::new().hash_one(0));
            env.insert("BYTESHELL_MARK".into(), mark.clone());
            mark
        });
        let options = tty::Options {
            shell: Some(Shell::new(shell, args)),
            working_directory: folder.or_else(std::env::home_dir),
            drain_on_exit: true,
            env,
        };
        let (mut session, events) = Self::run(&options, config, size)?;
        session.mark = mark;
        Ok((session, events))
    }

    /// What the prompt tells the app, if this title is not a title.
    pub fn message(&self, title: &str) -> Option<String> {
        title.strip_prefix(self.mark.as_ref()?).map(|text| text.replace(suggest::SEMICOLON, ";"))
    }

    fn run(
        options: &tty::Options,
        config: &Config,
        size: Size,
    ) -> io::Result<(Self, UnboundedReceiver<Event>)> {
        let (sender, receiver) = unbounded();
        let events = Events { sender, awake: Arc::new(AtomicBool::new(false)) };
        let term_options = term::Config {
            scrolling_history: config.scrollback,
            default_cursor_style: CursorStyle { shape: CursorShape::Beam, blinking: false },
            ..Default::default()
        };
        let screen = Arc::new(FairMutex::new(Term::new(term_options, &size, events.clone())));
        let Running { terminal, shell, input } = launch(options, &screen, &events, size)?;
        Ok((
            Self {
                screen,
                size,
                terminal,
                shell,
                control: None,
                secret: None,
                mark: None,
                events,
                input,
                before: None,
                history_limit: config.scrollback,
            },
            receiver,
        ))
    }

    pub fn connect(
        server: &Server,
        login: Login,
        config: &Config,
        size: Size,
    ) -> io::Result<(Self, UnboundedReceiver<Event>)> {
        let (options, control, secret) = ssh(servers::connection(server, login)?);
        let (mut session, receiver) = Self::run(&options, config, size)?;
        (session.control, session.secret) = (Some(control), secret);
        Ok((session, receiver))
    }

    /// Connects again after the connection was lost, on the same screen.
    pub fn reconnect(&mut self, server: &Server, login: Login) -> io::Result<()> {
        let (options, control, secret) = ssh(servers::connection(server, login)?);
        let running = launch(&options, &self.screen, &self.events, self.size)?;
        (self.terminal, self.shell, self.input) = (running.terminal, running.shell, running.input);
        (self.control, self.secret) = (Some(control), secret);
        Ok(())
    }

    /// Undoes what a program on the server had set and can no longer undo itself.
    pub fn hang_up(&mut self) {
        (self.control, self.secret) = (None, None);
        // Back from the full screen, no mouse reports or special keys, and a visible cursor.
        const RESET: &[u8] = b"\x1b[?1049l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?2004l\
            \x1b[?1004l\x1b[4l\x1b[?1l\x1b[?6l\x1b[?7h\x1b7\x1b[r\x1b8\x1b>\x1b[<99u\x1b(B\x1b[0m\x1b[?25h\r\n";
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *self.screen.lock(), RESET);
    }

    /// Call before reading the screen, so output arriving from here on wakes the window again.
    pub fn caught_up(&self) {
        self.events.awake.store(false, Ordering::Release);
    }

    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if !bytes.is_empty() {
            // This fails only when the shell has already exited.
            let _ = self.input.send(Msg::Input(bytes));
        }
    }

    /// Sets a new size and has the program write all since `start` again. True if `settle` has to
    /// follow, once it has done so.
    pub fn stretch(&mut self, size: Size, start: &reflow::Start) -> bool {
        self.size = size;
        let stretched = reflow::stretch(&mut *self.screen.lock(), size, start, self.history_limit);
        let told = stretched.as_ref().map_or(size, |(tall, _)| *tall);
        self.before = stretched.map(|(_, before)| before);
        let _ = self.input.send(Msg::Resize(told.into()));
        self.before.is_some()
    }

    pub fn is_rewritten(&self) -> bool {
        self.before.as_ref().is_some_and(|before| reflow::is_rewritten(&self.screen.lock(), before))
    }

    pub fn settle(&mut self) {
        if self.screen.lock().mode().contains(TermMode::ALT_SCREEN) {
            // A full-screen program came first. `restore` follows when it ends.
            self.screen.lock().resize(self.size);
            let _ = self.input.send(Msg::Resize(self.size.into()));
        } else if let Some(before) = self.before.take() {
            reflow::settle(&mut *self.screen.lock(), self.size, before);
            let _ = self.input.send(Msg::Resize(self.size.into()));
        }
    }

    /// Call after output, but not between `stretch` and `settle`.
    pub fn restore(&mut self) {
        if self.before.is_none() || self.screen.lock().mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        if let Some(before) = self.before.take() {
            reflow::restore(&mut *self.screen.lock(), before, self.size);
            // Another size and back has the program draw what is visible.
            let other = Size { rows: self.size.rows + 1, ..self.size };
            let _ = self.input.send(Msg::Resize(other.into()));
            let _ = self.input.send(Msg::Resize(self.size.into()));
        }
    }

    pub fn resize(&mut self, size: Size) {
        if size != self.size {
            self.size = size;
            self.screen.lock().resize(size);
            let _ = self.input.send(Msg::Resize(size.into()));
        }
    }
}

struct Running {
    terminal: Arc<OwnedFd>,
    shell: u32,
    input: EventLoopSender,
}

fn launch(
    options: &tty::Options,
    screen: &Arc<FairMutex<Term<Events>>>,
    events: &Events,
    size: Size,
) -> io::Result<Running> {
    let pty = tty::new(options, size.into(), 0)?;
    let terminal = Arc::new(pty.file().as_fd().try_clone_to_owned()?);
    let shell = pty.child().id();
    let event_loop = EventLoop::new(screen.clone(), events.clone(), pty, true, false)?;
    let input = event_loop.channel();
    event_loop.spawn();
    Ok(Running { terminal, shell, input })
}

fn ssh(connection: Connection) -> (tty::Options, PathBuf, Option<Secret>) {
    let mut env = environment();
    env.extend(connection.env);
    let options = tty::Options {
        shell: Some(Shell::new("ssh".into(), connection.args)),
        working_directory: std::env::home_dir(),
        drain_on_exit: true,
        env,
    };
    (options, connection.control, connection.secret)
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.input.send(Msg::Shutdown);
    }
}

/// Gives zsh or bash the prompt and your aliases, without changing any of your files. Other shells
/// start as usual.
fn prepare(
    shell: &str,
    config: &Config,
    args: &mut Vec<String>,
    env: &mut HashMap<String, String>,
) -> io::Result<()> {
    let own_prompt = config.prompt == "shell";
    if own_prompt && config.aliases.is_empty() {
        return Ok(());
    }
    let folder = config::folder().ok_or_else(|| io::Error::other("no home folder"))?;
    match shell.rsplit('/').next() {
        Some("zsh") => {
            // zsh reads its first file from ZDOTDIR. Ours puts ZDOTDIR back and adds the prompt.
            let folder = folder.join("zsh");
            write_script(&folder.join(".zshenv"), include_str!("prompt.zsh"))?;
            let yours = std::env::var("ZDOTDIR").unwrap_or_default();
            env.insert("BYTESHELL_ZDOTDIR".into(), yours);
            env.insert("ZDOTDIR".into(), folder.to_string_lossy().into());
        }
        Some("bash") => {
            // Only a shell that is not a login shell takes a file, so ours does a login's work.
            let file = folder.join("bash/bashrc");
            write_script(&file, include_str!("prompt.bash"))?;
            if !args.is_empty() {
                env.insert("BYTESHELL_LOGIN".into(), "1".into());
            }
            *args = vec!["--rcfile".into(), file.to_string_lossy().into()];
        }
        _ => return Ok(()),
    }
    // Empty and not left out: the app may have been started from one of its own tabs.
    let prompt = if own_prompt { String::new() } else { config.prompt.clone() };
    env.insert("BYTESHELL_PROMPT".into(), prompt);
    let aliases: Vec<_> = config.aliases.iter().map(|(name, command)| format!("{name}={command}")).collect();
    env.insert("BYTESHELL_ALIASES".into(), aliases.join("\n"));
    Ok(())
}

/// Leaves a file that is already right alone, because another tab may be reading it.
fn write_script(path: &Path, text: &str) -> io::Result<()> {
    if fs::read(path).is_ok_and(|found| found == text.as_bytes()) {
        return Ok(());
    }
    path.parent().map_or(Ok(()), fs::create_dir_all)?;
    config::replace(path, text)
}

fn shell(config: &Config) -> String {
    config
        .shell
        .clone()
        .or_else(|| std::env::var("SHELL").ok().filter(|shell| !shell.is_empty()))
        .unwrap_or_else(|| "/bin/sh".into())
}

fn environment() -> HashMap<String, String> {
    let mut environment = HashMap::from([
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
        ("TERM_PROGRAM".into(), "byteshell".into()),
        ("TERM_PROGRAM_VERSION".into(), env!("CARGO_PKG_VERSION").into()),
    ]);
    // Without a language set, programs fall back to plain ASCII and break other scripts.
    let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if !["LC_ALL", "LC_CTYPE", "LANG"].into_iter().any(is_set) {
        let utf8 = if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" };
        environment.insert("LANG".into(), utf8.into());
    }
    environment
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process;
    use alacritty_terminal::index::{Column, Line, Point};
    use alacritty_terminal::vte::ansi::{Color, NamedColor};
    use std::time::{Duration, Instant};

    fn text(session: &Session) -> String {
        session.caught_up();
        let screen = session.screen.lock();
        let end = Point::new(screen.bottommost_line(), screen.last_column());
        screen.bounds_to_string(Point::new(Line(0), Column(0)), end)
    }

    fn wait_for_exit(events: &mut UnboundedReceiver<Event>) {
        wait("exit", || {
            std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(event, Event::Exit))
        });
    }

    fn wait(what: &str, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn short_prompts() {
        for shell in ["/bin/zsh", "/bin/bash"].into_iter().filter(|shell| fs::exists(shell).unwrap()) {
            let config = Config { shell: Some(shell.into()), prompt: "%$>".into(), ..Default::default() };
            let (session, _events) = Session::start(&config, None, Size::default()).unwrap();
            wait(shell, || text(&session).lines().any(|line| line.trim_end() == "%$>"));
            session.write(&b"echo \"[$ZDOTDIR]\"\n"[..]);
            wait("ZDOTDIR", || {
                text(&session).contains(&format!("[{}]", std::env::var("ZDOTDIR").unwrap_or_default()))
            });
        }
    }

    /// What the prompt tells the app: where the history is, and what you ran, if the shell keeps it.
    #[test]
    fn prompts_tell_what_ran() {
        let home = std::env::temp_dir().join(format!("byteshell-tell-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        let file = home.join("kept").to_string_lossy().into_owned();
        let own =
            format!("HISTFILE='{file}'; SAVEHIST=100; HISTCONTROL=ignorespace; HISTIGNORE='export *'; ");
        let own =
            own + "HISTORY_IGNORE='(export *)'; HISTTIMEFORMAT='%F %T '\nset -u; alias history='false'\n";
        for name in [".zshrc", ".bash_profile", ".bashrc"] {
            fs::write(home.join(name), &own).unwrap();
        }
        for name in ["zsh", "bash"] {
            let shell = format!("/bin/{name}");
            if !fs::exists(&shell).unwrap() {
                continue;
            }
            let mut args = if cfg!(target_os = "macos") { vec!["-l".to_string()] } else { vec![] };
            let mut env = environment();
            env.insert("BYTESHELL_MARK".into(), "mark:".into());
            let config = Config { prompt: "ok>".into(), ..Default::default() };
            prepare(&shell, &config, &mut args, &mut env).unwrap();
            env.insert("HOME".into(), home.to_string_lossy().into());
            env.insert("BYTESHELL_ZDOTDIR".into(), home.to_string_lossy().into());
            let options = tty::Options { shell: Some(Shell::new(shell, args)), env, ..Default::default() };
            let (mut session, mut events) =
                Session::run(&options, &Config::default(), Size::default()).unwrap();
            session.mark = Some("mark:".into());
            let mut told = Vec::new();
            let mut hear = |session: &Session, last: &str| {
                wait(&format!("{name}: {last}"), || {
                    session.caught_up();
                    while let Ok(event) = events.try_recv() {
                        if let Event::Title(title) = event {
                            told.extend(session.message(&title).filter(|text| text != "prompt"));
                        }
                    }
                    told.last().is_some_and(|text| text == last)
                });
            };
            hear(&session, &format!("{name} {file}"));
            session.write(&b"export A=1\n"[..]);
            session.write(&b"echo a; echo \"b  c\" '\xc3\xa9'\n"[..]);
            hear(&session, "ran echo a; echo \"b  c\" 'é'");
            session.write(&b"echo [${BYTESHELL_MARK-}]; true\n"[..]);
            hear(&session, "ran echo [${BYTESHELL_MARK-}]; true");
            wait(name, || text(&session).contains("[]"));
            assert_eq!(told.len(), 3, "{told:?}");
            session.write(&b"exit\n"[..]);
            wait_for_exit(&mut events);
        }
        fs::remove_dir_all(home).unwrap();
    }

    /// Your aliases win over those in your own files, also with the shell's own prompt.
    #[test]
    fn aliases() {
        let home = std::env::temp_dir().join(format!("byteshell-alias-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        for name in [".zshrc", ".bash_profile", ".bashrc"] {
            fs::write(home.join(name), "set -u; alias hi='echo old'; PS1='own> '; precmd_functions=()\n")
                .unwrap();
        }
        let alias = |name: &str, command: &str| (name.to_string(), command.to_string());
        let aliases = vec![
            alias("hi", "echo \"n  $((1))w\" 'a=b'"),
            alias("t", "true; echo two"),
            alias("local", "echo no"),
            alias("case", "echo no"),
        ];
        for (name, prompt) in [("zsh", "ok>"), ("zsh", "shell"), ("bash", "ok>"), ("bash", "shell")] {
            let shell = format!("/bin/{name}");
            if !fs::exists(&shell).unwrap() {
                continue;
            }
            let config = Config { prompt: prompt.into(), aliases: aliases.clone(), ..Default::default() };
            let mut args = if cfg!(target_os = "macos") { vec!["-l".to_string()] } else { vec![] };
            let mut env = environment();
            prepare(&shell, &config, &mut args, &mut env).unwrap();
            env.insert("HOME".into(), home.to_string_lossy().into());
            env.insert("BYTESHELL_ZDOTDIR".into(), home.to_string_lossy().into());
            let options = tty::Options { shell: Some(Shell::new(shell, args)), env, ..Default::default() };
            let (session, mut events) = Session::run(&options, &Config::default(), Size::default()).unwrap();
            let shown = if prompt == "shell" { "own>" } else { prompt };
            wait(&format!("{name} {shown}"), || text(&session).contains(shown));
            session.write(&b"hi; t; echo \"[${BYTESHELL_ALIASES-}]\"\n"[..]);
            for wanted in ["n  1w a=b", "two", "[]"] {
                wait(&format!("{name} {prompt}: {wanted}"), || {
                    text(&session).lines().any(|line| line.trim_end() == wanted)
                });
            }
            session.write(&b"exit\n"[..]);
            wait_for_exit(&mut events);
        }
        fs::remove_dir_all(home).unwrap();
    }

    /// The prompt has to win over a theme or hook in your own files, from the first line on.
    #[test]
    fn prompts_win_over_your_own() {
        let home = std::env::temp_dir().join(format!("byteshell-test-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join(".zshrc"),
            "setopt ksh_arrays; t() { PROMPT='THEME '; }; precmd_functions+=(t); false\n",
        )
        .unwrap();
        let profile = "hook() { true; PS1='THEME '; }\nexport PROMPT_COMMAND='hook;'\n";
        fs::write(home.join(".bash_profile"), profile).unwrap();
        fs::write(home.join(".bashrc"), profile).unwrap();
        for name in ["zsh", "bash"] {
            let shell = format!("/bin/{name}");
            if !fs::exists(&shell).unwrap() {
                continue;
            }
            let mut args = if cfg!(target_os = "macos") { vec!["-l".to_string()] } else { vec![] };
            let mut env = HashMap::new();
            let config = Config { prompt: "ok>".into(), ..Default::default() };
            prepare(&shell, &config, &mut args, &mut env).unwrap();
            env.insert("HOME".into(), home.to_string_lossy().into());
            env.insert("BYTESHELL_ZDOTDIR".into(), home.to_string_lossy().into());
            let options = tty::Options { shell: Some(Shell::new(shell, args)), env, ..Default::default() };
            let (session, mut events) = Session::run(&options, &Config::default(), Size::default()).unwrap();
            wait(name, || text(&session).contains("ok>"));
            session.write(&b"false\n"[..]);
            wait(name, || text(&session).matches("ok>").count() == 2);
            assert!(!text(&session).contains("THEME"), "{name}: {}", text(&session));
            let screen = session.screen.lock();
            let color = |line| screen.grid()[Line(line)][Column(0)].fg;
            let last = screen.grid().cursor.point.line.0;
            assert_eq!(color(last - 1), Color::Named(NamedColor::Blue), "{name}");
            assert_eq!(color(last), Color::Named(NamedColor::Red), "{name}");
            drop(screen);
            // One started inside has your prompt, not ours, and must not complain.
            session.write(format!("{name}\n").into_bytes());
            wait(name, || process::program(&session.terminal, session.shell).as_deref() == Some(name));
            session.write(&b"echo in$((1))side\n"[..]);
            wait(name, || text(&session).contains("in1side"));
            assert!(!text(&session).contains("_simple"), "{name}: {}", text(&session));
            session.write(&b"exit\n"[..]);
            wait(name, || process::program(&session.terminal, session.shell).is_none());
            // It saves its history while it ends, so wait before removing the folder.
            session.write(&b"exit\n"[..]);
            wait_for_exit(&mut events);
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn runs_a_real_shell() {
        let config = Config { shell: Some("/bin/sh".into()), ..Default::default() };
        let folder = std::env::temp_dir().canonicalize().unwrap();
        let (mut session, mut events) =
            Session::start(&config, Some(folder.clone()), Size::default()).unwrap();

        session.write(&b"echo $((40 + 2))-$TERM_PROGRAM\n"[..]);
        wait("output", || text(&session).contains("42-byteshell"));
        assert_eq!(process::info(&session.terminal, session.shell).folder, Some(folder));

        session.write(&b"sleep 30\n"[..]);
        wait("program", || process::program(&session.terminal, session.shell).as_deref() == Some("sleep"));
        session.write(&b"\x03"[..]);
        wait("shell", || process::program(&session.terminal, session.shell).is_none());

        session.write(&b"sleep 31 &\n"[..]);
        let job = || process::job(session.shell, &[]);
        wait("job", || job().as_deref() == Some("sleep"));
        assert_eq!(process::program(&session.terminal, session.shell), None);
        assert_eq!(process::job(session.shell, &process::jobs(session.shell)), None);
        session.write(&b"kill %1; wait\n"[..]);
        wait("job end", || job().is_none());

        // More pixels than the system can count are left out, and the rows still arrive.
        let most = WindowSize::from(Size { columns: 100, rows: 3960, cell: (8, 17) });
        assert_eq!((most.num_lines, most.cell_width, most.cell_height), (3960, 8, 0));

        session.resize(Size { columns: 61, rows: 17, cell: (8, 17) });
        session.write(&b"stty size\n"[..]);
        wait("resize", || text(&session).contains("17 61"));

        let before = process::name(session.shell).unwrap();
        assert_eq!(process::replaced(session.shell, &before), None);
        session.write(&b"exec sleep 1\n"[..]);
        wait("exec", || process::replaced(session.shell, &before).as_deref() == Some("sleep"));
        wait_for_exit(&mut events);
    }
}
