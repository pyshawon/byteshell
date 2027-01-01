//! Finding text on the screen and in the history. The match you are at is the selection, so it moves
//! along with new output, and can be copied.

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::search::{RegexIter, RegexSearch};
use gpui::prelude::*;
use gpui::{App, Context, Entity, KeyDownEvent, MouseButton, Subscription, Window, div};

use super::{Look, TerminalView, selected};
use crate::field::{FieldEvent, TextField};
use crate::icons::{self, icon};
use crate::theme::{hsla, ui};

pub struct Find {
    field: Entity<TextField>,
    text: String,
    pub search: Option<RegexSearch>,
    is_found: bool,
    _events: [Subscription; 2],
}

/// Small and capital letters are the same, unless you type a capital one.
fn search(text: &str) -> Option<RegexSearch> {
    let mut plain = String::new();
    for c in text.chars() {
        // With a backslash, these two would mean the start and end of a word.
        if c.is_ascii_punctuation() && !matches!(c, '<' | '>') {
            plain.push('\\');
        }
        plain.push(c);
    }
    if plain.is_empty() { None } else { RegexSearch::new(&plain).ok() }
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    /// The match you are at, or else the next one up.
    Stay,
    Up,
    Down,
}

/// Selects the next match, and after the last one the first again. Gives its line.
fn step<T: EventListener>(screen: &mut Term<T>, search: &mut RegexSearch, step: Step) -> Option<Line> {
    let now = screen.selection.as_ref().and_then(|selection| selection.to_range(screen));
    let direction = if step == Step::Down { Direction::Right } else { Direction::Left };
    let from = match now {
        Some(now) => match step {
            Step::Stay => now.start,
            Step::Up => now.start.sub(screen, Boundary::None, 1),
            Step::Down => now.start.add(screen, Boundary::None, 1),
        },
        None => {
            let shown = screen.grid().display_offset() as i32;
            Point::new(Line(screen.screen_lines() as i32 - 1 - shown), screen.last_column())
        }
    };
    let found = screen.search_next(search, from, direction, Side::Left, None);
    screen.selection = found.as_ref().map(|found| {
        let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        selection.update(*found.end(), Side::Right);
        selection
    });
    found.map(|found| found.start().line)
}

/// The matches in these lines.
pub fn matches<T>(screen: &Term<T>, search: &mut RegexSearch, from: i32, to: i32) -> Vec<(Point, Point)> {
    let from = Line(from).max(screen.topmost_line());
    let to = Line(to).min(screen.bottommost_line());
    if from > to {
        return Vec::new();
    }
    let (start, end) = (Point::new(from, Column(0)), Point::new(to, screen.last_column()));
    let mut found: Vec<(Point, Point)> = Vec::new();
    for next in RegexIter::new(start, end, Direction::Right, screen, search) {
        // A wide letter at the very end makes the search miss it, and then it starts over without end.
        if *next.start() > end || found.last().is_some_and(|last| *next.start() <= last.0) {
            break;
        }
        found.push((*next.start(), *next.end()));
    }
    found
}

impl TerminalView {
    /// Opens the search, with the text you have selected if it is on one line.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = selected(&self.session.screen.lock());
        let selected = selected.filter(|text| !text.trim().is_empty() && !text.trim_end().contains('\n'));
        // The match you were at is selected too. It may have capitals that you did not type.
        let selected = selected.filter(|text| text.to_lowercase() != self.searched.to_lowercase());
        let text = selected.unwrap_or_else(|| self.searched.clone());
        let field = cx.new(|cx| TextField::new(text.trim_end().to_string(), cx));
        field.read(cx).focus.clone().focus(window, cx);
        let typed = cx.observe(&field, |this, field, cx| {
            let text = field.read(cx).exact().unwrap_or_default();
            if let Some(find) = this.find.as_mut().filter(|find| find.text != text) {
                // What was not there is not there with more letters either. That saves time in a long history.
                let is_hopeless = !find.is_found && find.search.is_some() && text.starts_with(&find.text);
                this.searched = text.clone();
                (find.search, find.text) = (search(&text), text);
                if !is_hopeless {
                    this.find_step(Step::Stay, cx);
                }
            }
        });
        let closed = cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            if matches!(event, FieldEvent::Cancelled) {
                this.close_find(window, cx);
            }
        });
        let text = field.read(cx).exact().unwrap_or_default();
        self.searched = text.clone();
        let find = Find { field, search: search(&text), text, is_found: false, _events: [typed, closed] };
        self.find = Some(find);
        self.find_step(Step::Stay, cx);
    }

    /// The search field has the keyboard.
    pub fn is_searching(&self, window: &Window, cx: &App) -> bool {
        self.find.as_ref().is_some_and(|find| find.field.read(cx).focus.is_focused(window))
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn find_step(&mut self, to: Step, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else { return };
        cx.notify();
        let mut screen = self.session.screen.lock();
        let Some(search) = find.search.as_mut() else {
            screen.selection = None;
            return;
        };
        let line = step(&mut screen, search, to);
        let (shown, rows) = (screen.grid().display_offset() as i32, screen.screen_lines() as i32);
        drop(screen);
        find.is_found = line.is_some();
        let (Some(Line(line)), Some(layout)) = (line, self.layout) else { return };
        // The rows you type on may cover it.
        let covered = self.pinned(cx).map_or(0, |pinned| pinned.rows as i32 + 1);
        if !(1..rows - covered).contains(&(line + shown)) {
            let height = layout.cell.height;
            self.scroll_to(height * (rows / 3 - line).max(0) as f32, height, cx);
        }
    }

    fn on_find_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let held = event.keystroke.modifiers;
        let step = match event.keystroke.key.as_str() {
            "enter" | "g" if held.shift && (event.keystroke.key == "enter" || held.secondary(cx)) => {
                Step::Down
            }
            "g" if !held.secondary(cx) => return,
            "enter" | "up" | "g" => Step::Up,
            "down" => Step::Down,
            "escape" => {
                self.close_find(window, cx);
                return cx.stop_propagation();
            }
            _ => return,
        };
        self.find_step(step, cx);
        cx.stop_propagation();
    }

    pub fn find_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let find = self.find.as_ref()?;
        let theme = cx.global::<Look>().theme;
        let (dim, active) = (hsla(theme.dim), hsla(theme.active));
        let button = |id: &'static str, picture| {
            div()
                .id(id)
                .flex_none()
                .p(ui(4.))
                .rounded_md()
                .cursor_pointer()
                .hover(move |style| style.bg(active))
                .child(icon(picture, ui(15.), dim))
        };
        let nothing = find.search.is_some() && !find.is_found;
        Some(
            div().id("find").absolute().top_0().right(ui(20.)).left_0().flex().justify_end().child(
                div()
                    .occlude()
                    .cursor_default()
                    .w(ui(330.))
                    .max_w_full()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(hsla(theme.line))
                    .bg(hsla(theme.side))
                    .shadow_md()
                    .capture_key_down(cx.listener(Self::on_find_key))
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .child(div().flex_1().min_w_0().mr_1().child(find.field.clone()))
                    .when(nothing, |bar| {
                        let note = div().flex_none().text_size(ui(12.)).text_color(hsla(theme.wait));
                        bar.child(note.child("Not found"))
                    })
                    .child(
                        button("find-up", icons::UP)
                            .on_click(cx.listener(|this, _, _, cx| this.find_step(Step::Up, cx))),
                    )
                    .child(
                        button("find-down", icons::DOWN)
                            .on_click(cx.listener(|this, _, _, cx| this.find_step(Step::Down, cx))),
                    )
                    .child(
                        button("find-close", icons::CLOSE)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                    ),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Size;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    fn screen(text: &str) -> Term<VoidListener> {
        let size = Size { columns: 20, rows: 4, ..Default::default() };
        let mut screen = Term::new(Config::default(), &size, VoidListener);
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(&mut screen, text.as_bytes());
        screen
    }

    #[test]
    fn steps_through_the_history() {
        let mut screen = screen("a.b one\r\naxb\r\nA.B two\r\n\r\n\r\n\r\n\r\nthree a.b");
        let mut wanted = search("a.b").unwrap();
        let mut go = |to| step(&mut screen, &mut wanted, to).unwrap().0;
        // The last one first, then up, and round again.
        assert_eq!([go(Step::Stay), go(Step::Stay), go(Step::Up), go(Step::Up)], [3, 3, -2, -4]);
        assert_eq!([go(Step::Up), go(Step::Down), go(Step::Down)], [3, -4, -2]);
        assert_eq!(screen.selection_to_string().as_deref(), Some("A.B"));
        assert!(step(&mut screen, &mut search("a.B").unwrap(), Step::Up).is_none());
        assert!(screen.selection.is_none());
    }

    /// The library's own search starts over again and again here.
    #[test]
    fn ends_at_a_wide_letter_that_did_not_fit() {
        let screen = screen(&format!("P\r\n\r\n\r\n{}界", "x".repeat(19)));
        let at = (0..3).find(|&line| screen.grid()[Line(line)][Column(0)].c == 'x').unwrap();
        for (from, to) in [(-9, at), (at, at), (-9, 9), (at + 1, 9)] {
            assert!(matches(&screen, &mut search("界").unwrap(), from, to).len() <= 1);
        }
        assert_eq!(matches(&screen, &mut search("x").unwrap(), -9, at).len(), 19);
        // Copying up to the empty cell takes the letter that stands for it.
        let mut screen = screen;
        let mut row = Selection::new(SelectionType::Simple, Point::new(Line(at), Column(0)), Side::Left);
        row.update(Point::new(Line(at), Column(19)), Side::Right);
        screen.selection = Some(row);
        assert_eq!(selected(&screen), Some("x".repeat(19) + "界"));
    }

    #[test]
    fn any_text_is_plain_text() {
        let text = r"\w+(a|b)[^c]{2}$#&~/é";
        let mut screen = screen(text);
        assert_eq!(step(&mut screen, &mut search(text).unwrap(), Step::Stay), Some(Line(0)));
        assert_eq!(matches(&screen, &mut search("w").unwrap(), -50, 50).len(), 1);
        for sign in "<>-,;:!?'\"@#%&_=`~".chars().map(String::from) {
            assert!(search(&format!("a{sign}")).is_some(), "{sign}");
        }
        assert!(search("").is_none());
    }
}
