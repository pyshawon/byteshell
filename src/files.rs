//! The files beside a terminal: of the folder a shell is in, or on a server. For a server this uses
//! the system's `sftp` over the connection the tab already has, so it never signs in by itself.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};
use std::{fs, io};

use futures::channel::oneshot;
use gpui::prelude::*;
use gpui::{
    ClickEvent, Context, Div, EventEmitter, ExternalPaths, MouseButton, MouseDownEvent, PathPromptOptions,
    Pixels, Point, PromptLevel, SharedString, Stateful, WeakEntity, Window, div, px, uniform_list,
};

use crate::icons::{self, icon};
use crate::servers::literal;
use crate::theme::{hsla, ui};
use crate::view::{Look, TerminalView};

#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    Folder,
    /// Where it leads is only known by trying.
    Link,
    File,
}

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    name: String,
    what: What,
    size: u64,
}

/// A file on its way to the terminal, where it becomes its path.
pub struct DraggedFile {
    pub path: String,
    name: SharedString,
}

/// What is under the mouse meanwhile.
struct Dragged {
    name: SharedString,
    at: Point<Pixels>,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        // It starts at the corner of the row, so this moves it to the mouse.
        div().pl(self.at.x + px(12.)).pt(self.at.y).child(
            div()
                .px_3()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(hsla(theme.accent))
                .bg(hsla(theme.side))
                .text_color(hsla(theme.ink))
                .text_size(ui(13.))
                .child(self.name.clone()),
        )
    }
}

pub enum FilesEvent {
    /// A right click on a file.
    Menu { at: Point<Pixels>, path: String, is_folder: bool },
    /// Take the shell to this folder.
    GoTo(String),
}

impl EventEmitter<FilesEvent> for Files {}

pub struct Files {
    terminal: WeakEntity<TerminalView>,
    /// Of this computer, not of a server.
    pub local: bool,
    /// The folder the shell was in last, which this panel follows.
    followed: Option<PathBuf>,
    /// When the folder last changed.
    changed: Option<SystemTime>,
    /// To be shown when the one being read is done.
    next: Option<PathBuf>,
    /// The connection to the server that the list is from.
    control: Option<PathBuf>,
    /// The folder shown, or empty before the first one arrives.
    folder: String,
    entries: Vec<Entry>,
    picked: Option<String>,
    status: SharedString,
    /// One thing at a time.
    busy: bool,
    /// Dropped here before the first folder arrived.
    dropped: Vec<PathBuf>,
    /// Still to be said once the list has been read again.
    after: Option<SharedString>,
}

impl Files {
    /// `folder` is where a shell on this computer is. A server decides for itself.
    pub fn new(
        terminal: WeakEntity<TerminalView>,
        local: bool,
        folder: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut files = Self {
            terminal,
            local,
            followed: None,
            changed: None,
            next: None,
            control: None,
            folder: String::new(),
            entries: Vec::new(),
            picked: None,
            status: "".into(),
            busy: false,
            dropped: Vec::new(),
            after: None,
        };
        if local {
            files.follow(folder.or_else(std::env::home_dir), window, cx);
        } else {
            files.open(String::new(), window, cx);
        }
        files
    }

    /// Goes along when the shell changes its folder, and notices new files in the one shown.
    pub fn follow(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if folder.is_some() && folder != self.followed {
            self.followed = folder.clone();
            self.read(folder.unwrap_or_default(), window, cx);
        } else if !self.busy && changed(Path::new(&self.folder)) != self.changed {
            self.read(PathBuf::from(&self.folder), window, cx);
        }
    }

    fn read(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            self.next = Some(folder);
            return;
        }
        let read = move || {
            // Before reading, so that whatever changes meanwhile is noticed next time.
            let changed = changed(&folder);
            read_folder(&folder).map(|entries| (folder, entries, changed))
        };
        self.start(read, "", window, cx, |this, result, window, cx| {
            match result {
                Ok((folder, entries, changed)) => {
                    let folder = folder.to_string_lossy().into_owned();
                    if folder != this.folder {
                        this.picked = None;
                    }
                    (this.folder, this.entries, this.changed) = (folder, entries, changed);
                }
                Err(problem) => {
                    this.changed = changed(Path::new(&this.folder));
                    this.status = problem.into();
                }
            }
            if let Some(next) = this.next.take() {
                this.read(next, window, cx);
            }
        });
    }

    /// Shows a folder. An empty name is the one the server starts in.
    fn open(&mut self, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.local {
            return self.read(PathBuf::from(folder), window, cx);
        }
        if self.busy {
            return;
        }
        let Some(control) = self.connection(cx) else {
            return self.not_opened(NOT_CONNECTED.into(), cx);
        };
        let go = if folder.is_empty() {
            Ok(String::new())
        } else {
            quote(&folder).map(|path| format!("cd {path}\n"))
        };
        let script = go.map(|go| format!("{go}pwd\nls -lan\n"));
        let own = control.clone();
        let work = move || sftp(&control, &script?);
        self.start(work, "Opening…", window, cx, |this, result, window, cx| match result {
            Ok(text) => {
                let (folder, entries) = parse(&text);
                if folder != this.folder {
                    this.picked = None;
                }
                (this.folder, this.entries, this.control) = (folder, entries, Some(own));
                this.status = this.after.take().unwrap_or_default();
                let dropped = std::mem::take(&mut this.dropped);
                if !dropped.is_empty() {
                    this.upload(dropped, window, cx);
                }
            }
            Err(problem) => {
                if this.control != Some(own) {
                    // The list is from an earlier connection, maybe even to another server.
                    (this.folder, this.entries, this.picked) = Default::default();
                }
                this.not_opened(problem, cx);
            }
        });
    }

    fn not_opened(&mut self, problem: String, cx: &mut Context<Self>) {
        self.dropped.clear();
        self.status = self.after.take().unwrap_or_else(|| problem.into());
        cx.notify();
    }

    /// Where `sftp` can join, while the terminal is connected.
    fn connection(&self, cx: &Context<Self>) -> Option<PathBuf> {
        self.terminal.upgrade()?.read(cx).control().filter(|path| path.exists())
    }

    /// Does something with what is in the list.
    fn run(
        &mut self,
        work: impl FnOnce(&Path) -> Result<String, String> + Send + 'static,
        doing: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<String, String>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.busy || self.local {
            return;
        }
        let problem = match self.connection(cx) {
            Some(control) if self.control.as_ref() == Some(&control) => {
                return self.start(move || work(&control), doing, window, cx, then);
            }
            // It may be another server by now than the one in the list.
            Some(_) => "This is a new connection. Press ↻ first.",
            None => NOT_CONNECTED,
        };
        then(self, Err(problem.into()), window, cx);
        cx.notify();
    }

    /// Does something slow without holding up the window.
    fn start<T: Send + 'static>(
        &mut self,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
        doing: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<T, String>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.busy = true;
        self.status = doing.into();
        cx.notify();
        let (sender, receiver) = oneshot::channel();
        // A long copy would hold up other work on the shared threads.
        std::thread::spawn(move || sender.send(work()));
        cx.spawn_in(window, async move |this, cx| {
            let result = receiver.await.unwrap_or_else(|_| Err("Something went wrong.".into()));
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.status = "".into();
                then(this, result, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.folder.trim_end_matches('/'))
    }

    fn up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = match self.folder.trim_end_matches('/').rsplit_once('/') {
            Some((parent, _)) if !parent.is_empty() => parent.to_string(),
            _ => "/".into(),
        };
        self.open(parent, window, cx);
    }

    fn click(&mut self, name: &str, twice: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.iter().find(|entry| entry.name == name) else { return };
        if twice && entry.what != What::File {
            return self.open(self.path(name), window, cx);
        }
        if twice && self.local {
            cx.open_with_system(Path::new(&self.path(name)));
        }
        self.picked = Some(name.into());
        if !self.busy {
            self.status = "".into();
        }
        cx.notify();
    }

    /// The file or folder you clicked, or else the folder shown.
    fn picked_path(&self) -> PathBuf {
        PathBuf::from(self.picked.as_ref().map_or_else(|| self.folder.clone(), |name| self.path(name)))
    }

    pub fn download_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.picked = path.rsplit('/').next().map(Into::into);
        self.download(window, cx);
    }

    fn download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            self.status = "Wait until this is done.".into();
            return cx.notify();
        }
        let picked = self.picked.as_ref();
        let Some(entry) = self.entries.iter().find(|entry| Some(&entry.name) == picked).cloned() else {
            self.status = "Click a file first.".into();
            return cx.notify();
        };
        let Some(folder) = std::env::home_dir().map(|home| home.join("Downloads")) else { return };
        // Under another name until it is complete.
        let id = crate::servers::Server::new_id();
        let part = folder.join(format!("{DOWNLOAD}{}-{id}", std::process::id()));
        let local = part.join("copy");
        // The `-` goes on when something in a folder may not be read. A lost connection still fails.
        let get = if entry.what == What::File { "get" } else { "-get -r" };
        let script = quote(&self.path(&entry.name))
            .and_then(|from| Ok(format!("{get} {from} {}\n", quote(&local.to_string_lossy())?)));
        let name = entry.name;
        let doing = format!("Downloading {name}…");
        // All of it happens in the background, so it also finishes if you close the panel.
        let work = move |control: &Path| {
            let script = script?;
            crate::servers::remove_left_over(&folder, DOWNLOAD);
            fs::create_dir_all(&folder)
                .and_then(|()| fs::create_dir(&part))
                .map_err(|error| error.to_string())?;
            UNFINISHED.lock().unwrap_or_else(PoisonError::into_inner).push(part.clone());
            let copied = sftp(control, &script);
            // A copy of a read-only folder is read-only too, and could not be moved or removed.
            make_writable(&local);
            let saved = copied.and_then(|text| {
                // Half a file must never look like a whole one. What a link leads to can be a file too.
                let cut_off = text.lines().find(|line| CUT_OFF.iter().any(|start| line.starts_with(start)));
                if let Some(problem) = cut_off {
                    return Err(problem.into());
                }
                if !local.exists() || (local.is_file() && not_copied(&text) > 0) {
                    return Err(reason(&text).unwrap_or("It could not be copied.").into());
                }
                let place = move_to(&local, &folder, &name).map_err(|error| error.to_string())?;
                let name = place.file_name().unwrap_or_default().to_string_lossy();
                Ok(format!("Saved in Downloads: {name}{}", left_out(&text)))
            });
            // Only this download was ever in it.
            let _ = fs::remove_dir_all(&part);
            UNFINISHED.lock().unwrap_or_else(PoisonError::into_inner).retain(|other| *other != part);
            saved
        };
        self.run(work, doing, window, cx, |this, result, _, _| {
            this.status = result.unwrap_or_else(|problem| problem).into();
        });
    }

    fn choose_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: true,
            // Linux has a window for files or one for folders. Folders can be dropped here.
            directories: cfg!(target_os = "macos"),
            multiple: true,
            prompt: Some("Upload".into()),
        };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update_in(cx, |this, window, cx| match chosen {
                Ok(Ok(Some(paths))) => this.upload(paths, window, cx),
                Ok(Err(error)) => {
                    this.status = format!("Files cannot be chosen here: {error}. Drop them instead.").into();
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    pub fn upload(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy && self.folder.is_empty() {
            self.dropped.extend(paths);
            return;
        }
        if self.busy || self.folder.is_empty() {
            self.status = if self.busy { "Wait until this is done." } else { "Not connected yet." }.into();
            return cx.notify();
        }
        let name = |path: &PathBuf| path.file_name().map(|name| name.to_string_lossy().into_owned());
        let names: Vec<String> = paths.iter().filter_map(name).collect();
        let mut seen = HashSet::new();
        if let Some(twice) = names.iter().find(|name| !seen.insert(*name)) {
            self.status = format!("Two of these are called {twice}. Upload them one at a time.").into();
            return cx.notify();
        }
        // The server itself says what is there. The list here may be old, or spell a name differently.
        let script = ask_for(names.iter().map(|name| self.path(name)));
        let folder = self.folder.clone();
        self.run(
            move |control: &Path| sftp(control, &script?),
            "Checking…",
            window,
            cx,
            move |this, result, window, cx| match result {
                Ok(answer) => this.replace_or_send(paths, folder, there(&answer, &names), window, cx),
                Err(problem) => this.status = problem.into(),
            },
        );
    }

    fn replace_or_send(
        &mut self,
        paths: Vec<PathBuf>,
        folder: String,
        there: Vec<(String, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if there.is_empty() {
            return self.send(paths, folder, window, cx);
        }
        // sftp would put the file into that folder, where no one asked for it.
        let into = |path: &&PathBuf| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            !path.is_dir() && there.iter().any(|(there, folder)| *folder && *there == name)
        };
        if let Some(file) = paths.iter().find(into) {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            self.status =
                format!("There is a folder called {name} on the server. Rename one of them.").into();
            return cx.notify();
        }
        let names: Vec<String> = there.into_iter().map(|(name, _)| name).collect();
        let question = format!("Replace {} on the server?", names.join(", "));
        let detail = format!(
            "In {folder}. This cannot be undone, and if the connection is lost halfway, only a part is there."
        );
        let answer =
            window.prompt(PromptLevel::Warning, &question, Some(&detail), &["Replace", "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update_in(cx, |this, window, cx| this.send(paths, folder, window, cx));
            }
        })
        .detach();
    }

    fn send(&mut self, paths: Vec<PathBuf>, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        let folder = folder.trim_end_matches('/');
        let line = |path: &PathBuf| {
            let from = quote(&path.to_string_lossy())?;
            // A folder goes into the one it is copied to, and a file gets its full name.
            Ok(if path.is_dir() {
                format!("put -r {from} {}\n", quote(&format!("{folder}/"))?)
            } else {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                // Straight to its own name: that keeps the owner, permissions and links of one that is there.
                format!("put {from} {}\n", quote(&format!("{folder}/{name}"))?)
            })
        };
        let script: Result<String, String> = paths.iter().map(line).collect();
        let what = match &paths[..] {
            [one] => one.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            many => format!("{} files", many.len()),
        };
        let done = format!("Uploaded {what}");
        let several = paths.len() > 1;
        let work = move |control: &Path| {
            // sftp sends them in order, and stops at the first one that fails.
            let rest = if several { ". The files after this one were not uploaded." } else { "" };
            sftp(control, &script?).map_err(|problem| {
                let part = if problem == LOST { " A file may be there only in part." } else { "" };
                problem + part + rest
            })
        };
        self.run(work, format!("Uploading {what}…"), window, cx, move |this, result, window, cx| {
            let status: SharedString = match result {
                Ok(text) => format!("{done}{}", left_out(&text)).into(),
                Err(problem) => problem.into(),
            };
            this.after = Some(status);
            let folder = this.folder.clone();
            this.open(folder, window, cx);
        });
    }

    fn rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let theme = cx.global::<Look>().theme;
        let (active, accent, dim) = (hsla(theme.active), hsla(theme.accent), hsla(theme.dim));
        let row = |(index, entry): (usize, &Entry)| {
            let name = entry.name.clone();
            let (path, is_folder) = (self.path(&name), entry.what == What::Folder);
            let dragged = DraggedFile { path: path.clone(), name: name.clone().into() };
            let (picture, color) = match entry.what {
                What::Folder => (icons::FOLDER, accent),
                What::File => (icons::FILE, dim),
                What::Link => (icons::LINK, dim),
            };
            div()
                .id(index)
                .w_full()
                .h(ui(28.))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded_md()
                .cursor_pointer()
                .hover(move |style| style.bg(active))
                .when(self.picked.as_ref() == Some(&entry.name), |row| row.bg(active))
                // Settings and the like, which you rarely want.
                .when(name.starts_with('.'), |row| row.text_color(dim))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.click(&name, event.click_count() == 2, window, cx)
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.picked = path.rsplit('/').next().map(Into::into);
                        cx.emit(FilesEvent::Menu { at: event.position, path: path.clone(), is_folder });
                        cx.notify();
                    }),
                )
                .on_drag(dragged, |file, at, _, cx| cx.new(|_| Dragged { name: file.name.clone(), at }))
                .child(icon(picture, ui(16.), color))
                .child(div().flex_1().min_w_0().truncate().child(entry.name.clone()))
                .when(entry.what == What::File, |row| {
                    row.child(div().text_size(ui(12.)).text_color(dim).child(size(entry.size)))
                })
        };
        let shown = self.entries.iter().enumerate().skip(range.start).take(range.len());
        shown.map(row).collect()
    }
}

impl Render for Files {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let (line, dim, active) = (hsla(theme.line), hsla(theme.dim), hsla(theme.active));
        let small = |id: &'static str, picture: &'static str| {
            div()
                .id(id)
                .flex_none()
                .size(ui(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .hover(move |style| style.bg(active))
                .child(icon(picture, ui(16.), dim))
        };
        let wide = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex_1()
                .h(ui(30.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(line)
                .cursor_pointer()
                .hover(move |style| style.bg(active))
                .child(label)
        };
        let status = match &self.picked {
            _ if !self.status.is_empty() => self.status.clone(),
            Some(picked) => picked.clone().into(),
            None if self.local => "Drag a file to the terminal to type its path.".into(),
            None => "Drop files here to upload them.".into(),
        };
        let buttons = if self.local {
            let show = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Files" };
            [
                wide("go-to", "cd here")
                    .on_click(cx.listener(|this, _, _, cx| cx.emit(FilesEvent::GoTo(this.folder.clone())))),
                wide("show", show)
                    .on_click(cx.listener(|this, _, _, cx| cx.reveal_path(&this.picked_path()))),
            ]
        } else {
            [
                wide("upload", "Upload…")
                    .on_click(cx.listener(|this, _, window, cx| this.choose_upload(window, cx))),
                wide("download", "Download")
                    .on_click(cx.listener(|this, _, window, cx| this.download(window, cx))),
            ]
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(theme.side))
            .border_l_1()
            .border_color(line)
            .when(!self.local, |panel| {
                panel.drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(active)).on_drop(cx.listener(
                    |this, paths: &ExternalPaths, window, cx| {
                        this.upload(paths.paths().to_vec(), window, cx);
                    },
                ))
            })
            .child(
                div()
                    .flex_none()
                    .h(ui(38.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .border_b_1()
                    .border_color(line)
                    .child(
                        small("up", icons::UP)
                            .on_click(cx.listener(|this, _, window, cx| this.up(window, cx))),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(shorten(&self.folder)))
                    .child(small("again", icons::RELOAD).on_click(cx.listener(|this, _, window, cx| {
                        let folder = this.folder.clone();
                        this.open(folder, window, cx);
                    }))),
            )
            .child(
                uniform_list("files", self.entries.len(), cx.processor(Self::rows)).flex_1().min_h_0().p_2(),
            )
            .child(
                div()
                    .flex_none()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_t_1()
                    .border_color(line)
                    .child(div().text_size(ui(12.)).line_height(ui(16.)).text_color(dim).child(status))
                    .child(div().flex().gap_2().children(buttons)),
            )
    }
}

fn changed(folder: &Path) -> Option<SystemTime> {
    fs::metadata(folder).ok()?.modified().ok()
}

fn read_folder(folder: &Path) -> Result<Vec<Entry>, String> {
    let mut entries: Vec<Entry> = Vec::new();
    for entry in fs::read_dir(folder).map_err(|error| error.to_string())?.flatten() {
        // A name that is not text could not be typed or opened from here.
        let Ok(name) = entry.file_name().into_string() else { continue };
        // Where a link leads is what matters here.
        let (what, size) = match fs::metadata(entry.path()) {
            Ok(about) if about.is_dir() => (What::Folder, 0),
            Ok(about) => (What::File, about.len()),
            Err(_) => (What::Link, 0),
        };
        entries.push(Entry { name, what, size });
    }
    sort(&mut entries);
    Ok(entries)
}

fn sort(entries: &mut [Entry]) {
    entries.sort_by_cached_key(|entry| (entry.what != What::Folder, entry.name.to_lowercase()));
}

const NOT_CONNECTED: &str = "Not connected yet. Sign in, then press ↻.";
const LOST: &str = "The connection was lost.";

/// How the folders begin that downloads are in until they are complete.
const DOWNLOAD: &str = ".byteshell-download-";

/// Where downloads are until they are complete.
static UNFINISHED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Every `sftp` at work now.
static RUNNING: Mutex<Vec<Child>> = Mutex::new(Vec::new());

/// Quitting stops the downloads, so what there is of them is of no use.
pub fn remove_unfinished() {
    // Otherwise sftp would go on adding files while they are being removed.
    for child in RUNNING.lock().unwrap_or_else(PoisonError::into_inner).iter_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
    for part in UNFINISHED.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
        make_writable(&part);
        let _ = fs::remove_dir_all(part);
    }
}

/// Runs commands over the connection at `control`, and returns what they print or what went wrong.
fn sftp(control: &Path, script: &str) -> Result<String, String> {
    let mut command = Command::new("sftp");
    // If the connection is gone, this fails instead of making a new one. The name of the server
    // is not used, and your own ssh settings already did their work when the tab connected.
    command
        .args(["-F", "none", "-o", "ControlMaster=no", "-o", "ProxyCommand=false", "-o"])
        .arg(format!("ControlPath={}", literal(&control.to_string_lossy())))
        .args(["-b", "-", "server"]);
    talk(command, script)
}

fn talk(mut command: Command, script: &str) -> Result<String, String> {
    // sftp reads 2047 letters at a time, and would take the rest of a longer line for a new command.
    if script.lines().any(|line| line.len() > 2000) {
        return Err("The name of this file or folder is too long.".into());
    }
    // Otherwise names that are not plain English come out as numbers.
    let utf8 = if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" };
    let mut run = || -> io::Result<_> {
        let mut child = command
            .env("LC_ALL", utf8)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (id, input) = (child.id(), child.stdin.take());
        let (mut stdout, mut stderr) = (child.stdout.take(), child.stderr.take());
        RUNNING.lock().unwrap_or_else(PoisonError::into_inner).push(child);
        let (mut text, mut problems) = (Vec::new(), Vec::new());
        // It answers while it reads, so a long script and its output have to flow at the same time.
        std::thread::scope(|scope| {
            // If it ended early, its own message says why.
            scope.spawn(move || input.map(|mut input| input.write_all(script.as_bytes())));
            scope.spawn(|| stderr.as_mut().map(|stderr| stderr.read_to_end(&mut problems)));
            stdout.as_mut().map(|stdout| stdout.read_to_end(&mut text))
        });
        // It can go on for a while after its last word. Others need the list meanwhile.
        let status = loop {
            let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
            let index = running.iter().position(|child| child.id() == id).ok_or(io::ErrorKind::NotFound)?;
            if let Some(status) = running[index].try_wait()? {
                // It has ended, so this does not wait.
                let _ = running.swap_remove(index).wait();
                break status;
            }
            drop(running);
            std::thread::sleep(Duration::from_millis(5));
        };
        Ok((status, text, problems))
    };
    let (status, text, problems) = run().map_err(|error| error.to_string())?;
    if status.success() {
        return Ok(String::from_utf8_lossy(&[text, problems].concat()).into());
    }
    Err(reason(&String::from_utf8_lossy(&problems)).unwrap_or(LOST).into())
}

/// How sftp says that a copy stopped halfway, such as on a full disk. The last two are from older versions.
const CUT_OFF: [&str; 4] =
    ["write local \"", "read remote \"", "Couldn't write to \"", "Couldn't read from remote file \""];

/// The last thing sftp complained about, but not a link it skipped, or a failure without its reason,
/// if there is anything better.
fn reason(text: &str) -> Option<&str> {
    let lines = || text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with("sftp> "));
    let skipped = |line: &str| line.ends_with("not a regular file");
    let bare = |line: &str| line.ends_with(" failed");
    let best = lines().rfind(|line| !skipped(line) && !bare(line));
    best.or_else(|| lines().rfind(|line| !skipped(line))).or_else(|| lines().next_back())
}

fn make_writable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Some(about) = fs::symlink_metadata(path).ok().filter(|about| about.is_dir()) else { return };
    let mode = about.permissions().mode() | 0o700;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    for entry in fs::read_dir(path).into_iter().flatten().flatten() {
        make_writable(&entry.path());
    }
}

/// Asks about each path. The `-` goes on when one is not there.
fn ask_for(paths: impl Iterator<Item = String>) -> Result<String, String> {
    // With `a`, a folder that has only hidden files still shows that it is there.
    paths.map(|path| Ok(format!("-ls -1a {}\n", quote(&path)?))).collect()
}

/// Which of the names were there, and whether each is a folder. sftp repeats each question, and then
/// what it found.
fn there(answer: &str, names: &[String]) -> Vec<(String, bool)> {
    let mut asked = names.iter();
    let mut now = None;
    let mut found: Vec<(String, bool)> = Vec::new();
    for line in answer.lines() {
        if line.starts_with("sftp> -ls ") {
            now = asked.next();
        } else if let (Some(name), true) = (now, line.starts_with('/')) {
            if found.last().is_none_or(|(last, _)| last != name) {
                found.push((name.clone(), false));
            }
            // Only a folder has itself in its list.
            if let Some((_, folder)) = found.last_mut().filter(|_| line.ends_with("/.")) {
                *folder = true;
            }
        }
    }
    found
}

/// sftp writes letters it does not know, such as new emoji, as codes: `\360\237`. Codes below that
/// are for line breaks and the like, and stay as they are.
fn decode(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = bytes.get(at + 1..at + 4).filter(|_| bytes[at] == b'\\');
        let code = code.and_then(|code| std::str::from_utf8(code).ok());
        let byte = code.and_then(|code| u8::from_str_radix(code, 8).ok()).filter(|byte| *byte >= 128);
        decoded.push(byte.unwrap_or(bytes[at]));
        at += if byte.is_some() { 4 } else { 1 };
    }
    String::from_utf8(decoded).unwrap_or_else(|_| name.into())
}

/// Depending on the problem and on its version, sftp writes one of these lines or both.
fn not_copied(text: &str) -> usize {
    let count = |is: fn(&str) -> bool| text.lines().filter(|line| is(line)).count();
    let failed = count(|line| {
        (line.starts_with("Download of file ") || line.starts_with("remote readdir \""))
            && line.ends_with(" failed")
    });
    let denied = count(|line| line.ends_with(": Permission denied"));
    // A folder with a name this computer does not accept gives only this line.
    let no_folder = count(|line| line.starts_with("mkdir ") && !line.ends_with(": Permission denied"));
    failed.max(denied) + no_folder
}

/// sftp skips links inside a folder, and what it may not read, and still calls it a success.
fn left_out(text: &str) -> String {
    let links = text.lines().filter(|line| line.contains("not a regular file")).count();
    let failed = not_copied(text);
    let mut notes = Vec::new();
    if links > 0 {
        notes.push(format!("Left out {links} that are links or not files."));
    }
    if failed > 0 {
        notes.push(format!("{failed} could not be copied, such as files you may not read or names this computer does not accept."));
    }
    if notes.is_empty() { String::new() } else { format!(". {}", notes.join(" ")) }
}

/// Every path goes through here. sftp undoes the quotes, for `*` and `?` too, but a line break would
/// start a new command, and `!` runs those on this computer. So a name with one is refused.
fn quote(path: &str) -> Result<String, String> {
    // The last is what stands for letters that were not text, so the real name is not known.
    if path.contains(|c: char| c.is_control() || c == '\u{fffd}') {
        let name: String = path.rsplit('/').next().unwrap_or(path).escape_debug().collect();
        return Err(format!(
            "“{name}” has a line break or other hidden letter in its name. Rename it first."
        ));
    }
    Ok(format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// The folder and what is in it, from `pwd` and `ls -lan`.
fn parse(text: &str) -> (String, Vec<Entry>) {
    let mut folder = String::new();
    let mut entries = Vec::new();
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("Remote working directory: ") {
            folder = decode(path);
        } else if let Some(entry) = entry(line) {
            entries.push(entry);
        }
    }
    sort(&mut entries);
    (folder, entries)
}

/// `-rw-r--r--    ? 501      0           2 Dec 31 01:28 a name.txt`
fn entry(line: &str) -> Option<Entry> {
    let what = match line.chars().next()? {
        'd' => What::Folder,
        'l' => What::Link,
        '-' => What::File,
        _ => return None,
    };
    let mut rest = line;
    let mut size = 0;
    for column in 0..8 {
        let (word, after) = rest.trim_start().split_once(' ')?;
        if column == 4 {
            size = word.parse().ok()?;
        }
        rest = after;
    }
    let rest = decode(rest);
    // A server could send a path, to have the file saved somewhere else.
    let is_name = !rest.is_empty() && rest != "." && rest != ".." && !rest.contains('/');
    is_name.then_some(Entry { name: rest, what, size })
}

/// The end of a long path says more than its start.
fn shorten(path: &str) -> String {
    let count = path.chars().count();
    if count <= 28 { path.into() } else { "…".chars().chain(path.chars().skip(count - 27)).collect() }
}

fn size(bytes: u64) -> String {
    let mut size = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if size < 1000. {
            return if size < 10. && unit != "B" {
                format!("{size:.1} {unit}")
            } else {
                format!("{size:.0} {unit}")
            };
        }
        size /= 1000.;
    }
    format!("{size:.1} TB")
}

/// Moves something into a folder, under a name that is not used there.
fn move_to(from: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    loop {
        let place = unused(folder, name);
        match rename_new(from, &place) {
            // Another download was faster.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error)
                if matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS)) =>
            {
                // This disk cannot do both in one step.
                return fs::rename(from, &place).map(|()| place);
            }
            done => return done.map(|()| place),
        }
    }
}

/// Fails if there is something at `to`.
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let (from, to) = (CString::new(from.as_os_str().as_bytes())?, CString::new(to.as_os_str().as_bytes())?);
    #[cfg(target_os = "macos")]
    // SAFETY: both are paths that end with a zero byte.
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    // SAFETY: the same.
    let result = unsafe {
        let here = libc::AT_FDCWD;
        libc::renameat2(here, from.as_ptr(), here, to.as_ptr(), libc::RENAME_NOREPLACE)
    };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// `log 2.txt` if there already is a `log.txt`.
fn unused(folder: &Path, name: &str) -> PathBuf {
    let (stem, end) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let names = std::iter::once(name.to_string()).chain((2..).map(|number| format!("{stem} {number}{end}")));
    let mut places = names.map(|name| folder.join(name));
    // A broken link counts as something there.
    places.find(|place| fs::symlink_metadata(place).is_err()).expect("the numbers never end")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!([size(0), size(999), size(2_400), size(86_000_000)], ["0 B", "999 B", "2.4 KB", "86 MB"]);
    }

    #[test]
    fn lists() {
        let text = "sftp> pwd\nRemote working directory: /a b\nsftp> ls -lan\n\
            drwxr-xr-x    ? 501      0             320 Dec 31 01:28 ..\n\
            -rw-r--r--    ? 501      0               3 Dec 31  2025 two  spaces.txt\n\
            -rw-r--r--    ? 501      0               3 Dec 31 01:28 ../../evil\n\
            lrwxr-xr-x    1 0        0               5 Jan  1 01:28 link\n\
            drwxr-xr-x    ? 501      0              96 Dec 31 01:28 Zoo\n";
        let (folder, entries) = parse(text);
        assert_eq!(folder, "/a b");
        let names: Vec<_> = entries.iter().map(|entry| (entry.name.as_str(), entry.what)).collect();
        assert_eq!(names, [("Zoo", What::Folder), ("link", What::Link), ("two  spaces.txt", What::File)]);
    }

    /// sftp runs a line that starts with `!` on this computer.
    #[test]
    fn a_name_cannot_become_a_command() {
        for name in ["a\n!touch pwned\n", "a\r!x", "a\0b"] {
            assert!(quote(name).is_err());
            assert!(ask_for(["/ok".into(), format!("/{name}")].into_iter()).is_err());
        }
        // From a server it stays a code, which is only a name that does not exist.
        assert_eq!(decode("a\\012!x"), "a\\012!x");
    }

    #[test]
    fn the_real_problem_is_shown() {
        let upload =
            "open local \"/s\": Permission denied\nupload \"/s\" to \"/t/s\" failed\nl: not a regular file\n";
        assert_eq!(reason(upload), Some("open local \"/s\": Permission denied"));
        assert_eq!(reason("l: not a regular file\n"), Some("l: not a regular file"));
        assert_eq!(reason("sftp> get x\n"), None);
        assert_eq!(not_copied("mkdir /a/caf?: Illegal byte sequence\nmkdir /b: Permission denied\n"), 2);
    }

    #[test]
    fn no_download_replaces_another() {
        let root = std::env::temp_dir().join(format!("byteshell-move-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let names = std::thread::scope(|scope| {
            let move_one = |number: usize| {
                let from = root.join(format!("from{number}"));
                fs::write(&from, number.to_string()).unwrap();
                move_to(&from, &root, "report.txt").unwrap()
            };
            let all: Vec<_> = (0..20).map(|number| scope.spawn(move || move_one(number))).collect();
            all.into_iter().map(|one| one.join().unwrap()).collect::<HashSet<_>>()
        });
        assert_eq!(names.len(), 20);
        let kept: HashSet<String> = names.iter().map(|name| fs::read_to_string(name).unwrap()).collect();
        assert_eq!(kept.len(), 20);
        fs::remove_dir_all(root).unwrap();
    }

    /// Something that has said all but does not end must not keep others from the list.
    #[test]
    fn waits_without_the_lock() {
        let mut command = Command::new("sh");
        command.args(["-c", "exec <&- >&- 2>&-; sleep 1"]);
        let slow = std::thread::spawn(move || talk(command, ""));
        std::thread::sleep(Duration::from_millis(400));
        let start = std::time::Instant::now();
        drop(RUNNING.lock().unwrap_or_else(PoisonError::into_inner));
        assert!(start.elapsed() < Duration::from_millis(200));
        assert!(slow.join().unwrap().is_ok());
    }

    /// Talks to the system's own sftp server directly, without a connection.
    #[test]
    fn copies_files_with_difficult_names() {
        let quoted = |path: &str| quote(path).unwrap();
        let server = ["/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server"];
        let Some(server) = server.into_iter().find(|path| Path::new(path).exists()) else { return };
        let root = std::env::temp_dir().join(format!("byteshell-files-{}", std::process::id()));
        let there = root.join("st*r \"q\" [x] \\ é");
        fs::create_dir_all(&there).unwrap();
        let there = there.canonicalize().unwrap();
        let run = |script: String| {
            let mut command = Command::new("sftp");
            command.args(["-D", server, "-b", "-"]);
            talk(command, &script)
        };
        let (from, name) = (root.join("from ❯.txt"), "-to?* \"\\.txt");
        fs::write(&from, "hello").unwrap();
        let far = quoted(&format!("{}/{name}", there.display()));
        run(format!("put {} {far}\n", quoted(&from.to_string_lossy()))).unwrap();
        let (folder, entries) =
            parse(&run(format!("cd {}\npwd\nls -lan\n", quoted(&there.to_string_lossy()))).unwrap());
        assert_eq!(folder, there.to_string_lossy());
        assert_eq!(entries, [Entry { name: name.into(), what: What::File, size: 5 }]);
        let back = unused(&root, "from ❯.txt");
        assert_eq!(back, root.join("from ❯ 2.txt"));
        run(format!("get {far} {}\n", quoted(&back.to_string_lossy()))).unwrap();
        assert_eq!(fs::read_to_string(back).unwrap(), "hello");
        // Names that sftp itself writes as codes, and asking what is there.
        let new = "new \u{1fae9} so\u{ad}ft \\12 é";
        run(format!(
            "put {} {}\n",
            quoted(&from.to_string_lossy()),
            quoted(&format!("{}/{new}", there.display()))
        ))
        .unwrap();
        let (_, entries) =
            parse(&run(format!("cd {}\npwd\nls -lan\n", quoted(&there.to_string_lossy()))).unwrap());
        assert!(entries.iter().any(|entry| entry.name == new), "{entries:?}");
        // Of these, `hidden` has only a hidden file in it.
        fs::create_dir(there.join("hidden")).unwrap();
        fs::write(there.join("hidden/.env"), "").unwrap();
        let names = ["nope", new, "also not", "hidden", name].map(String::from);
        let answer =
            run(ask_for(names.iter().map(|name| format!("{}/{name}", there.display()))).unwrap()).unwrap();
        let found =
            [(new, false), ("hidden", true), (name, false)].map(|(name, folder)| (name.into(), folder));
        assert_eq!(super::there(&answer, &names), found);
        // A folder named like that has to work too.
        let odd = there.join("odd \u{1fae9}");
        fs::create_dir(&odd).unwrap();
        let (folder, _) = parse(&run(format!("cd {}\npwd\n", quoted(&odd.to_string_lossy()))).unwrap());
        assert_eq!(folder, odd.to_string_lossy());
        // More than fits in a pipe, both ways.
        let long = format!("cd {}\n", quoted(&there.to_string_lossy())).repeat(2000);
        assert!(run(long).unwrap().len() > 100_000);
        fs::create_dir(root.join("site")).unwrap();
        std::os::unix::fs::symlink("/", root.join("site/link")).unwrap();
        let from = quoted(&root.join("site").to_string_lossy());
        for script in [
            format!("get -r {from} {}\n", quoted(&root.join("copy").to_string_lossy())),
            format!("put -r {from} {}\n", quoted(&format!("{}/", there.display()))),
        ] {
            assert_eq!(left_out(&run(script).unwrap()), ". Left out 1 that are links or not files.");
        }
        // One file that may not be read does not spoil the rest.
        let mixed = root.join("mixed");
        fs::create_dir(&mixed).unwrap();
        for name in ["a", "secret", "z"] {
            fs::write(mixed.join(name), name).unwrap();
        }
        fs::set_permissions(mixed.join("secret"), std::os::unix::fs::PermissionsExt::from_mode(0o000))
            .unwrap();
        let copy = root.join("mixed copy");
        let (from, to) = (quoted(&mixed.to_string_lossy()), quoted(&copy.to_string_lossy()));
        let text = run(format!("-get -r {from} {to}\n")).unwrap();
        // The system's administrator may read everything.
        if fs::read(mixed.join("secret")).is_err() {
            assert_eq!(
                left_out(&text),
                ". 1 could not be copied, such as files you may not read or names this computer does not accept."
            );
        }
        assert!(copy.join("a").exists() && copy.join("z").exists());
        let closed = root.join("closed/inside");
        fs::create_dir_all(&closed).unwrap();
        for folder in [closed.as_path(), &root.join("closed")] {
            fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();
        }
        make_writable(&root.join("closed"));
        fs::rename(root.join("closed"), there.join("open")).unwrap();
        // The end of a long line must not become a command of its own.
        let mark = root.join("ran");
        let start = "-ls -1a \"/".len();
        let long = format!("/{}!touch {} #", "a".repeat(2047 - start), mark.display());
        assert!(run(ask_for([long].into_iter()).unwrap()).unwrap_err().contains("too long"));
        assert!(!mark.exists());
        assert!(run("cd /no-such-folder\n".into()).unwrap_err().contains("No such file"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_a_folder_on_this_computer() {
        let root = std::env::temp_dir().join(format!("byteshell-local-{}", std::process::id()));
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("b.txt"), "12345").unwrap();
        fs::write(root.join("A.txt"), "").unwrap();
        std::os::unix::fs::symlink(root.join("sub"), root.join("way")).unwrap();
        std::os::unix::fs::symlink("nowhere", root.join("z")).unwrap();
        let entries = read_folder(&root).unwrap();
        let found: Vec<_> =
            entries.iter().map(|entry| (entry.name.as_str(), entry.what, entry.size)).collect();
        assert_eq!(
            found,
            [
                ("sub", What::Folder, 0),
                ("way", What::Folder, 0),
                ("A.txt", What::File, 0),
                ("b.txt", What::File, 5),
                ("z", What::Link, 0)
            ]
        );
        assert!(read_folder(&root.join("b.txt")).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
