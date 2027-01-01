//! The terminal area: drawing the screen, and typing, clicking and scrolling in it.

mod find;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{RenderableCursor, TermMode};
use alacritty_terminal::vte::ansi::{ClearMode, Color, CursorShape, Handler, NamedColor, Rgb};
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::prelude::*;
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Font, FontFeatures, FontStyle, FontWeight, Global,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, KeyDownEvent, LayoutId, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, PromptLevel,
    ScrollEvent, ShapedLine, StrikethroughStyle, Style, Task, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, div, fill, outline, point, px, relative, size,
};

use crate::boxes;
use crate::config::Config;
use crate::keys;
use crate::links::{self, Found, Target};
use crate::process::{self, Info};
use crate::reflow;
use crate::servers::{Login, Server};
use crate::session::{Events, Session, Size};
use crate::settings::button;
use crate::suggest::{self, History, Message, Sent, Typed};
use crate::tabs;
use crate::theme::{self, Theme, hsla};

/// What every tab shares. Changing it redraws the window.
pub struct Look {
    pub config: Config,
    pub theme: Theme,
}

impl Global for Look {}

pub enum TabEvent {
    /// The name, folder, branch or status changed.
    Changed,
    /// Something is done or needs you, and this says what.
    Wants(String),
    /// The shell has exited.
    Closed,
    /// You asked to connect to the server again.
    Reconnect,
    /// Something ran, so the files in the folder may be different.
    Ran,
    /// A right click.
    Menu(Point<Pixels>),
}

#[derive(Clone, Copy)]
struct Layout {
    bounds: Bounds<Pixels>,
    cell: gpui::Size<Pixels>,
    pinned: Option<Pinned>,
}

/// The rows you type on. They stay at the bottom while the rest shows what is further up.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pinned {
    top: usize,
    rows: usize,
    /// They begin with a line of their own, so there is no need for ours.
    has_line: bool,
}

/// A link under the mouse.
struct Link {
    found: Found,
    /// Where the mouse was when it was found.
    at: GridPoint,
    /// The file or folder, unless it is a web address.
    path: Option<PathBuf>,
    /// What can be done with it, once the mouse has rested on it.
    is_open: bool,
}

/// In less than this, long lines take so many rows that the history is soon full.
const MIN_COLUMNS: usize = 20;

/// How high the box is with what a link can do.
const LINK_BOX: Pixels = px(32.);

/// How long the window keeps its size before the program is told. Each time it is, it draws
/// everything again.
const REST: Duration = Duration::from_millis(120);

/// Claude Code often stops for a moment and goes on by itself.
const PAUSE: Duration = Duration::from_secs(3);

/// What takes less than this is over before you turn to something else.
const LONG: Duration = Duration::from_secs(10);

/// A shell that has run for so long has started well.
const STEADY: Duration = Duration::from_secs(30);

/// The strip at the right edge for the scrollbar.
const GUTTER: Pixels = px(12.);

pub struct TerminalView {
    session: Session,
    pub focus: FocusHandle,
    pub info: Info,
    /// The prompt this tab began with. A new one in the settings is for new tabs.
    prompt: String,
    /// The server this tab is connected to, if it is not a shell on this computer.
    pub server: Option<Server>,
    /// The connection to the server has ended.
    pub lost: bool,
    started: Instant,
    /// The shell ended with an error.
    ended_badly: bool,
    /// A name you gave the tab, used instead of the automatic one.
    pub name: Option<String>,
    /// The program finished or rang the bell while you were looking elsewhere.
    pub waiting: bool,
    /// A notification about it is there.
    pub shown: bool,
    /// It has stopped working just now, and may go on.
    stopping: Option<Task<()>>,
    /// You were told so by a notification.
    pub told: bool,
    /// Since when a program has been in front.
    since: Option<Instant>,
    /// The program's title says it is busy.
    working: bool,
    /// How far the view sits between two lines, in pixels. This makes scrolling smooth.
    offset: Pixels,
    /// Scrolling not yet passed on to a program that handles its own.
    wheel: Pixels,
    selecting: bool,
    /// Where on its handle the scrollbar is held.
    dragging_bar: Option<Pixels>,
    over_bar: bool,
    /// The button held down in a program that handles its own mouse.
    held: Option<u8>,
    last_cell: Option<(usize, usize)>,
    /// Text being composed by an input method, not yet sent.
    composing: String,
    layout: Option<Layout>,
    link: Option<Link>,
    find: Option<find::Find>,
    /// What you last searched for.
    searched: String,
    /// The cell last looked at for a link.
    looked_at: Option<GridPoint>,
    looking: Option<Task<()>>,
    /// A new size, and since when the window has had it.
    wanted: Option<(Size, Instant)>,
    resizing: Option<Task<()>>,
    /// What to show while a program writes everything again.
    still: Option<Vec<(Bounds<Pixels>, Layer)>>,
    /// What was drawn last.
    drawn: Vec<(Bounds<Pixels>, Layer)>,
    stretched: Instant,
    /// How far up you were in the history, from 0 to 1.
    part: Option<f32>,
    last_output: Instant,
    /// What you typed, until the shell has shown it.
    sent: Sent,
    /// Where the program in front began: what you last ran in the shell.
    program_start: Option<reflow::Start>,
    /// What the shell's startup files had started before you typed anything.
    helpers: Option<Vec<u32>>,
    /// What the shell was called then.
    shell_name: Option<String>,
    checking: bool,
    /// More output came while a check was already waiting.
    check_again: bool,
    _events: Task<()>,
}

impl Pinned {
    /// Whether all of them can be seen on a screen of so many `lines`, moved down by `shown` lines.
    fn is_in_view(self, shown: usize, lines: usize) -> bool {
        self.top + self.rows + shown <= lines
    }
}

impl Layout {
    /// Where the pinned rows begin.
    fn pinned_top(&self, pinned: Pinned) -> Pixels {
        let rows = (self.bounds.size.height / self.cell.height).floor();
        self.bounds.top() + self.cell.height * (rows - pinned.rows as f32)
    }

    /// The row of the screen that is pinned at this height.
    fn pinned_at(&self, y: Pixels) -> Option<usize> {
        let pinned = self.pinned?;
        let down = y - self.pinned_top(pinned);
        // The space above belongs to them too, because the row it covers cannot be seen.
        (down >= -self.cell.height)
            .then(|| pinned.top + ((down.max(px(0.)) / self.cell.height) as usize).min(pinned.rows - 1))
    }
}

/// Finds what you are typing on: the box of a program like Claude Code, or else the line with the
/// cursor. Nothing if there is no such place, as while a program only prints.
fn typing_rows<T: EventListener>(screen: &Term<T>) -> Option<Pinned> {
    let (rows, columns) = (screen.screen_lines(), screen.columns());
    if rows < 6 || screen.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let grid = screen.grid();
    let cursor = grid.cursor.point.line.0.max(0) as usize;
    let shown = screen.mode().contains(TermMode::SHOW_CURSOR);
    let cells = |row: usize| (0..columns).map(move |column| &grid[Line(row as i32)][Column(column)]);
    let is_blank = |row: usize| cells(row).all(|cell| matches!(cell.c, ' ' | '\0' | '\t'));
    // The edge of a box. It may have a few words in it.
    let is_edge =
        |row: usize| cells(row).filter(|cell| matches!(cell.c, '─' | '━' | '═')).count() * 2 > columns;

    let last = (0..rows).rev().find(|&row| !is_blank(row))?;
    let last = if shown { last.max(cursor) } else { last };
    let most = rows / 2;
    let mut edges = (last.saturating_sub(most - 1)..=last).rev().filter(|&row| is_edge(row));
    let edges = (edges.next(), edges.next());
    let (top, bottom) = match edges {
        // Programs that draw their own cursor hide the real one.
        (Some(below), Some(above)) if !shown || (above..=below).contains(&cursor) => (above, last),
        (Some(only), None) if !shown => (only, last),
        _ if !shown => return None,
        _ => {
            let continued = |row: usize| {
                let end = &grid[Line(row as i32)][Column(columns - 1)];
                end.flags.contains(Flags::WRAPLINE)
            };
            let above = (0..cursor).rev().take_while(|&row| continued(row)).last().unwrap_or(cursor);
            // Some programs have a line or two of help below.
            (above, if last - cursor <= 4 { last } else { cursor })
        }
    };
    let top = top.max((bottom + 1).saturating_sub(most));
    if (shown && cursor < top) || (top..=bottom).all(is_blank) {
        return None;
    }
    // A plain line at the top, as Claude Code has, would only double ours.
    let is_plain = cells(top).all(|cell| matches!(cell.c, '─' | '━' | '═' | ' ' | '\0'));
    let is_extra = is_edge(top) && is_plain && top < bottom && !(shown && cursor == top);
    let top = top + is_extra as usize;
    Some(Pinned { top, rows: bottom + 1 - top, has_line: is_edge(top) })
}

/// The selected text. Where a wide letter did not fit at the end of a row, the empty cell there stands
/// for the letter on the next one.
fn selected<T>(screen: &Term<T>) -> Option<String> {
    let range = screen.selection.as_ref()?.to_range(screen)?;
    let end = range.end;
    let is_letter_below = screen.grid()[end].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER);
    if is_letter_below && !range.is_block && end.line < screen.bottommost_line() {
        return Some(screen.bounds_to_string(range.start, GridPoint::new(end.line + 1, Column(1))));
    }
    screen.selection_to_string()
}

impl EventEmitter<TabEvent> for TerminalView {}

/// Text on the screen can come from anywhere, so nothing that would run is opened.
fn open_path(path: &Path, cx: &App) {
    if links::runs(path) {
        cx.reveal_path(path);
    } else if cfg!(target_os = "macos") && links::is_script(path) {
        let mut editor = std::process::Command::new("open");
        editor.arg("-t").arg(path);
        cx.background_executor().spawn(async move { editor.status() }).detach();
    } else {
        cx.open_with_system(path);
    }
}

/// Claude Code and Codex show a spinner at the start of the title while they work.
fn is_busy(title: &str) -> bool {
    title.starts_with(|c| matches!(c, '\u{2800}'..='\u{28ff}' | '◐'..='◓'))
}

impl TerminalView {
    pub fn start(folder: Option<PathBuf>, size: Size, cx: &mut App) -> std::io::Result<Entity<Self>> {
        let session = Session::start(&cx.global::<Look>().config, folder, size)?;
        Ok(Self::open(session, None, cx))
    }

    pub fn connect(server: Server, login: Login, size: Size, cx: &mut App) -> std::io::Result<Entity<Self>> {
        let session = Session::connect(&server, login, &cx.global::<Look>().config, size)?;
        Ok(Self::open(session, Some(server), cx))
    }

    pub fn reconnect(&mut self, server: Server, login: Login, cx: &mut Context<Self>) -> std::io::Result<()> {
        if self.lost {
            self.session.reconnect(&server, login)?;
            self.server = Some(server);
            self.lost = false;
            self.jump_to_bottom(cx);
            cx.emit(TabEvent::Changed);
        }
        Ok(())
    }

    fn open(
        (session, mut events): (Session, UnboundedReceiver<Event>),
        server: Option<Server>,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let task = cx.spawn(async move |this, cx| {
                while let Some(event) = events.next().await {
                    if this.update(cx, |this: &mut Self, cx| this.on_event(event, cx)).is_err() {
                        break;
                    }
                }
            });
            Self {
                info: match server {
                    Some(_) => Info::default(),
                    None => process::info(&session.terminal, session.shell),
                },
                server,
                prompt: cx.global::<Look>().config.prompt.clone(),
                lost: false,
                session,
                focus: cx.focus_handle(),
                started: Instant::now(),
                ended_badly: false,
                name: None,
                waiting: false,
                shown: false,
                stopping: None,
                told: false,
                since: None,
                working: false,
                offset: px(0.),
                wheel: px(0.),
                selecting: false,
                dragging_bar: None,
                over_bar: false,
                held: None,
                last_cell: None,
                composing: String::new(),
                layout: None,
                link: None,
                find: None,
                searched: String::new(),
                looked_at: None,
                looking: None,
                wanted: None,
                resizing: None,
                still: None,
                drawn: Vec::new(),
                stretched: Instant::now(),
                part: None,
                last_output: Instant::now(),
                sent: Sent::new(),
                program_start: None,
                helpers: None,
                shell_name: None,
                checking: false,
                check_again: false,
                _events: task,
            }
        })
    }

    /// Where `sftp` can join the connection.
    pub fn control(&self) -> Option<PathBuf> {
        self.session.control.clone()
    }

    pub fn size(&self) -> Size {
        self.session.size
    }

    /// What closing this tab would stop, asked fresh so a warning is never out of date.
    pub fn job(&self) -> Option<String> {
        if let Some(server) = &self.server {
            return (!self.lost).then(|| server.name.clone());
        }
        // Before you type anything, only the program in front can be yours.
        let shell = self.session.shell;
        let job = self.running().or_else(|| process::job(shell, self.helpers.as_deref()?));
        job.or_else(|| process::replaced(shell, self.shell_name.as_deref()?))
    }

    /// The program in front right now.
    fn running(&self) -> Option<String> {
        process::program(&self.session.terminal, self.session.shell)
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Wakeup => {
                self.last_output = Instant::now();
                if self.still.is_none() {
                    self.session.restore();
                }
                self.check_soon(cx);
                cx.notify();
            }
            Event::Title(title) if let Some(text) = self.session.message(&title) => {
                match Message::read(&text) {
                    Some(Message::Prompt) => self.sent.start(),
                    Some(Message::Ran(command)) => cx.global_mut::<History>().add(command),
                    Some(Message::File { path, is_zsh }) => cx.global_mut::<History>().load(path, is_zsh),
                    None => {}
                }
            }
            Event::Title(title) => {
                let busy = is_busy(&title);
                // The next time that it is done is news again.
                self.told &= !busy;
                let was_busy = std::mem::replace(&mut self.working, busy);
                if busy {
                    self.stopping = None;
                    // It went on by itself, as after something in the background.
                    if !was_busy && (self.waiting || self.shown) {
                        self.seen(cx);
                        cx.emit(TabEvent::Changed);
                    }
                } else if was_busy {
                    self.stopping = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(PAUSE).await;
                        let _ = this.update(cx, |this, cx| {
                            this.wait(Some("is done, or has a question"), cx);
                        });
                    }));
                    // If this tab is in view, you have seen it, and the window says so now.
                    cx.emit(TabEvent::Changed);
                }
            }
            Event::ResetTitle => (self.working, self.stopping) = (false, None),
            Event::Bell => {
                self.wait(Some("rang for you"), cx);
            }
            Event::PtyWrite(text) => self.session.write(text.into_bytes()),
            Event::ColorRequest(index, reply) => {
                let color = self.session.screen.lock().colors()[index];
                let color = color.unwrap_or_else(|| cx.global::<Look>().theme.index(index));
                self.session.write(reply(color).into_bytes());
            }
            Event::TextAreaSizeRequest(reply) => {
                self.session.write(reply(self.session.size.into()).into_bytes());
            }
            Event::ClipboardStore(_, text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            // This is how ssh says that it failed, rather than what you ran on the server.
            Event::ChildExit(status) => {
                self.lost = self.server.is_some() && matches!(status.code(), Some(255) | None);
                self.ended_badly = !status.success();
            }
            Event::Exit if self.lost => {
                self.session.hang_up();
                (self.working, self.stopping) = (false, None);
                cx.emit(TabEvent::Changed);
                cx.notify();
            }
            Event::Exit => cx.emit(TabEvent::Closed),
            // Programs may set the clipboard but never read it.
            Event::ClipboardLoad(..) | Event::MouseCursorDirty | Event::CursorBlinkingChange => {}
        }
    }

    /// You have seen what it was waiting with, or that is over.
    pub fn seen(&mut self, cx: &mut Context<Self>) {
        (self.waiting, self.told, self.stopping) = (false, false, None);
        if std::mem::take(&mut self.shown) {
            tabs::take_back(cx);
        }
    }

    /// Shows that this terminal waits for you, and says once what it `did`.
    fn wait(&mut self, did: Option<&str>, cx: &mut Context<Self>) {
        self.waiting = true;
        if let Some(did) = did.filter(|_| !self.told) {
            let who = self.server.as_ref().map(|server| &server.name).or(self.info.program.as_ref());
            cx.emit(TabEvent::Wants(format!("{} {did}", who.map_or("The terminal", |who| who))));
        }
        // If this tab is in view, the window clears it again.
        cx.emit(TabEvent::Changed);
    }

    /// Looks at the folder, branch and program shortly after output, and never while idle.
    pub fn check_soon(&mut self, cx: &mut Context<Self>) {
        // A server's folders and programs cannot be seen from here.
        if self.server.is_some() {
            return;
        }
        if std::mem::replace(&mut self.checking, true) {
            self.check_again = true;
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let Ok((terminal, shell)) = this.update(cx, |this, _| {
                // A hidden tab is not drawn, so this is what lets it hear of new output.
                this.session.caught_up();
                (this.session.terminal.clone(), this.session.shell)
            }) else {
                return;
            };
            // A folder on a disk that does not answer must not hold up the windows.
            let info = cx.background_executor().spawn(async move { process::info(&terminal, shell) }).await;
            let _ = this.update(cx, |this, cx| {
                this.checking = false;
                if info != this.info {
                    if info.program != this.info.program {
                        // A notification stays: it may be that one that has just rung.
                        (this.waiting, this.told) = (false, false);
                        (this.working, this.stopping) = (false, None);
                    }
                    let ended = this.info.program.take().filter(|_| info.program.is_none());
                    this.info = info;
                    if let Some(ended) = ended {
                        let took = this.since.take().map_or(Duration::ZERO, |since| since.elapsed());
                        this.wait(None, cx);
                        if took > LONG {
                            cx.emit(TabEvent::Wants(format!("{ended} has finished")));
                        }
                    }
                    if this.info.program.is_some() {
                        this.since.get_or_insert_with(Instant::now);
                    }
                    cx.emit(TabEvent::Changed);
                }
                cx.emit(TabEvent::Ran);
                // A program may have started just after the check.
                if std::mem::take(&mut this.check_again) {
                    this.check_soon(cx);
                }
            });
        })
        .detach();
    }

    /// Sends something the user typed. You can go on reading further up while you type, unless you
    /// `run` it, because then you want to see what it does.
    fn send(&mut self, bytes: Vec<u8>, run: bool, cx: &mut Context<Self>) {
        if self.helpers.is_none() {
            self.helpers = Some(process::jobs(self.session.shell));
            self.shell_name = process::name(self.session.shell);
        }
        if run && self.server.is_none() && self.running().is_none() {
            self.program_start = reflow::start(&self.session.screen.lock());
        }
        self.sent.add(&bytes);
        self.session.screen.lock().selection = None;
        self.session.write(bytes);
        let was_waiting = self.waiting;
        self.seen(cx);
        if was_waiting {
            cx.emit(TabEvent::Changed);
        }
        if run || self.kept(cx).is_none() {
            self.jump_to_bottom(cx);
        }
        cx.notify();
    }

    /// What you have typed so far in the shell, if it shows our prompt.
    fn typed(&self, cx: &App) -> Option<Typed> {
        let is_on = cx.global::<Look>().config.suggestions;
        if !is_on || self.sent.moved || self.server.is_some() || self.info.program.is_some() {
            return None;
        }
        suggest::typed(&self.session.screen.lock(), &self.prompt)
    }

    /// The rest of a command you ran before.
    fn rest(&self, typed: &Typed, cx: &App) -> Option<String> {
        if self.sent.is_completing(&typed.text) {
            return None;
        }
        cx.global::<History>().rest(&typed.text).map(str::to_string)
    }

    /// As much of it as there is room for.
    fn suggestion(&self, cx: &App) -> Option<String> {
        let typed = self.typed(cx)?;
        Some(self.rest(&typed, cx)?.chars().take(typed.room).collect())
    }

    /// The shell ended before you typed anything, so another one would do the same.
    pub fn failed(&self) -> bool {
        let limit = if self.ended_badly { STEADY } else { Duration::from_secs(3) };
        self.server.is_none() && self.helpers.is_none() && self.started.elapsed() < limit
    }

    /// A shell that you have used, or that has run for longer than a broken one would.
    pub fn works(&self) -> bool {
        self.server.is_none() && (self.helpers.is_some() || self.started.elapsed() >= STEADY)
    }

    pub fn has_selection(&self) -> bool {
        self.session.screen.lock().selection.as_ref().is_some_and(|selection| !selection.is_empty())
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let mut screen = self.session.screen.lock();
        let start = GridPoint::new(screen.topmost_line(), Column(0));
        let end = GridPoint::new(screen.bottommost_line(), screen.last_column());
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(end, Side::Right);
        screen.selection = Some(selection);
        drop(screen);
        cx.notify();
    }

    /// Types paths, ready to be part of a command. False if one has a name that is not safe to type.
    pub fn type_paths(&mut self, paths: &[String], window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.focus.focus(window, cx);
        let Some(typed) = paths.iter().map(|path| keys::shell_path(path)).collect::<Option<Vec<_>>>() else {
            return false;
        };
        self.send_paste(&(typed.join(" ") + " "), cx);
        true
    }

    /// Takes the shell to a folder. False if a program is in front, which would get the command instead.
    pub fn go_to(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(typed) = keys::shell_path(folder).filter(|_| self.running().is_none()) else { return false };
        self.focus.focus(window, cx);
        // Ctrl+U first, so it does not join something half typed.
        self.send(format!("\x15cd {typed}\r").into_bytes(), true, cx);
        true
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let text = selected(&self.session.screen.lock());
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(text, window, cx);
        }
    }

    fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        // A program that takes pastes as a block, such as an editor or Claude Code, is safe.
        // The shell runs what it gets, and so may anything that does not, such as ssh.
        let block = self.mode().contains(TermMode::BRACKETED_PASTE);
        if !keys::has_several_lines(&text) || (block && (self.server.is_some() || self.running().is_some())) {
            return self.send_paste(&text, cx);
        }
        let count = text.trim_end().lines().count();
        let mut preview: String = text.chars().take(300).collect();
        if preview.len() < text.len() {
            preview.push('…');
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Paste {count} lines?"),
            Some(&format!("They may run as commands.\n\n{preview}")),
            &["Paste", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.send_paste(&text, cx));
            }
        })
        .detach();
    }

    fn send_paste(&mut self, text: &str, cx: &mut Context<Self>) {
        let mode = self.mode();
        self.send(keys::paste(text, mode), false, cx);
    }

    /// Clears the screen and scrollback, and asks the program to redraw (Ctrl+L).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let mut screen = self.session.screen.lock();
        if !screen.mode().contains(TermMode::ALT_SCREEN) {
            // This moves the screen into the scrollback, so it has to come first.
            screen.clear_screen(ClearMode::All);
        }
        screen.grid_mut().clear_history();
        drop(screen);
        self.send(vec![0x0c], true, cx);
    }

    fn mode(&self) -> TermMode {
        *self.session.screen.lock().mode()
    }

    // Size

    /// Uses a new size once the window has kept it for a moment, and not at every step on the way.
    fn resize_soon(&mut self, size: Size, cx: &mut Context<Self>) {
        let current = self.wanted.map_or(self.session.size, |(size, _)| size);
        if size == current {
            return;
        }
        self.wanted = Some((size, Instant::now()));
        if self.resizing.is_some() {
            return;
        }
        self.resizing = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(20)).await;
                match this.update(cx, |this, cx| this.resize_step(cx)) {
                    Ok(true) => {}
                    _ => break,
                }
            }
        }));
    }

    /// False when there is nothing left to do.
    fn resize_step(&mut self, cx: &mut Context<Self>) -> bool {
        if self.still.is_some() {
            // Done when it has written everything and then stopped.
            let is_done = self.last_output.elapsed() > REST / 2 && self.session.is_rewritten()
                || self.mode().contains(TermMode::ALT_SCREEN);
            if is_done || self.stretched.elapsed() > Duration::from_secs(3) {
                self.session.settle();
                self.still = None;
                self.scroll_to_part(cx);
            }
            return true;
        }
        let Some((size, since)) = self.wanted else {
            self.resizing = None;
            return false;
        };
        if since.elapsed() < REST {
            return true;
        }
        self.wanted = None;
        if size != self.session.size {
            self.resize(size);
            cx.notify();
        }
        true
    }

    fn resize(&mut self, size: Size) {
        self.link = None;
        let screen = self.session.screen.lock();
        let history = screen.history_size();
        self.part = (history > 0).then(|| screen.grid().display_offset() as f32 / history as f32);
        let is_full = screen.mode().contains(TermMode::ALT_SCREEN);
        drop(screen);
        let is_claude = !is_full && self.running().as_deref() == Some("Claude Code");
        if let Some(start) = self.program_start.as_ref().filter(|_| is_claude) {
            self.stretched = Instant::now();
            if self.session.stretch(size, start) {
                self.still = Some(self.drawn.clone());
            }
        } else {
            self.session.resize(size);
        }
    }

    /// Everything has moved, so this goes back to about the same place.
    fn scroll_to_part(&mut self, cx: &mut Context<Self>) {
        let (Some(part), Some(layout)) = (self.part, self.layout) else { return };
        let line = layout.cell.height;
        let history = self.session.screen.lock().history_size() as f32;
        self.scroll_to(line * (part * history).round(), line, cx);
    }

    // Links

    fn look_for_link(&mut self, position: Point<Pixels>, inside: bool, cx: &mut Context<Self>) {
        let Some(layout) = self.layout else { return };
        // On the way to the box, the mouse may cross other text.
        if self.link_box(layout).is_some_and(|area| area.contains(&position)) {
            return;
        }
        let at = (inside && layout.bounds.contains(&position)).then(|| self.grid_point(position, layout).0);
        if at == self.looked_at {
            return;
        }
        self.looked_at = at;
        let found = at.map(|at| links::find(&self.session.screen.lock(), at)).unwrap_or_default();
        if self.link.as_ref().is_some_and(|link| found.contains(&link.found)) {
            return;
        }
        if self.link.take().is_some() {
            cx.notify();
        }
        self.looking = None;
        let Some(at) = at.filter(|_| !found.is_empty()) else { return };
        let located = self.locate(found, cx);
        self.looking = Some(cx.spawn(async move |this, cx| {
            let Some((found, path)) = located.await else { return };
            let shown = this.update(cx, |this, cx| {
                this.link = Some(Link { found, at, path, is_open: false });
                cx.notify();
            });
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let _ = shown.and_then(|()| {
                this.update(cx, |this, cx| {
                    if let Some(link) = &mut this.link {
                        link.is_open = true;
                        cx.notify();
                    }
                })
            });
        }));
    }

    /// Lets go of a link that has moved or changed since.
    fn check_link(&mut self) {
        if let Some(link) = &self.link
            && !links::find(&self.session.screen.lock(), link.at).contains(&link.found)
        {
            self.forget_link();
        }
    }

    fn forget_link(&mut self) {
        (self.link, self.looked_at, self.looking) = (None, None, None);
    }

    /// Where the box is, just above the row that the mouse is on.
    fn link_box(&self, layout: Layout) -> Option<Bounds<Pixels>> {
        let link = self.link.as_ref().filter(|link| link.is_open)?;
        let shown = self.session.screen.lock().grid().display_offset() as i32;
        let line = link.at.line.0;
        let top = match layout.pinned.filter(|pinned| line >= pinned.top as i32) {
            Some(pinned) => {
                layout.pinned_top(pinned) + layout.cell.height * (line - pinned.top as i32) as f32
            }
            None => layout.bounds.top() + layout.cell.height * (line + shown) as f32 + self.offset,
        };
        let column = if link.found.start.line == link.at.line { link.found.start.column.0 } else { 0 };
        let left = layout.bounds.left() + layout.cell.width * column as f32;
        let width = match (link.found.is_hidden, &link.path) {
            (true, _) => px(460.),
            (_, Some(_)) => px(256.),
            (_, None) => px(148.),
        };
        let width = width.min(layout.bounds.size.width);
        let left = left.min(layout.bounds.right() - width).max(layout.bounds.left());
        let above = top - LINK_BOX;
        let top = if above < layout.bounds.top() { top + layout.cell.height } else { above };
        Some(Bounds::new(point(left, top), size(width, LINK_BOX)))
    }

    /// The first of these that there is, with its place on the disk unless it is a web address.
    fn locate(&self, found: Vec<Found>, cx: &App) -> Task<Option<(Found, Option<PathBuf>)>> {
        let folder = self.info.folder.clone();
        // The files here are not the ones that a server means.
        let on_server = self.server.is_some();
        cx.background_executor().spawn(async move {
            found.into_iter().find_map(|found| match &found.target {
                Target::Web(_) => Some((found, None)),
                Target::Path(_) if on_server => None,
                Target::Path(path) => {
                    let path = links::locate(path, folder.as_deref())?;
                    Some((found, Some(path)))
                }
            })
        })
    }

    /// Opens what is there, which may not be what the mouse was on before. False if there is nothing.
    fn open_link_at(&mut self, at: GridPoint, cx: &mut Context<Self>) -> bool {
        let found = links::find(&self.session.screen.lock(), at);
        if found.is_empty() {
            return false;
        }
        let located = self.locate(found, cx);
        cx.spawn(async move |_, cx| {
            let Some((found, path)) = located.await else { return };
            cx.update(|cx| match (found.target, path) {
                (Target::Web(address), _) => cx.open_url(&address),
                (_, Some(path)) => open_path(&path, cx),
                _ => {}
            });
        })
        .detach();
        self.forget_link();
        cx.notify();
        true
    }

    fn link_choices(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let layout = self.layout?;
        let area = self.link_box(layout)?;
        let link = self.link.as_ref()?;
        let theme = cx.global::<Look>().theme;
        let (dim, active) = (hsla(theme.dim), hsla(theme.active));
        let choice = move |id: &'static str, text: &'static str| {
            div()
                .id(id)
                .px_2()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .hover(move |style| style.bg(active))
                .child(text)
        };
        let show = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Files" };
        let click = if cfg!(target_os = "macos") { "⌘ click" } else { "Ctrl+click" };
        let open = match &link.path {
            None => Some("Open link"),
            Some(path) if links::runs(path) => None,
            Some(path) if path.is_dir() => Some("Open folder"),
            Some(_) => Some("Open file"),
        };
        let address = match &link.found.target {
            _ if !link.found.is_hidden => None,
            Target::Web(address) => Some(address.clone()),
            Target::Path(_) => link.path.as_ref().map(|path| path.to_string_lossy().into_owned()),
        };
        let path = link.path.clone();
        let at = link.at;
        Some(
            div()
                .absolute()
                .left(area.left() - layout.bounds.left())
                .top(area.top() - layout.bounds.top())
                .w(area.size.width)
                .h(area.size.height)
                .flex()
                .child(
                    div()
                        .id("link")
                        .h(px(30.))
                        .w_full()
                        .px_1()
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded_lg()
                        .border_1()
                        .border_color(hsla(theme.line))
                        .bg(hsla(theme.side))
                        .shadow_md()
                        .text_size(px(12.5))
                        .cursor_default()
                        .occlude()
                        .children(open.map(|open| {
                            choice("open-link", open).on_click(cx.listener(move |this, _, _, cx| {
                                this.open_link_at(at, cx);
                            }))
                        }))
                        .children(path.map(|path| {
                            choice("show-link", show).on_click(cx.listener(move |this, _, _, cx| {
                                cx.reveal_path(&path);
                                this.forget_link();
                                cx.notify();
                            }))
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .pr_2()
                                .text_color(dim)
                                .child(address.unwrap_or_else(|| click.into())),
                        ),
                ),
        )
    }

    // Scrolling

    fn jump_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.session.screen.lock().scroll_display(Scroll::Bottom);
        self.offset = px(0.);
        cx.notify();
    }

    fn is_scrolled(&self) -> bool {
        self.offset > px(0.) || self.session.screen.lock().grid().display_offset() > 0
    }

    /// The rows to keep in view, if there are any.
    fn kept(&self, cx: &App) -> Option<Pinned> {
        let is_on = cx.global::<Look>().config.pin_input && !self.lost;
        is_on.then(|| typing_rows(&self.session.screen.lock())).flatten()
    }

    /// The same if you have scrolled away from them. Before that you would see them twice.
    fn pinned(&self, cx: &App) -> Option<Pinned> {
        if !self.is_scrolled() {
            return None;
        }
        let kept = self.kept(cx)?;
        let screen = self.session.screen.lock();
        // Between two lines, a part of one is cut off.
        let shown = screen.grid().display_offset() + (self.offset > px(0.)) as usize;
        (!kept.is_in_view(shown, screen.screen_lines())).then_some(kept)
    }

    /// How many rows at the bottom the button that jumps there must stay above, so that it does not
    /// cover what you type.
    fn rows_below(&self, cx: &App) -> usize {
        if !self.is_scrolled() {
            return 0;
        }
        if let Some(pinned) = self.pinned(cx) {
            return pinned.rows + 1;
        }
        let Some(kept) = self.kept(cx) else { return 0 };
        let screen = self.session.screen.lock();
        let from_top = kept.top + screen.grid().display_offset();
        let below = screen.screen_lines().saturating_sub(from_top);
        // The button is about three rows high with the space around it.
        if below <= kept.rows + 3 { below + 1 } else { 0 }
    }

    /// Moves the view back in history by `distance`, or forward if it is negative.
    fn scroll_by(&mut self, distance: Pixels, line: Pixels, cx: &mut Context<Self>) {
        let shown = self.session.screen.lock().grid().display_offset();
        self.scroll_to(line * shown as f32 + self.offset + distance, line, cx);
    }

    /// Moves the view to `position`, measured up from the bottom.
    fn scroll_to(&mut self, position: Pixels, line: Pixels, cx: &mut Context<Self>) {
        let mut screen = self.session.screen.lock();
        let shown = screen.grid().display_offset();
        let position = position.clamp(px(0.), line * screen.history_size() as f32);
        let lines = (position / line).floor();
        screen.scroll_display(Scroll::Delta(lines as i32 - shown as i32));
        drop(screen);
        self.offset = position - line * lines;
        cx.notify();
    }

    /// The scrollbar's handle, if there is anything to scroll to.
    fn bar(&self, layout: Layout) -> Option<Bounds<Pixels>> {
        let screen = self.session.screen.lock();
        let (rows, history) = (screen.screen_lines() as f32, screen.history_size() as f32);
        if history == 0. {
            return None;
        }
        let area = layout.bounds;
        let height = (area.size.height * (rows / (rows + history))).max(px(32.)).min(area.size.height);
        let position = screen.grid().display_offset() as f32 + self.offset / layout.cell.height;
        let top = area.top() + (area.size.height - height) * (1. - position / history);
        Some(Bounds::new(point(area.right() + px(4.), top), size(px(6.), height)))
    }

    /// Follows the mouse while it holds the scrollbar at `grip`.
    fn drag_bar(&mut self, mouse: Pixels, grip: Pixels, cx: &mut Context<Self>) {
        let Some((layout, bar)) = self.layout.and_then(|layout| Some((layout, self.bar(layout)?))) else {
            return;
        };
        let room = (layout.bounds.size.height - bar.size.height).max(px(1.));
        let down = ((mouse - grip - layout.bounds.top()) / room).clamp(0., 1.);
        let line = layout.cell.height;
        let furthest = line * self.session.screen.lock().history_size() as f32;
        self.scroll_to(furthest * (1. - down), line, cx);
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.filter(|_| self.still.is_none()) else { return };
        self.forget_link();
        let line = layout.cell.height;
        let distance = match event.delta {
            gpui::ScrollDelta::Pixels(delta) => delta.y,
            gpui::ScrollDelta::Lines(delta) => line * delta.y * 3.,
        };
        let mode = self.mode();
        let reports = mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift;
        let arrows = mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL);
        if !reports && !arrows {
            return self.scroll_by(distance, line, cx);
        }

        // The program scrolls itself, in whole lines, so the remainder is kept for later.
        self.wheel += distance;
        let lines = (self.wheel / line).trunc();
        self.wheel -= line * lines;
        let up = lines > 0.;
        let step = if reports {
            let (column, row) = self.cell_at(event.position, layout);
            let button = if up { keys::WHEEL_UP } else { keys::WHEEL_DOWN };
            keys::mouse(button, true, column, row, event.modifiers, mode)
        } else {
            let start = if mode.contains(TermMode::APP_CURSOR) { "\x1bO" } else { "\x1b[" };
            Some(format!("{start}{}", if up { 'A' } else { 'B' }).into_bytes())
        };
        if let Some(step) = step {
            self.session.write(step.repeat(lines.abs() as usize));
        }
    }

    // Mouse

    fn cell_at(&self, position: Point<Pixels>, layout: Layout) -> (usize, usize) {
        let place = position - layout.bounds.origin;
        let column = (place.x / layout.cell.width).max(0.) as usize;
        let row = ((place.y - self.offset) / layout.cell.height).max(0.) as usize;
        (column.min(self.session.size.columns - 1), row.min(self.session.size.rows - 1))
    }

    fn grid_point(&self, position: Point<Pixels>, layout: Layout) -> (GridPoint, Side) {
        let (column, row) = self.cell_at(position, layout);
        let row = match layout.pinned_at(position.y) {
            Some(row) => row as i32,
            None => row as i32 - self.session.screen.lock().grid().display_offset() as i32,
        };
        let x = (position.x - layout.bounds.left()) / layout.cell.width;
        let side = if x - column as f32 > 0.5 { Side::Right } else { Side::Left };
        (GridPoint::new(Line(row), Column(column)), side)
    }

    fn report(&mut self, button: u8, pressed: bool, cell: (usize, usize), modifiers: Modifiers) {
        if let Some(bytes) = keys::mouse(button, pressed, cell.0, cell.1, modifiers, self.mode()) {
            self.session.write(bytes);
        }
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let Some(layout) = self.layout.filter(|_| self.still.is_none()) else { return };
        if event.button == MouseButton::Left
            && event.modifiers.secondary(cx)
            && self.open_link_at(self.grid_point(event.position, layout).0, cx)
        {
            return;
        }
        if event.button == MouseButton::Left && event.position.x >= layout.bounds.right() {
            if let Some(bar) = self.bar(layout) {
                // Beside the handle, it comes to where you clicked.
                let on_it = (bar.top()..bar.bottom()).contains(&event.position.y);
                let grip = if on_it { event.position.y - bar.top() } else { bar.size.height / 2. };
                self.dragging_bar = Some(grip);
                self.drag_bar(event.position.y, grip, cx);
            }
            return;
        }
        if self.mode().intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            let button = match event.button {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                MouseButton::Right => 2,
                MouseButton::Navigate(_) => return,
            };
            let cell = self.cell_at(event.position, layout);
            self.held = Some(button);
            self.last_cell = Some(cell);
            return self.report(button, true, cell, event.modifiers);
        }
        match event.button {
            MouseButton::Left => {
                let kind = match event.click_count {
                    1 => SelectionType::Simple,
                    2 => SelectionType::Semantic,
                    _ => SelectionType::Lines,
                };
                let (point, side) = self.grid_point(event.position, layout);
                self.session.screen.lock().selection = Some(Selection::new(kind, point, side));
                self.selecting = true;
                cx.notify();
            }
            MouseButton::Right => cx.emit(TabEvent::Menu(event.position)),
            #[cfg(target_os = "linux")]
            MouseButton::Middle => {
                if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
                    self.paste_text(text, window, cx);
                }
            }
            _ => {}
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, inside: bool, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.filter(|_| self.still.is_none()) else { return };
        if event.pressed_button.is_none() {
            // The button may have been released while another tab was in view.
            self.release(event.position, event.modifiers, cx);
        }
        let over_bar = inside && event.position.x >= layout.bounds.right();
        if std::mem::replace(&mut self.over_bar, over_bar) != over_bar {
            cx.notify();
        }
        if let Some(grip) = self.dragging_bar {
            return self.drag_bar(event.position.y, grip, cx);
        }
        if self.selecting {
            let line = layout.cell.height;
            if event.position.y < layout.bounds.top() {
                self.scroll_by(line, line, cx);
            } else if event.position.y > layout.bounds.bottom() {
                self.scroll_by(-line, line, cx);
            }
            let (point, side) = self.grid_point(event.position, layout);
            if let Some(selection) = self.session.screen.lock().selection.as_mut() {
                selection.update(point, side);
            }
            return cx.notify();
        }
        self.look_for_link(event.position, inside && self.held.is_none(), cx);
        let mode = self.mode();
        let wanted = match self.held {
            Some(_) => mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION),
            None => inside && mode.contains(TermMode::MOUSE_MOTION) && !event.modifiers.shift,
        };
        let cell = self.cell_at(event.position, layout);
        if wanted && self.last_cell.replace(cell) != Some(cell) {
            let button = self.held.unwrap_or(keys::NO_BUTTON) + keys::MOTION;
            self.report(button, true, cell, event.modifiers);
        }
    }

    fn release(&mut self, position: Point<Pixels>, modifiers: Modifiers, cx: &mut Context<Self>) {
        let Some(layout) = self.layout else { return };
        if self.dragging_bar.take().is_some() {
            return cx.notify();
        }
        if let Some(button) = self.held.take() {
            // The program may have quit on the press, and the shell must not get the release.
            if self.mode().intersects(TermMode::MOUSE_MODE) {
                self.report(button, false, self.cell_at(position, layout), modifiers);
            }
            return;
        }
        if std::mem::take(&mut self.selecting) {
            let mut screen = self.session.screen.lock();
            if screen.selection.as_ref().is_some_and(Selection::is_empty) {
                screen.selection = None;
            }
            #[cfg(target_os = "linux")]
            if let Some(text) = selected(&screen) {
                cx.write_to_primary(ClipboardItem::new_string(text));
            }
            drop(screen);
            if cx.global::<Look>().config.copy_on_select {
                self.copy(cx);
            }
            cx.notify();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // It also hears the keys of the search field.
        if !self.focus.is_focused(window) {
            return;
        }
        if self.lost && event.keystroke.key == "enter" {
            cx.emit(TabEvent::Reconnect);
            return cx.stop_propagation();
        }
        let key = event.keystroke.key.as_str();
        let is_plain = !event.keystroke.modifiers.modified() && self.composing.is_empty();
        // If this is known, the cursor is at the end of the line.
        let typed = if is_plain { self.typed(cx) } else { None };
        if matches!(key, "right" | "end")
            && let Some(typed) = &typed
            && let Some(rest) = self.rest(typed, cx)
            && self.running().is_none()
        {
            // Not before the shell has shown all that you typed: until then the line is not known.
            if self.sent.is_shown(&typed.text) {
                self.send(rest.into_bytes(), false, cx);
            }
            return cx.stop_propagation();
        }
        let meta = cx.global::<Look>().config.option_as_meta;
        let bytes = keys::encode(&event.keystroke, self.mode(), meta).or_else(|| {
            // A held letter repeats. Otherwise macOS would offer accents instead.
            let key = &event.keystroke;
            let shortcut = key.modifiers.control || key.modifiers.platform;
            let text = key.key_char.as_ref().filter(|_| event.is_held && !shortcut)?;
            Some(text.clone().into_bytes())
        });
        if let Some(bytes) = bytes {
            let held = event.keystroke.modifiers;
            // With Shift or Option, Enter usually starts another line instead.
            let run = event.keystroke.key == "enter" && !held.shift && !held.alt
                || held.control && event.keystroke.key == "c";
            let line = typed.map(|typed| self.sent.whole(&typed.text));
            self.send(bytes, run, cx);
            match key {
                "tab" => self.sent.tab(line),
                // It has nowhere to go from there.
                "right" if line.is_some() => self.sent.moved = false,
                _ => {}
            }
            cx.stop_propagation();
        }
    }
}

/// Text from the system: ordinary typing, accents, dictation and other languages' keyboards.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.composing.encode_utf16().count();
        Some(UTF16Selection { range: end..end, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.composing.is_empty()).then(|| 0..self.composing.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let text = std::mem::take(&mut self.composing);
        if !text.is_empty() {
            self.send(text.into_bytes(), false, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing.clear();
        self.send(text.as_bytes().to_vec(), false, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = text.into();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Where the system shows its list of suggestions.
        let layout = self.layout?;
        let (cursor, shown) = {
            let screen = self.session.screen.lock();
            (screen.grid().cursor.point, screen.grid().display_offset())
        };
        let row = cursor.line.0 as f32;
        let y = match layout.pinned {
            Some(pinned) => layout.pinned_top(pinned) + layout.cell.height * (row - pinned.top as f32),
            None => layout.bounds.top() + layout.cell.height * (row + shown as f32) + self.offset,
        };
        // You may have scrolled away from it.
        let y = y.min(layout.bounds.bottom() - layout.cell.height).max(layout.bounds.top());
        let x = layout.bounds.left() + layout.cell.width * cursor.column.0 as f32;
        Some(Bounds::new(point(x, y), layout.cell))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.check_link();
        let theme = cx.global::<Look>().theme;
        let covered = self.layout.map(|layout| layout.cell.height * self.rows_below(cx) as f32);
        let on_bar = self.over_bar || self.dragging_bar.is_some();
        div()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .cursor(match () {
                _ if on_bar => CursorStyle::Arrow,
                _ if self.link.is_some() => CursorStyle::PointingHand,
                _ => CursorStyle::IBeam,
            })
            .on_key_down(cx.listener(Self::on_key))
            .on_any_mouse_down(cx.listener(Self::on_mouse_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(Screen { view: cx.entity() })
            .children(self.link_choices(cx))
            .children(self.find_bar(cx))
            .children(self.server.as_ref().filter(|_| self.lost).map(|server| {
                div()
                    .id("lost")
                    .absolute()
                    .left_0()
                    .right_2()
                    .bottom_2()
                    .px_4()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(hsla(theme.line))
                    .bg(hsla(theme.side))
                    .cursor_default()
                    .occlude()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("Not connected to {}", server.name)),
                    )
                    .child(
                        button("reconnect", "Reconnect ↵".into(), true, theme)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TabEvent::Reconnect))),
                    )
            }))
            .when(self.is_scrolled() && !self.lost, |view| {
                view.child(
                    div()
                        .id("to-bottom")
                        .absolute()
                        .right(px(24.))
                        .bottom(px(16.) + covered.unwrap_or_default())
                        .px_3()
                        .py_1p5()
                        .rounded_lg()
                        .border_1()
                        .border_color(hsla(theme.line))
                        .bg(hsla(theme.active))
                        .text_color(hsla(theme.ink))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .occlude()
                        .child("↓ Jump to bottom")
                        .on_click(cx.listener(|this, _, _, cx| this.jump_to_bottom(cx))),
                )
            })
    }
}

/// Draws the visible part of the screen, and nothing else.
struct Screen {
    view: Entity<TerminalView>,
}

struct Frame {
    /// The screen, and over it the pinned rows. Each stays within its own area.
    layers: Vec<(Bounds<Pixels>, Layer)>,
    bar: Option<PaintQuad>,
    area: Hitbox,
}

#[derive(Clone, Default)]
struct Layer {
    backgrounds: Vec<PaintQuad>,
    shapes: Vec<PaintQuad>,
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Option<PaintQuad>,
    line_height: Pixels,
}

impl Element for Screen {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Frame {
        let bounds =
            Bounds::new(bounds.origin, size((bounds.size.width - GUTTER).max(px(1.)), bounds.size.height));
        let look = cx.global::<Look>();
        let theme = look.theme;
        let font_size = px(look.config.font_size);
        let font = Font {
            family: look.config.font.clone().into(),
            features: FontFeatures::disable_ligatures(),
            ..Default::default()
        };
        let scale = window.scale_factor();
        let text = window.text_system();
        let font_id = text.resolve_font(&font);
        // Whole screen pixels, so columns and rows never blur or leave gaps.
        let width = text.layout_width(font_id, font_size, 'm');
        let height = (text.ascent(font_id, font_size) + text.descent(font_id, font_size).abs()) * 1.2;
        let cell = size(
            px((f32::from(width) * scale).round().max(1.) / scale),
            px((f32::from(height) * scale).ceil().max(1.) / scale),
        );
        let grid = Size {
            columns: ((bounds.size.width / cell.width) as usize).clamp(MIN_COLUMNS, 1000),
            rows: ((bounds.size.height / cell.height) as usize).clamp(1, 1000),
            cell: (f32::from(cell.width) as u16, f32::from(cell.height) as u16),
        };

        self.view.update(cx, |view, cx| {
            match view.layout {
                Some(_) => view.resize_soon(grid, cx),
                None => view.session.resize(grid),
            }
            let area = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            if let Some(still) = &view.still {
                view.session.caught_up();
                return Frame { layers: still.clone(), bar: None, area };
            }
            let layout = Layout { bounds, cell, pinned: view.pinned(cx) };
            view.layout = Some(layout);
            view.session.caught_up();
            let rest = view.suggestion(cx);
            let focused = view.focus.is_focused(window) && window.is_window_active();
            let painter = Painter { bounds, cell, scale, theme, font, font_size, focused };
            let (layers, bar) = painter.frame(view, layout, rest.as_deref(), window);
            view.drawn = layers.clone();
            Frame { layers, bar, area }
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.view.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.view.clone()), cx);

        // Listening to the whole window lets a drag continue outside the terminal.
        let view = self.view.clone();
        let area = frame.area.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase.bubble() {
                // Not while something else, such as the settings, is over it.
                let inside = area.is_hovered(window);
                view.update(cx, |view, cx| view.on_mouse_move(event, inside, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase.bubble() {
                view.update(cx, |view, cx| view.release(event.position, event.modifiers, cx));
            }
        });

        for (area, layer) in &mut frame.layers {
            window.with_content_mask(Some(ContentMask { bounds: *area }), |window| {
                let quads = layer.backgrounds.drain(..).chain(layer.cursor.take());
                for quad in quads.chain(layer.shapes.drain(..)) {
                    window.paint_quad(quad);
                }
                for (origin, line) in &layer.lines {
                    // Painting fails only if a glyph cannot be drawn; the rest still should be.
                    let _ = line.paint(*origin, layer.line_height, TextAlign::Left, None, window, cx);
                }
            });
        }
        if let Some(bar) = frame.bar.take() {
            window.paint_quad(bar);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// One letter per cell, so a run of them can be drawn together.
    Plain,
    /// Scripts whose letters join or combine. They are only right when drawn as a group.
    Joined,
    /// Anything else, placed exactly on its own cell.
    Single,
}

fn kind(cell: &Cell) -> Kind {
    let c = cell.c;
    if matches!(c, '\u{590}'..='\u{109f}' | '\u{1780}'..='\u{17ff}') {
        Kind::Joined
    } else if cell.zerowidth().is_some() || cell.flags.contains(Flags::WIDE_CHAR) || c >= '\u{530}' {
        Kind::Single
    } else {
        Kind::Plain
    }
}

struct Run {
    column: usize,
    /// Cells covered, not counting spaces at the end.
    cells: usize,
    kind: Kind,
    color: Rgb,
    flags: Flags,
    text: String,
}

/// What is needed to draw any row.
struct See<'a> {
    screen: &'a Term<Events>,
    colors: &'a Colors,
    selection: Option<SelectionRange>,
    cursor: RenderableCursor,
    cursor_columns: Range<usize>,
    page: Rgb,
    link: Option<(GridPoint, GridPoint)>,
    /// While you search, what is found.
    found: Option<Vec<(GridPoint, GridPoint)>>,
}

#[derive(Clone)]
struct Painter {
    bounds: Bounds<Pixels>,
    cell: gpui::Size<Pixels>,
    scale: f32,
    theme: Theme,
    font: Font,
    font_size: Pixels,
    focused: bool,
}

impl Painter {
    fn frame(
        &self,
        view: &mut TerminalView,
        layout: Layout,
        rest: Option<&str>,
        window: &Window,
    ) -> (Vec<(Bounds<Pixels>, Layer)>, Option<PaintQuad>) {
        let bar = view.bar(layout).map(|place| {
            let held = view.over_bar || view.dragging_bar.is_some();
            let color = hsla(self.theme.dim).opacity(if held { 0.8 } else { 0.4 });
            fill(place, color).corner_radii(px(3.))
        });
        let screen = view.session.screen.lock();
        let content = screen.renderable_content();
        let shown = content.display_offset as i32;
        if screen.history_size() == 0 {
            // The history was cleared, or a full-screen program started.
            view.offset = px(0.);
        }
        let offset = view.offset;
        let page = self.theme.resolve(Color::Named(NamedColor::Background), content.colors);
        let cursor = content.cursor;
        let wide = screen.grid()[cursor.point].flags.contains(Flags::WIDE_CHAR);
        let search = view.find.as_mut().and_then(|find| find.search.as_mut());
        let found = search.map(|search| {
            let rows = screen.screen_lines() as i32;
            let mut found = find::matches(&screen, search, -1 - shown, rows - 1 - shown);
            if let Some(pinned) = layout.pinned {
                let top = (pinned.top as i32).max(rows - shown);
                found.extend(find::matches(&screen, search, top, (pinned.top + pinned.rows) as i32 - 1));
            }
            found
        });
        let see = See {
            found,
            screen: &screen,
            colors: content.colors,
            selection: content.selection,
            cursor,
            cursor_columns: cursor.point.column.0..cursor.point.column.0 + 1 + wide as usize,
            page,
            link: view.link.as_ref().map(|link| (link.found.start, link.found.end)),
        };
        let layer = || {
            let mut layer = Layer { line_height: self.cell.height, ..Default::default() };
            if page != self.theme.bg {
                layer.backgrounds.push(fill(self.bounds, hsla(page)));
            }
            layer
        };
        let rows = screen.screen_lines() as i32;

        let mut main = layer();
        // One more row makes the space around the line above the pinned ones.
        let hidden = layout.pinned.map_or(0, |pinned| pinned.rows as i32 + 1);
        // While between two lines, part of one more line shows at the top.
        let first = if offset > px(0.) { -1 } else { 0 };
        for row in first..rows - hidden {
            let line = Line(row - shown);
            if line >= screen.topmost_line() {
                self.row(
                    line,
                    self.bounds.top() + self.cell.height * row as f32 + offset,
                    &see,
                    window,
                    &mut main,
                );
            }
        }
        let Some(pinned) = layout.pinned else {
            let y = self.bounds.top() + self.cell.height * (cursor.point.line.0 + shown) as f32 + offset;
            self.typing(y, &see, &view.composing, rest, window, &mut main);
            return (vec![(self.bounds, main)], bar);
        };

        let top = layout.pinned_top(pinned);
        let y = |line: i32| top + self.cell.height * (line - pinned.top as i32) as f32;
        let mut below = layer();
        for line in pinned.top..pinned.top + pinned.rows {
            self.row(Line(line as i32), y(line as i32), &see, window, &mut below);
        }
        let gap = top - self.cell.height;
        if !pinned.has_line {
            let middle = point(self.bounds.left(), gap + (self.cell.height / 2.).floor());
            let line = Bounds::new(middle, size(self.bounds.size.width, px(1.)));
            below.shapes.push(fill(line, hsla(self.theme.accent).opacity(0.5)));
        }
        self.typing(y(cursor.point.line.0), &see, &view.composing, rest, window, &mut below);
        let upper = Bounds::from_corners(self.bounds.origin, point(self.bounds.right(), gap));
        let lower = Bounds::from_corners(point(self.bounds.left(), gap), self.bounds.bottom_right());
        (vec![(upper, main), (lower, below)], bar)
    }

    /// The cursor with the suggestion after it, or the text being composed at its place.
    fn typing(
        &self,
        y: Pixels,
        see: &See,
        composing: &str,
        rest: Option<&str>,
        window: &Window,
        layer: &mut Layer,
    ) {
        let area = size(self.cell.width * see.cursor_columns.len() as f32, self.cell.height);
        let place = Bounds::new(self.place(see.cursor.point.column.0, y), area);
        if composing.is_empty() {
            layer.cursor = self.cursor(see.cursor.shape, place);
            if let Some(rest) = rest.filter(|_| self.focused) {
                let color = theme::mix(self.theme.dim, see.page, 0.25);
                let width = rest.is_ascii().then_some(self.cell.width);
                layer.lines.push((place.origin, self.shape(rest, color, Flags::empty(), width, window)));
            }
        } else {
            self.compose(composing, place, window, layer);
        }
    }

    fn row(&self, line: Line, y: Pixels, see: &See, window: &Window, frame: &mut Layer) {
        let See { screen, colors, selection, cursor, cursor_columns, page, link, found } = see;
        let (grid, page) = (screen.grid(), *page);
        let solid_cursor = self.focused && cursor.shape == CursorShape::Block;
        let in_line = found.iter().flatten().filter(|(start, end)| (start.line..=end.line).contains(&line));
        let in_line: Vec<_> = in_line.collect();
        let mut run: Option<Run> = None;
        let mut band: Option<(usize, usize, Rgb)> = None;

        for column in 0..screen.columns() {
            let cell = &grid[line][Column(column)];
            let here = GridPoint::new(line, Column(column));
            let mut fg = self.theme.resolve(cell.fg, colors);
            let mut bg = self.theme.resolve(cell.bg, colors);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if selection.is_some_and(|selection| selection.contains(here)) {
                // The match you are at stands out from the others.
                (fg, bg) = match found {
                    Some(_) => (theme::readable(self.theme.bg, self.theme.wait), self.theme.wait),
                    None => (fg, self.theme.selection),
                };
            } else if in_line.iter().any(|(start, end)| (*start..=*end).contains(&here)) {
                bg = theme::mix(page, self.theme.wait, 0.35);
            }
            if solid_cursor && line == cursor.point.line && cursor_columns.contains(&column) {
                (fg, bg) = (page, self.theme.accent);
            }

            if bg != page {
                match &mut band {
                    Some((_, end, color)) if *color == bg => *end = column + 1,
                    _ => {
                        self.flush_band(band.replace((column, column + 1, bg)), y, frame);
                    }
                }
            } else {
                self.flush_band(band.take(), y, frame);
            }

            let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
            if cell.flags.intersects(spacer) {
                continue;
            }
            let decorated = cell.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
            let blank = matches!(cell.c, ' ' | '\t' | '\0') && !decorated;
            if blank || cell.flags.contains(Flags::HIDDEN) {
                // A space has no colour, so it never needs to end a run.
                if let Some(run) = &mut run
                    && run.kind != Kind::Single
                    && !run.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
                {
                    run.text.push(' ');
                } else {
                    self.flush_run(run.take(), y, window, frame);
                }
                continue;
            }
            // Solid blocks make up pictures and charts, so those keep their exact colour.
            if !matches!(cell.c, '\u{2580}'..='\u{259f}') {
                fg = theme::readable(fg, bg);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = theme::mix(fg, bg, 0.4);
            }
            if boxes::is_shape(cell.c) {
                self.flush_run(run.take(), y, window, frame);
                let place = Bounds::new(self.place(column, y), self.cell);
                boxes::draw(cell.c, place, hsla(fg), self.scale, &mut frame.shapes);
                continue;
            }

            let kind = kind(cell);
            let is_link = link.is_some_and(|(start, end)| (start..=end).contains(&here));
            if is_link {
                fg = theme::readable(self.theme.accent, bg);
            }
            let shown = if is_link { cell.flags | Flags::UNDERLINE } else { cell.flags };
            let flags = shown & (Flags::BOLD | Flags::ITALIC | Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
            let fits = run.as_ref().is_some_and(|run| {
                kind != Kind::Single && run.kind == kind && run.color == fg && run.flags == flags
            });
            if !fits {
                let next = Run { column, cells: 0, kind, color: fg, flags, text: String::new() };
                self.flush_run(run.replace(next), y, window, frame);
            }
            if let Some(run) = &mut run {
                run.cells = column + 1 - run.column;
                run.text.push(if cell.c == '\t' || cell.c == '\0' { ' ' } else { cell.c });
                run.text.extend(cell.zerowidth().into_iter().flatten());
            }
        }
        self.flush_run(run, y, window, frame);
        self.flush_band(band, y, frame);
    }

    fn place(&self, column: usize, y: Pixels) -> Point<Pixels> {
        point(self.bounds.left() + self.cell.width * column as f32, y)
    }

    fn cursor(&self, shape: CursorShape, cell: Bounds<Pixels>) -> Option<PaintQuad> {
        let color = hsla(self.theme.accent);
        let thin = px(2.);
        Some(match shape {
            CursorShape::Hidden => return None,
            _ if !self.focused => outline(cell, color, gpui::BorderStyle::Solid),
            // The cell itself is already drawn in the cursor's colours.
            CursorShape::Block => return None,
            CursorShape::HollowBlock => outline(cell, color, gpui::BorderStyle::Solid),
            CursorShape::Beam => fill(Bounds::new(cell.origin, size(thin, cell.size.height)), color),
            CursorShape::Underline => fill(
                Bounds::new(point(cell.left(), cell.bottom() - thin), size(cell.size.width, thin)),
                color,
            ),
        })
    }

    /// Text still being composed, underlined, on top of what is there.
    fn compose(&self, text: &str, cell: Bounds<Pixels>, window: &Window, frame: &mut Layer) {
        let line = self.shape(text, self.theme.ink, Flags::UNDERLINE, None, window);
        let area = Bounds::new(cell.origin, size(line.width(), cell.size.height));
        frame.shapes.push(fill(area, hsla(self.theme.active)));
        frame
            .shapes
            .extend(self.cursor(CursorShape::Beam, Bounds::new(point(area.right(), area.top()), cell.size)));
        frame.lines.push((cell.origin, line));
    }

    fn flush_band(&self, band: Option<(usize, usize, Rgb)>, y: Pixels, frame: &mut Layer) {
        if let Some((start, end, color)) = band {
            let area = size(self.cell.width * (end - start) as f32, self.cell.height);
            frame.backgrounds.push(fill(Bounds::new(self.place(start, y), area), hsla(color)));
        }
    }

    fn flush_run(&self, run: Option<Run>, y: Pixels, window: &Window, frame: &mut Layer) {
        let Some(run) = run else { return };
        let text = if run.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT) {
            &run.text
        } else {
            run.text.trim_end_matches(' ')
        };
        let width = (run.kind == Kind::Plain).then_some(self.cell.width);
        let mut line = self.shape(text, run.color, run.flags, width, window);
        if run.kind == Kind::Joined {
            // Joined scripts have no fixed width, so shrink one that would cover what follows.
            let room = self.cell.width * run.cells as f32;
            if line.width() > room {
                let painter = Painter { font_size: self.font_size * (room / line.width()), ..self.clone() };
                line = painter.shape(text, run.color, run.flags, width, window);
            }
        }
        frame.lines.push((self.place(run.column, y), line));
    }

    fn shape(
        &self,
        text: &str,
        color: Rgb,
        flags: Flags,
        cell_width: Option<Pixels>,
        window: &Window,
    ) -> ShapedLine {
        let color = hsla(color);
        let mut font = self.font.clone();
        if flags.contains(Flags::BOLD) {
            font.weight = FontWeight::BOLD;
        }
        if flags.contains(Flags::ITALIC) {
            font.style = FontStyle::Italic;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: flags.intersects(Flags::ALL_UNDERLINES).then(|| UnderlineStyle {
                color: Some(color),
                thickness: px(1.),
                wavy: flags.contains(Flags::UNDERCURL),
            }),
            strikethrough: flags
                .contains(Flags::STRIKEOUT)
                .then(|| StrikethroughStyle { color: Some(color), thickness: px(1.) }),
        };
        window.text_system().shape_line(text.to_string().into(), self.font_size, &[run], cell_width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spinners_in_titles() {
        assert!(is_busy("◐ Say hi") && is_busy("◑ Claude Code") && is_busy("⠹ codex"));
        assert!(!is_busy("✳ Say hi") && !is_busy("~/code") && !is_busy(""));
    }

    #[test]
    fn pins_only_what_is_out_of_view() {
        let box_at_the_top = Pinned { top: 2, rows: 4, has_line: true };
        assert!(box_at_the_top.is_in_view(0, 12) && box_at_the_top.is_in_view(6, 12));
        assert!(!box_at_the_top.is_in_view(7, 12));
    }

    #[test]
    fn finds_where_you_type() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::vte::ansi::Processor;
        let rows = |text: &str| {
            let size = Size { columns: 20, rows: 12, cell: (8, 16) };
            let mut screen = Term::new(Default::default(), &size, VoidListener);
            let mut parser: Processor = Processor::new();
            parser.advance(&mut screen, text.replace('\n', "\r\n").as_bytes());
            typing_rows(&screen).map(|pinned| (pinned.top, pinned.rows))
        };
        let edge = "─".repeat(20);
        assert_eq!(rows("one\ntwo\n> ls"), Some((2, 1)));
        assert_eq!(rows(&format!("one\n> {}", "x".repeat(45))), Some((1, 3)));
        // Printing, with the cursor on an empty line.
        assert_eq!(rows("one\ntwo\n"), None);
        assert_eq!(rows("one\x1b[?25l"), None);
        // Claude Code: a box with a line below it, and no cursor of its own.
        let claude = format!("\x1b[?25la\nb\n{edge}\n> hi\n{edge}\n  help\n");
        assert_eq!(rows(&claude), Some((3, 3)));
        // The same with the real cursor in the box.
        assert_eq!(rows(&format!("a\nb\n{edge}\n> hi\n{edge}\n  help\x1b[4;5H")), Some((3, 3)));
        // A line with words in it stays.
        let named = format!("a\nb\n{} hi {}\n> hi\n{edge}\x1b[4;5H", "─".repeat(8), "─".repeat(8));
        assert_eq!(rows(&named), Some((2, 3)));
        // A table above the prompt is not a box.
        assert_eq!(rows(&format!("{edge}\nx\n{edge}\n> ls")), Some((3, 1)));
        assert_eq!(rows("\x1b[?1049h> ls"), None);
    }
}
