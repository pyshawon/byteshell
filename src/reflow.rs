//! Claude Code redraws only the visible rows when the window changes size. What has scrolled up keeps
//! the old width, and parts of it stay behind twice. So for a moment it is told that the window is as
//! tall as all it has written: then it writes everything again, at the new width.

use std::collections::{HashMap, HashSet};

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Grid, Row};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::Handler;

use crate::session::Size;

/// More than this takes too long, and would not fit in the history.
const MOST_ROWS: usize = 6000;

/// So many empty rows are kept in front of something new.
const MOST_BLANK: i32 = 5;

/// The end of what was there before the program started: the line you ran it with.
#[derive(Clone)]
pub struct Start {
    /// How many lines there were, up to that one. The width of the window makes no difference.
    lines: usize,
    text: String,
}

/// The screen as it was, in case the program does not write everything again.
pub struct Before {
    grid: Grid<Cell>,
    /// The rows before the program started. They are not its to write.
    above: usize,
}

type Rows = std::ops::Range<i32>;

fn letters(grid: &Grid<Cell>, line: i32) -> impl DoubleEndedIterator<Item = char> {
    let row = &grid[Line(line)];
    (0..grid.columns()).map(move |column| row[Column(column)].c)
}

fn continues(grid: &Grid<Cell>, line: i32) -> bool {
    grid[Line(line)][Column(grid.columns() - 1)].flags.contains(Flags::WRAPLINE)
}

fn is_blank(grid: &Grid<Cell>, line: i32) -> bool {
    letters(grid, line).all(|c| matches!(c, ' ' | '\0' | '\t'))
}

/// The last row with anything on it.
fn last_row(grid: &Grid<Cell>) -> i32 {
    let first = -(grid.history_size() as i32);
    (first..grid.screen_lines() as i32).rev().find(|&line| !is_blank(grid, line)).unwrap_or(first - 1)
}

/// The lines in these rows, each with its last row.
fn lines(grid: &Grid<Cell>, rows: Rows) -> Vec<(i32, String)> {
    let mut lines = Vec::new();
    let mut text = String::new();
    for line in rows {
        text.extend(letters(grid, line));
        if !continues(grid, line) {
            lines.push((line, std::mem::take(&mut text).trim().to_string()));
        }
    }
    lines
}

/// Remembers the line with the cursor, as you run it.
pub fn start<T>(screen: &Term<T>) -> Option<Start> {
    let grid = screen.grid();
    let mut found = lines(grid, screen.topmost_line().0..grid.cursor.point.line.0 + 1);
    let lines = found.len();
    found.pop().map(|(_, text)| Start { lines, text })
}

/// How many rows there are before the program. The line may have moved up since, out of a full
/// history, or it is gone because everything was cleared.
fn rows_above(grid: &Grid<Cell>, start: &Start) -> usize {
    let top = -(grid.history_size() as i32);
    let found = lines(grid, top..grid.screen_lines() as i32);
    let line = found.iter().take(start.lines).rev().find(|(_, text)| *text == start.text);
    line.map_or(0, |(row, _)| (row + 1 - top) as usize)
}

/// Sets the new size, but with room for all the program has written since `start`. Returns the size
/// to tell it, or nothing if this is not possible and only the size was set.
pub fn stretch<T: EventListener>(
    screen: &mut Term<T>,
    size: Size,
    start: &Start,
    history_limit: usize,
) -> Option<(Size, Before)> {
    screen.resize(size);
    let grid = screen.grid();
    let above = rows_above(grid, start);
    // Both counted from where the program started.
    let top = above as i32 - grid.history_size() as i32;
    let cursor = grid.cursor.point.line.0 - top;
    let written = last_row(grid) + 1 - top;
    if cursor < 0 || written <= 0 {
        return None;
    }
    // Narrower text needs more rows, and what does not get used is taken off again.
    let rows = written as usize * 3 + size.rows * 2;
    let rows = rows.min(MOST_ROWS).min((size.rows + history_limit).saturating_sub(above));
    if written as usize > rows || rows <= size.rows {
        return None;
    }
    let before = Before { grid: grid.clone(), above };

    // Growing takes rows out of the history first, so there have to be enough of them.
    let more = (above + rows).saturating_sub(screen.total_lines());
    screen.grid_mut().cursor.point.line = Line(size.rows as i32 - 1);
    for _ in 0..more {
        screen.linefeed();
    }
    let rows = screen.total_lines().saturating_sub(above);
    // A full history lost its first rows. Then it is too late to know where the program began.
    if screen.total_lines() != before.grid.total_lines() + more || rows > u16::MAX as usize {
        *screen.grid_mut() = before.grid;
        return None;
    }
    screen.resize(Size { rows, ..size });
    // Empty, so that anything on it later is new.
    let grid = screen.grid_mut();
    grid.reset_region(Line(0)..);
    grid.cursor.point.line = Line(cursor);
    Some((Size { rows, ..size }, before))
}

/// Whether the program has begun to write from the top again. Something that moves, such as a
/// spinner, only changes the last rows.
pub fn is_rewritten<T>(screen: &Term<T>, before: &Before) -> bool {
    let written = last_row(&before.grid) + 1 + before.grid.history_size() as i32 - before.above as i32;
    let rows = (written / 3).clamp(1, screen.screen_lines() as i32);
    (0..rows).any(|line| !is_blank(screen.grid(), line))
}

/// Puts the old text back after a full-screen program, which came before all was written again.
pub fn restore<T: EventListener>(screen: &mut Term<T>, before: Before, size: Size) {
    let mut grid = before.grid;
    grid.resize(true, size.rows, size.columns);
    *screen.grid_mut() = grid;
}

/// The program went on without writing everything again, or it has ended. What came since goes into the
/// old text, at the same place.
fn add<T: EventListener>(screen: &mut Term<T>, size: Size, before: Before, last: i32) {
    let grid = screen.grid();
    let (end, needs_wrap) = (grid.cursor.point, grid.cursor.input_needs_wrap);
    let rows = (0..=last).filter(|&line| !is_blank(grid, line));
    let mut new: Vec<(i32, Option<Row<Cell>>)> =
        rows.map(|line| (line, Some(grid[Line(line)].clone()))).collect();
    let is_same = new.is_empty();
    new.push((end.line.0, None));
    new.sort_by_key(|(line, _)| *line);
    screen.resize(size);
    let grid = screen.grid_mut();
    *grid = before.grid;
    if is_same {
        return;
    }
    let mut top = before.above as i32 - grid.history_size() as i32;
    let mut text_end = last_row(grid) - top;
    let bottom = size.rows as i32 - 1;
    let mut cursor = 0;
    for (line, row) in new {
        // To the program, the last row was far down. All the empty ones before it are of no use.
        top -= (line - text_end - MOST_BLANK - 1).max(0);
        text_end = text_end.max(line);
        while line + top > bottom {
            grid.scroll_up(&(Line(0)..Line(bottom + 1)), 1);
            top -= 1;
            cursor -= 1;
        }
        let Some(row) = row else {
            cursor = line + top;
            continue;
        };
        if line + top < -(grid.history_size() as i32) {
            continue;
        }
        if row[Column(0)] != Cell::default() {
            grid[Line(line + top)] = row;
            continue;
        }
        // It may have written only a part of the row, such as a counter.
        for column in (0..size.columns).map(Column).filter(|&column| row[column] != Cell::default()) {
            grid[Line(line + top)][column] = row[column].clone();
        }
    }
    grid.cursor.point = Point::new(Line(cursor.max(0)), end.column);
    grid.cursor.input_needs_wrap = needs_wrap;
}

/// Goes back to the real size. What the program did not write again stays as it was.
pub fn settle<T: EventListener>(screen: &mut Term<T>, size: Size, before: Before) {
    let last = last_row(screen.grid()).max(0);
    if !is_rewritten(screen, &before) {
        return add(screen, size, before, last);
    }
    let Some((old, new)) = kept(&before, screen.grid()) else {
        screen.resize(size);
        *screen.grid_mut() = before.grid;
        return;
    };
    let mut rows: Vec<Row<Cell>> = (new..=last).map(|line| screen.grid()[Line(line)].clone()).collect();
    let written = rows.len();
    if !old.is_empty() {
        // The program will wipe all that is visible, so the old rows have to be further up.
        rows.resize(written.max(size.rows), Row::new(size.columns));
    }
    let bottom = screen.screen_lines() as i32 - 1;
    let all = old.map(|line| before.grid[Line(line)].clone()).chain(rows);
    let grid = screen.grid_mut();
    grid.reset_region(..);
    let mut next = 0;
    for row in all {
        if next > bottom {
            grid.scroll_up(&(Line(0)..Line(bottom + 1)), 1);
            next = bottom;
        }
        grid[Line(next)] = row;
        next += 1;
    }
    grid.cursor.point.line = Line((next - 1).max(0));
    screen.resize(size);
    let end = (written.clamp(1, size.rows) - 1) as i32;
    let cursor = &mut screen.grid_mut().cursor.point.line;
    *cursor = Line(end.min(cursor.0));
}

/// Only the letters and digits of some rows. Spaces, line breaks and boxes depend on the width.
struct Text {
    letters: Vec<char>,
    /// The first row of each line, and where its letters start.
    lines: Vec<(i32, usize)>,
}

/// So many letters from the start of a line are enough to look for it.
const KEY: usize = 16;

impl Text {
    fn new(grid: &Grid<Cell>, rows: Rows) -> Self {
        let mut text = Self { letters: Vec::new(), lines: Vec::new() };
        let mut first = rows.start;
        for (last, line) in lines(grid, rows) {
            text.lines.push((first, text.letters.len()));
            text.letters.extend(line.chars().filter(|c| c.is_alphanumeric()));
            first = last + 1;
        }
        text
    }

    fn line(&self, index: usize) -> &[char] {
        let end = self.lines.get(index + 1).map_or(self.letters.len(), |line| line.1);
        &self.letters[self.lines[index].1..end]
    }

    /// Where these are, if that is in one place only.
    fn places<'a>(&'a self, keys: &HashSet<&'a [char]>) -> HashMap<&'a [char], usize> {
        let mut places = HashMap::new();
        for (at, key) in self.letters.windows(KEY).enumerate().filter(|(_, key)| keys.contains(key)) {
            places.entry(key).and_modify(|place| *place = usize::MAX).or_insert(at);
        }
        places.retain(|_, place| *place != usize::MAX);
        places
    }
}

/// Lines that are in both texts, each once and in the same order: the line in the old one, and the
/// place in the new one.
fn in_both(old: &Text, new: &Text) -> Vec<(usize, usize)> {
    let start = |index: usize| old.letters.get(old.lines[index].1..old.lines[index].1 + KEY);
    let keys: HashSet<&[char]> =
        (0..old.lines.len()).filter(|&index| old.line(index).len() >= KEY).filter_map(start).collect();
    let once = old.places(&keys);
    let found = new.places(&keys);
    let pairs: Vec<(usize, usize)> = (0..old.lines.len())
        .filter(|&index| old.line(index).len() >= KEY)
        .filter_map(|index| {
            let key = start(index).filter(|key| once.contains_key(key))?;
            Some((index, *found.get(key)?))
        })
        .collect();

    // The most of them that are in order: the longest rising sequence.
    let mut ends: Vec<usize> = Vec::new();
    let mut before = vec![None; pairs.len()];
    for (index, pair) in pairs.iter().enumerate() {
        let length = ends.partition_point(|&end| pairs[end].1 < pair.1);
        before[index] = length.checked_sub(1).map(|length| ends[length]);
        match ends.get_mut(length) {
            Some(end) => *end = index,
            None => ends.push(index),
        }
    }
    let mut chain: Vec<(usize, usize)> = std::iter::successors(ends.last().copied(), |&index| before[index])
        .map(|index| pairs[index])
        .collect();
    chain.reverse();
    chain
}

/// Which old rows to keep, and from which new row on the rest is in the new ones. Nothing if they
/// have too little in common to say.
fn kept(before: &Before, grid: &Grid<Cell>) -> Option<(Rows, i32)> {
    let top = before.above as i32 - before.grid.history_size() as i32;
    let old = Text::new(&before.grid, top..last_row(&before.grid) + 1);
    let new = Text::new(grid, 0..last_row(grid) + 1);
    let chain = in_both(&old, &new);

    // Claude Code shows more or less of a long output, depending on the width, and a table can become
    // a list. More than that means that it has forgotten something.
    let is_loss = |old: usize, new: usize| old > new + 500;
    let place = |index: usize| old.lines[index].1;

    // Where it begins now. Everything above belongs to others, or to an earlier run of it.
    let first = (0..new.lines.len()).find(|&index| new.line(index).len() >= 6)?;
    let key = |line: &'_ [char]| line[..line.len().min(KEY)].to_vec();
    // The same heading can come many times, so it is the one about as far from the next sure place.
    let (until, old_end, new_end) = match chain.first() {
        Some(&(index, at)) => (index + 1, place(index), at),
        None => (old.lines.len(), old.letters.len(), new.letters.len()),
    };
    let distance = new_end.saturating_sub(new.lines[first].1);
    let same = (0..until).filter(|&index| key(old.line(index)) == key(new.line(first)));
    let begin = same.min_by_key(|&index| (old_end - place(index)).abs_diff(distance));

    let mut points: Vec<(usize, usize)> =
        begin.map(|index| (index, new.lines[first].1)).into_iter().collect();
    points.extend(chain);
    let &(last, last_place) = points.last()?;
    if is_loss(old.letters.len() - place(last), new.letters.len() - last_place) {
        return None;
    }
    let lost = points
        .windows(2)
        .rposition(|pair| is_loss(place(pair[1].0) - place(pair[0].0), pair[1].1 - pair[0].1));
    let (index, at) = match (lost, begin) {
        (None, Some(begin)) => return Some((top..old.lines[begin].0, 0)),
        (None, None) => points[0],
        (Some(lost), _) => points[lost + 1],
    };
    let line = new.lines.partition_point(|line| line.1 <= at) - 1;
    Some((top..old.lines[index].0, new.lines[line].0))
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::Processor;

    use super::*;

    fn size(columns: usize, rows: usize) -> Size {
        Size { columns, rows, cell: (8, 16) }
    }

    fn print(screen: &mut Term<VoidListener>, text: &str) {
        let mut parser: Processor = Processor::new();
        parser.advance(screen, text.replace('\n', "\r\n").as_bytes());
    }

    fn all(screen: &Term<VoidListener>) -> Vec<String> {
        let rows = screen.topmost_line().0..screen.screen_lines() as i32;
        let text =
            |line| (0..screen.columns()).map(move |column| screen.grid()[Line(line)][Column(column)].c);
        let rows = rows.map(|line| text(line).collect::<String>().trim_end().to_string());
        rows.filter(|row| !row.is_empty()).collect()
    }

    /// Stands in for Claude Code: wipes the visible rows and writes the last of its lines there.
    fn redraw(screen: &mut Term<VoidListener>, lines: &[String]) {
        let rows = screen.screen_lines();
        print(screen, &format!("\x1b[H{}", "\x1b[2K\x1b[1B".repeat(rows)));
        print(screen, &format!("\x1b[H{}", lines[lines.len().saturating_sub(rows)..].join("\n")));
    }

    fn table(width: usize) -> Vec<String> {
        let name = |row: usize| format!("{}{row}", ["alpha", "bravo", "charlie", "delta"][row % 4]);
        let line = |row| format!("{} language number {row} ", name(row));
        (0..60).map(|row| line(row) + &"-".repeat(width - line(row).len())).collect()
    }

    /// A resize the way the app does it, with `lines` as all that the program remembers.
    fn resize(screen: &mut Term<VoidListener>, new: Size, start: &Start, lines: &[String]) {
        if let Some((_, before)) = stretch(screen, new, start, 10_000) {
            assert!(!is_rewritten(screen, &before));
            redraw(screen, lines);
            assert!(is_rewritten(screen, &before));
            settle(screen, new, before);
        }
        redraw(screen, lines);
        assert_eq!((screen.columns(), screen.screen_lines()), (new.columns, new.rows));
    }

    fn texts(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| line.to_string()).collect()
    }

    /// A screen with a program started after a few lines.
    fn started(also: &str) -> (Term<VoidListener>, Start) {
        let mut screen = Term::new(Default::default(), &size(40, 20), VoidListener);
        print(&mut screen, "before one\nbefore two\n> claude");
        let start = start(&screen).unwrap();
        print(&mut screen, "\n");
        print(&mut screen, also);
        print(&mut screen, &table(40).join("\n"));
        (screen, start)
    }

    const SIZES: [(usize, usize); 5] = [(100, 50), (40, 20), (30, 10), (100, 90), (40, 20)];

    #[test]
    fn writes_everything_again_at_the_new_width() {
        let (mut screen, start) = started("");
        for (columns, rows) in SIZES {
            resize(&mut screen, size(columns, rows), &start, &table(columns));
            let wanted = [texts(&["before one", "before two", "> claude"]), table(columns)].concat();
            assert_eq!(all(&screen), wanted, "{columns} x {rows}");
        }
    }

    #[test]
    fn keeps_what_others_wrote_first() {
        let (mut screen, start) = started("Already up to date.\n");
        for (columns, rows) in SIZES {
            resize(&mut screen, size(columns, rows), &start, &table(columns));
            let first = texts(&["before one", "before two", "> claude", "Already up to date."]);
            assert_eq!(all(&screen), [first, table(columns)].concat(), "{columns} x {rows}");
        }
    }

    #[test]
    fn keeps_what_the_program_forgot() {
        let (mut screen, start) = started("");
        for (columns, rows) in [(60, 30), (100, 50), (60, 30)] {
            // New lines come while it writes again, and the first half is no longer known.
            let mut lines = table(columns)[30..].to_vec();
            lines.push("something new".into());
            resize(&mut screen, size(columns, rows), &start, &lines);
            let names = |lines: Vec<String>| -> Vec<String> {
                lines.iter().map(|line| line.split(' ').next().unwrap().to_string()).collect()
            };
            let wanted =
                [texts(&["before one", "before two", "> claude"]), table(40), texts(&["something new"])];
            let found: Vec<String> =
                all(&screen).into_iter().filter(|line| !line.starts_with("--")).collect();
            assert_eq!(names(found), names(wanted.concat()), "{columns} x {rows}");
        }
    }

    #[test]
    fn puts_everything_back_if_nothing_was_written() {
        let (mut screen, start) = started("");
        let old = all(&screen);
        let (_, before) = stretch(&mut screen, size(60, 30), &start, 10_000).unwrap();
        // Only a spinner moved.
        print(&mut screen, "\r* thinking");
        assert!(!is_rewritten(&screen, &before));
        settle(&mut screen, size(60, 30), before);
        let now = all(&screen);
        assert_eq!(now[..old.len() - 1], old[..old.len() - 1]);
        assert_eq!(now.last().unwrap(), "* thinking");
    }

    /// Claude Code may end, or write its answer, without writing the rest again.
    #[test]
    fn keeps_what_came_without_the_rest() {
        let (mut screen, start) = started("");
        let old = all(&screen);
        let (_, before) = stretch(&mut screen, size(60, 30), &start, 10_000).unwrap();
        let new: Vec<String> = (0..40).map(|number| format!("answer {number}")).collect();
        print(&mut screen, &format!("\n{}\n$ ", new[..35].join("\n")));
        assert!(!is_rewritten(&screen, &before));
        settle(&mut screen, size(60, 30), before);
        print(&mut screen, "ls");
        let wanted: Vec<String> = old.into_iter().chain(new[..35].to_vec()).chain(["$ ls".into()]).collect();
        assert_eq!(all(&screen), wanted);
    }

    #[test]
    fn the_cursor_stays_with_its_row() {
        let (mut screen, start) = started("");
        let (_, before) = stretch(&mut screen, size(60, 30), &start, 10_000).unwrap();
        // A box to type in, with help below it.
        let help: String = (0..20).map(|number| format!("\nhelp {number}")).collect();
        print(&mut screen, &format!("\n> typing{help}\x1b[20A\x1b[9G"));
        assert!(!is_rewritten(&screen, &before));
        settle(&mut screen, size(60, 30), before);
        print(&mut screen, "!");
        assert!(all(&screen).contains(&"> typing!".to_string()));
    }

    #[test]
    fn keeps_the_rest_of_a_row_and_no_endless_space() {
        let (mut screen, start) = started("");
        let old = all(&screen);
        let (_, before) = stretch(&mut screen, size(60, 30), &start, 10_000).unwrap();
        // A counter in the middle of the row, and something in the last row of a very tall window.
        print(&mut screen, "\x1b[9G13\x1b[999;1Hbottom");
        assert!(!is_rewritten(&screen, &before));
        settle(&mut screen, size(60, 30), before);
        let now = all(&screen);
        assert_eq!(now[..old.len() - 1], old[..old.len() - 1]);
        let row = &now[old.len() - 1];
        assert!(row.starts_with(&old.last().unwrap()[..8]) && &row[8..10] == "13", "{row}");
        assert_eq!(now[old.len()..], ["bottom"]);
        let cursor = screen.grid().cursor.point.line;
        assert_eq!(screen.grid()[cursor][Column(0)].c, 'b');
        assert!(!is_blank(screen.grid(), cursor.0 - MOST_BLANK - 1));
    }

    #[test]
    fn knows_when_everything_was_cleared() {
        let (mut screen, first) = started("");
        print(&mut screen, "\x1b[H\x1b[2J\x1b[3J");
        print(&mut screen, &table(40).join("\n"));
        for (columns, rows) in SIZES {
            resize(&mut screen, size(columns, rows), &first, &table(columns));
            assert_eq!(all(&screen), table(columns), "{columns} x {rows}");
        }
    }

    #[test]
    fn keeps_what_came_between_two_runs() {
        let mut screen = Term::new(Default::default(), &size(40, 20), VoidListener);
        print(&mut screen, "> claude");
        // As if the line looked different later, or was not noticed in a shell within the shell.
        let start = Start { text: "something else".into(), ..start(&screen).unwrap() };
        let run = |count: usize| [texts(&["Claude Code v1"]), table(40)[..count].to_vec()].concat();
        let earlier =
            [texts(&["> claude"]), run(5), texts(&["> make", "linker failed badly", "> claude"])].concat();
        print(&mut screen, "\x1b[H");
        print(&mut screen, &earlier.join("\n"));
        print(&mut screen, "\n");
        print(&mut screen, &run(60).join("\n"));
        for (columns, rows) in [(60, 30), (40, 20), (60, 90)] {
            resize(&mut screen, size(columns, rows), &start, &run(60));
            assert_eq!(all(&screen), [earlier.clone(), run(60)].concat(), "{columns} x {rows}");
        }
    }

    /// A long conversation of few words, with the same headings again and again.
    fn conversation(width: usize, turns: Range<usize>) -> Vec<String> {
        const WORDS: [&str; 12] = [
            "window", "table", "this", "resize", "with", "should", "history", "again", "terminal", "of",
            "when", "a",
        ];
        let mut text = texts(&["Claude Code v2.1.358"]);
        for turn in turns {
            text.push("Bash(cargo test --all-targets)".into());
            let mut line = String::new();
            let mut random = turn as u32 + 1;
            for _ in 0..40 {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let word = WORDS[(random >> 16) as usize % 12];
                if line.len() + word.len() + 1 > width {
                    text.push(std::mem::take(&mut line).trim().into());
                }
                line += &format!("{word} ");
            }
            text.push(line.trim().into());
        }
        text
    }

    fn words(lines: &[String]) -> String {
        lines.concat().split_whitespace().collect()
    }

    #[test]
    fn keeps_a_long_conversation() {
        for forgotten in [0, 100] {
            for banner in [0, 1] {
                let mut screen = Term::new(Default::default(), &size(150, 40), VoidListener);
                print(&mut screen, "earlier work\n> claude");
                let start = start(&screen).unwrap();
                print(&mut screen, "\n");
                print(&mut screen, &conversation(150, 0..300).join("\n"));
                let old = words(&all(&screen));
                for (columns, rows) in [(160, 50), (100, 40), (150, 40), (80, 30), (150, 40)] {
                    let lines = conversation(columns, forgotten..300)[banner.min(forgotten)..].to_vec();
                    resize(&mut screen, size(columns, rows), &start, &lines);
                    let new = words(&all(&screen));
                    let place = format!("{forgotten} {banner} {columns}: {} {}", old.len(), new.len());
                    // Up to one line may be there twice where the two parts meet.
                    assert!(new.len() >= old.len() && new.len() < old.len() + 600, "{place}");
                    if forgotten == 0 {
                        assert_eq!(new, old, "{place}");
                    }
                    for turn in 0..300 {
                        assert!(
                            new.contains(&words(&conversation(9999, turn..turn + 1)[2..])),
                            "{place} {turn}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn is_not_misled_by_a_line_that_moved() {
        let moved = "Compiling regex automata syntax".to_string();
        let mut screen = Term::new(Default::default(), &size(100, 40), VoidListener);
        print(&mut screen, "> claude");
        let start = start(&screen).unwrap();
        print(&mut screen, "\n");
        print(&mut screen, &[conversation(100, 0..150), vec![moved.clone()]].concat().join("\n"));
        let old = words(&all(&screen)).len();
        let mut lines = conversation(140, 0..150);
        lines.insert(5, moved);
        resize(&mut screen, size(140, 50), &start, &lines);
        assert!(words(&all(&screen)).len() < old + 600);
    }

    #[test]
    fn notices_a_loss_before_a_table_that_became_a_list() {
        let paragraph = |n: usize| (0..45).map(|word| format!("p{n}word{word} ")).collect::<String>();
        let cells = |n: usize| [format!("Language{n}"), format!("Family{n}"), format!("Script{n}")];
        let mut screen = Term::new(Default::default(), &size(120, 40), VoidListener);
        print(&mut screen, "> claude");
        let start = start(&screen).unwrap();
        print(&mut screen, "\n");
        let banner = texts(&["Claude Code v2.1.358"]);
        let table = (0..30).map(|n| format!("│ {n} │ {} │", cells(n).join(" │ "))).collect();
        print(&mut screen, &[banner.clone(), (0..8).map(paragraph).collect(), table].concat().join("\n"));
        let list = (0..30).flat_map(|n| {
            let [name, family, script] = cells(n);
            [
                format!("Number: {n}"),
                format!("Name: {name}"),
                format!("Family: {family}"),
                format!("Script: {script}"),
            ]
        });
        resize(&mut screen, size(48, 30), &start, &[banner, list.collect()].concat());
        let new = words(&all(&screen));
        for n in 0..8 {
            assert!(new.contains(&words(&[paragraph(n)])), "{n}");
        }
        assert!(new.contains("Name:Language29"));
    }

    #[test]
    fn survives_a_full_screen_program() {
        let (mut screen, start) = started("");
        let old = all(&screen);
        let (_, before) = stretch(&mut screen, size(60, 30), &start, 10_000).unwrap();
        print(&mut screen, "\x1b[?1049h");
        screen.resize(size(60, 30));
        screen.resize(size(50, 25));
        print(&mut screen, "\x1b[?1049l");
        restore(&mut screen, before, size(50, 25));
        assert_eq!(all(&screen), old);
    }

    #[test]
    fn needs_a_history() {
        let options = alacritty_terminal::term::Config { scrolling_history: 0, ..Default::default() };
        let mut screen = Term::new(options, &size(40, 20), VoidListener);
        print(&mut screen, "> claude");
        let start = start(&screen).unwrap();
        print(&mut screen, "\nhello");
        assert!(stretch(&mut screen, size(60, 30), &start, 0).is_none());
    }
}
