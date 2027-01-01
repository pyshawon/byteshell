//! The form for adding or changing a server.

use gpui::prelude::*;
use gpui::{
    Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, PathPromptOptions,
    Subscription, Window, div,
};

use crate::field::{FieldEvent, TextField};
use crate::servers::{self, Kind, Server};
use crate::settings::button;
use crate::theme::{hsla, ui};
use crate::view::Look;
use crate::{Clear, Copy, Paste};

pub enum FormEvent {
    /// The server, a new password and a pasted key.
    Save(Server, Option<String>, Option<String>),
    Delete(Server),
    Close,
}

pub struct ServerForm {
    pub focus: FocusHandle,
    /// As it was when the form opened. Nothing for a new one.
    pub before: Option<Server>,
    /// Chosen once, so saving again after a problem does not make a second server.
    id: String,
    pub saving: bool,
    name: Entity<TextField>,
    host: Entity<TextField>,
    user: Entity<TextField>,
    port: Entity<TextField>,
    key: Entity<TextField>,
    password: Entity<TextField>,
    with_password: bool,
    kind: Kind,
    pasted: Option<String>,
    pub problem: Option<String>,
    _events: Vec<Subscription>,
}

impl EventEmitter<FormEvent> for ServerForm {}

impl ServerForm {
    pub fn new(before: Option<Server>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let old = before.clone().unwrap_or_default();
        // One from ssh's settings becomes one of your own, which still uses those settings.
        let before = before.filter(|server| !server.from_ssh);
        let mut field =
            |text: String, hint: &'static str| cx.new(|cx| TextField::new(text, cx).in_form(hint));
        let name = field(old.name, "Shop production");
        let host = field(old.host, "shop.example.com");
        let user = field(old.user, "Same as on this computer");
        let port = field(old.port.map(|port| port.to_string()).unwrap_or_default(), "22");
        let key = field(old.key, "Usual key, a file, or paste a key here");
        let saved = before.as_ref().is_some_and(|server| server.password);
        let password =
            field(String::new(), if saved { "Saved. Type to change it" } else { "Asked each time" });
        key.update(cx, |field, _| field.takes_keys = true);
        password.update(cx, |field, _| field.hidden = true);
        let fields = [&name, &host, &user, &port, &key, &password];
        let events = fields.map(|field| cx.subscribe_in(field, window, Self::on_field));
        name.read(cx).focus.clone().focus(window, cx);
        Self {
            focus: cx.focus_handle(),
            id: before.as_ref().map_or_else(Server::new_id, |before| before.id.clone()),
            saving: false,
            before,
            name,
            host,
            user,
            port,
            key,
            password,
            with_password: old.password,
            kind: old.kind,
            pasted: None,
            problem: None,
            _events: events.into(),
        }
    }

    fn on_field(
        &mut self,
        _: &Entity<TextField>,
        event: &FieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FieldEvent::Done => self.save(cx),
            FieldEvent::Cancelled => cx.emit(FormEvent::Close),
            FieldEvent::Key(text) => self.take_key(text.clone(), window, cx),
        }
    }

    fn take_key(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if servers::is_key(&text) {
            self.pasted = Some(text);
            self.problem = None;
            // The key's field goes away, and the keyboard must not go with it.
            self.focus.focus(window, cx);
        } else if text.starts_with("PuTTY-User-Key-File") {
            self.problem = Some("This is a PuTTY key. Export it as an OpenSSH key first.".into());
        } else {
            self.problem = Some("There is no private key on the clipboard.".into());
        }
        cx.notify();
    }

    fn choose_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use".into()),
        };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                this.pasted = None;
                this.key.update(cx, |field, cx| field.set(path.to_string_lossy().into(), cx));
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        match self.server(cx) {
            Ok(server) => {
                self.saving = true;
                let password = self.password.read(cx).exact().filter(|_| self.with_password);
                let pasted = self.pasted.clone().filter(|_| !self.with_password);
                cx.emit(FormEvent::Save(server, password, pasted));
            }
            Err(problem) => {
                self.problem = Some(problem.into());
                cx.notify();
            }
        }
    }

    fn server(&self, cx: &Context<Self>) -> Result<Server, &'static str> {
        let text = |field: &Entity<TextField>| field.read(cx).value().unwrap_or_default();
        let (mut host, mut user) = (text(&self.host), text(&self.user));
        // `me@server` is how ssh writes it.
        if let Some((before, after)) = host.clone().rsplit_once('@') {
            host = after.into();
            if user.is_empty() {
                user = before.into();
            }
        }
        if host.is_empty() {
            return Err("The address is missing.");
        }
        if [&host, &user].into_iter().any(|text| text.contains(char::is_whitespace)) {
            return Err("The address and the user cannot have spaces.");
        }
        // It would start a new line in the list of servers.
        if text(&self.key).contains(char::is_control) {
            return Err("The key file has a hidden letter in its name. Rename it first.");
        }
        let port = match text(&self.port).as_str() {
            "" => None,
            port => match port.parse() {
                Ok(port) if port > 0 => Some(port),
                _ => return Err("The port must be a number from 1 to 65535."),
            },
        };
        let name = Some(text(&self.name)).filter(|name| !name.is_empty()).unwrap_or_else(|| host.clone());
        Ok(Server {
            id: self.id.clone(),
            name,
            host,
            user,
            port,
            key: text(&self.key),
            password: self.with_password,
            kind: self.kind,
            from_ssh: false,
        })
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(FormEvent::Close),
            "enter" => self.save(cx),
            "tab" if !event.keystroke.modifiers.control => {
                let mut fields = vec![&self.name, &self.host, &self.user, &self.port];
                // Only what is on screen can have the keyboard.
                if self.with_password {
                    fields.push(&self.password);
                } else if self.pasted.is_none() {
                    fields.push(&self.key);
                }
                let now = fields.iter().position(|field| field.read(cx).focus.is_focused(window));
                let next = match now {
                    Some(now) if event.keystroke.modifiers.shift => now + fields.len() - 1,
                    Some(now) => now + 1,
                    None => 0,
                };
                fields[next % fields.len()].read(cx).focus.clone().focus(window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn row(label: &'static str) -> Div {
        div().flex().items_center().gap_2().min_h(ui(30.)).child(div().flex_none().w(ui(90.)).child(label))
    }
}

impl Render for ServerForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let wide = |field: &Entity<TextField>| div().flex_1().min_w_0().child(field.clone());
        let is_new = self.before.is_none();
        let choice = |with_password: bool, label: &str| {
            let id = if with_password { "with-password" } else { "with-key" };
            button(id, label.into(), self.with_password == with_password, theme).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.with_password = with_password;
                    let field = if with_password { &this.password } else { &this.key };
                    let focus = if with_password || this.pasted.is_none() {
                        &field.read(cx).focus
                    } else {
                        &this.focus
                    };
                    focus.clone().focus(window, cx);
                    this.problem = None;
                    cx.notify();
                },
            ))
        };
        let kinds = Kind::ALL.map(|kind| {
            button(kind.name(), kind.name().into(), self.kind == kind, theme)
                .text_color(hsla(theme.kind(kind)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.kind = kind;
                    cx.notify();
                }))
        });
        let key = Self::row("Key").map(|row| match self.pasted {
            Some(_) => row.child(div().flex_1().child("Pasted key")).child(
                button("drop-key", "Remove".into(), false, theme).on_click(cx.listener(|this, _, _, cx| {
                    this.pasted = None;
                    cx.notify();
                })),
            ),
            None => row
                .child(wide(&self.key))
                .child(
                    button("choose-key", "File…".into(), false, theme)
                        .on_click(cx.listener(|this, _, window, cx| this.choose_key(window, cx))),
                )
                .child(button("paste-key", "Paste".into(), false, theme).on_click(cx.listener(
                    |this, _, window, cx| {
                        let text = cx.read_from_clipboard().and_then(|item| item.text());
                        this.take_key(text.unwrap_or_default(), window, cx);
                    },
                ))),
        });
        let note = if self.with_password {
            if cfg!(target_os = "macos") {
                "The password is kept in your Mac's Keychain."
            } else {
                "The password is kept in your system's password store."
            }
        } else {
            "A pasted key is kept in a file that only you can read."
        };
        div()
            .id("server-form")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            // These belong to the terminal, which is behind the form now.
            .on_action(|_: &Copy, _, _| {})
            .on_action(|_: &Paste, _, _| {})
            .on_action(|_: &Clear, _, _| {})
            .occlude()
            .w(ui(520.))
            .max_w_full()
            .max_h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .rounded_xl()
            .border_1()
            .border_color(hsla(theme.line))
            .bg(hsla(theme.side))
            .shadow_lg()
            .child(div().text_size(ui(16.)).font_weight(FontWeight::SEMIBOLD).child(if is_new {
                "Add server"
            } else {
                "Edit server"
            }))
            .child(Self::row("Name").child(wide(&self.name)))
            .child(Self::row("Address").child(wide(&self.host)))
            .child(Self::row("User").child(wide(&self.user)))
            .child(Self::row("Port").child(wide(&self.port)))
            .child(Self::row("Sign in with").child(choice(false, "Key")).child(choice(true, "Password")))
            .child(if self.with_password { Self::row("Password").child(wide(&self.password)) } else { key })
            .child(Self::row("Kind").flex_wrap().children(kinds))
            .child(match &self.problem {
                Some(problem) => div().text_color(hsla(theme.wait)).child(problem.clone()),
                None => div().text_size(ui(12.)).text_color(hsla(theme.dim)).child(note),
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .children(self.before.clone().map(|server| {
                        button("delete", "Delete…".into(), false, theme).on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(FormEvent::Delete(server.clone()))),
                        )
                    }))
                    .child(div().flex_1())
                    .child(
                        button("cancel", "Cancel".into(), false, theme)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Close))),
                    )
                    .child(
                        button("save", "Save".into(), true, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}
