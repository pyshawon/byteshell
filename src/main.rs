//! A small terminal: tabs in a sidebar, two themes, and nothing else.

mod boxes;
mod config;
mod field;
mod files;
mod finder;
mod icons;
mod keys;
mod links;
mod menu;
mod process;
#[cfg(target_os = "linux")]
mod question;
mod reflow;
mod server_form;
mod server_list;
mod servers;
mod session;
mod settings;
mod suggest;
mod theme;
mod view;

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    App, Bounds, ClickEvent, Context, CursorStyle, Decorations, DragMoveEvent, Entity, ExternalPaths,
    FocusHandle, FontWeight, KeyBinding, KeyDownEvent, MenuItem, MouseButton, MouseDownEvent, Pixels,
    PlatformDisplay, PlatformInput, Point, PromptLevel, QuitMode, ResizeEdge, Subscription, TitlebarOptions,
    Window, WindowAppearance, WindowBounds, WindowOptions, actions, div, point, px, size,
};

use config::{Config, ThemeChoice};
use field::{FieldEvent, TextField};
use files::{DraggedFile, Files};
use finder::Finder;
use icons::icon;
use menu::{Menu, item};
use server_form::ServerForm;
use servers::{Kind, Server};
use session::Size;
use settings::Page;
use theme::{GRAPHITE, PAPER, Theme, hsla};
use view::{Look, TabEvent, TerminalView};

actions!(
    terminal,
    [
        NewWindow,
        NewTab,
        CloseTab,
        RenameTab,
        NextTab,
        PreviousTab,
        FoldSidebar,
        ShowFiles,
        About,
        FindServer,
        AddServer,
        Copy,
        Paste,
        Clear,
        Bigger,
        Smaller,
        DefaultSize,
        Settings,
        Quit,
    ]
);

const MAC: bool = cfg!(target_os = "macos");

const HEADER: Pixels = px(44.);

struct Tab {
    view: Entity<TerminalView>,
    /// The files beside it, while they are shown.
    files: Option<(Entity<Files>, Subscription)>,
    _events: [Subscription; 2],
}

struct Rename {
    tab: Entity<TerminalView>,
    field: Entity<TextField>,
    before: String,
    _events: Subscription,
}

struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    folded: bool,
    /// A question is on screen, so a second one must not open over it.
    asking: bool,
    /// Holds the keyboard while the settings panel is open.
    settings: Option<(FocusHandle, Subscription)>,
    page: Page,
    /// How the last export or import went.
    note: Option<String>,
    sidebar_width: f32,
    files_width: f32,
    saving: Option<gpui::Task<()>>,
    /// The window's name, which the Dock lists.
    title: String,
    menu: Option<Menu>,
    /// Has the keyboard when there is no tab, so shortcuts still work.
    focus: FocusHandle,
    /// The field for a prompt of your own, while you type it.
    prompt_field: Option<(Entity<TextField>, Subscription)>,
    renaming: Option<Rename>,
    servers: Vec<Server>,
    form: Option<(Entity<ServerForm>, Subscription)>,
    finder: Option<(Entity<Finder>, Subscription)>,
    _window: [Subscription; 2],
}

impl Workspace {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = cx.observe_window_appearance(window, |_, window, cx| set_theme(window, cx));
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.look_at_active(cx);
            }
            cx.notify();
        });
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.close_window(window, cx)).is_err()
        });
        let config = &cx.global::<Look>().config;
        let mut workspace = Self {
            tabs: Vec::new(),
            active: 0,
            folded: false,
            asking: false,
            settings: None,
            page: Page::General,
            note: None,
            sidebar_width: config.sidebar_width,
            files_width: config.files_width,
            saving: None,
            title: String::new(),
            menu: None,
            focus: cx.focus_handle(),
            prompt_field: None,
            renaming: None,
            servers: Vec::new(),
            form: None,
            finder: None,
            _window: [appearance, activation],
        };
        workspace.add_tab(window, cx);
        match servers::load() {
            Ok(servers) => workspace.show_servers(servers),
            Err(error) => workspace.tell("Your servers could not be read", &error.to_string(), window, cx),
        }
        workspace
    }

    fn active_view(&self) -> Option<&Entity<TerminalView>> {
        self.tabs.get(self.active).map(|tab| &tab.view)
    }

    fn with_active<R>(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut TerminalView, &mut Context<TerminalView>) -> R,
    ) -> Option<R> {
        self.active_view().cloned().map(|view| view.update(cx, f))
    }

    fn add_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (folder, size) = match self.active_view() {
            Some(view) => {
                let view = view.read(cx);
                (view.info.folder.clone(), view.size())
            }
            None => (None, Size::default()),
        };
        self.insert(TerminalView::start(folder, size, cx), true, window, cx);
    }

    fn insert(
        &mut self,
        view: std::io::Result<Entity<TerminalView>>,
        show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match view {
            Ok(view) => {
                let events = cx.subscribe_in(&view, window, |this, view, event, window, cx| {
                    let Some(index) = this.tabs.iter().position(|tab| tab.view == *view) else {
                        return;
                    };
                    match event {
                        TabEvent::Closed => {
                            let failed = view.read(cx).failed() && this.tabs.len() == 1;
                            if failed {
                                // A new tab would end the same way, again and again.
                                this.tabs.clear();
                                this.focus_terminal(window, cx);
                                let why = "Check its startup files, or \"shell\" in the settings file.";
                                return this.tell("The shell ended as soon as it started", why, window, cx);
                            }
                            this.remove_tab(index, window, cx);
                        }
                        TabEvent::Reconnect => this.reconnect(view.clone(), window, cx),
                        TabEvent::Menu(at) => this.terminal_menu(*at, view, cx),
                        TabEvent::Ran => {
                            let files = this.tabs[index].files.as_ref().map(|(files, _)| files.clone());
                            if let Some(files) = files.filter(|files| files.read(cx).local) {
                                let folder = view.read(cx).info.folder.clone();
                                files.update(cx, |files, cx| files.follow(folder, window, cx));
                            }
                        }
                        TabEvent::Changed => {
                            if index == this.active && window.is_window_active() {
                                view.update(cx, |view, _| view.waiting = false);
                            }
                            cx.notify();
                        }
                    }
                });
                // Clicking in the terminal keeps the name being typed.
                let focus = view.read(cx).focus.clone();
                let focused = cx.on_focus(&focus, window, |this, _, cx| this.finish_rename(true, cx));
                let index = (self.active + 1).min(self.tabs.len());
                self.tabs.insert(index, Tab { view, files: None, _events: [events, focused] });
                if show {
                    self.select(index, window, cx);
                }
                cx.notify();
            }
            Err(error) => {
                self.tell("The tab could not be opened", &error.to_string(), window, cx);
                self.focus_terminal(window, cx);
            }
        }
    }

    fn tell(&self, problem: &str, detail: &str, window: &mut Window, cx: &mut Context<Self>) {
        // The answer does not matter: there is only one button.
        drop(window.prompt(PromptLevel::Critical, problem, Some(detail), &["OK"], cx));
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.tabs.len() {
            self.active = index;
            self.settings = None;
            self.finder = None;
            self.finish_prompt(true, window, cx);
            self.finish_rename(true, cx);
            self.look_at_active(cx);
            self.focus_terminal(window, cx);
        }
    }

    fn focus_terminal(&self, window: &mut Window, cx: &mut Context<Self>) {
        // A form keeps what you are typing, even if a tab closes behind it.
        if self.form.is_none() {
            let focus = self.active_view().map_or(&self.focus, |view| &view.read(cx).focus).clone();
            focus.focus(window, cx);
        }
        cx.notify();
    }

    fn start_rename(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.select(index, window, cx);
        let Some(tab) = self.active_view().cloned() else { return };
        self.folded = false;
        let before = describe(tab.read(cx)).0;
        let field = cx.new(|cx| TextField::new(before.clone(), cx));
        let focus = field.read(cx).focus.clone();
        let events = cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            this.finish_rename(matches!(event, FieldEvent::Done), cx);
            this.select(this.active, window, cx);
        });
        focus.focus(window, cx);
        self.renaming = Some(Rename { tab, field, before, _events: events });
        cx.notify();
    }

    fn finish_rename(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(rename) = self.renaming.take() else { return };
        let name = rename.field.read(cx).value();
        // An unchanged automatic name stays automatic.
        if keep && name.as_ref() != Some(&rename.before) {
            rename.tab.update(cx, |tab, _| tab.name = name);
        }
        cx.notify();
    }

    fn fold(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.folded = !self.folded;
        if self.renaming.is_some() {
            // There is no room for the field in the folded sidebar.
            self.finish_rename(true, cx);
            self.focus_terminal(window, cx);
        }
        cx.notify();
    }

    fn look_at_active(&mut self, cx: &mut Context<Self>) {
        self.with_active(cx, |view, cx| {
            view.waiting = false;
            // The branch may have been changed by another app.
            view.check_soon(cx);
        });
    }

    fn step(&mut self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_none() {
            self.select((self.active + by) % self.tabs.len().max(1), window, cx);
        }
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

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.tabs.get(index).map(|tab| tab.view.clone()) else { return };
        let Some(program) = view.read(cx).job() else {
            return self.remove_tab(index, window, cx);
        };
        let detail = match view.read(cx).server {
            Some(_) => format!("You are still connected to {program}."),
            None => format!("{program} is still running and will be stopped."),
        };
        self.ask("Close this tab?", &detail, "Close", window, cx, move |this, window, cx| {
            // Other tabs may have opened or closed while the question was on screen.
            if let Some(index) = this.tabs.iter().position(|tab| tab.view == view) {
                this.remove_tab(index, window, cx);
            }
        });
    }

    /// What closing this window would stop.
    fn running(&self, cx: &App) -> Vec<String> {
        self.tabs.iter().filter_map(|tab| tab.view.read(cx).job()).collect()
    }

    /// The app ends with its last window.
    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let running = self.running(cx);
        if running.is_empty() {
            return window.remove_window();
        }
        let detail = format!("Still running: {}.", running.join(", "));
        self.ask("Close this window?", &detail, "Close", window, cx, |_, window, _| window.remove_window());
    }

    fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut running = self.running(cx);
        for other in workspaces(cx) {
            // Reading this window itself fails, and it is already in the list.
            running.extend(other.read(cx).map(|other| other.running(cx)).unwrap_or_default());
        }
        if running.is_empty() {
            return cx.quit();
        }
        let detail = format!("Still running: {}.", running.join(", "));
        self.ask("Quit Byteshell?", &detail, "Quit", window, cx, |_, _, cx| cx.quit());
    }

    fn ask(
        &mut self,
        question: &str,
        detail: &str,
        yes: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if std::mem::replace(&mut self.asking, true) {
            return;
        }
        let answer = window.prompt(PromptLevel::Warning, question, Some(detail), &[yes, "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.asking = false;
                if answer == Ok(0) {
                    then(this, window, cx);
                }
            });
        })
        .detach();
    }

    /// Cmd+1 to Cmd+9 on a Mac, Alt+1 to Alt+9 on Linux. Nine is always the last tab.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let held = event.keystroke.modifiers;
        if self.settings.is_some()
            && self.prompt_field.is_none()
            && self.form.is_none()
            && event.keystroke.key == "escape"
        {
            self.toggle_settings(window, cx);
            return cx.stop_propagation();
        }
        let wanted = if MAC { held.platform && !held.alt } else { held.alt && !held.platform };
        if !wanted || held.control || held.shift || self.form.is_some() {
            return;
        }
        if let Ok(number @ 1..=9) = event.keystroke.key.parse::<usize>() {
            let index = if number == 9 { self.tabs.len().saturating_sub(1) } else { number - 1 };
            self.select(index, window, cx);
            cx.stop_propagation();
        }
    }

    fn terminal_menu(&mut self, at: Point<Pixels>, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let selected = view.read(cx).has_selection();
        let can_paste = cx.read_from_clipboard().and_then(|item| item.text()).is_some();
        let keys = |mac, linux| if MAC { mac } else { linux };
        let items = vec![
            item("Copy", keys("⌘C", "Ctrl+Shift+C"), selected, |this, _, cx| {
                this.with_active(cx, |view, cx| view.copy(cx));
            }),
            item("Paste", keys("⌘V", "Ctrl+Shift+V"), can_paste, |this, window, cx| {
                this.with_active(cx, |view, cx| view.paste(window, cx));
            }),
            item("Select all", "", true, |this, _, cx| {
                this.with_active(cx, |view, cx| view.select_all(cx));
            }),
            item("Clear", keys("⌘K", "Ctrl+Shift+K"), true, |this, _, cx| {
                this.with_active(cx, |view, cx| view.clear(cx));
            }),
        ];
        self.open_menu(at, items, cx);
    }

    fn tab_menu(&mut self, at: Point<Pixels>, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.tabs.get(index).map(|tab| tab.view.clone()) else { return };
        let keys = |mac, linux| if MAC { mac } else { linux };
        // The shortcuts in the menu are for the active tab.
        self.select(index, window, cx);
        // Tabs may have moved by the time you choose.
        let find = |view: &Entity<TerminalView>| {
            let view = view.clone();
            move |this: &Self| this.tabs.iter().position(|tab| tab.view == view)
        };
        let (rename, close) = (find(&view), find(&view));
        let server = view.read(cx).server.clone();
        let another = find(&view);
        let items = vec![
            item("Rename", keys("⌘R", "Ctrl+Shift+R"), true, move |this, window, cx| {
                if let Some(index) = rename(this) {
                    this.start_rename(index, window, cx);
                }
            }),
            match server {
                Some(server) => item("Connect once more", "", true, move |this, window, cx| {
                    this.connect(this.latest(&server), window, cx);
                }),
                None => item("New tab in this folder", "", true, move |this, window, cx| {
                    if let Some(index) = another(this) {
                        this.select(index, window, cx);
                        this.add_tab(window, cx);
                    }
                }),
            },
            item("Close", keys("⌘W", "Ctrl+Shift+W"), true, move |this, window, cx| {
                if let Some(index) = close(this) {
                    this.close_tab(index, window, cx);
                }
            }),
        ];
        self.open_menu(at, items, cx);
    }

    fn sidebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let (dim, active) = (hsla(theme.dim), hsla(theme.active));
        let fold = div()
            .id("fold")
            .p_2()
            .rounded_md()
            .cursor_pointer()
            .hover(move |style| style.bg(active))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| this.fold(window, cx)))
            .child(
                div()
                    .w(px(15.))
                    .h(px(12.))
                    .border_1()
                    .border_color(dim)
                    .rounded_sm()
                    .child(div().w(px(4.)).h_full().border_r_1().border_color(dim)),
            );

        let tabs: Vec<_> = (0..self.tabs.len()).map(|index| self.tab(index, cx).into_any_element()).collect();

        div()
            .flex_none()
            .relative()
            .w(px(if self.folded { 84. } else { self.sidebar_width }))
            .max_w(gpui::relative(0.5))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(10.))
            .pb(px(10.))
            .bg(hsla(theme.side))
            .border_r_1()
            .border_color(hsla(theme.line))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_end()
                    // Leaves room for the Mac's window buttons.
                    .py_2()
                    .when(self.folded, |top| top.justify_center().when(MAC, |top| top.pt(px(34.))))
                    .on_mouse_down(MouseButton::Left, drag_window)
                    .child(fold),
            )
            .child(self.tabs_top(cx))
            .child(
                div()
                    .id("tabs")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(tabs),
            )
            .child(self.server_list(window, cx))
            .child(
                self.side_button(
                    "open-settings",
                    icons::SLIDERS,
                    "Settings",
                    if MAC { "⌘," } else { "Ctrl+," },
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx))),
            )
            .when(!self.folded, |side| side.child(self.edge(Edge::Sidebar, cx)))
    }

    /// The name of the list of tabs, and the button for another one. It stays while the list scrolls.
    fn tabs_top(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.global::<Look>().theme;
        let (ink, dim, active) = (hsla(theme.ink), hsla(theme.dim), hsla(theme.active));
        let new = div()
            .id("new-tab")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(28.))
            .px_2()
            .rounded_md()
            .text_color(dim)
            .cursor_pointer()
            .hover(move |style| style.bg(active).text_color(ink))
            .child(icon(icons::PLUS, px(15.), dim))
            .when(!self.folded, |new| new.child("New"))
            .on_click(cx.listener(|this, _, window, cx| this.add_tab(window, cx)));
        div()
            .flex_none()
            .flex()
            .items_center()
            .mb_2()
            .when(self.folded, |top| top.justify_center())
            .when(!self.folded, |top| {
                top.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(dim)
                        .child("Terminals"),
                )
            })
            .child(new)
    }

    /// The edge of a panel, to drag it wider or narrower. A double click gives the usual width.
    fn edge(&self, edge: Edge, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let accent = hsla(cx.global::<Look>().theme.accent);
        let line = div().w(px(2.)).h_full().group_hover("edge", move |style| style.bg(accent));
        div()
            .id(("edge", edge as usize))
            .group("edge")
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(8.))
            .flex()
            .map(|handle| match edge {
                Edge::Sidebar => handle.right(px(-1.)).justify_end(),
                Edge::Files => handle.left(px(-1.)),
            })
            .cursor(CursorStyle::ResizeLeftRight)
            .occlude()
            .child(line)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drag(edge, |_, _, _, cx| cx.new(|_| gpui::Empty))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    let usual = Config::default();
                    let usual = if edge == Edge::Files { usual.files_width } else { usual.sidebar_width };
                    this.set_width(edge, usual, cx);
                }
            }))
    }

    /// Windows have their own widths. A new one starts with the last that was set.
    fn set_width(&mut self, edge: Edge, width: f32, cx: &mut Context<Self>) {
        let (own, limits, name) = match edge {
            Edge::Sidebar => (&mut self.sidebar_width, config::SIDEBAR, "sidebar_width"),
            Edge::Files => (&mut self.files_width, config::FILES, "files_width"),
        };
        let width = width.round().clamp(*limits.start(), *limits.end());
        if std::mem::replace(own, width) == width {
            return;
        }
        cx.notify();
        // Saved when the mouse rests, and not at every step.
        self.saving = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            cx.update(|cx| {
                cx.global_mut::<Look>().config.set(name, &width.to_string());
                if let Err(error) = config::save(name, &width.to_string()) {
                    eprintln!("the width could not be saved: {error}");
                }
            });
        }));
    }

    fn side_button(
        &self,
        id: &'static str,
        picture: &'static str,
        label: &'static str,
        keys: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = cx.global::<Look>().theme;
        let (active, dim) = (hsla(theme.active), hsla(theme.dim));
        div()
            .id(id)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(11.))
            .h(px(36.))
            .px_3()
            .rounded_lg()
            .text_color(dim)
            .cursor_pointer()
            .hover(move |style| style.bg(active))
            .child(icon(picture, px(17.), dim))
            .when(!self.folded, |button| {
                button.child(div().flex_1().child(label)).child(div().text_size(px(12.)).child(keys))
            })
    }

    fn tab(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let (ink, dim, wait) = (hsla(theme.ink), hsla(theme.dim), hsla(theme.wait));
        let highlight = hsla(theme.active);
        let is_active = index == self.active;
        let view = self.tabs[index].view.read(cx);
        let (name, detail) = describe(view);
        let server = view.server.as_ref().map(|server| (hsla(theme.kind(server.kind)), !view.lost));
        let waiting = view.waiting;
        let (picture, color) = match (&server, &view.info.program) {
            (Some((color, connected)), _) => (icons::SERVER, if *connected { *color } else { dim }),
            (None, Some(program)) => icons::program(program, &theme),
            (None, None) => (icons::SHELL, dim),
        };
        let renaming = self.renaming.as_ref().filter(|rename| rename.tab == self.tabs[index].view);
        let field = renaming.map(|rename| rename.field.clone());
        let initial = name.trim_start_matches(['~', '/', '.']).chars().next().or(name.chars().next());

        div()
            .id(("tab", index))
            .group("tab")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(11.))
            .h(px(48.))
            .pl_3()
            .pr_1()
            .rounded_lg()
            .cursor_pointer()
            .when(is_active, |tab| tab.bg(highlight))
            .hover(move |style| style.bg(highlight))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.start_rename(index, window, cx);
                } else {
                    this.select(index, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.tab_menu(event.position, index, window, cx);
                }),
            )
            .child(div().relative().flex_none().child(icon(picture, px(18.), color)).when(
                waiting,
                |picture| {
                    // A dot at its corner: it has finished, or wants you.
                    picture.child(
                        div()
                            .absolute()
                            .top(px(-3.))
                            .right(px(-3.))
                            .size(px(9.))
                            .rounded_full()
                            .border_1()
                            .border_color(hsla(if is_active { theme.active } else { theme.side }))
                            .bg(wait),
                    )
                },
            ))
            .map(|tab| {
                if self.folded {
                    let initial = initial.unwrap_or('~').to_uppercase().to_string();
                    return tab.child(div().font_weight(FontWeight::SEMIBOLD).child(initial));
                }
                tab.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(match field {
                            Some(field) => field.into_any_element(),
                            None => div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(name)
                                .into_any_element(),
                        })
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(if waiting { wait } else { dim })
                                .child(detail),
                        ),
                )
                .child(
                    div()
                        .id("close")
                        .flex_none()
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .text_color(dim)
                        .when(!is_active, |close| close.invisible())
                        .group_hover("tab", |style| style.visible())
                        .hover(move |style| style.bg(ink.opacity(0.1)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(index, window, cx);
                        }))
                        .child(icon(icons::CLOSE, px(15.), dim)),
                )
            })
    }

    fn header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>();
        let (dim, ink) = (hsla(look.theme.dim), hsla(look.theme.ink));
        let view = self.active_view().map(|view| view.read(cx));
        let name = view.map(|view| describe(view).0).unwrap_or_default();
        let info = view.map(|view| view.info.clone()).unwrap_or_default();
        let server = view.and_then(|view| view.server.clone());
        let production = server.as_ref().is_some_and(|server| server.kind == Kind::Production);
        let warning = hsla(look.theme.warning());
        let theme = look.theme;
        let has_files = self.tabs.get(self.active).is_some_and(|tab| tab.files.is_some());
        let content = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .pl(px(20.))
            .pr(px(12.))
            .flex()
            .items_center()
            .gap_3()
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_color(ink).child(name))
            .map(|header| match server {
                Some(server) => {
                    let color = hsla(theme.kind(server.kind));
                    header
                        .when(server.kind != Kind::Unmarked, |header| {
                            let tag = div().flex_none().px_2().rounded_md().border_1().border_color(color);
                            header.child(tag.text_color(color).text_size(px(12.)).child(server.kind.name()))
                        })
                        .child(div().flex_1().min_w_0().truncate().child(server.address()))
                }
                None => {
                    let path = info.folder.as_deref().map(process::short_path).unwrap_or_default();
                    header.child(div().flex_1().min_w_0().truncate().child(path)).children(info.branch.map(
                        |branch| div().min_w_0().max_w(px(280.)).truncate().child(format!("⎇ {branch}")),
                    ))
                }
            })
            .child(
                settings::button("files", String::new(), has_files, theme)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(ink)
                    .child(icon(icons::FOLDER, px(15.), dim))
                    .child("Files")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.form.is_none() && this.settings.is_none() {
                            this.toggle_files(window, cx);
                        }
                    })),
            );
        div()
            .flex_none()
            .h(HEADER)
            .flex()
            .items_center()
            .text_size(px(13.))
            .text_color(dim)
            .bg(hsla(theme.side))
            .border_b_1()
            .border_color(hsla(theme.line))
            .when(production, |header| header.bg(warning).text_color(ink))
            .on_mouse_down(MouseButton::Left, drag_window)
            .child(content)
            // Beside the rest, so that a long name cannot push them out of the window.
            .when(draws_frame(window), |header| header.child(self.window_buttons(window, cx)))
    }

    fn window_buttons(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let (dim, active) = (hsla(theme.dim), hsla(theme.active));
        let can = window.window_controls();
        let button = |id, picture| {
            div()
                .id(id)
                .p(px(5.))
                .rounded_md()
                .cursor_pointer()
                .hover(move |style| style.bg(active))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon(picture, px(18.), dim))
        };
        div()
            .flex_none()
            .pr(px(12.))
            .flex()
            .gap(px(2.))
            .when(can.minimize, |buttons| {
                let minimize = button("minimize", icons::MINIMIZE);
                buttons.child(minimize.on_click(|_, window, _| window.minimize_window()))
            })
            .when(can.maximize, |buttons| {
                let maximize = button("maximize", icons::MAXIMIZE);
                buttons.child(maximize.on_click(|_, window, _| window.zoom_window()))
            })
            .child(
                button("close-window", icons::CLOSE)
                    .on_click(cx.listener(|this, _, window, cx| this.close_window(window, cx))),
            )
    }
}

/// Some Linux desktops, such as GNOME, leave the buttons and edges of a window to the app.
fn draws_frame(window: &Window) -> bool {
    !MAC && matches!(window.window_decorations(), Decorations::Client { .. })
}

/// An outline, and edges to drag the window larger or smaller.
fn frame(theme: Theme) -> impl IntoElement {
    const WIDTH: f32 = 5.;
    const CORNER: f32 = 14.;
    let edge = |edge: ResizeEdge, cursor: CursorStyle| {
        div().absolute().occlude().cursor(cursor).on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(edge);
        })
    };
    let (width, corner) = (px(WIDTH), px(CORNER));
    let (up_down, left_right) = (CursorStyle::ResizeUpDown, CursorStyle::ResizeLeftRight);
    let (down, up) = (CursorStyle::ResizeUpLeftDownRight, CursorStyle::ResizeUpRightDownLeft);
    div()
        .absolute()
        .inset_0()
        .border_1()
        .border_color(hsla(theme.line))
        .child(edge(ResizeEdge::Top, up_down).top_0().left_0().right_0().h(width))
        .child(edge(ResizeEdge::Bottom, up_down).bottom_0().left_0().right_0().h(width))
        .child(edge(ResizeEdge::Left, left_right).left_0().top_0().bottom_0().w(width))
        .child(edge(ResizeEdge::Right, left_right).right_0().top_0().bottom_0().w(width))
        // On top of the edges, and larger, because they are harder to hit.
        .child(edge(ResizeEdge::TopLeft, down).top_0().left_0().size(corner))
        .child(edge(ResizeEdge::BottomRight, down).bottom_0().right_0().size(corner))
        .child(edge(ResizeEdge::TopRight, up).top_0().right_0().size(corner))
        .child(edge(ResizeEdge::BottomLeft, up).bottom_0().left_0().size(corner))
}

/// A tab's name and the smaller line under it.
fn describe(view: &TerminalView) -> (String, String) {
    if let Some(server) = &view.server {
        let detail = match () {
            _ if view.lost => "Not connected".into(),
            _ if view.waiting => "Waiting for you".into(),
            _ => server.address(),
        };
        return (view.name.clone().unwrap_or_else(|| server.name.clone()), detail);
    }
    let path = view.info.folder.as_deref().map(process::short_path).unwrap_or_default();
    let folder = match path.rsplit('/').next() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => "/".into(),
    };
    if let Some(name) = &view.name {
        let detail = match &view.info.program {
            Some(program) if !view.waiting => format!("{program} in {folder}"),
            Some(_) => "Waiting for you".into(),
            None if view.waiting => "Finished".into(),
            None => path,
        };
        return (name.clone(), detail);
    }
    // Your home folder says nothing about what a tab is for, and neither does one you just opened.
    let folder = if path == "~" || !view.used { "New terminal".into() } else { folder };
    match &view.info.program {
        Some(program) if view.waiting => (program.clone(), "Waiting for you".into()),
        Some(program) => (program.clone(), format!("Running in {}", path.rsplit('/').next().unwrap_or("/"))),
        None if view.waiting => (folder, "Finished".into()),
        None => (folder, path),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Sidebar,
    Files,
}

fn drag_window(event: &MouseDownEvent, window: &mut Window, _: &mut App) {
    if event.click_count == 2 {
        window.titlebar_double_click();
    } else {
        window.start_window_move();
    }
}

/// After typing, GPUI ignores the pointer until the mouse moves, and does not count a file dragged
/// in from another app. The drop would be lost, so this moves the mouse to where it already is.
fn wake_pointer(event: &DragMoveEvent<ExternalPaths>, window: &mut Window, cx: &mut App) {
    if window.last_input_was_keyboard() {
        let moved = event.event.clone();
        window.defer(cx, |window, cx| {
            window.dispatch_event(PlatformInput::MouseMove(moved), cx);
        });
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let title = self.active_view().map(|view| describe(view.read(cx)).0).unwrap_or_default();
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        let side = hsla(theme.side);
        let on_server = self.active_view().is_some_and(|view| view.read(cx).server.is_some());
        let files = self.tabs.get(self.active).and_then(|tab| tab.files.as_ref());
        let files = files.map(|(files, _)| files.clone());
        let settings = self.settings_panel(cx).map(IntoElement::into_any_element);
        let over: Vec<_> =
            settings.into_iter().chain(self.front(cx).map(IntoElement::into_any_element)).collect();
        div()
            .relative()
            .size_full()
            .flex()
            .bg(hsla(theme.bg))
            .text_color(hsla(theme.ink))
            .font_family(".SystemUIFont")
            .text_size(px(14.))
            .line_height(px(19.))
            // Otherwise a click beside the terminal would take the keyboard from it.
            .when(self.tabs.is_empty(), |root| root.track_focus(&self.focus))
            .capture_key_down(cx.listener(Self::on_key))
            .on_drag_move::<ExternalPaths>(wake_pointer)
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Edge>, window, cx| {
                let edge = *event.drag(cx);
                let x = event.event.position.x;
                let width = match edge {
                    Edge::Sidebar => x,
                    Edge::Files => window.viewport_size().width - x,
                };
                this.set_width(edge, width.into(), cx);
            }))
            .on_action(|_: &NewWindow, window, cx| {
                open_window(window_place(window), window.display(cx), cx);
            })
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                if this.form.is_none() {
                    this.add_tab(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FindServer, window, cx| this.find_server(window, cx)))
            .on_action(cx.listener(|this, _: &AddServer, window, cx| this.open_form(None, window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                // It closes what is in front, which may not be the tab.
                if this.form.is_some() || this.finder.is_some() {
                    this.close_front(window, cx);
                } else if this.settings.is_some() {
                    this.toggle_settings(window, cx);
                } else if this.renaming.is_some() {
                    this.finish_rename(false, cx);
                    this.focus_terminal(window, cx);
                } else {
                    this.close_tab(this.active, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RenameTab, window, cx| {
                if this.form.is_none() {
                    this.start_rename(this.active, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.step(this.tabs.len().saturating_sub(1), window, cx)
            }))
            .on_action(cx.listener(|this, _: &FoldSidebar, window, cx| this.fold(window, cx)))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                if this.form.is_none() && this.settings.is_none() {
                    this.toggle_files(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &About, window, cx| {
                if this.form.is_none() {
                    if this.settings.is_none() {
                        this.toggle_settings(window, cx);
                    }
                    this.page = Page::About;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Copy, _, cx| {
                this.with_active(cx, |view, cx| view.copy(cx));
            }))
            .on_action(cx.listener(|this, _: &Paste, window, cx| {
                this.with_active(cx, |view, cx| view.paste(window, cx));
            }))
            .on_action(cx.listener(|this, _: &Clear, _, cx| {
                this.with_active(cx, |view, cx| view.clear(cx));
            }))
            .on_action(cx.listener(|this, _: &Bigger, window, cx| this.resize_text(Some(1.), window, cx)))
            .on_action(cx.listener(|this, _: &Smaller, window, cx| this.resize_text(Some(-1.), window, cx)))
            .on_action(cx.listener(|this, _: &DefaultSize, window, cx| this.resize_text(None, window, cx)))
            .on_action(cx.listener(|this, _: &Settings, window, cx| {
                if this.form.is_none() {
                    this.toggle_settings(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.quit(window, cx)))
            .child(self.sidebar(window, cx))
            .child(
                div().flex_1().min_w_0().h_full().flex().flex_col().child(self.header(window, cx)).child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .pl(px(20.))
                                .pr(px(4.))
                                .pt(px(10.))
                                .pb(px(8.))
                                .drag_over::<DraggedFile>(move |style, _, _, _| style.bg(side))
                                .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(side))
                                .on_drop(cx.listener(|this, file: &DraggedFile, window, cx| {
                                    this.type_paths(std::slice::from_ref(&file.path), window, cx);
                                }))
                                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                                    if on_server {
                                        return this.upload(paths, window, cx);
                                    }
                                    let paths = paths.paths().iter();
                                    let paths: Vec<_> =
                                        paths.map(|path| path.to_string_lossy().into()).collect();
                                    this.type_paths(&paths, window, cx);
                                }))
                                .children(self.active_view().cloned()),
                        )
                        .children(files.map(|files| {
                            // Never more than half, so the terminal stays usable in a small window.
                            div()
                                .relative()
                                .flex_none()
                                .w(px(self.files_width))
                                .max_w(gpui::relative(0.5))
                                .h_full()
                                .child(files)
                                .child(self.edge(Edge::Files, cx))
                        })),
                ),
            )
            .when(!over.is_empty(), |root| {
                // Where the header is the only title bar, it stays free.
                let over = div().absolute().inset_0().children(over);
                root.child(over.when(draws_frame(window), |over| over.top(HEADER)))
            })
            .children(self.menu(cx))
            .when(draws_frame(window) && !window.is_maximized() && !window.is_fullscreen(), |root| {
                root.child(frame(theme))
            })
    }
}

fn set_theme(window: &mut Window, cx: &mut App) {
    let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
    cx.update_global(|look: &mut Look, _| {
        look.theme = match look.config.theme {
            ThemeChoice::Graphite => GRAPHITE,
            ThemeChoice::Paper => PAPER,
            ThemeChoice::Auto if dark => GRAPHITE,
            ThemeChoice::Auto => PAPER,
        };
    });
    // The other windows share the settings.
    cx.refresh_windows();
}

fn bind_keys(cx: &mut App) {
    // Linux programs need plain Ctrl, so there the app's own keys add Shift.
    let pick = |mac, linux| if MAC { mac } else { linux };
    cx.bind_keys([
        KeyBinding::new(pick("cmd-n", "ctrl-shift-n"), NewWindow, None),
        KeyBinding::new(pick("cmd-t", "ctrl-shift-t"), NewTab, None),
        KeyBinding::new(pick("cmd-r", "ctrl-shift-r"), RenameTab, None),
        KeyBinding::new(pick("cmd-w", "ctrl-shift-w"), CloseTab, None),
        KeyBinding::new(pick("cmd-c", "ctrl-shift-c"), Copy, None),
        KeyBinding::new(pick("cmd-v", "ctrl-shift-v"), Paste, None),
        KeyBinding::new(pick("cmd-k", "ctrl-shift-k"), Clear, None),
        KeyBinding::new(pick("cmd-b", "ctrl-shift-b"), FoldSidebar, None),
        KeyBinding::new(pick("cmd-e", "ctrl-shift-e"), ShowFiles, None),
        KeyBinding::new(pick("cmd-p", "ctrl-shift-p"), FindServer, None),
        KeyBinding::new(pick("cmd-q", "ctrl-shift-q"), Quit, None),
        KeyBinding::new(pick("cmd-=", "ctrl-="), Bigger, None),
        KeyBinding::new(pick("cmd-+", "ctrl-+"), Bigger, None),
        KeyBinding::new(pick("cmd--", "ctrl--"), Smaller, None),
        KeyBinding::new(pick("cmd-0", "ctrl-0"), DefaultSize, None),
        KeyBinding::new(pick("cmd-,", "ctrl-,"), Settings, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
    ]);
    // Any key closes a menu, also one that is a shortcut, which key listeners never see.
    cx.intercept_keystrokes(|event, window, cx| {
        let Some(Some(workspace)) = window.root::<Workspace>() else { return };
        // Letting go of Ctrl after a Ctrl+click counts as a key too.
        if workspace.read(cx).menu.is_none() || event.keystroke.is_modifier_key() {
            return;
        }
        workspace.update(cx, |workspace, cx| {
            workspace.menu = None;
            cx.notify();
        });
        if event.keystroke.key == "escape" {
            cx.stop_propagation();
        }
    })
    .detach();
    // Reached only while the window is minimised, when no window gets the shortcuts.
    cx.on_action(|_: &Quit, cx| {
        let windows = workspaces(cx);
        // One question is enough, in a window that has something running.
        let busy = |window: &&gpui::WindowHandle<Workspace>| {
            window.read(cx).is_ok_and(|workspace| !workspace.running(cx).is_empty())
        };
        let Some(window) = windows.iter().find(busy) else { return cx.quit() };
        let _ = window.update(cx, |workspace, window, cx| {
            window.activate_window();
            workspace.quit(window, cx);
        });
    });
    // From the Dock, while another app is in front.
    cx.on_action(|_: &NewWindow, cx| {
        let front = cx.window_stack().into_iter().flatten().find_map(|window| window.downcast::<Workspace>());
        let front = front.or_else(|| workspaces(cx).pop());
        let place = front.and_then(|window| {
            window.update(cx, |_, window, cx| (window_place(window), window.display(cx))).ok()
        });
        let (beside, screen) = place.unwrap_or_default();
        open_window(beside, screen, cx);
    });
    cx.set_menus([
        gpui::Menu::new("Byteshell").items([
            MenuItem::action("About Byteshell", About),
            MenuItem::separator(),
            MenuItem::action("Settings…", Settings),
            MenuItem::separator(),
            MenuItem::action("Quit Byteshell", Quit),
        ]),
        gpui::Menu::new("Shell").items([
            MenuItem::action("New Window", NewWindow),
            MenuItem::action("New Tab", NewTab),
            MenuItem::action("Rename Tab", RenameTab),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::separator(),
            MenuItem::action("Connect to Server…", FindServer),
            MenuItem::action("Add Server…", AddServer),
        ]),
        gpui::Menu::new("Edit").items([
            MenuItem::action("Copy", Copy),
            MenuItem::action("Paste", Paste),
            MenuItem::separator(),
            MenuItem::action("Clear", Clear),
        ]),
        gpui::Menu::new("View").items([
            MenuItem::action("Files", ShowFiles),
            MenuItem::action("Fold Sidebar", FoldSidebar),
            MenuItem::separator(),
            MenuItem::action("Bigger Text", Bigger),
            MenuItem::action("Smaller Text", Smaller),
            MenuItem::action("Default Text Size", DefaultSize),
            MenuItem::separator(),
            MenuItem::action("Next Tab", NextTab),
            MenuItem::action("Previous Tab", PreviousTab),
        ]),
    ]);
}

/// Nothing if it fills the screen.
fn window_place(window: &Window) -> Option<Bounds<Pixels>> {
    match window.window_bounds() {
        WindowBounds::Windowed(bounds) => Some(bounds),
        _ => None,
    }
}

/// Opens a window with one new tab, a little below `beside`, which is a place on `screen`.
fn open_window(beside: Option<Bounds<Pixels>>, screen: Option<Rc<dyn PlatformDisplay>>, cx: &mut App) {
    let bounds = beside.map(|beside| Bounds::new(beside.origin + point(px(28.), px(28.)), beside.size));
    // Too far down, it starts in the middle again.
    let screen = screen.or_else(|| cx.primary_display());
    let space = screen.as_ref().map(|screen| screen.bounds());
    let screen = screen.map(|screen| screen.id());
    let fits = |bounds: &Bounds<Pixels>| {
        space.is_none_or(|space| space.contains(&bounds.origin) && space.contains(&bounds.bottom_right()))
    };
    let bounds = bounds.filter(fits).unwrap_or_else(|| {
        Bounds::centered(screen, beside.map_or(size(px(1100.), px(700.)), |old| old.size), cx)
    });
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: screen,
        window_min_size: Some(size(px(480.), px(280.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Byteshell".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px(15.))),
        }),
        app_id: Some("byteshell".into()),
        #[cfg(target_os = "linux")]
        icon: window_icon(),
        ..Default::default()
    };
    let is_first = cx.windows().is_empty();
    let opened = cx.open_window(options, |window, cx| {
        set_theme(window, cx);
        cx.new(|cx| Workspace::new(window, cx))
    });
    cx.spawn(async move |cx| match opened.await {
        Ok(_) => cx.update(|cx| cx.activate(true)),
        Err(error) => {
            eprintln!("byteshell could not open a window: {error}");
            if is_first {
                std::process::exit(1);
            }
        }
    })
    .detach();
}

/// For desktops that ask the window for it. Others find it by the name of the app.
#[cfg(target_os = "linux")]
fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    let picture = image::load_from_memory(include_bytes!("../assets/icon-128.png")).ok()?;
    Some(std::sync::Arc::new(picture.into_rgba8()))
}

/// Every window of the app that is not being changed right now.
fn workspaces(cx: &App) -> Vec<gpui::WindowHandle<Workspace>> {
    cx.windows().into_iter().filter_map(|window| window.downcast::<Workspace>()).collect()
}

fn main() {
    // ssh runs this same program when it needs a password.
    if servers::askpass() {
        return;
    }
    let _ = servers::program();
    gpui_platform::application().run(|cx: &mut App| {
        let config = Config::load();
        cx.set_global(suggest::History::default());
        cx.set_global(Look { config, theme: GRAPHITE });
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        bind_keys(cx);
        #[cfg(target_os = "linux")]
        cx.set_prompt_builder(question::show);
        cx.on_app_quit(|_| {
            files::remove_unfinished();
            servers::remove_private_folder();
            std::future::ready(())
        })
        .detach();

        cx.set_dock_menu(vec![MenuItem::action("New Window", NewWindow)]);
        open_window(None, None, cx);
    });
}
