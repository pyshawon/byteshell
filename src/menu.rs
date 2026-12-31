//! The menu that a right click opens.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{Context, Pixels, Point, Window, anchored, div, px};

use crate::Workspace;
use crate::theme::{hsla, ui};
use crate::view::Look;

type Run = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

pub struct Item {
    label: &'static str,
    keys: &'static str,
    enabled: bool,
    run: Run,
}

pub fn item(
    label: &'static str,
    keys: &'static str,
    enabled: bool,
    run: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> Item {
    Item { label, keys, enabled, run: Rc::new(run) }
}

pub struct Menu {
    at: Point<Pixels>,
    items: Vec<Item>,
}

impl Workspace {
    pub fn open_menu(&mut self, at: Point<Pixels>, items: Vec<Item>, cx: &mut Context<Self>) {
        self.menu = Some(Menu { at, items });
        cx.notify();
    }

    pub fn menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let menu = self.menu.as_ref()?;
        let theme = cx.global::<Look>().theme;
        let (active, dim) = (hsla(theme.active), hsla(theme.dim));
        let rows = menu.items.iter().enumerate().map(|(index, item)| {
            let run = item.run.clone();
            div()
                .id(("item", index))
                .h(ui(28.))
                .px_3()
                .flex()
                .items_center()
                .gap_6()
                .rounded_md()
                .child(div().flex_1().child(item.label))
                .child(div().text_size(ui(12.)).text_color(dim).child(item.keys))
                .map(|row| {
                    if !item.enabled {
                        return row.text_color(dim).opacity(0.6);
                    }
                    row.cursor_pointer().hover(move |style| style.bg(active)).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.menu = None;
                            run(this, window, cx);
                            cx.notify();
                        },
                    ))
                })
        });
        let list = div()
            .occlude()
            .min_w(ui(190.))
            .p_1()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(hsla(theme.line))
            .bg(hsla(theme.side))
            .shadow_lg()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .children(rows);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    cx.notify();
                }))
                .child(anchored().position(menu.at).snap_to_window_with_margin(px(8.)).child(list)),
        )
    }
}
