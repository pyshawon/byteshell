//! The page in the settings with your short commands.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, KeyDownEvent, Subscription, Window, div};

use crate::Workspace;
use crate::config;
use crate::field::{FieldEvent, TextField};
use crate::icons::{self, icon};
use crate::settings::{button, heading};
use crate::theme::{hsla, ui};
use crate::view::Look;

/// The fields for another one.
pub struct NewAlias {
    name: Entity<TextField>,
    command: Entity<TextField>,
    problem: Option<&'static str>,
    _events: [Subscription; 2],
}

impl Workspace {
    pub fn open_aliases(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut field = |hint| {
            let field = cx.new(|cx| TextField::new(String::new(), cx).in_form(hint));
            let events = cx.subscribe_in(&field, window, |this, _, event, window, cx| {
                if matches!(event, FieldEvent::Done) {
                    this.add_alias(window, cx);
                }
            });
            (field, events)
        };
        let ((name, one), (command, two)) = (field("cl"), field("claude"));
        name.read(cx).focus.clone().focus(window, cx);
        self.new_alias = Some(NewAlias { name, command, problem: None, _events: [one, two] });
        cx.notify();
    }

    fn add_alias(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = &mut self.new_alias else { return };
        let (name, command) = (new.name.read(cx).value(), new.command.read(cx).value());
        let (name, command) = match (name, command) {
            (Some(name), Some(command)) if config::is_alias(&name) => (name, command),
            (Some(name), _) if !config::is_alias(&name) => {
                new.problem = Some("Use only letters, digits, and _ - . in the short command.");
                return cx.notify();
            }
            (Some(_), None) => {
                // Enter after the first field goes on to the second.
                new.command.read(cx).focus.clone().focus(window, cx);
                return cx.notify();
            }
            _ => {
                new.problem = Some("Type a short command and what it stands for.");
                return cx.notify();
            }
        };
        self.change(&format!("alias {name}"), &command, window, cx);
        // Empty again, for the next one.
        self.open_aliases(window, cx);
    }

    fn remove_alias(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        cx.global_mut::<Look>().config.aliases.retain(|(known, _)| known != name);
        cx.refresh_windows();
        if let Err(error) = config::forget(&format!("alias {name}")) {
            self.tell("The setting could not be saved", &error.to_string(), window, cx);
        }
    }

    fn on_alias_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = &mut self.new_alias else { return };
        new.problem = None;
        if event.keystroke.key != "tab" {
            return;
        }
        let name = &new.name.read(cx).focus;
        let next = if name.is_focused(window) { &new.command.read(cx).focus } else { name };
        next.clone().focus(window, cx);
        cx.stop_propagation();
    }

    pub fn aliases(&self, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.global::<Look>();
        let (theme, aliases) = (look.theme, look.config.aliases.clone());
        let (dim, active) = (hsla(theme.dim), hsla(theme.active));
        let mono = look.config.font.clone();
        let rows = aliases.into_iter().enumerate().map(|(index, (name, command))| {
            div()
                .py_2()
                .flex()
                .items_center()
                .gap_4()
                .border_b_1()
                .border_color(hsla(theme.line))
                .child(div().flex_none().w(ui(110.)).truncate().font_family(mono.clone()).child(name.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(mono.clone())
                        .text_color(dim)
                        .child(command),
                )
                .child(
                    div()
                        .id(("remove-alias", index))
                        .flex_none()
                        .p_1()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(move |style| style.bg(active))
                        .child(icon(icons::CLOSE, ui(15.), dim))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.remove_alias(&name, window, cx);
                        })),
                )
        });
        let rows: Vec<_> = rows.collect();
        let new = self.new_alias.as_ref().map(|new| {
            div()
                .py_3()
                .flex()
                .items_center()
                .gap_4()
                .capture_key_down(cx.listener(Self::on_alias_key))
                .child(div().flex_none().w(ui(110.)).child(new.name.clone()))
                .child(div().flex_1().min_w_0().child(new.command.clone()))
                .child(
                    button("add-alias", "Add".into(), true, theme)
                        .flex_none()
                        .on_click(cx.listener(|this, _, window, cx| this.add_alias(window, cx))),
                )
        });
        let problem = self.new_alias.as_ref().and_then(|new| new.problem);
        let small = || div().text_size(ui(13.)).text_color(dim);
        div()
            .flex()
            .flex_col()
            .child(heading("Short commands", theme))
            .children(rows)
            .children(new)
            .children(problem.map(|problem| small().text_color(hsla(theme.wait)).child(problem)))
            .child(small().pt_3().child(
                "Type the short one and the shell runs the long one: cl for claude, or gs for git status. \
                 They work in new tabs, in zsh and bash on this computer. Those in your own shell files \
                 stay as they are.",
            ))
            .into_any_element()
    }
}
