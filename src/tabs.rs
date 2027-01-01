//! Tabs, each with one terminal or two side by side.

use std::path::PathBuf;

use gpui::{App, Context, Entity, EntityId, Subscription, SystemNotification, Window};

use crate::files::Files;
use crate::saved::{self, SavedTab, SavedWindow};
use crate::session::Size;
use crate::view::{Look, TabEvent, TerminalView};
use crate::{Workspace, describe, window_place, workspaces};

pub struct Pane {
    pub view: Entity<TerminalView>,
    /// The files beside it, while they are shown.
    pub files: Option<(Entity<Files>, Subscription)>,
    _events: [Subscription; 2],
}

pub struct Tab {
    /// The terminal you use, or used last.
    pub pane: Pane,
    /// The one beside it.
    pub other: Option<Pane>,
    /// `pane` is the one at the right.
    pub at_right: bool,
    /// How much of the width the left one has.
    pub share: f32,
    /// Higher than that of the tabs opened before it, wherever you have put them.
    pub age: usize,
}

impl Tab {
    /// From left to right.
    pub fn views(&self) -> impl Iterator<Item = &Entity<TerminalView>> {
        let (one, two) = (Some(&self.pane), self.other.as_ref());
        let order = if self.at_right { [two, one] } else { [one, two] };
        order.into_iter().flatten().map(|pane| &pane.view)
    }

    pub fn has(&self, view: &Entity<TerminalView>) -> bool {
        self.views().any(|own| own == view)
    }

    /// With two sides, the one that waits for you is the one to know about.
    pub fn speaker<'a>(&self, cx: &'a App) -> &'a TerminalView {
        let waits = self.views().map(|view| view.read(cx)).find(|view| view.waiting);
        waits.unwrap_or_else(|| self.pane.view.read(cx))
    }

    /// The name you gave it, or what is in it.
    pub fn name(&self, cx: &App) -> String {
        let front = self.pane.view.read(cx);
        if front.name.is_some() {
            return describe(front).0;
        }
        let mut names: Vec<_> = self.views().map(|view| describe(view.read(cx)).0).collect();
        names.dedup();
        names.join(" | ")
    }

    fn saved(&self, cx: &App) -> Option<SavedTab> {
        // A server is only connected to when you ask for it.
        let own: Vec<_> =
            self.views().map(|view| view.read(cx)).filter(|view| view.server.is_none()).collect();
        let name = own.first()?.name.clone();
        Some(SavedTab { name, folders: own.iter().map(|view| view.info.folder.clone()).collect() })
    }
}

impl Workspace {
    pub fn active_view(&self) -> Option<&Entity<TerminalView>> {
        self.tabs.get(self.active).map(|tab| &tab.pane.view)
    }

    pub fn with_active<R>(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut TerminalView, &mut Context<TerminalView>) -> R,
    ) -> Option<R> {
        self.active_view().cloned().map(|view| view.update(cx, f))
    }

    pub fn place_of(&self, view: &Entity<TerminalView>) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.has(view))
    }

    /// The folder and size of the active terminal, for another one like it.
    fn like_active(&self, cx: &App) -> (Option<PathBuf>, Size) {
        let view = self.active_view().map(|view| view.read(cx));
        view.map(|view| (view.info.folder.clone(), view.size())).unwrap_or_default()
    }

    /// Opens a tab in your home folder, after all others.
    pub fn add_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (_, size) = self.like_active(cx);
        let view = TerminalView::start(None, size, cx);
        if view.is_ok() {
            // It has nothing to do with the active one, so it goes to the end.
            self.active = self.tabs.len().saturating_sub(1);
        }
        self.insert(view, None, true, window, cx);
    }

    /// Opens a tab in the folder of the active one.
    pub fn add_tab_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (folder, size) = self.like_active(cx);
        self.insert(TerminalView::start(folder, size, cx), None, true, window, cx);
    }

    /// Opens a second terminal beside this one, or goes to the other if there are two.
    pub fn split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active).filter(|_| self.form.is_none()) else { return };
        if let Some(other) = &tab.other {
            let view = other.view.clone();
            self.bring_front(&view, window, cx);
            return self.select(self.active, window, cx);
        }
        let view = tab.pane.view.clone();
        if let Some(server) = view.read(cx).server.clone() {
            // Signing in may take a while, and you may press it again.
            if std::mem::replace(&mut self.splitting, true) {
                return;
            }
            return self.connect(self.latest(&server), Some(view), window, cx);
        }
        let (folder, size) = self.like_active(cx);
        self.insert(TerminalView::start(folder, size, cx), Some(&view), true, window, cx);
    }

    /// Makes this the terminal that the header, the files and the shortcuts are about.
    pub fn bring_front(&mut self, view: &Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.place_of(view) else { return };
        let tab = &mut self.tabs[index];
        let Some(other) = tab.other.as_mut().filter(|_| tab.pane.view != *view) else { return };
        self.moves += 1;
        let had_files = tab.pane.files.is_some();
        std::mem::swap(&mut tab.pane, other);
        tab.at_right = !tab.at_right;
        // The files stay open, and are now those of this terminal.
        if had_files && tab.pane.files.is_none() && index == self.active {
            self.toggle_files(window, cx);
        }
        cx.notify();
    }

    /// Puts a terminal in a new tab, or at the right of the one it goes `beside`.
    pub fn insert(
        &mut self,
        view: std::io::Result<Entity<TerminalView>>,
        beside: Option<&Entity<TerminalView>>,
        show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = match view {
            Ok(view) => view,
            Err(error) => {
                saved::hold();
                self.tell("The terminal could not be opened", &error.to_string(), window, cx);
                return self.focus_terminal(window, cx);
            }
        };
        let pane = self.pane(view.clone(), window, cx);
        let beside = beside.and_then(|beside| Some((self.place_of(beside)?, beside)));
        let index = match beside {
            Some((index, beside)) if self.tabs[index].other.is_none() => {
                let name = beside.read(cx).name.clone();
                view.update(cx, |view, _| view.name = name);
                (self.tabs[index].other, self.tabs[index].at_right) = (Some(pane), false);
                index
            }
            _ => {
                let index = (self.active + 1).min(self.tabs.len());
                let age = self.tabs.iter().map(|tab| tab.age + 1).max().unwrap_or(0);
                self.tabs.insert(index, Tab { pane, other: None, at_right: false, share: 0.5, age });
                index
            }
        };
        if show {
            self.active = index;
            self.bring_front(&view, window, cx);
            self.select(index, window, cx);
        }
        cx.notify();
    }

    fn pane(&mut self, view: Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) -> Pane {
        let events = cx.subscribe_in(&view, window, |this, view, event, window, cx| {
            let Some(index) = this.place_of(view) else { return };
            match event {
                TabEvent::Closed => {
                    if view.read(cx).failed() {
                        // Something is wrong with the shell, and that is no reason to forget the tabs.
                        saved::hold();
                    }
                    let is_last = this.tabs.len() == 1 && this.tabs[index].other.is_none();
                    if is_last && view.read(cx).failed() {
                        // A new tab would end the same way, again and again.
                        this.tabs.clear();
                        this.focus_terminal(window, cx);
                        let why = "Check its startup files, or \"shell\" in the settings file.";
                        return this.tell("The shell ended as soon as it started", why, window, cx);
                    }
                    this.remove_pane(view, window, cx);
                }
                TabEvent::Reconnect => this.reconnect(view.clone(), window, cx),
                TabEvent::Menu(at) => {
                    this.bring_front(view, window, cx);
                    this.terminal_menu(*at, view, cx);
                }
                TabEvent::Ran => {
                    let tab = &this.tabs[index];
                    let pane = if tab.pane.view == *view { Some(&tab.pane) } else { tab.other.as_ref() };
                    let files = pane.and_then(|pane| pane.files.as_ref()).map(|(files, _)| files.clone());
                    if let Some(files) = files.filter(|files| files.read(cx).local) {
                        let folder = view.read(cx).info.folder.clone();
                        files.update(cx, |files, cx| files.follow(folder, window, cx));
                    }
                }
                TabEvent::Changed => {
                    if index == this.active && window.is_window_active() {
                        view.update(cx, |view, cx| view.seen(cx));
                    }
                    cx.notify();
                }
                TabEvent::Wants(what) => {
                    let name = this.tabs[index].name(cx);
                    if notify(view, name, what.clone(), cx) {
                        view.update(cx, |view, _| (view.told, view.shown) = (true, true));
                    }
                }
            }
        });
        let focus = view.read(cx).focus.clone();
        let this_view = view.downgrade();
        let focused = cx.on_focus_in(&focus, window, move |this, window, cx| {
            // Clicking in the terminal keeps the name being typed.
            this.finish_rename(true, cx);
            if let Some(view) = this_view.upgrade() {
                this.bring_front(&view, window, cx);
            }
        });
        Pane { view, files: None, _events: [events, focused] }
    }

    /// Takes away one terminal, and its tab if there was no other in it.
    fn remove_pane(&mut self, view: &Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.place_of(view) else { return };
        let had_keyboard = view.read(cx).focus.contains_focused(window, cx);
        // A notification about it would lead nowhere.
        view.update(cx, |view, cx| view.seen(cx));
        // A menu that is open may be about it.
        self.menu = None;
        let tab = &mut self.tabs[index];
        let Some(other) = tab.other.take() else { return self.remove_tab(index, window, cx) };
        // The name you are typing is for what stays.
        if let Some(rename) = self.renaming.as_mut().filter(|rename| rename.tab == *view) {
            rename.tab = if tab.pane.view == *view { other.view.clone() } else { tab.pane.view.clone() };
        }
        if tab.pane.view == *view {
            tab.pane = other;
        }
        (tab.at_right, tab.share) = (false, 0.5);
        if had_keyboard {
            self.focus_terminal(window, cx);
        }
        cx.notify();
    }

    /// Puts a tab in another place. The same one stays in front.
    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let front = self.active_view().cloned();
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = front.and_then(|view| self.place_of(&view)).unwrap_or(self.active);
        self.tabs_scroll.scroll_to_item(to);
        cx.notify();
    }

    fn remove_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            // Only closing the window ends the app.
            return self.add_tab(window, cx);
        }
        if index == self.active {
            return self.select(index.min(self.tabs.len() - 1), window, cx);
        }
        // Another tab closed, so the keyboard stays where it is.
        if index < self.active {
            self.active -= 1;
        }
        cx.notify();
    }

    /// Closes a tab, or only the terminal you use in it.
    pub fn close_tab(&mut self, index: usize, whole: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else { return };
        if !whole && tab.other.is_some() {
            return self.close_side(&tab.pane.view.clone(), window, cx);
        }
        let views = tab.views().cloned().collect();
        self.close_views(views, "Close this tab?", window, cx);
    }

    /// Closes one of two sides. The other one gets the whole width again.
    pub fn close_side(&mut self, view: &Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_views(vec![view.clone()], "Close this side of the tab?", window, cx);
    }

    fn close_views(
        &mut self,
        views: Vec<Entity<TerminalView>>,
        question: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let busy: Vec<_> =
            views.iter().filter_map(|view| Some((view.clone(), view.read(cx).job()?))).collect();
        let detail = match &busy[..] {
            [] => String::new(),
            [(view, name)] if view.read(cx).server.is_some() => format!("You are still connected to {name}."),
            [(_, name)] => format!("{name} is still running and will be stopped."),
            [(_, one), (_, two), ..] => format!("Still running: {one}, {two}."),
        };
        let close = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            // They are looked up again: tabs may have opened or closed during the question.
            for view in &views {
                this.remove_pane(view, window, cx);
            }
        };
        if busy.is_empty() {
            return close(self, window, cx);
        }
        self.ask(question, &detail, "Close", window, cx, close);
    }

    // The tabs you find again next time.

    pub fn saved(&self, window: &Window, cx: &App) -> SavedWindow {
        let screen = window.display(cx).and_then(|screen| screen.uuid().ok()).map(|id| id.to_string());
        let mut saved = SavedWindow { place: window_place(window), screen, ..Default::default() };
        saved.works = self.tabs.iter().flat_map(Tab::views).any(|view| view.read(cx).works());
        for (index, tab) in self.tabs.iter().enumerate() {
            if let Some(tab) = tab.saved(cx) {
                saved.tabs.push(tab);
                if index <= self.active {
                    saved.active = saved.tabs.len() - 1;
                }
            }
        }
        saved
    }

    pub fn reopen(&mut self, saved: SavedWindow, window: &mut Window, cx: &mut Context<Self>) {
        for tab in saved.tabs {
            let mut beside: Option<Entity<TerminalView>> = None;
            for folder in tab.folders {
                // It may be gone by now, and then it is your home folder.
                let folder = folder.filter(|folder| folder.is_dir());
                self.active = self.tabs.len().saturating_sub(1);
                let view = TerminalView::start(folder, Size::default(), cx);
                if let Ok(view) = &view {
                    view.update(cx, |view, _| view.name = tab.name.clone());
                }
                let first = view.as_ref().ok().cloned();
                self.insert(view, beside.as_ref(), false, window, cx);
                beside = beside.or(first);
            }
        }
        self.select(saved.active.min(self.tabs.len().saturating_sub(1)), window, cx);
    }

    /// Saves the tabs of all windows a moment after something about them has changed.
    pub fn remember_tabs(&mut self, window: &Window, cx: &mut Context<Self>) {
        let now = self.saved(window, cx);
        if now != self.remembered {
            self.remembered = now;
            saved::save_soon(cx);
        }
    }
}

/// Shows what a notification looks like. A Mac asks at the first one whether it may show them, and that
/// one is lost, so it should not be one that matters.
pub fn show_example(cx: &mut App) {
    cx.show_system_notification(SystemNotification {
        tag: "byteshell-example".into(),
        title: "Byteshell".into(),
        body: "This is how you hear that something is done.".into(),
        actions: vec![],
    });
}

/// Tells you about a terminal while you are in another app. A click takes you to it. False if there
/// was no need.
fn notify(view: &Entity<TerminalView>, title: String, body: String, cx: &mut App) -> bool {
    if !cx.global::<Look>().config.notifies() || cx.active_window().is_some() {
        return false;
    }
    cx.on_system_notification_response(|response, cx| {
        for window in workspaces(cx) {
            let found = window.update(cx, |this, window, cx| {
                let mut views = this.tabs.iter().flat_map(Tab::views);
                let view = views.find(|view| tag(view.entity_id()) == response.tag.as_ref()).cloned();
                drop(views);
                let Some(view) = view else {
                    return false;
                };
                cx.activate(true);
                window.activate_window();
                if let Some(index) = this.place_of(&view) {
                    this.bring_front(&view, window, cx);
                    this.select(index, window, cx);
                }
                true
            });
            if found.unwrap_or(false) {
                break;
            }
        }
    });
    let notification = SystemNotification {
        tag: tag(view.entity_id()).into(),
        title: title.into(),
        body: body.into(),
        actions: vec![],
    };
    cx.show_system_notification(notification);
    true
}

/// Takes away the notification about this terminal.
pub fn take_back(cx: &mut Context<TerminalView>) {
    cx.dismiss_system_notification(&tag(cx.entity_id())).detach();
}

fn tag(view: EntityId) -> String {
    format!("byteshell-{}-{view}", std::process::id())
}
