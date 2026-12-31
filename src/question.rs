//! The questions the app asks, on Linux. A Mac has its own box for them.

use gpui::prelude::*;
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, PromptButton, PromptHandle,
    PromptLevel, PromptResponse, RenderablePromptHandle, Window, div,
};

use crate::settings::button;
use crate::theme::{hsla, ui};
use crate::view::Look;

pub struct Question {
    text: String,
    detail: Option<String>,
    answers: Vec<String>,
    focus: FocusHandle,
}

pub fn show(
    _: PromptLevel,
    text: &str,
    detail: Option<&str>,
    answers: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let question = cx.new(|cx| Question {
        text: text.into(),
        detail: detail.map(Into::into),
        answers: answers.iter().map(|answer| answer.label().to_string()).collect(),
        focus: cx.focus_handle(),
    });
    handle.with_view(question, window, cx)
}

impl Question {
    /// Enter gives the first answer and Escape cancels, as on a Mac.
    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let answer = match event.keystroke.key.as_str() {
            // Held down, it may still belong to what was typed before the question came.
            "enter" if !event.is_held => Some(0),
            "escape" if self.answers.len() == 1 => Some(0),
            "escape" => self.answers.iter().position(|answer| answer == "Cancel"),
            _ => None,
        };
        if let Some(answer) = answer {
            cx.emit(PromptResponse(answer));
        }
        cx.stop_propagation();
    }
}

impl EventEmitter<PromptResponse> for Question {}

impl Focusable for Question {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Question {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Look>().theme;
        let answers = self.answers.iter().enumerate().map(|(index, answer)| {
            button(("answer", index), answer.clone(), index == 0, theme)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(PromptResponse(index))))
        });
        let answers: Vec<_> = answers.collect();
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.35))
            .text_color(hsla(theme.ink))
            .font_family(".SystemUIFont")
            .text_size(ui(14.))
            .line_height(ui(19.))
            .child(
                div()
                    .w(ui(400.))
                    .max_w_full()
                    .max_h_full()
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .rounded_xl()
                    .border_1()
                    .border_color(hsla(theme.line))
                    .bg(hsla(theme.bg))
                    .shadow_lg()
                    .child(
                        div()
                            .id("text")
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div().flex_none().font_weight(FontWeight::SEMIBOLD).child(self.text.clone()),
                            )
                            .children(self.detail.clone().map(|detail| {
                                div().flex_none().text_size(ui(13.)).text_color(hsla(theme.dim)).child(detail)
                            })),
                    )
                    // The first answer is on the right, where the other boxes of the app have it.
                    .child(div().flex_none().pt_2().flex().flex_row_reverse().gap_2().children(answers)),
            )
    }
}
