//! A small text field, for tab names and the prompt. Typing goes at the end; there is no cursor
//! to move.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    Bounds, Context, ElementInputHandler, EntityInputHandler, EventEmitter, FocusHandle, KeyDownEvent,
    Pixels, Point, UTF16Selection, Window, canvas, div, px,
};

use crate::theme::{hsla, ui};
use crate::view::Look;
use crate::{Clear, Copy, Paste};

pub enum FieldEvent {
    Done,
    Cancelled,
    /// Several lines were pasted into a field that takes keys.
    Key(String),
}

pub struct TextField {
    pub focus: FocusHandle,
    text: String,
    /// The old text is still selected, so typing replaces it.
    selected: bool,
    /// Text being composed by an input method, shown but not yet part of the text.
    composing: String,
    /// Shown while the field is empty.
    hint: &'static str,
    /// For passwords.
    pub hidden: bool,
    pub takes_keys: bool,
}

impl EventEmitter<FieldEvent> for TextField {}

impl TextField {
    pub fn new(text: String, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            text,
            selected: true,
            composing: String::new(),
            hint: "",
            hidden: false,
            takes_keys: false,
        }
    }

    /// One of several fields, so clicking it should not put all of its text at risk.
    pub fn in_form(self, hint: &'static str) -> Self {
        Self { selected: false, hint, ..self }
    }

    pub fn set(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text;
        cx.notify();
    }

    /// Spaces included, because a password may start or end with one.
    pub fn exact(&self) -> Option<String> {
        let text = format!("{}{}", self.text, self.composing);
        (!text.is_empty()).then_some(text)
    }

    /// The text as typed, or nothing if it was left empty.
    pub fn value(&self) -> Option<String> {
        self.exact().map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
    }

    fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.replace_selected();
        self.composing.clear();
        self.text.extend(text.chars().filter(|c| !c.is_control()));
        cx.notify();
    }

    fn replace_selected(&mut self) {
        if std::mem::take(&mut self.selected) {
            self.text.clear();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let shortcut = key.modifiers.platform || key.modifiers.control;
        match key.key.as_str() {
            "enter" => cx.emit(FieldEvent::Done),
            "escape" => cx.emit(FieldEvent::Cancelled),
            "backspace" => {
                if self.selected || shortcut {
                    self.selected = false;
                    self.text.clear();
                } else {
                    self.text.pop();
                }
                cx.notify();
            }
            // Keeps the old text, ready to be added to.
            "right" | "end" => {
                self.selected = false;
                cx.notify();
            }
            _ => match &key.key_char {
                // A held letter repeats. Otherwise macOS would offer accents instead.
                Some(text) if event.is_held && !shortcut => self.insert(text, cx),
                _ => return,
            },
        }
        cx.stop_propagation();
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let focused = self.focus.is_focused(window);
        let text = self.exact().unwrap_or_default();
        let hint =
            text.is_empty().then(|| div().min_w_0().truncate().text_color(hsla(theme.dim)).child(self.hint));
        let text = if self.hidden { "•".repeat(text.chars().count()) } else { text };
        let (field, focus) = (cx.entity(), self.focus.clone());
        let input = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, field), cx);
            },
        );
        div()
            .id("field")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    if this.takes_keys && text.trim().contains('\n') {
                        cx.emit(FieldEvent::Key(text));
                    } else {
                        this.insert(text.lines().next().unwrap_or_default(), cx);
                    }
                }
            }))
            // These belong to the terminal, which does not have the keyboard now.
            .on_action(|_: &Copy, _, _| {})
            .on_action(|_: &Clear, _, _| {})
            .on_click(|_, _, cx| cx.stop_propagation())
            .relative()
            .flex()
            .items_center()
            // The end of a long text is where the typing happens, so that end stays in view.
            .justify_end()
            .overflow_hidden()
            .border_b_1()
            .border_color(hsla(if focused { theme.accent } else { theme.line }))
            .cursor_text()
            .child(div().flex_none().when(self.selected, |text| text.bg(hsla(theme.selection))).child(text))
            .child(
                div().flex_none().w(px(1.5)).h(ui(19.)).when(focused, |caret| caret.bg(hsla(theme.accent))),
            )
            .children(hint)
            // Takes the room left over, which keeps a short text at the left.
            .child(div().flex_1())
            .child(input.absolute().size_full())
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.composing.encode_utf16().count();
        Some(UTF16Selection { range: end..end, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.composing.is_empty()).then(|| 0..self.composing.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let text = std::mem::take(&mut self.composing);
        self.text.push_str(&text);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert(text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_selected();
        self.composing = text.into();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
