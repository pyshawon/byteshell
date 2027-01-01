//! The servers in the sidebar, and what you can do with them.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, ExternalPaths, FontWeight, MouseButton,
    MouseDownEvent, Task, Window, div,
};

use crate::files::{Files, FilesEvent};
use crate::finder::{Finder, FinderEvent};
use crate::icons::{self, icon};
use crate::menu::item;
use crate::server_form::{FormEvent, ServerForm};
use crate::servers::{self, Login, Server};
use crate::tabs::Tab;
use crate::theme::{Theme, hsla, ui};
use crate::view::{Look, TerminalView};
use crate::{MAC, Workspace, workspaces};

/// A number in a round spot.
fn badge(count: usize, theme: Theme) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(ui(18.))
        .min_w(ui(18.))
        .px(ui(5.))
        .rounded_full()
        .bg(hsla(theme.ink).opacity(0.12))
        .text_size(ui(11.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(count.to_string())
}

impl Workspace {
    /// Shows your own servers, and after them the ones from ssh's settings.
    pub fn show_servers(&mut self, servers: Vec<Server>) {
        self.servers = servers;
        for server in servers::from_ssh_config() {
            if !self.servers.iter().any(|known| known.name == server.name || known.host == server.host) {
                self.servers.push(server);
            }
        }
    }

    /// Shows a changed list in every window, and `edited` in the tabs that are connected to it.
    pub fn share_servers(&mut self, servers: Vec<Server>, edited: Option<Server>, cx: &mut Context<Self>) {
        self.show_servers(servers.clone());
        // This window is in use until the end of this step.
        cx.defer(move |cx| {
            for window in workspaces(cx) {
                let _ = window.update(cx, |workspace, _, cx| {
                    workspace.show_servers(servers.clone());
                    if let Some(server) = &edited {
                        workspace.update_tabs(server, cx);
                    }
                    cx.notify();
                });
            }
        });
    }

    /// Connects in a new tab, or `beside` another terminal.
    pub fn connect(
        &mut self,
        server: Server,
        beside: Option<Entity<TerminalView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let login = sign_in(&server, cx);
        let moves = self.moves;
        let beside = beside.map(|view| view.downgrade());
        cx.spawn_in(window, async move |this, cx| {
            let login = login.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if beside.is_some() {
                    this.splitting = false;
                }
                let found = beside.as_ref().and_then(|view| view.upgrade());
                if beside.is_some() && found.as_ref().and_then(|view| this.place_of(view)).is_none() {
                    // You closed it meanwhile.
                    return;
                }
                let size = this.active_view().map(|view| view.read(cx).size()).unwrap_or_default();
                // You may be typing somewhere else by now, and that must not end up on the server.
                let elsewhere = this.moves != moves
                    || this.finder.is_some()
                    || this.form.is_some()
                    || this.settings.is_some()
                    || this.renaming.is_some()
                    || this.active_view().is_some_and(|view| view.read(cx).is_searching(window, cx));
                let view = TerminalView::connect(server, login, size, cx);
                let moves = this.moves;
                this.insert(view, found.as_ref(), !elsewhere, window, cx);
                // That was not you, so another connection that you asked for may still come to the front.
                this.moves = moves;
            });
        })
        .detach();
    }

    /// A tab's server as it is in the list now: it may have been edited since.
    pub fn latest(&self, server: &Server) -> Server {
        let same = |known: &&Server| !known.from_ssh && !server.from_ssh && known.id == server.id;
        self.servers.iter().find(same).unwrap_or(server).clone()
    }

    pub fn reconnect(&mut self, view: Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = view.read(cx).server.as_ref().map(|server| self.latest(server)) else { return };
        let login = sign_in(&server, cx);
        let view = view.downgrade();
        cx.spawn_in(window, async move |this, cx| {
            let login = login.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(view) = view.upgrade().filter(|view| this.place_of(view).is_some()) else { return };
                if let Err(error) = view.update(cx, |view, cx| view.reconnect(server, login, cx)) {
                    this.tell("ssh could not be started", &error.to_string(), window, cx);
                }
                // The keyboard stays where it is by now.
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        // Otherwise they would come back with the other side.
        if let Some(other) = tab.other.as_mut().filter(|_| tab.pane.files.is_some()) {
            other.files = None;
        }
        let pane = &mut tab.pane;
        pane.files = match pane.files {
            Some(_) => None,
            None => {
                let view = pane.view.read(cx);
                let (local, folder) = (view.server.is_none(), view.info.folder.clone());
                let terminal = pane.view.downgrade();
                let files = cx.new(|cx| Files::new(terminal, local, folder, window, cx));
                let view = pane.view.clone();
                let events = cx.subscribe_in(&files, window, move |this, files, event, window, cx| {
                    this.on_files(&view, files, event, window, cx);
                });
                Some((files, events))
            }
        };
        cx.notify();
    }

    fn on_files(
        &mut self,
        view: &Entity<TerminalView>,
        files: &Entity<Files>,
        event: &FilesEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FilesEvent::GoTo(folder) => self.go_to(view, folder, window, cx),
            FilesEvent::Menu { at, path, is_folder } => {
                let local = files.read(cx).local;
                let (typed, copied) = (path.clone(), path.clone());
                let mut items = vec![
                    item("Type its path", "", true, move |this, window, cx| {
                        this.type_paths(std::slice::from_ref(&typed), window, cx);
                    }),
                    item("Copy path", "", true, move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                    }),
                ];
                if local {
                    let (opened, shown) = (path.clone(), path.clone());
                    if *is_folder {
                        let (view, path) = (view.clone(), path.clone());
                        items.push(item("cd here", "", true, move |this, window, cx| {
                            this.go_to(&view, &path, window, cx);
                        }));
                    }
                    items.push(item("Open", "", true, move |_, _, cx| cx.open_with_system(opened.as_ref())));
                    let show = if MAC { "Show in Finder" } else { "Show in Files" };
                    items.push(item(show, "", true, move |_, _, cx| cx.reveal_path(shown.as_ref())));
                } else {
                    let (files, path) = (files.clone(), path.clone());
                    items.push(item("Download", "", true, move |_, window, cx| {
                        files.update(cx, |files, cx| files.download_file(&path, window, cx));
                    }));
                }
                self.open_menu(*at, items, cx);
            }
        }
    }

    fn go_to(
        &mut self,
        view: &Entity<TerminalView>,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !view.update(cx, |view, cx| view.go_to(folder, window, cx)) {
            let why = "A program is running in this tab, or the folder has a hidden letter in its name.";
            self.tell("The shell cannot go there now", why, window, cx);
        }
    }

    /// Types the paths of files dropped on the terminal.
    pub fn type_paths(&mut self, paths: &[String], window: &mut Window, cx: &mut Context<Self>) {
        if self.with_active(cx, |view, cx| view.type_paths(paths, window, cx)) == Some(false) {
            let why = "It has a line break or another hidden letter, which could run as a command.";
            self.tell("This name is not safe to type", why, window, cx);
        }
    }

    /// Files dropped on a server's terminal.
    pub fn upload(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.get(self.active).is_some_and(|tab| tab.pane.files.is_none()) {
            self.toggle_files(window, cx);
        }
        let files = self.tabs.get(self.active).and_then(|tab| tab.pane.files.as_ref());
        if let Some(files) = files.map(|(files, _)| files.clone()) {
            files.update(cx, |files, cx| files.upload(paths.paths().to_vec(), window, cx));
        }
    }

    pub fn find_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            return;
        }
        if self.finder.is_some() {
            return self.close_front(window, cx);
        }
        self.settings = None;
        self.finish_own(true, window, cx);
        self.finish_rename(true, cx);
        let servers = self.servers.clone();
        let finder = cx.new(|cx| Finder::new(servers, window, cx));
        let events = cx.subscribe_in(&finder, window, |this, _, event, window, cx| {
            this.close_front(window, cx);
            if let FinderEvent::Picked(server) = event {
                this.connect(server.clone(), None, window, cx);
            }
        });
        self.finder = Some((finder, events));
        cx.notify();
    }

    pub fn open_form(&mut self, server: Option<Server>, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            return;
        }
        self.settings = None;
        self.finder = None;
        self.finish_own(true, window, cx);
        self.finish_rename(true, cx);
        let form = cx.new(|cx| ServerForm::new(server, window, cx));
        let events = cx.subscribe_in(&form, window, |this, _, event, window, cx| match event {
            FormEvent::Close => this.close_front(window, cx),
            FormEvent::Delete(server) => this.delete_server(server.clone(), window, cx),
            FormEvent::Save(server, password, key) => {
                this.save_server(server.clone(), password.clone(), key.clone(), window, cx);
            }
        });
        self.form = Some((form, events));
        cx.notify();
    }

    pub fn close_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form = None;
        self.finder = None;
        self.focus_terminal(window, cx);
    }

    /// Asks first if a key pasted earlier would be lost, because this may be the only copy of it.
    fn save_server(
        &mut self,
        server: Server,
        password: Option<String>,
        key: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let own_key = server.key_file().filter(|path| path.exists());
        let still_used =
            |path: &PathBuf| !server.password && key.is_none() && path.to_string_lossy() == server.key;
        if own_key.is_none_or(|path| still_used(&path)) {
            return self.save_now(server, password, key, window, cx);
        }
        if let Some((form, _)) = &self.form {
            form.update(cx, |form, _| form.saving = false);
        }
        let detail = format!(
            "{} will not use it any more. If you have no other copy of this key, it is gone for good.",
            server.name
        );
        self.ask("Delete the key you pasted?", &detail, "Delete Key", window, cx, |this, window, cx| {
            this.save_now(server, password, key, window, cx);
        });
    }

    fn save_now(
        &mut self,
        mut server: Server,
        password: Option<String>,
        key: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = self.form.as_ref().map(|(form, _)| form.clone());
        let before = form.as_ref().and_then(|form| form.read(cx).before.clone());
        if let Err(error) = servers::check(&server, before.as_ref()) {
            if let Ok(servers) = servers::load() {
                self.share_servers(servers, None, cx);
            }
            return self.form_problem(format!("The server could not be saved: {error}."), cx);
        }
        if let Some(path) = server.key_file().filter(|_| key.is_some()) {
            server.key = path.to_string_lossy().into();
        }
        let own_key = server.key_file().filter(|path| path.exists());
        if server.password && own_key.as_ref().is_some_and(|path| path.to_string_lossy() == server.key) {
            server.key.clear();
        }
        let unused_key = own_key.filter(|path| path.to_string_lossy() != server.key);
        // A password that is no longer used must not stay behind.
        let had_password =
            self.servers.iter().any(|old| !old.from_ssh && old.id == server.id && old.password);
        let stored = match password {
            Some(password) => {
                // Always the same account name. Otherwise Linux keeps the old one as well.
                cx.write_credentials(&server.password_name(), "byteshell", password.as_bytes())
            }
            None => Task::ready(Ok(())),
        };
        cx.spawn_in(window, async move |this, cx| {
            let stored = stored.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // You may have closed the form meanwhile, and opened another.
                let is_open = this.form.as_ref().map(|(form, _)| form) == form.as_ref();
                let problem =
                    |this: &mut Self, problem: String, window: &mut Window, cx: &mut Context<Self>| {
                        match is_open {
                            true => this.form_problem(problem, cx),
                            false => this.tell("A server was not saved", &problem, window, cx),
                        }
                    };
                if let Err(error) = stored {
                    let hint = "Leave it empty to be asked each time you connect.";
                    let why = if MAC {
                        format!("The password could not be saved. {hint} ({error})")
                    } else {
                        format!(
                            "The password could not be saved. This needs a password store, such as GNOME \
                             Keyring or KWallet. {hint} ({error})"
                        )
                    };
                    return problem(this, why, window, cx);
                }
                match servers::store(&server, before.as_ref(), key.as_deref()) {
                    Ok(servers) => {
                        this.share_servers(servers, Some(server.clone()), cx);
                        if is_open {
                            this.close_front(window, cx);
                        }
                        if had_password && !server.password {
                            this.forget_password(&server, window, cx);
                        }
                        if let Some(Err(error)) = unused_key.map(std::fs::remove_file) {
                            this.tell("The old key could not be deleted", &error.to_string(), window, cx);
                        }
                    }
                    Err(error) => {
                        problem(this, format!("The server could not be saved: {error}"), window, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Tabs already open get the new name and colour now. They are still connected to the old
    /// address, so they keep showing that until they reconnect.
    fn update_tabs(&mut self, server: &Server, cx: &mut Context<Self>) {
        for view in self.tabs.iter().flat_map(Tab::views) {
            view.update(cx, |view, _| {
                let Some(old) = view.server.as_mut() else { return };
                // One from ssh's settings has just become this one.
                if old.from_ssh && old.host == server.host {
                    (old.id, old.from_ssh) = (server.id.clone(), false);
                }
                if !old.from_ssh && old.id == server.id {
                    (old.name, old.kind) = (server.name.clone(), server.kind);
                }
            });
        }
    }

    fn form_problem(&mut self, problem: String, cx: &mut Context<Self>) {
        if let Some((form, _)) = &self.form {
            form.update(cx, |form, cx| {
                form.problem = Some(problem);
                form.saving = false;
                cx.notify();
            });
        }
    }

    fn delete_server(&mut self, server: Server, window: &mut Window, cx: &mut Context<Self>) {
        let own_key = server.key_file().filter(|path| path.exists());
        let with = match (server.password, &own_key) {
            (true, Some(_)) => " Its saved password and pasted key are deleted too.",
            (true, None) => " Its saved password is deleted too.",
            (false, Some(_)) => " Its pasted key is deleted too.",
            (false, None) => "",
        };
        let question = format!("Delete {}?", server.name);
        let detail = format!("This only removes it from this app.{with}");
        self.ask(&question, &detail, "Delete", window, cx, move |this, window, cx| {
            let deleted = servers::update(|servers| {
                servers.retain(|known| known.id != server.id);
                Ok(())
            });
            match deleted {
                Ok(servers) => this.share_servers(servers, None, cx),
                Err(error) => {
                    return this.form_problem(format!("The server could not be deleted: {error}"), cx);
                }
            }
            this.close_front(window, cx);
            if server.password {
                this.forget_password(&server, window, cx);
            }
            if let Some(Err(error)) = own_key.map(std::fs::remove_file) {
                this.tell("The pasted key could not be deleted", &error.to_string(), window, cx);
            }
        });
    }

    fn forget_password(&self, server: &Server, window: &mut Window, cx: &mut Context<Self>) {
        let name = server.password_name();
        let found = cx.read_credentials(&name);
        cx.spawn_in(window, async move |this, cx| {
            // There may be none, if it was asked for each time.
            let gone = match found.await {
                Ok(None) => return,
                Ok(Some(_)) => match cx.update(|_, cx| cx.delete_credentials(&name)) {
                    Ok(gone) => gone.await,
                    Err(_) => return,
                },
                Err(error) => Err(error),
            };
            if let Err(error) = gone {
                let detail = format!("It is still stored as {name}. {error}");
                let _ = this.update_in(cx, |this, window, cx| {
                    this.tell("The saved password could not be deleted", &detail, window, cx);
                });
            }
        })
        .detach();
    }

    /// The form or the search, over everything else.
    pub fn front(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (front, high): (AnyElement, bool) = match (&self.form, &self.finder) {
            (Some((form, _)), _) => (form.clone().into_any_element(), false),
            (None, Some((finder, _))) => (finder.clone().into_any_element(), true),
            (None, None) => return None,
        };
        Some(
            div()
                .id("behind-front")
                .p_4()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .map(|area| if high { area.items_start().pt(ui(90.)) } else { area.items_center() })
                .bg(gpui::black().opacity(0.35))
                // A click beside the form does not throw away what you typed in it.
                .when(high, |area| {
                    area.on_click(cx.listener(|this, _, window, cx| this.close_front(window, cx)))
                })
                .child(front),
        )
    }

    /// Above Settings, and folded unless you want it. It opens upwards.
    pub fn server_list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>();
        let (theme, open) = (look.theme, look.config.show_servers);
        let (active, dim) = (hsla(theme.active), hsla(theme.dim));
        let folded = self.folded;
        let count = self.servers.len();
        let top = div()
            .id("servers")
            .flex_none()
            .h(ui(36.))
            .px_3()
            .flex()
            .items_center()
            .gap(ui(11.))
            .rounded_lg()
            .text_color(dim)
            .cursor_pointer()
            .hover(move |style| style.bg(active))
            .child(icon(icons::SERVER, ui(17.), dim))
            .when(!folded, |top| {
                top.child(div().flex_1().child("Servers"))
                    .when(count > 0, |top| top.child(badge(count, theme)))
                    .child(icon(if open { icons::OPENED } else { icons::CLOSED }, ui(15.), dim))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.change("show_servers", if open { "false" } else { "true" }, window, cx);
            }));
        let block = div().flex_none().pt_2().flex().flex_col().gap(ui(2.)).child(top);
        if !open {
            return block;
        }
        let rows = self.servers.iter().enumerate().map(|(index, server)| {
            let (to_connect, to_edit, to_choose) = (server.clone(), server.clone(), server.clone());
            let initial = server.name.chars().next().unwrap_or('?').to_uppercase().to_string();
            div()
                .id(("server", index))
                .group("server")
                .flex_none()
                .h(ui(32.))
                .pl(ui(16.))
                .pr_1()
                .flex()
                .items_center()
                .gap(ui(15.))
                .rounded_lg()
                .cursor_pointer()
                .hover(move |style| style.bg(active))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    // Two clicks are meant as one, so they do not open two tabs.
                    if event.click_count() < 2 {
                        this.connect(to_connect.clone(), None, window, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        let (connect, edit) = (to_choose.clone(), to_choose.clone());
                        let items = vec![
                            item("Connect in a new tab", "", true, move |this, window, cx| {
                                this.connect(connect.clone(), None, window, cx);
                            }),
                            item("Edit…", "", true, move |this, window, cx| {
                                this.open_form(Some(edit.clone()), window, cx);
                            }),
                        ];
                        this.open_menu(event.position, items, cx);
                    }),
                )
                .child(div().flex_none().size(ui(8.)).rounded(ui(2.)).bg(hsla(theme.kind(server.kind))))
                .map(|row| {
                    if folded {
                        return row.child(div().font_weight(FontWeight::SEMIBOLD).child(initial));
                    }
                    let edit = div()
                        .id("edit")
                        .flex_none()
                        .size(ui(26.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .text_color(dim)
                        .invisible()
                        .group_hover("server", |style| style.visible())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_form(Some(to_edit.clone()), window, cx);
                        }))
                        .child("···");
                    row.child(div().flex_1().min_w_0().truncate().child(server.name.clone())).child(edit)
                })
        });
        let list = div()
            .id("server-list")
            // Your tabs keep most of the sidebar.
            .max_h(window.viewport_size().height * 0.35)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(ui(2.))
            .children(rows);
        let add = self
            .side_button("add-server", icons::PLUS, "Add server", if MAC { "⌘P finds" } else { "" }, cx)
            .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx)));
        block.child(list).child(add)
    }
}

fn sign_in(server: &Server, cx: &App) -> Task<Login> {
    let found = server.password.then(|| cx.read_credentials(&server.password_name()));
    let server = server.clone();
    cx.background_executor().spawn(async move {
        let password = match found {
            // Without it, ssh asks in the terminal.
            Some(found) => found.await.ok().flatten().map(|(_, password)| password),
            None => None,
        };
        Login::prepare(&server, password)
    })
}
