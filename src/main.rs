//! A small terminal: tabs in a sidebar, two themes, and nothing else.

mod aliases;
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
mod saved;
mod server_form;
mod server_list;
mod servers;
mod session;
mod settings;
mod suggest;
mod tabs;
mod theme;
mod updates;
mod view;

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    App, Bounds, ClickEvent, Context, CursorStyle, Decorations, DragMoveEvent, Entity, ExternalPaths,
    FocusHandle, FontWeight, KeyBinding, KeyDownEvent, MenuItem, MouseButton, MouseDownEvent, Pixels,
    PlatformDisplay, PlatformInput, Point, PromptLevel, QuitMode, Rems, ResizeEdge, ScrollHandle,
    Subscription, TitlebarOptions, Window, WindowAppearance, WindowBounds, WindowOptions, actions, div,
    point, px, size,
};

use config::{Config, ThemeChoice};
use field::{FieldEvent, TextField};
use files::DraggedFile;
use finder::Finder;
use icons::{icon, tile};
use menu::{Menu, item};
use saved::SavedWindow;
use server_form::ServerForm;
use servers::{Kind, Server};
use settings::Page;
use tabs::Tab;
use theme::{GRAPHITE, PAPER, Theme, hsla, set_menu_size, ui};
use view::{Look, TerminalView};

actions!(
    terminal,
    [
        NewWindow,
        NewTab,
        CloseTab,
        SplitTab,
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
        Find,
        Bigger,
        Smaller,
        DefaultSize,
        Settings,
        Quit,
    ]
);

const MAC: bool = cfg!(target_os = "macos");

const HEADER: Rems = ui(44.);

struct Rename {
    tab: Entity<TerminalView>,
    field: Entity<TextField>,
    before: String,
    _events: Subscription,
}

struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    /// A second connection for this tab is on its way.
    splitting: bool,
    /// How often another terminal has come to the front.
    moves: usize,
    tabs_scroll: ScrollHandle,
    /// When a tab was last moved by dragging it.
    dragged: Instant,
    /// Moves it on while the mouse is held past the edge of the list.
    pulling: Option<gpui::Task<()>>,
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
    /// The widths of the sidebar and of the files, on their way to the settings.
    saving: [Option<gpui::Task<()>>; 2],
    /// The window's name, which the Dock lists.
    title: String,
    /// Its tabs as they were last saved.
    remembered: SavedWindow,
    menu: Option<Menu>,
    /// Has the keyboard when there is no tab, so shortcuts still work.
    focus: FocusHandle,
    /// The field for a value of your own, while you type it, and the setting it is for.
    own_value: Option<(&'static str, Entity<TextField>, Subscription)>,
    new_alias: Option<aliases::NewAlias>,
    renaming: Option<Rename>,
    servers: Vec<Server>,
    form: Option<(Entity<ServerForm>, Subscription)>,
    finder: Option<(Entity<Finder>, Subscription)>,
    _window: [Subscription; 2],
}

impl Workspace {
    fn new(saved: Option<SavedWindow>, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            splitting: false,
            moves: 0,
            tabs_scroll: ScrollHandle::new(),
            dragged: Instant::now(),
            pulling: None,
            folded: false,
            asking: false,
            settings: None,
            page: Page::General,
            note: None,
            sidebar_width: config.sidebar_width,
            files_width: config.files_width,
            saving: [None, None],
            title: String::new(),
            remembered: SavedWindow::default(),
            menu: None,
            focus: cx.focus_handle(),
            own_value: None,
            new_alias: None,
            renaming: None,
            servers: Vec::new(),
            form: None,
            finder: None,
            _window: [appearance, activation],
        };
        if let Some(saved) = saved {
            workspace.reopen(saved, window, cx);
        }
        if workspace.tabs.is_empty() {
            workspace.add_tab(window, cx);
        }
        if let Some(problem) = saved::problem() {
            let why = format!("They are not saved either, until this works again: {problem}");
            workspace.tell("Your tabs could not be read", &why, window, cx);
        }
        match servers::load() {
            Ok(servers) => workspace.show_servers(servers),
            Err(error) => workspace.tell("Your servers could not be read", &error.to_string(), window, cx),
        }
        workspace
    }

    fn tell(&self, problem: &str, detail: &str, window: &mut Window, cx: &mut Context<Self>) {
        // The answer does not matter: there is only one button.
        drop(window.prompt(PromptLevel::Critical, problem, Some(detail), &["OK"], cx));
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.tabs.len() {
            self.moves += 1;
            self.active = index;
            // What is in it is for the tab that was in front.
            self.menu = None;
            self.tabs_scroll.scroll_to_item(index);
            self.settings = None;
            self.finder = None;
            self.finish_own(true, window, cx);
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
        let Some(before) = self.tabs.get(index).map(|tab| tab.name(cx)) else { return };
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

    fn is_renaming(&self, index: usize) -> bool {
        self.renaming.as_ref().is_some_and(|rename| self.tabs[index].has(&rename.tab))
    }

    fn finish_rename(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(rename) = self.renaming.take() else { return };
        let name = rename.field.read(cx).value();
        // An unchanged automatic name stays automatic.
        if keep && name.as_ref() != Some(&rename.before) {
            // Both sides get it, so it stays when one of them closes.
            let tab = self.place_of(&rename.tab).map(|index| &self.tabs[index]);
            for view in tab.into_iter().flat_map(Tab::views) {
                view.update(cx, |view, _| view.name = name.clone());
            }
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
        for view in self.tabs.get(self.active).into_iter().flat_map(Tab::views) {
            view.update(cx, |view, cx| {
                view.seen(cx);
                // The branch may have been changed by another app.
                view.check_soon(cx);
            });
        }
    }

    fn step(&mut self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_none() {
            self.select((self.active + by) % self.tabs.len().max(1), window, cx);
        }
    }

    /// What closing this window would stop.
    fn running(&self, cx: &App) -> Vec<String> {
        self.tabs.iter().flat_map(Tab::views).filter_map(|view| view.read(cx).job()).collect()
    }

    /// The app ends with its last window.
    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut running = self.running(cx);
        if workspaces(cx).len() <= 1 {
            running.extend(updates::running(cx));
        }
        let close = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if workspaces(cx).len() <= 1 {
                saved::save(Some(this.saved(window, cx)), cx);
            } else {
                saved::save_soon(cx);
            }
            window.remove_window();
        };
        if running.is_empty() {
            return close(self, window, cx);
        }
        let detail = format!("Still running: {}.", running.join(", "));
        self.ask("Close this window?", &detail, "Close", window, cx, close);
    }

    fn quit(&mut self, restart: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut running = self.running(cx);
        running.extend(updates::running(cx));
        for other in workspaces(cx) {
            // Reading this window itself fails, and it is already in the list.
            running.extend(other.read(cx).map(|other| other.running(cx)).unwrap_or_default());
        }
        let quit = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if !restart {
                return cx.quit();
            }
            if let Err(error) = updates::restart(this.saved(window, cx), cx) {
                let why = format!("The tabs could not be saved for the new one: {error}");
                this.tell("Byteshell did not restart", &why, window, cx);
            }
        };
        if running.is_empty() {
            return quit(self, window, cx);
        }
        let detail = format!("Still running: {}.", running.join(", "));
        let (question, yes) =
            if restart { ("Restart Byteshell?", "Restart") } else { ("Quit Byteshell?", "Quit") };
        self.ask(question, &detail, yes, window, cx, quit);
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
            && self.own_value.is_none()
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
        // On Linux this asks the app you copied from, and waits if that one hangs.
        let can_paste = !MAC || cx.read_from_clipboard().and_then(|item| item.text()).is_some();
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
        let Some(tab) = self.tabs.get(index) else { return };
        let (view, is_split, at_right) = (tab.pane.view.clone(), tab.other.is_some(), tab.at_right);
        let keys = |mac, linux| if MAC { mac } else { linux };
        // The shortcuts in the menu are for the active tab.
        self.select(index, window, cx);
        // Tabs may have moved by the time you choose.
        let find = |view: &Entity<TerminalView>| {
            let view = view.clone();
            move |this: &Self| this.place_of(&view)
        };
        let (rename, split, close) = (find(&view), find(&view), find(&view));
        let server = view.read(cx).server.clone();
        let another = find(&view);
        let mut items = vec![
            item("Rename", keys("⌘R", "Ctrl+Shift+R"), true, move |this, window, cx| {
                if let Some(index) = rename(this) {
                    this.start_rename(index, window, cx);
                }
            }),
            match server {
                Some(server) => item("Connect once more", "", true, move |this, window, cx| {
                    this.connect(this.latest(&server), None, window, cx);
                }),
                None => item("New tab in this folder", "", true, move |this, window, cx| {
                    if let Some(index) = another(this) {
                        this.select(index, window, cx);
                        this.add_tab_here(window, cx);
                    }
                }),
            },
            item("Split view", keys("⌘D", "Ctrl+Shift+D"), !is_split, move |this, window, cx| {
                if let Some(index) = split(this) {
                    this.select(index, window, cx);
                    this.split(window, cx);
                }
            }),
        ];
        let close_keys = keys("⌘W", "Ctrl+Shift+W");
        if is_split {
            // The line in the sidebar may be about the other side, so this says which one it closes.
            let name = if at_right { "Close the right side" } else { "Close the left side" };
            items.push(item(name, close_keys, true, move |this, window, cx| {
                if this.place_of(&view).is_some() {
                    this.close_side(&view, window, cx);
                }
            }));
        }
        // With two sides, the shortcut closes only one of them.
        let (name, close_keys) = if is_split { ("Close both", "") } else { ("Close", close_keys) };
        items.push(item(name, close_keys, true, move |this, window, cx| {
            if let Some(index) = close(this) {
                this.close_tab(index, true, window, cx);
            }
        }));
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
                    .w(ui(15.))
                    .h(ui(12.))
                    .border_1()
                    .border_color(dim)
                    .rounded_sm()
                    .child(div().w(ui(4.)).h_full().border_r_1().border_color(dim)),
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
            .gap(ui(2.))
            .px(ui(10.))
            .pb(ui(10.))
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
                    .track_scroll(&self.tabs_scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(ui(2.))
                    .on_drag_move(cx.listener(|this, event: &DragMoveEvent<DraggedTab>, _, cx| {
                        let tab = event.drag(cx).0.clone();
                        this.drag_tab(&tab, event.event.position.y, cx);
                    }))
                    .children(tabs),
            )
            .children(if self.folded { None } else { self.update_note(cx) })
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
            .gap(ui(5.))
            .h(ui(28.))
            .px_2()
            .rounded_md()
            .text_color(dim)
            .cursor_pointer()
            .hover(move |style| style.bg(active).text_color(ink))
            .child(icon(icons::PLUS, ui(15.), dim))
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
                        .text_size(ui(14.))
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
                Edge::Files | Edge::Split => handle.left(px(-1.)),
            })
            .cursor(CursorStyle::ResizeLeftRight)
            .occlude()
            .child(line)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drag(edge, |_, _, _, cx| cx.new(|_| gpui::Empty))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    let usual = Config::default();
                    match edge {
                        Edge::Sidebar => this.set_width(edge, usual.sidebar_width, cx),
                        Edge::Files => this.set_width(edge, usual.files_width, cx),
                        Edge::Split => this.set_share(0.5, cx),
                    }
                }
            }))
    }

    /// Windows have their own widths. A new one starts with the last that was set.
    fn set_width(&mut self, edge: Edge, width: f32, cx: &mut Context<Self>) {
        let (own, limits, name) = match edge {
            Edge::Sidebar => (&mut self.sidebar_width, config::SIDEBAR, "sidebar_width"),
            Edge::Files => (&mut self.files_width, config::FILES, "files_width"),
            Edge::Split => return,
        };
        let width = width.round().clamp(*limits.start(), *limits.end());
        if std::mem::replace(own, width) == width {
            return;
        }
        cx.notify();
        // Saved when the mouse rests, and not at every step.
        self.saving[(edge == Edge::Files) as usize] = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            cx.update(|cx| {
                cx.global_mut::<Look>().config.set(name, &width.to_string());
                if let Err(error) = config::save(name, &width.to_string()) {
                    eprintln!("the width could not be saved: {error}");
                }
            });
        }));
    }

    fn set_share(&mut self, share: f32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.share = share.clamp(0.15, 0.85);
            cx.notify();
        }
    }

    /// Above each of two sides: what it is, and the button that closes it.
    fn side_top(
        &self,
        index: usize,
        view: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.global::<Look>().theme;
        let (ink, dim) = (hsla(theme.ink), hsla(theme.dim));
        let is_front = self.active_view() == Some(view);
        let (closed, brought) = (view.clone(), view.clone());
        div()
            .id(("side", index))
            .flex_none()
            .h(ui(26.))
            .mb(ui(4.))
            .flex()
            .items_center()
            .gap_2()
            .text_size(ui(12.))
            .text_color(if is_front { ink } else { dim })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.bring_front(&brought, window, cx);
                    this.focus_terminal(window, cx);
                }),
            )
            .child(div().flex_1().min_w_0().truncate().child(side_name(view.read(cx))))
            .child(
                div()
                    .id("close-side")
                    .flex_none()
                    .size(ui(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |style| style.bg(ink.opacity(0.1)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_side(&closed, window, cx);
                    }))
                    .child(icon(icons::CLOSE, ui(14.), dim)),
            )
    }

    /// The terminals of the active tab.
    fn terminals(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.global::<Look>().theme;
        let side = hsla(theme.side);
        let tab = self.tabs.get(self.active);
        let (is_split, share) = tab.map_or((false, 0.5), |tab| (tab.other.is_some(), tab.share));
        let front = self.active_view().cloned();
        let views: Vec<_> = tab.into_iter().flat_map(Tab::views).cloned().collect();
        let panes = views.into_iter().enumerate().map(|(index, view)| {
            let on_server = view.read(cx).server.is_some();
            let (dropped, brought) = (view.clone(), view.clone());
            div()
                .relative()
                .h_full()
                .min_w_0()
                .flex()
                .flex_col()
                .map(|pane| match (is_split, index) {
                    (true, 0) => pane.flex_none().w(gpui::relative(share)),
                    _ => pane.flex_1(),
                })
                .when(index > 0, |pane| pane.border_l_1().border_color(hsla(theme.line)))
                .pl(px(20.))
                .pr(px(4.))
                .pt(px(if is_split { 4. } else { 10. }))
                .pb(px(8.))
                .drag_over::<DraggedFile>(move |style, _, _, _| style.bg(side))
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(side))
                .on_drop(cx.listener(move |this, file: &DraggedFile, window, cx| {
                    this.bring_front(&dropped, window, cx);
                    this.type_paths(std::slice::from_ref(&file.path), window, cx);
                }))
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    this.bring_front(&brought, window, cx);
                    if on_server {
                        this.focus_terminal(window, cx);
                        return this.upload(paths, window, cx);
                    }
                    let paths = paths.paths().iter();
                    let paths: Vec<_> = paths.map(|path| path.to_string_lossy().into()).collect();
                    this.type_paths(&paths, window, cx);
                }))
                .when(is_split, |pane| pane.child(self.side_top(index, &view, cx)))
                // The other one steps back a little, so you see where you type.
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .when(front.as_ref() != Some(&view), |view| view.opacity(0.6))
                        .child(view),
                )
                .when(index > 0, |pane| pane.child(self.edge(Edge::Split, cx)))
        });
        let panes: Vec<_> = panes.collect();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Edge>, _, cx| {
                if *event.drag(cx) == Edge::Split {
                    let area = event.bounds;
                    this.set_share((event.event.position.x - area.left()) / area.size.width, cx);
                }
            }))
            .children(panes)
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
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(ui(11.))
            .h(ui(36.))
            .px_3()
            .rounded_lg()
            .text_color(dim)
            .cursor_pointer()
            .hover(move |style| style.bg(active))
            .child(icon(picture, ui(17.), dim))
            .when(!self.folded, |button| {
                button
                    .child(div().flex_grow(1.).flex_shrink_0().child(label))
                    .child(div().text_size(ui(12.)).child(keys))
            })
    }

    /// The number that tells a tab from older ones that look the same, and the line under its name. It
    /// stays when you drag the tab, or you would not see that two of them changed places.
    /// Which side is in front, or waits, changes all the time, so that has no part in the number.
    fn tab_label(&self, index: usize, cx: &App) -> (Option<usize>, String) {
        let place = |view: &TerminalView| {
            let folder = view.info.folder.clone().unwrap_or_default();
            // While something runs, the line below has only the end of the path.
            match (&view.server, &view.info.program) {
                (Some(server), _) => server.address(),
                (None, Some(_)) => folder.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                (None, None) => process::short_path(&folder),
            }
        };
        let key =
            |tab: &Tab| (tab.name(cx), tab.views().map(|view| place(view.read(cx))).collect::<Vec<_>>());
        let own = key(&self.tabs[index]);
        let age = self.tabs[index].age;
        let before = self.tabs.iter().filter(|tab| tab.age < age && key(tab) == own).count();
        let view = self.tabs[index].speaker(cx);
        let mut detail = describe(view).1;
        // The same name in another place: only the folders around it tell them apart.
        let is_idle = view.server.is_none() && view.info.program.is_none() && !view.waiting;
        if is_idle && self.tabs.iter().map(key).any(|(name, places)| name == own.0 && places != own.1) {
            detail = place(view);
            if view.name.is_none() {
                // The name has the last part already.
                detail = detail.rsplit_once('/').map(|(around, _)| around.to_string()).unwrap_or_default();
            }
        }
        ((before > 0).then_some(before + 1), detail)
    }

    fn tab(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let (ink, dim, wait) = (hsla(theme.ink), hsla(theme.dim), hsla(theme.wait));
        let is_bright = cx.global::<Look>().config.bright_icons;
        let highlight = hsla(theme.active);
        let is_active = index == self.active;
        let tab = &self.tabs[index];
        let view = tab.speaker(cx);
        let (number, detail) = self.tab_label(index, cx);
        let name = tab.name(cx);
        let server = view.server.as_ref().map(|server| (hsla(theme.kind(server.kind)), !view.lost));
        let waiting = view.waiting;
        let project = hsla(theme.project(view.info.project.as_deref()));
        let (picture, color) = match (&server, &view.info.program) {
            (Some((color, connected)), _) => (icons::SERVER, if *connected { *color } else { dim }),
            (None, Some(program)) => icons::program(program, project, &theme),
            (None, None) => (icons::SHELL, project),
        };
        let renaming = self.renaming.as_ref().filter(|rename| tab.has(&rename.tab));
        let field = renaming.map(|rename| rename.field.clone());
        let initial = name.trim_start_matches(['~', '/', '.']).chars().next().or(name.chars().next());
        let (clicked, menu_for, closed) =
            (tab.pane.view.clone(), tab.pane.view.clone(), tab.pane.view.clone());
        let (dragged, pressed) = (DraggedTab(tab.pane.view.clone()), tab.pane.view.clone());
        let workspace = cx.weak_entity();

        div()
            .id(("tab", index))
            .group("tab")
            .flex_none()
            .flex()
            .items_center()
            .gap(ui(11.))
            .h(ui(44.))
            .pl_3()
            .pr_1()
            .rounded_lg()
            .cursor_pointer()
            .when(is_active, |tab| tab.bg(highlight))
            .hover(move |style| style.bg(highlight))
            // Not while you select text in its name.
            .when(renaming.is_none(), |tab| {
                tab.on_drag(dragged, move |dragged, _, window, cx| {
                    // A click with a hand that is not quite still is a drag too, and must select it.
                    let _ = workspace.update(cx, |this, cx| {
                        // The second press may have opened its name just now, which this would close.
                        if let Some(index) = this.place_of(&dragged.0)
                            && !this.is_renaming(index)
                        {
                            this.select(index, window, cx);
                        }
                    });
                    // The tab itself moves, so there is nothing to show at the mouse.
                    cx.new(|_| gpui::Empty)
                })
                // As soon as it is pressed, because a hand that moves a little makes it a drag.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        if event.click_count == 2
                            && let Some(index) = this.place_of(&pressed)
                        {
                            this.start_rename(index, window, cx);
                        }
                    }),
                )
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                // Another tab may have closed since this was drawn.
                let Some(index) = this.place_of(&clicked) else { return };
                // The second one has opened the name already.
                // A Mac may count none when it is let go, so what counts is how it was pressed.
                let is_second = matches!(event, ClickEvent::Mouse(click) if click.down.click_count == 2);
                if !is_second {
                    this.select(index, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if let Some(index) = this.place_of(&menu_for) {
                        this.tab_menu(event.position, index, window, cx);
                    }
                }),
            )
            .child(div().relative().flex_none().child(tile(picture, color, is_bright, &theme)).when(
                waiting,
                |picture| {
                    // A dot at its corner: it has finished, or wants you.
                    picture.child(
                        div()
                            .absolute()
                            .top(ui(-5.))
                            .right(ui(-5.))
                            .size(ui(13.))
                            .rounded_full()
                            // Wide enough to stand out from a square of nearly the same colour.
                            .border_2()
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
                                .flex()
                                .gap(ui(5.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(div().min_w_0().truncate().child(name))
                                // By itself, so that a long name does not push it out.
                                .children(number.map(|number| {
                                    div().flex_none().text_color(dim).child(number.to_string())
                                }))
                                .into_any_element(),
                        })
                        .when(!detail.is_empty(), |text| {
                            text.child(
                                div()
                                    .truncate()
                                    .text_size(ui(12.))
                                    .line_height(ui(16.))
                                    // The end of a path says more than its start.
                                    .when(detail.contains('/'), |detail| detail.text_ellipsis_start())
                                    .text_color(if waiting { wait } else { dim })
                                    .child(detail),
                            )
                        }),
                )
                .child(
                    div()
                        .id("close")
                        .flex_none()
                        .size(ui(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .text_color(dim)
                        .when(!is_active, |close| close.invisible())
                        .group_hover("tab", |style| style.visible())
                        .hover(move |style| style.bg(ink.opacity(0.1)))
                        // Pressing it does not drag the tab.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if let Some(index) = this.place_of(&closed) {
                                this.close_tab(index, true, window, cx);
                            }
                        }))
                        .child(icon(icons::CLOSE, ui(15.), dim)),
                )
            })
    }

    /// Moves a tab to where the mouse is in the list.
    fn drag_tab(&mut self, tab: &Entity<TerminalView>, mouse: Pixels, cx: &mut Context<Self>) {
        // It may be a tab of another window, or have closed meanwhile.
        let Some(from) = self.place_of(tab).filter(|index| !self.is_renaming(*index)) else { return };
        let list = self.tabs_scroll.bounds();
        // Linux says nothing while the mouse is still.
        self.pulling = (mouse < list.top() || mouse > list.bottom()).then(|| {
            let tab = tab.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(STEP).await;
                let _ = this.update(cx, |this, cx| {
                    if cx.has_active_drag() {
                        this.drag_tab(&tab, mouse, cx);
                    }
                });
            })
        });
        let inside = mouse.clamp(list.top(), list.bottom()) - self.tabs_scroll.offset().y;
        let places = (0..self.tabs.len()).filter_map(|index| self.tabs_scroll.bounds_for_item(index));
        let mut to = new_place(from, inside, places.map(|place| (place.top(), place.bottom())));
        // Past the edge it goes on to those out of view, but slowly enough to stop where you want.
        if to == from && self.dragged.elapsed() >= STEP {
            if mouse < list.top() {
                to = from.saturating_sub(1);
            } else if mouse > list.bottom() {
                to = (from + 1).min(self.tabs.len() - 1);
            }
        }
        if to != from {
            self.dragged = Instant::now();
            self.move_tab(from, to, cx);
        }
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
        let has_files = self.tabs.get(self.active).is_some_and(|tab| tab.pane.files.is_some());
        let is_split = self.tabs.get(self.active).is_some_and(|tab| tab.other.is_some());
        let content = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .pl(ui(20.))
            .pr(ui(12.))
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
                            header.child(tag.text_color(color).text_size(ui(12.)).child(server.kind.name()))
                        })
                        .child(div().flex_1().min_w_0().truncate().child(server.address()))
                }
                None => {
                    let path = info.folder.as_deref().map(process::short_path).unwrap_or_default();
                    header.child(div().flex_1().min_w_0().truncate().child(path)).children(info.branch.map(
                        |branch| div().min_w_0().truncate().child(format!("⎇ {}", shorten(&branch, 24))),
                    ))
                }
            })
            .child(
                settings::button("split", String::new(), is_split, theme)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(ink)
                    .child(icon(icons::SPLIT, ui(15.), dim))
                    .child("Split")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.settings.is_none() {
                            this.split(window, cx);
                        }
                    })),
            )
            .child(
                settings::button("files", String::new(), has_files, theme)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(ink)
                    .child(icon(icons::FOLDER, ui(15.), dim))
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
            .text_size(ui(13.))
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
                .p(ui(5.))
                .rounded_md()
                .cursor_pointer()
                .hover(move |style| style.bg(active))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon(picture, ui(18.), dim))
        };
        div()
            .flex_none()
            .pr(ui(12.))
            .flex()
            .gap(ui(2.))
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

/// At most this many letters, with dots for the rest.
fn shorten(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.into(),
    }
}

/// What one of two sides is. The name of the tab would be the same for both.
fn side_name(view: &TerminalView) -> String {
    let folder = || view.info.folder.as_deref().map(process::short_path).unwrap_or_default();
    match &view.server {
        Some(server) => server.name.clone(),
        None => view.info.program.clone().unwrap_or_else(folder),
    }
}

/// A program has stopped working. It may be done or have a question, which cannot be seen from here.
const YOUR_TURN: &str = "Your turn";

/// A tab's name and the smaller line under it, which is empty if there is nothing to add.
fn describe(view: &TerminalView) -> (String, String) {
    if let Some(server) = &view.server {
        let detail = match () {
            _ if view.lost => "Not connected".into(),
            _ if view.waiting => YOUR_TURN.into(),
            _ => server.address(),
        };
        return (view.name.clone().unwrap_or_else(|| server.name.clone()), detail);
    }
    let path = view.info.folder.as_deref().map(process::short_path).unwrap_or_default();
    // Not known yet, it is most likely that one too.
    let is_home = path == "~" || path.is_empty();
    let folder = match path.rsplit('/').next() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => "/".into(),
    };
    if let Some(name) = &view.name {
        let detail = match &view.info.program {
            Some(program) if !view.waiting => format!("{program} in {folder}"),
            Some(_) => YOUR_TURN.into(),
            None if view.waiting => "Finished".into(),
            None if is_home => String::new(),
            None => folder,
        };
        return (name.clone(), detail);
    }
    // Your home folder says nothing about what a tab is for.
    let folder = if is_home { "New terminal".into() } else { folder };
    match &view.info.program {
        Some(program) if view.waiting => (program.clone(), YOUR_TURN.into()),
        Some(program) => (program.clone(), format!("Running in {}", path.rsplit('/').next().unwrap_or("/"))),
        None if view.waiting => (folder, "Finished".into()),
        // The header has the whole path.
        None => (folder, String::new()),
    }
}

/// How long a tab that is dragged past the edge of the list stays in each place.
const STEP: Duration = Duration::from_millis(150);

/// A tab on its way to another place in the list, by one of its terminals.
struct DraggedTab(Entity<TerminalView>);

/// Where a tab goes: the last place that the mouse is well inside of. A click near the edge that slips
/// a little moves nothing.
fn new_place(from: usize, mouse: Pixels, places: impl Iterator<Item = (Pixels, Pixels)>) -> usize {
    places.enumerate().fold(from, |to, (index, (top, bottom))| match (bottom - top) / 3. {
        edge if index < to && mouse < bottom - edge => index,
        edge if index > from && mouse >= top + edge => index,
        _ => to,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Sidebar,
    Files,
    /// Between two terminals.
    Split,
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
        set_menu_size(window, cx);
        let theme = cx.global::<Look>().theme;
        let title = self.active_view().map(|view| describe(view.read(cx)).0).unwrap_or_default();
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        self.remember_tabs(window, cx);
        let files = self.tabs.get(self.active).and_then(|tab| tab.pane.files.as_ref());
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
            .text_size(ui(14.))
            .line_height(ui(19.))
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
                    Edge::Split => return,
                };
                this.set_width(edge, width.into(), cx);
            }))
            .on_action(|_: &NewWindow, window, cx| {
                open_window(beside(window_place(window)), window.display(cx), None, cx);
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
                    this.close_tab(this.active, false, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SplitTab, window, cx| {
                if this.settings.is_none() {
                    this.split(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Find, window, cx| {
                if this.settings.is_none() && this.form.is_none() && this.finder.is_none() {
                    this.finish_rename(true, cx);
                    this.with_active(cx, |view, cx| view.open_find(window, cx));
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
                    this.show_page(Page::About, window, cx);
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
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.quit(false, window, cx)))
            .child(self.sidebar(window, cx))
            .child(div().flex_1().min_w_0().h_full().flex().flex_col().child(self.header(window, cx)).child(
                div().flex_1().min_h_0().flex().child(self.terminals(cx)).children(files.map(|files| {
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
            ))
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
        KeyBinding::new(pick("cmd-d", "ctrl-shift-d"), SplitTab, None),
        KeyBinding::new(pick("cmd-f", "ctrl-shift-f"), Find, None),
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
            workspace.quit(false, window, cx);
        });
    });
    // From the Dock, while another app is in front.
    cx.on_action(|_: &NewWindow, cx| {
        let front = cx.window_stack().into_iter().flatten().find_map(|window| window.downcast::<Workspace>());
        let front = front.or_else(|| workspaces(cx).pop());
        let place = front.and_then(|window| {
            window.update(cx, |_, window, cx| (window_place(window), window.display(cx))).ok()
        });
        let (place, screen) = place.unwrap_or_default();
        open_window(beside(place), screen, None, cx);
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
            MenuItem::action("Split View", SplitTab),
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
            MenuItem::action("Find…", Find),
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

/// A little below another window.
fn beside(place: Option<Bounds<Pixels>>) -> Option<Bounds<Pixels>> {
    place.map(|place| Bounds::new(place.origin + point(px(28.), px(28.)), place.size))
}

/// Opens a window at `place`, which is on `screen`, with the tabs that were `saved` or a new one.
fn open_window(
    place: Option<Bounds<Pixels>>,
    screen: Option<Rc<dyn PlatformDisplay>>,
    saved: Option<SavedWindow>,
    cx: &mut App,
) {
    // Where it would not be in full view, it starts in the middle again.
    let screen = screen.or_else(|| cx.primary_display());
    let space = screen.as_ref().map(|screen| screen.bounds());
    let screen = screen.map(|screen| screen.id());
    let fits = |bounds: &Bounds<Pixels>| {
        space.is_none_or(|space| space.contains(&bounds.origin) && space.contains(&bounds.bottom_right()))
    };
    let bounds = place.filter(fits).unwrap_or_else(|| {
        Bounds::centered(screen, place.map_or(size(px(1100.), px(700.)), |old| old.size), cx)
    });
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: screen,
        window_min_size: Some(size(px(520.), px(280.))),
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
    let opened = cx.open_window(options, |window, cx| {
        set_theme(window, cx);
        cx.new(|cx| Workspace::new(saved, window, cx))
    });
    cx.spawn(async move |cx| match opened.await {
        Ok(_) => cx.update(|cx| cx.activate(true)),
        Err(error) => {
            eprintln!("byteshell could not open a window: {error}");
            // Another one may still be on its way.
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if cx.update(|cx| cx.windows().is_empty()) {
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
        updates::daily(cx);
        #[cfg(target_os = "linux")]
        cx.set_prompt_builder(question::show);
        cx.on_app_quit(|cx| {
            saved::save(None, cx);
            files::remove_unfinished();
            servers::remove_private_folder();
            std::future::ready(())
        })
        .detach();

        cx.set_dock_menu(vec![MenuItem::action("New Window", NewWindow)]);
        let windows = saved::load(cx);
        if windows.is_empty() {
            open_window(None, None, None, cx);
        }
        for saved in windows {
            let is_on = |screen: &Rc<dyn PlatformDisplay>| {
                screen.uuid().ok().map(|id| id.to_string()) == saved.screen && saved.screen.is_some()
            };
            let screen = cx.displays().into_iter().find(is_on);
            open_window(saved.place, screen, Some(saved), cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_end_in_dots() {
        assert_eq!(shorten("CE-1514-dark-web-rebuild", 24), "CE-1514-dark-web-rebuild");
        assert_eq!(shorten("CE-1514-dark-web-rebuilds", 24), "CE-1514-dark-web-rebuild…");
        assert_eq!(shorten("größe", 3), "grö…");
    }

    #[test]
    fn a_dragged_tab_goes_where_the_mouse_is() {
        let places = || (0..4).map(|index| (px(index as f32 * 46.), px(index as f32 * 46. + 44.)));
        let to = |from, mouse| new_place(from, px(mouse), places());
        assert_eq!((to(1, 60.), to(1, 10.), to(1, 110.), to(1, 160.)), (1, 0, 2, 3));
        // Near an edge it stays, and past the ends it is the first or the last.
        assert_eq!((to(1, 97.), to(1, 40.), to(3, -50.), to(0, 900.)), (1, 1, 0, 3));
    }
}
