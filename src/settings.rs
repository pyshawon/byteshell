//! The settings panel. Every choice is applied and saved at once.

use std::sync::{Arc, LazyLock};

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, Image, ImageFormat, PathPromptOptions, PromptLevel,
    Stateful, Window, div, img,
};

use crate::config::{self, Config, MAX_FONT, MAX_HISTORY, MENU, MIN_FONT, ThemeChoice};
use crate::field::{FieldEvent, TextField};
use crate::icons::{self, icon};
use crate::saved;
use crate::servers;
use crate::tabs;
use crate::theme::{GRAPHITE, PAPER, Theme, hsla, ui};
use crate::updates;
use crate::view::Look;
use crate::{Clear, MAC, Paste, Workspace, set_theme};

const LICENSE: &str = include_str!("../LICENSE");

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    General,
    Servers,
    Aliases,
    Shortcuts,
    About,
}

impl Page {
    const ALL: [(Self, &str, &str); 5] = [
        (Self::General, "General", icons::SLIDERS),
        (Self::Servers, "Servers", icons::SERVER),
        (Self::Aliases, "Aliases", icons::SHELL),
        (Self::Shortcuts, "Shortcuts", icons::KEYBOARD),
        (Self::About, "About", icons::ABOUT),
    ];
}

/// Offered if installed. Any other font can be named in the file.
const FONTS: [&str; 9] = [
    "Menlo",
    "Monaco",
    "SF Mono",
    "JetBrains Mono",
    "Fira Code",
    "Cascadia Code",
    "DejaVu Sans Mono",
    "Ubuntu Mono",
    "Noto Sans Mono",
];

/// "shell" keeps the shell's own.
const PROMPTS: [&str; 4] = ["$", ">", "❯", "shell"];

/// How many lines a tab keeps.
const HISTORY: [usize; 3] = [10_000, 50_000, 100_000];

/// What a button says, whether it is the current choice, and the value it saves.
type Choice = (String, bool, String);

impl Workspace {
    pub fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            self.settings = None;
            self.finish_own(true, window, cx);
            return self.focus_terminal(window, cx);
        }
        self.finish_rename(true, cx);
        self.finder = None;
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // Clicking elsewhere in the panel keeps the prompt being typed.
        let focused = cx.on_focus(&focus, window, |this, window, cx| this.finish_own(true, window, cx));
        self.settings = Some((focus, focused));
        (self.page, self.note) = (Page::General, None);
        cx.notify();
    }

    pub fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_own(true, window, cx);
        (self.page, self.note, self.new_alias) = (page, None, None);
        if page == Page::Aliases {
            self.open_aliases(window, cx);
        } else if let Some((panel, _)) = &self.settings {
            panel.focus(window, cx);
        }
        cx.notify();
    }

    pub fn change(&mut self, name: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Picking another value drops one that is still being typed.
        self.own_value.take_if(|(own, ..)| *own == name);
        cx.update_global(|look: &mut Look, _| look.config.set(name, value));
        set_theme(window, cx);
        match name {
            "check_updates" => updates::daily(cx),
            "reopen_tabs" => saved::save_soon(cx),
            "notify" if value == "true" => tabs::show_example(cx),
            _ => {}
        }
        cx.notify();
        if let Err(error) = config::save(name, value) {
            self.tell("The setting could not be saved", &error.to_string(), window, cx);
        }
    }

    fn edit_own(&mut self, name: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_own(true, window, cx);
        let config = &cx.global::<Look>().config;
        let text = match name {
            "prompt" if PROMPTS.contains(&config.prompt.as_str()) => String::new(),
            "prompt" => config.prompt.clone(),
            _ => thousands(config.scrollback),
        };
        let field = cx.new(|cx| TextField::new(text, cx));
        let focus = field.read(cx).focus.clone();
        let events = cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            this.finish_own(matches!(event, FieldEvent::Done), window, cx);
            if let Some((panel, _)) = &this.settings {
                panel.focus(window, cx);
            }
        });
        focus.focus(window, cx);
        self.own_value = Some((name, field, events));
        cx.notify();
    }

    pub fn finish_own(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((name, field, _)) = self.own_value.take() else { return };
        cx.notify();
        // Left empty, it stays as it was. So does a number that is none.
        let Some(text) = field.read(cx).value().filter(|_| keep) else { return };
        match (name, count(&text)) {
            ("prompt", _) => self.change(name, &text, window, cx),
            (_, Some(lines)) => self.change(name, &lines.min(MAX_HISTORY).to_string(), window, cx),
            _ => {}
        }
    }

    /// Makes the text bigger or smaller, or returns it to the usual size.
    pub fn resize_text(&mut self, change: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let size = match change {
            Some(change) => (cx.global::<Look>().config.font_size + change).clamp(MIN_FONT, MAX_FONT),
            None => Config::default().font_size,
        };
        self.change("font_size", &size.to_string(), window, cx);
    }

    pub fn settings_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (focus, _) = self.settings.as_ref()?;
        let theme = cx.global::<Look>().theme;
        let (active, dim) = (hsla(theme.active), hsla(theme.dim));

        let pages = Page::ALL.map(|(page, name, picture)| {
            let chosen = page == self.page;
            div()
                .id(name)
                .h(ui(34.))
                .px_3()
                .flex()
                .items_center()
                .gap_3()
                .rounded_lg()
                .cursor_pointer()
                .when(chosen, |row| row.bg(active).font_weight(FontWeight::MEDIUM))
                .hover(move |style| style.bg(active))
                .child(icon(picture, ui(17.), if chosen { hsla(theme.accent) } else { dim }))
                .child(name)
                .on_click(cx.listener(move |this, _, window, cx| this.show_page(page, window, cx)))
        });
        let content = match self.page {
            Page::General => self.general(cx),
            Page::Servers => self.backup(cx),
            Page::Aliases => self.aliases(cx),
            Page::Shortcuts => shortcuts(theme),
            Page::About => self.about(cx),
        };
        let title = Page::ALL.iter().find(|(page, ..)| *page == self.page).map_or("", |(_, name, _)| name);

        let panel = div()
            .id("settings")
            .track_focus(focus)
            // These belong to the terminal, which is behind the panel now.
            .on_action(|_: &Paste, _, _| {})
            .on_action(|_: &Clear, _, _| {})
            .occlude()
            .w(ui(800.))
            .max_w_full()
            .h(ui(560.))
            .max_h_full()
            .flex()
            .rounded_xl()
            .border_1()
            .border_color(hsla(theme.line))
            .bg(hsla(theme.bg))
            .shadow_lg()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .w(ui(176.))
                    .h_full()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .rounded_l_xl()
                    .bg(hsla(theme.side))
                    .border_r_1()
                    .border_color(hsla(theme.line))
                    .child(div().px_3().pt_1().pb_3().font_weight(FontWeight::SEMIBOLD).child("Settings"))
                    .children(pages),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .h(ui(52.))
                            .pl_6()
                            .pr_3()
                            .flex()
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(hsla(theme.line))
                            .child(div().text_size(ui(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(
                                div()
                                    .id("done")
                                    .p_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(active))
                                    .child(icon(icons::CLOSE, ui(18.), dim))
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.toggle_settings(window, cx)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            // Each page starts at its top.
                            .id(title)
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_6()
                            .py_4()
                            .child(content),
                    ),
            );

        Some(
            div()
                .id("behind-settings")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::black().opacity(0.35))
                .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx)))
                .child(panel.on_click(|_, _, cx| cx.stop_propagation())),
        )
    }

    fn general(&self, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.global::<Look>();
        let (theme, config) = (look.theme, look.config.clone());

        let themes = [
            ("Auto", "auto", ThemeChoice::Auto, vec![GRAPHITE, PAPER]),
            ("Graphite", "graphite", ThemeChoice::Graphite, vec![GRAPHITE]),
            ("Paper", "paper", ThemeChoice::Paper, vec![PAPER]),
        ]
        .map(|(label, value, choice, halves)| {
            let chosen = config.theme == choice;
            div()
                .id(value)
                .flex_1()
                .min_w_0()
                .cursor_pointer()
                .child(
                    div()
                        .h(ui(76.))
                        .flex()
                        .rounded_lg()
                        .overflow_hidden()
                        .border_2()
                        .border_color(hsla(if chosen { theme.accent } else { theme.line }))
                        .children(halves.into_iter().map(sample)),
                )
                .child(
                    div()
                        .pt_2()
                        .text_center()
                        .text_color(hsla(if chosen { theme.ink } else { theme.dim }))
                        .child(label),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.change("theme", value, window, cx)))
        });

        let installed = cx.text_system().all_font_names();
        let mut fonts: Vec<&str> =
            FONTS.into_iter().filter(|font| installed.iter().any(|name| name == font)).collect();
        if !fonts.contains(&config.font.as_str()) {
            fonts.push(&config.font);
        }
        let fonts = fonts.into_iter().map(|font| (font.into(), font == config.font, font.into()));

        let prompts = PROMPTS.map(|prompt| {
            let label = if prompt == "shell" { "Shell's own" } else { prompt };
            (label.into(), prompt == config.prompt, prompt.into())
        });
        let own = (!PROMPTS.contains(&config.prompt.as_str())).then(|| config.prompt.clone());
        let own_prompt = self.own_value("prompt", own, cx);

        let history = HISTORY.map(|lines| (thousands(lines), config.scrollback == lines, lines.to_string()));
        let own = (!HISTORY.contains(&config.scrollback)).then(|| thousands(config.scrollback));
        let own_history = self.own_value("scrollback", own, cx);

        let step = |label: &str, change: f32| {
            let size = (config.font_size + change).clamp(MIN_FONT, MAX_FONT);
            (label.to_string(), false, size.to_string())
        };
        let sizes = [
            step("−", -1.),
            (config.font_size.to_string(), true, config.font_size.to_string()),
            step("+", 1.),
        ];

        let step = |label: &str, change: f32| {
            let size = (config.menu_size + change).clamp(*MENU.start(), *MENU.end());
            (label.to_string(), false, size.to_string())
        };
        let icons = [("Bright", true), ("Soft", false)];
        let icons = icons.map(|(name, on)| (name.into(), config.bright_icons == on, on.to_string()));
        let menu_sizes = [
            step("−", -1.),
            (config.menu_size.to_string(), true, config.menu_size.to_string()),
            step("+", 1.),
        ];

        let option = if MAC { "Option key as Meta" } else { "Alt key as Meta" };
        div()
            .flex()
            .flex_col()
            .child(heading("Appearance", theme))
            .child(div().pt_2().pb_4().flex().gap_4().children(themes))
            .child(setting("Font", "", self.choices("font", fonts, None, cx), theme))
            .child(setting("Terminal text size", "", self.choices("font_size", sizes, None, cx), theme))
            .child(setting(
                "Sidebar and top bar text size",
                "Also for menus and these settings.",
                self.choices("menu_size", menu_sizes, None, cx),
                theme,
            ))
            .child(setting("Tab icons", "", self.choices("bright_icons", icons, None, cx), theme))
            .child(heading("Terminal", theme).mt_5())
            .child(setting(
                "Prompt",
                "What you type after. For new tabs.",
                self.choices("prompt", prompts, Some(own_prompt), cx),
                theme,
            ))
            .child(setting(
                "History",
                "Lines kept to scroll back to. A full 10,000 take about 30 MB. For new tabs.",
                self.choices("scrollback", history, Some(own_history), cx),
                theme,
            ))
            .child(setting(
                "Keep the typing line in view",
                "Scroll up and go on typing while you read.",
                self.switch("pin_input", config.pin_input, cx),
                theme,
            ))
            .child(setting(
                "Suggest while you type",
                "From your history, in grey. Press → to take it. Not with the shell's own prompt.",
                self.switch("suggestions", config.suggestions, cx),
                theme,
            ))
            .child(setting(
                "Copy when you select",
                "Selected text is on the clipboard at once.",
                self.switch("copy_on_select", config.copy_on_select, cx),
                theme,
            ))
            .child(setting(
                option,
                "For shortcuts in Vim, Emacs and the shell.",
                self.switch("option_as_meta", config.option_as_meta, cx),
                theme,
            ))
            .child(heading("Windows", theme).mt_5())
            .child(setting(
                "Reopen tabs",
                "Start with the tabs of last time: their names and folders, not what ran in them.",
                self.switch("reopen_tabs", config.reopen_tabs, cx),
                theme,
            ))
            .child(setting(
                "Tell me when it is done",
                "While you are in another app: a command of over 10 seconds, or Claude Code that is done or has a question.",
                self.switch("notify", config.notifies(), cx),
                theme,
            ))
            .into_any_element()
    }

    /// The button for a value that is not among the choices, or the field while you type it.
    fn own_value(&self, name: &'static str, own: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.global::<Look>().theme;
        if let Some((_, field, _)) = self.own_value.as_ref().filter(|(typed, ..)| *typed == name) {
            return div().w(ui(110.)).py_1().child(field.clone()).into_any_element();
        }
        let is_own = own.is_some();
        button((name, usize::MAX), own.unwrap_or_else(|| "Custom…".into()), is_own, theme)
            .max_w_full()
            .truncate()
            .on_click(cx.listener(move |this, _, window, cx| this.edit_own(name, window, cx)))
            .into_any_element()
    }

    fn about(&self, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.global::<Look>();
        let (theme, daily) = (look.theme, look.config.check_updates == Some(true));
        let look = setting("New version", "", self.update_button(cx), theme);
        let daily = setting(
            "Look once a day",
            "Asks GitHub for the number of the newest version. Nothing about you is sent.",
            self.switch("check_updates", daily, cx),
            theme,
        );
        about_text(theme, [look, daily])
    }

    /// Saving the list of servers to a file, and getting it back.
    fn backup(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.global::<Look>().theme;
        let count = match self.servers.len() {
            1 => "1 server".to_string(),
            count => format!("{count} servers"),
        };
        div()
            .flex()
            .flex_col()
            .child(heading("Backup", theme))
            .child(setting(
                "Export",
                "Saves your servers to a file, to keep somewhere safe.",
                button("export", format!("Export {count}…"), false, theme)
                    .on_click(cx.listener(|this, _, window, cx| this.export(window, cx)))
                    .into_any_element(),
                theme,
            ))
            .child(setting(
                "Import",
                "Adds the servers from such a file. The ones you have stay.",
                button("import", "Import…".into(), false, theme)
                    .on_click(cx.listener(|this, _, window, cx| this.import(window, cx)))
                    .into_any_element(),
                theme,
            ))
            .children(self.note.clone().map(|note| {
                div().mt_4().px_4().py_3().rounded_lg().bg(hsla(theme.active)).child(note)
            }))
            .child(
                div().pt_5().flex().flex_col().gap_2().text_size(ui(13.)).text_color(hsla(theme.dim)).children([
                    "Passwords are never in the file. They stay in this computer's password store, so you \
                     type them again on a new one.",
                    "Keys you pasted are only included if you say so. Anyone who has that file can then \
                     sign in with them.",
                    "Keys that are files of their own, as in ~/.ssh, need a backup of their own.",
                ]),
            )
            .into_any_element()
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let servers = self.servers.clone();
        if servers.is_empty() {
            self.note = Some("There are no servers yet.".into());
            return cx.notify();
        }
        let pasted = servers.iter().filter(|server| servers::has_pasted_key(server)).count();
        let question = (pasted > 0).then(|| {
            let detail = "Anyone who has the file can then sign in with them. Without them, you need another \
                          copy of the keys.";
            let answers = ["Without Keys", "Include Keys", "Cancel"];
            window.prompt(PromptLevel::Warning, "Include the keys you pasted?", Some(detail), &answers, cx)
        });
        let home = std::env::home_dir().unwrap_or_default();
        cx.spawn_in(window, async move |this, cx| {
            let with_keys = match question {
                None => false,
                Some(answer) => match answer.await {
                    Ok(0) => false,
                    Ok(1) => true,
                    _ => return,
                },
            };
            let Ok(place) = cx.update(|_, cx| cx.prompt_for_new_path(&home, Some("servers.txt"))) else {
                return;
            };
            let Ok(Ok(Some(path))) = place.await else { return };
            let work = cx.background_executor().spawn(async move {
                let (text, note) = servers::export(&servers, with_keys)?;
                servers::save_backup(&path, &text)?;
                std::io::Result::Ok(note)
            });
            let note = work.await.unwrap_or_else(|error| format!("The file could not be saved: {error}"));
            let _ = this.update(cx, |this, cx| {
                this.note = Some(note);
                cx.notify();
            });
        })
        .detach();
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let result = cx.background_executor().spawn(async move { servers::import(&path) }).await;
            let _ = this.update(cx, |this, cx| {
                this.note = Some(match result {
                    Ok((servers, note)) => {
                        this.share_servers(servers, None, cx);
                        note
                    }
                    Err(problem) => problem,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn choices(
        &self,
        name: &'static str,
        choices: impl IntoIterator<Item = Choice>,
        last: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.global::<Look>().theme;
        let choices = choices.into_iter().enumerate().map(|(index, (text, chosen, value))| {
            button((name, index), text, chosen, theme)
                .on_click(cx.listener(move |this, _, window, cx| this.change(name, &value, window, cx)))
        });
        div().flex().flex_wrap().justify_end().gap_2().children(choices).children(last).into_any_element()
    }

    fn switch(&self, name: &'static str, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.global::<Look>().theme;
        div()
            .id(name)
            .w(ui(38.))
            .h(ui(22.))
            .p(ui(3.))
            .flex()
            .when(on, |switch| switch.justify_end())
            .rounded_full()
            .cursor_pointer()
            .bg(hsla(if on { theme.accent } else { theme.line }))
            .child(div().size(ui(16.)).rounded_full().bg(hsla(if on { theme.bg } else { theme.dim })))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.change(name, if on { "false" } else { "true" }, window, cx);
            }))
            .into_any_element()
    }
}

/// 10,000 is easier to read than 10000.
fn thousands(number: usize) -> String {
    let digits = number.to_string();
    let parts: Vec<_> = digits.as_bytes().rchunks(3).rev().map(String::from_utf8_lossy).collect();
    parts.join(",")
}

/// The number in what you typed, such as "20,000" or "20k".
fn count(text: &str) -> Option<usize> {
    let text = text.trim().to_lowercase();
    if let Some(thousands) = text.strip_suffix('k') {
        let number: f64 = thousands.trim().replace(',', ".").parse().ok()?;
        return (number >= 0. && number.is_finite()).then_some((number * 1000.).round() as usize);
    }
    text.replace([',', '.', ' ', '_', '\''], "").parse().ok()
}

/// A tiny picture of a window in that theme.
fn sample(theme: Theme) -> Div {
    let bar = |width: f32, color| div().w(ui(width)).h(ui(4.)).rounded_full().bg(hsla(color));
    div()
        .flex_1()
        .h_full()
        .flex()
        .bg(hsla(theme.bg))
        .child(
            div()
                .w(ui(26.))
                .h_full()
                .p(ui(6.))
                .flex()
                .flex_col()
                .gap(ui(5.))
                .bg(hsla(theme.side))
                .child(bar(14., theme.ink))
                .child(bar(11., theme.dim))
                .child(bar(13., theme.dim)),
        )
        .child(
            div()
                .p(ui(8.))
                .flex()
                .flex_col()
                .gap(ui(6.))
                .child(bar(30., theme.accent))
                .child(bar(44., theme.ink))
                .child(bar(24., theme.dim)),
        )
}

pub fn heading(text: &'static str, theme: Theme) -> Div {
    div().pb_1().text_size(ui(12.)).font_weight(FontWeight::SEMIBOLD).text_color(hsla(theme.dim)).child(text)
}

fn setting(label: &'static str, note: &'static str, control: AnyElement, theme: Theme) -> Div {
    div()
        .py_3()
        .flex()
        .items_center()
        .justify_between()
        .gap_6()
        .border_b_1()
        .border_color(hsla(theme.line))
        .child(div().w(ui(215.)).min_w(ui(80.)).child(label).when(!note.is_empty(), |text| {
            text.child(div().text_size(ui(12.)).text_color(hsla(theme.dim)).child(note))
        }))
        // Wide enough for a few small buttons. In a small window the label gives way.
        .child(div().flex_1().min_w(ui(110.)).flex().justify_end().child(control))
}

fn shortcuts(theme: Theme) -> AnyElement {
    let pick = |mac: &'static str, linux: &'static str| if MAC { mac } else { linux };
    let group = |name: &'static str, rows: &[(&'static str, &'static str)]| {
        div().pb_5().child(heading(name, theme)).children(rows.iter().map(|(what, keys)| {
            div()
                .py_2()
                .flex()
                .justify_between()
                .border_b_1()
                .border_color(hsla(theme.line))
                .child(*what)
                .child(div().text_color(hsla(theme.dim)).child(*keys))
        }))
    };
    div()
        .child(group(
            "Tabs",
            &[
                ("New tab", pick("⌘T", "Ctrl+Shift+T")),
                ("Close tab, or one side of it", pick("⌘W", "Ctrl+Shift+W")),
                ("Split view, or go to the other side", pick("⌘D", "Ctrl+Shift+D")),
                ("Rename tab", pick("⌘R, or double-click", "Ctrl+Shift+R, or double-click")),
                ("Move tab", "Drag it up or down"),
                ("Go to tab 1 to 8, or the last", pick("⌘1 to ⌘8, ⌘9", "Alt+1 to Alt+8, Alt+9")),
                ("Next and previous tab", pick("⌃Tab, ⌃⇧Tab", "Ctrl+Tab, Ctrl+Shift+Tab")),
            ],
        ))
        .child(group(
            "Terminal",
            &[
                ("Copy", pick("⌘C, or right-click", "Ctrl+Shift+C, or right-click")),
                ("Paste", pick("⌘V, or right-click", "Ctrl+Shift+V, or right-click")),
                ("Find", pick("⌘F", "Ctrl+Shift+F")),
                ("Next match up, down", pick("Return, ⇧Return", "Enter, Shift+Enter")),
                ("Select a word, a line", "Double-click, triple-click"),
                ("Select in a program that uses the mouse", "Hold Shift"),
                ("Clear", pick("⌘K", "Ctrl+Shift+K")),
                ("Bigger, smaller, usual text", pick("⌘+, ⌘−, ⌘0", "Ctrl +, Ctrl −, Ctrl 0")),
            ],
        ))
        .child(group(
            "Window",
            &[
                ("New window", pick("⌘N", "Ctrl+Shift+N")),
                ("Files", pick("⌘E", "Ctrl+Shift+E")),
                ("Fold the sidebar", pick("⌘B", "Ctrl+Shift+B")),
                ("Find a server and connect", pick("⌘P", "Ctrl+Shift+P")),
                ("Settings", pick("⌘,", "Ctrl+,")),
            ],
        ))
        .into_any_element()
}

fn about_text(theme: Theme, updates: [Div; 2]) -> AnyElement {
    let link = |id: &'static str, text: &'static str, url: &'static str| {
        div()
            .id(id)
            .cursor_pointer()
            .text_color(hsla(theme.accent))
            .hover(|style| style.underline())
            .child(text)
            .on_click(move |_, _, cx| cx.open_url(url))
    };
    let small = || div().text_size(ui(13.)).text_color(hsla(theme.dim));
    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(
            div()
                .flex()
                .items_center()
                .gap_4()
                .child(
                    // The picture has some empty space around it, as icons do on a Mac.
                    img(logo()).flex_none().size(ui(72.)).m(ui(-7.)),
                )
                .child(
                    div()
                        .child(
                            div()
                                .text_size(ui(18.))
                                .line_height(ui(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Byteshell"),
                        )
                        .child(small().child(concat!("Version ", env!("CARGO_PKG_VERSION")))),
                ),
        )
        .child(
            "A small terminal for Mac and Linux, with your SSH servers. No accounts, no AI and no \
             telemetry: it only connects to the servers you open, and to GitHub for a new version if \
             you want that.",
        )
        .child(div().child(heading("Updates", theme)).children(updates))
        .child(div().flex().gap_1().child("Made by Shaid Hasan Shawon ·").child(link(
            "author",
            "github.com/pyshawon",
            "https://github.com/pyshawon",
        )))
        .child(
            div()
                .child(heading("Licence", theme))
                .child(small().pb_2().child("Free and open source, under the MIT licence."))
                .child(
                    div()
                        .p_4()
                        .rounded_lg()
                        .bg(hsla(theme.side))
                        .text_size(ui(12.))
                        .line_height(ui(17.))
                        .text_color(hsla(theme.dim))
                        // The window decides where lines end.
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(LICENSE.split("\n\n").map(|part| part.trim().replace('\n', " "))),
                ),
        )
        .child(div().child(heading("Built with", theme)).child(small().child(
            "GPUI by Zed Industries and alacritty_terminal by the Alacritty project, both under the Apache \
             2.0 licence. The pictures for Claude Code, Codex, Docker and others are drawn for this app; \
             the names belong to their owners.",
        )))
        .into_any_element()
}

/// Read once, so that it is not decoded again for every frame.
fn logo() -> Arc<Image> {
    static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
        Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/icon-256.png").to_vec()))
    });
    LOGO.clone()
}

pub fn button(id: impl Into<ElementId>, text: String, chosen: bool, theme: Theme) -> Stateful<Div> {
    let active = hsla(theme.active);
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(hsla(if chosen { theme.accent } else { theme.line }))
        .when(chosen, |button| button.bg(active))
        .hover(move |style| style.bg(active))
        .cursor_pointer()
        .when(!text.is_empty(), |button| button.child(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(
            [0, 999, 1_000, 123_456, 1_000_000].map(thousands).join(" "),
            "0 999 1,000 123,456 1,000,000"
        );
        let typed = ["20,000", "20k", " 5 000 ", "20.000", "", "k", "many", "1.5k"];
        let expected = [Some(20_000), Some(20_000), Some(5_000), Some(20_000), None, None, None, Some(1_500)];
        assert_eq!(typed.map(count), expected);
    }
}
