//! Type part of a server's name to connect to it.

use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, KeyDownEvent, Subscription, Window, div};

use crate::field::{FieldEvent, TextField};
use crate::servers::Server;
use crate::theme::{hsla, ui};
use crate::view::Look;

pub enum FinderEvent {
    Picked(Server),
    Close,
}

pub struct Finder {
    pub field: Entity<TextField>,
    servers: Vec<Server>,
    chosen: usize,
    _events: [Subscription; 2],
}

impl EventEmitter<FinderEvent> for Finder {}

impl Finder {
    pub fn new(servers: Vec<Server>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextField::new(String::new(), cx).in_form("Connect to…"));
        field.read(cx).focus.clone().focus(window, cx);
        let typed = cx.observe(&field, |this, _, cx| {
            this.chosen = 0;
            cx.notify();
        });
        let events = cx.subscribe(&field, |this, _, event, cx| match event {
            FieldEvent::Done => {
                if let Some(server) = this.found(cx).get(this.chosen) {
                    cx.emit(FinderEvent::Picked((*server).clone()));
                }
            }
            _ => cx.emit(FinderEvent::Close),
        });
        Self { field, servers, chosen: 0, _events: [typed, events] }
    }

    fn found(&self, cx: &Context<Self>) -> Vec<&Server> {
        let wanted = self.field.read(cx).value().unwrap_or_default().to_lowercase();
        let has = |server: &&Server| {
            format!("{} {}", server.name, server.address()).to_lowercase().contains(&wanted)
        };
        self.servers.iter().filter(has).take(8).collect()
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let count = self.found(cx).len().max(1);
        self.chosen = match event.keystroke.key.as_str() {
            "down" => (self.chosen + 1) % count,
            "up" => (self.chosen + count - 1) % count,
            _ => return,
        };
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for Finder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let active = hsla(theme.active);
        let found = self.found(cx);
        let nothing = if self.servers.is_empty() { "No servers yet." } else { "No server has that name." };
        let none = found.is_empty().then(|| div().px_3().py_2().text_color(hsla(theme.dim)).child(nothing));
        let rows = found.into_iter().enumerate().map(|(index, server)| {
            let picked = server.clone();
            div()
                .id(index)
                .h(ui(38.))
                .px_3()
                .flex()
                .items_center()
                .gap_3()
                .rounded_md()
                .cursor_pointer()
                .hover(move |style| style.bg(active))
                .when(index == self.chosen, |row| row.bg(active))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(FinderEvent::Picked(picked.clone()))))
                .child(div().flex_none().size(ui(8.)).rounded(ui(2.)).bg(hsla(theme.kind(server.kind))))
                .child(div().flex_1().min_w_0().truncate().child(server.name.clone()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(ui(12.))
                        .text_color(hsla(theme.dim))
                        .child(server.address()),
                )
        });
        div()
            .id("finder")
            .on_key_down(cx.listener(Self::on_key))
            .occlude()
            .w(ui(480.))
            .max_w_full()
            .p_2()
            .flex()
            .flex_col()
            .rounded_xl()
            .border_1()
            .border_color(hsla(theme.line))
            .bg(hsla(theme.side))
            .shadow_lg()
            .child(div().px_3().py_2().child(self.field.clone()))
            .children(rows.collect::<Vec<_>>())
            .children(none)
    }
}
