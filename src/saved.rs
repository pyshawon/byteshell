//! The tabs that were open, kept in `~/.config/byteshell/tabs` so the next start has them again:
//! their names and folders, but not what ran in them.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use gpui::{App, Bounds, Global, Pixels, Task, point, px, size};

use crate::view::Look;
use crate::{config, workspaces};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedTab {
    pub name: Option<String>,
    /// One, or two side by side. Nothing where the folder is not known.
    pub folders: Vec<Option<PathBuf>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedWindow {
    pub place: Option<Bounds<Pixels>>,
    /// The place is on this one.
    pub screen: Option<String>,
    pub active: usize,
    pub tabs: Vec<SavedTab>,
    /// One of its shells is fine. This is not in the file.
    pub works: bool,
}

/// A line for each window and, below it, for each of its tabs.
fn write(windows: &[SavedWindow]) -> String {
    let mut text = String::new();
    // A tab or line break would divide it. Such a folder is left out.
    let plain = |part: &str| if part.contains(char::is_control) { String::new() } else { part.to_string() };
    for window in windows.iter().filter(|window| !window.tabs.is_empty()) {
        text += &format!("window\t{}", window.active);
        if let Some(place) = window.place {
            let numbers = [place.origin.x, place.origin.y, place.size.width, place.size.height];
            text += &numbers.map(|number| format!("\t{}", f32::from(number))).concat();
            if let Some(screen) = &window.screen {
                text += &format!("\t{}", plain(screen));
            }
        }
        for tab in &window.tabs {
            text += &format!("\ntab\t{}", plain(tab.name.as_deref().unwrap_or_default()));
            for folder in &tab.folders {
                let folder = folder.as_ref().and_then(|folder| folder.to_str()).unwrap_or_default();
                text += &format!("\t{}", plain(folder));
            }
        }
        text.push('\n');
    }
    text
}

fn read(text: &str) -> Vec<SavedWindow> {
    let mut windows: Vec<SavedWindow> = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        match (parts.next(), windows.last_mut()) {
            (Some("window"), _) => {
                let active = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
                let numbers: Vec<f32> = parts.by_ref().take(4).filter_map(|part| part.parse().ok()).collect();
                let screen = parts.next().map(str::to_string);
                let place = match numbers[..] {
                    [x, y, w, h] if numbers.iter().all(|number| number.is_finite()) && w > 0. && h > 0. => {
                        Some(Bounds::new(point(px(x), px(y)), size(px(w), px(h))))
                    }
                    _ => None,
                };
                windows.push(SavedWindow { place, screen, active, ..Default::default() });
            }
            (Some("tab"), Some(window)) => {
                let some = |part: &str| (!part.is_empty()).then(|| part.to_string());
                let name = parts.next().and_then(some);
                let mut folders: Vec<_> = parts.take(2).map(|part| some(part).map(PathBuf::from)).collect();
                if folders.is_empty() {
                    folders.push(None);
                }
                window.tabs.push(SavedTab { name, folders });
            }
            _ => {}
        }
    }
    windows.retain(|window| !window.tabs.is_empty());
    windows
}

fn path() -> Option<PathBuf> {
    config::folder().map(|folder| folder.join("tabs"))
}

/// Only the first Byteshell that runs looks after the tabs. On Linux each start is one of its own,
/// and another would open the same tabs once more.
fn is_first() -> bool {
    static LOCK: OnceLock<Option<File>> = OnceLock::new();
    let lock = || {
        let folder = config::folder()?;
        fs::create_dir_all(&folder).ok()?;
        let file = File::create(folder.join("tabs.lock")).ok()?;
        file.try_lock().ok()?;
        Some(file)
    };
    LOCK.get_or_init(lock).is_some()
}

pub fn load(cx: &App) -> Vec<SavedWindow> {
    // Asked in any case, so that this one looks after them from now on if it is the first.
    let is_first = is_first();
    let mut windows = take_handed().unwrap_or_default();
    // Those of one that has ended meanwhile come back too, or the next save would lose them.
    if is_first && cx.global::<Look>().config.reopen_tabs {
        match path().map(fs::read) {
            // One damaged letter is no reason to lose all the others.
            Some(Ok(text)) => windows.extend(read(&String::from_utf8_lossy(&text))),
            Some(Err(error)) if error.kind() != io::ErrorKind::NotFound => {
                *PROBLEM.lock().unwrap_or_else(PoisonError::into_inner) = Some(error.to_string());
                UNREADABLE.store(true, Ordering::Relaxed);
            }
            _ => {}
        }
    }
    windows
}

/// Gives the tabs of this window to the app that starts next, if the file is that of another one that
/// runs or could not be read. The next one gets this as its arguments.
pub fn hand_over(own: SavedWindow, cx: &mut App) -> io::Result<Vec<OsString>> {
    let is_saved = is_first() && !UNREADABLE.load(Ordering::Relaxed);
    if is_saved || !cx.global::<Look>().config.reopen_tabs {
        return Ok(Vec::new());
    }
    let windows = all(Some(own), cx);
    let id = std::process::id();
    let path = handed(id).ok_or_else(|| io::Error::other("no home folder"))?;
    config::replace(&path, &write(&windows))?;
    Ok(vec![HANDED.into(), id.to_string().into()])
}

const HANDED: &str = "--tabs-from";

fn handed(id: u32) -> Option<PathBuf> {
    config::folder().map(|folder| folder.join(format!("tabs.{id}")))
}

fn take_handed() -> Option<Vec<SavedWindow>> {
    let mut arguments = std::env::args_os().skip_while(|argument| argument != HANDED).skip(1);
    let path = handed(arguments.next()?.to_str()?.parse().ok()?)?;
    let text = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(path);
    Some(read(&text))
}

static HELD: AtomicBool = AtomicBool::new(false);
/// The file is there but could not be read, so it is not written over.
static UNREADABLE: AtomicBool = AtomicBool::new(false);
static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

/// Why the tabs could not be read, if so. Said only once.
pub fn problem() -> Option<String> {
    PROBLEM.lock().unwrap_or_else(PoisonError::into_inner).take()
}

/// Keeps the file as it is until a shell works: this one did not start, and that is no reason to
/// forget the tabs.
pub fn hold() {
    HELD.store(true, Ordering::Relaxed);
}

struct Saving(#[allow(dead_code)] Task<()>);

impl Global for Saving {}

pub fn save_soon(cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(1)).await;
        cx.update(|cx| save(None, cx));
    });
    // The one that was waiting is dropped, and this one saves its change too.
    cx.set_global(Saving(task));
}

/// The tabs of every window. The one that calls this cannot be read, so it brings its `own`.
fn all(own: Option<SavedWindow>, cx: &mut App) -> Vec<SavedWindow> {
    let windows = workspaces(cx).into_iter();
    let read = windows.filter_map(|window| window.update(cx, |this, window, cx| this.saved(window, cx)).ok());
    read.collect::<Vec<_>>().into_iter().chain(own).collect()
}

/// Saves them all.
pub fn save(own: Option<SavedWindow>, cx: &mut App) {
    if !is_first() || UNREADABLE.load(Ordering::Relaxed) {
        return;
    }
    let windows = all(own, cx);
    // The last window has just closed. Its tabs were saved before that.
    if windows.is_empty() {
        return;
    }
    if windows.iter().any(|window| window.works) {
        HELD.store(false, Ordering::Relaxed);
    }
    if HELD.load(Ordering::Relaxed) {
        return;
    }
    let Some(path) = path() else { return };
    let result = if cx.global::<Look>().config.reopen_tabs {
        config::replace(&path, &write(&windows))
    } else {
        fs::remove_file(&path).or_else(|error| match error.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        })
    };
    if let Err(error) = result {
        eprintln!("the tabs could not be saved: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_come_back() {
        let tab = |name: Option<&str>, folders: &[Option<&str>]| SavedTab {
            name: name.map(str::to_string),
            folders: folders.iter().map(|folder| folder.map(PathBuf::from)).collect(),
        };
        let place = Some(Bounds::new(point(px(-10.), px(20.5)), size(px(800.), px(600.))));
        let windows = vec![
            SavedWindow {
                place,
                screen: Some("6e5".into()),
                active: 1,
                tabs: vec![tab(None, &[Some("/a b/é")]), tab(Some("api"), &[Some("/x"), None])],
                works: false,
            },
            SavedWindow { place, tabs: vec![tab(None, &[None])], ..Default::default() },
        ];
        assert_eq!(read(&write(&windows)), windows);
        // A folder with a line break is not worth the trouble, but must not spoil the rest.
        let odd = SavedWindow { tabs: vec![tab(None, &[Some("/a\nwindow\t9")])], ..Default::default() };
        assert_eq!(read(&write(&[odd]))[0].tabs, vec![tab(None, &[None])]);
        assert_eq!(read(&write(&[SavedWindow::default()])), vec![]);
        assert_eq!(read("tab\tx\t/\nnonsense\nwindow\tx\t1\t2\ntab\n").len(), 1);
    }
}
