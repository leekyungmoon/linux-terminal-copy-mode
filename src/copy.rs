//! Copy mode: a cursor and a selection over a frozen picture of the screen
//! and its scrollback. Keys follow iTerm2's Copy Mode and tmux's vi keys.

use crate::config::Config;
use crate::input::Key;
use crate::term::cell::{Cell, Row};
use crate::term::State;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SelMode {
    Char,
    Line,
    Block,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Continue,
    Exit,
    Copy(String),
    /// Bytes that were not a key (an answer from the terminal): they go on
    /// to the child.
    Forward(Vec<u8>),
}

enum Pending {
    None,
    /// f, F, t or T: waiting for the character to jump to.
    Jump(char),
    Search { forward: bool, text: String },
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Blank,
    Word,
    Punct,
}

fn class(c: char, big: bool) -> Class {
    if c == ' ' || c == '\0' || c == '\t' {
        Class::Blank
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

type Pos = (usize, usize);

pub struct CopyMode {
    /// The rows of the screen when copy mode began.
    screen: Vec<Row>,
    /// Scrollback lines above them (none on the alternate screen).
    sb_len: usize,
    pub cols: usize,
    pub rows: usize,
    /// First line shown.
    top: usize,
    cy: usize,
    cx: usize,
    /// Column the cursor returns to when moving up and down.
    want: usize,
    /// Selection mode and where it was started.
    sel: Option<(SelMode, Pos)>,
    count: usize,
    pending: Pending,
    last_search: Option<(String, bool)>,
    last_jump: Option<(char, char)>,
    message: Option<String>,
}

impl CopyMode {
    pub fn new(st: &State) -> CopyMode {
        let sb_len = if st.on_alt { 0 } else { st.sb.len() };
        let cx = st.cur.col.min(st.cols - 1);
        CopyMode {
            screen: st.grid().iter().cloned().collect(),
            sb_len,
            cols: st.cols,
            rows: st.rows,
            top: sb_len,
            cy: sb_len + st.cur.row.min(st.rows - 1),
            cx,
            want: cx,
            sel: None,
            count: 0,
            pending: Pending::None,
            last_search: None,
            last_jump: None,
            message: None,
        }
    }

    /// The terminal changed size: take a new picture and stay as close to
    /// where the cursor was, counted from the bottom.
    pub fn resized(&mut self, st: &State) {
        let from_bottom = self.total().saturating_sub(self.cy);
        let view_from_bottom = self.total().saturating_sub(self.top);
        self.sb_len = if st.on_alt { 0 } else { st.sb.len() };
        self.screen = st.grid().iter().cloned().collect();
        self.cols = st.cols;
        self.rows = st.rows;
        self.cy = self.total().saturating_sub(from_bottom.max(1));
        self.top = self.total().saturating_sub(view_from_bottom.max(self.rows));
        self.sel = None;
        self.pending = Pending::None;
        self.cx = self.cx.min(self.max_cx(st, self.cy));
        self.want = self.cx;
        self.scroll_into_view();
    }

    fn total(&self) -> usize {
        self.sb_len + self.screen.len()
    }

    fn row(&self, st: &State, i: usize) -> Row {
        if i < self.sb_len {
            st.sb.get(i)
        } else {
            self.screen[i - self.sb_len].clone()
        }
    }

    fn is_prompt(&self, st: &State, i: usize) -> bool {
        if i < self.sb_len {
            st.sb.is_prompt(i)
        } else {
            self.screen[i - self.sb_len].prompt
        }
    }

    fn len(&self, st: &State, i: usize) -> usize {
        self.row(st, i).copy_len().min(self.cols)
    }

    /// The rightmost place for the cursor on a line: just past its text.
    fn max_cx(&self, st: &State, i: usize) -> usize {
        self.len(st, i).min(self.cols - 1)
    }

    /// Never rest on the second half of a wide character.
    fn snap(&self, st: &State, (line, col): Pos) -> usize {
        let row = self.row(st, line);
        if col > 0 && col < row.cells.len() && row.cells[col].width == 0 {
            col - 1
        } else {
            col
        }
    }

    fn scroll_into_view(&mut self) {
        let max_top = self.total().saturating_sub(self.rows);
        if self.cy < self.top {
            self.top = self.cy;
        } else if self.cy >= self.top + self.rows {
            self.top = self.cy + 1 - self.rows;
        }
        self.top = self.top.min(max_top);
    }

    // --- positions in reading order ---------------------------------------

    fn class_at(&self, st: &State, (line, col): Pos, big: bool) -> Class {
        let row = self.row(st, line);
        if col >= row.copy_len() {
            Class::Blank
        } else {
            class(row.cells[col].ch(), big)
        }
    }

    /// The next position. The end of a line that did not wrap is a position
    /// of its own (a blank); a wrapped line runs straight into the next row.
    fn next_pos(&self, st: &State, (line, col): Pos) -> Option<Pos> {
        let row = self.row(st, line);
        let len = row.copy_len().min(self.cols);
        let step = if col < row.cells.len() && row.cells[col].width == 2 { 2 } else { 1 };
        if col + step < len {
            return Some((line, col + step));
        }
        if col < len && !row.wrapped {
            return Some((line, len));
        }
        (line + 1 < self.total()).then_some((line + 1, 0))
    }

    fn prev_pos(&self, st: &State, (line, col): Pos) -> Option<Pos> {
        if col > 0 {
            let len = self.len(st, line);
            let col = (col - 1).min(len);
            return Some((line, self.snap(st, (line, col))));
        }
        if line == 0 {
            return None;
        }
        let above = self.row(st, line - 1);
        let len = above.copy_len().min(self.cols);
        let col = if above.wrapped { len.saturating_sub(1) } else { len };
        Some((line - 1, self.snap(st, (line - 1, col))))
    }

    fn is_empty_line(&self, st: &State, (line, col): Pos) -> bool {
        col == 0 && self.row(st, line).copy_len() == 0
    }

    fn next_word(&self, st: &State, big: bool) -> Pos {
        let start = (self.cy, self.cx);
        let mut p = start;
        let c0 = self.class_at(st, p, big);
        if c0 != Class::Blank {
            loop {
                match self.next_pos(st, p) {
                    Some(n) => p = n,
                    None => return p,
                }
                if self.class_at(st, p, big) != c0 {
                    break;
                }
            }
        }
        while self.class_at(st, p, big) == Class::Blank {
            if p != start && self.is_empty_line(st, p) {
                break;
            }
            match self.next_pos(st, p) {
                Some(n) => p = n,
                None => break,
            }
        }
        p
    }

    fn prev_word(&self, st: &State, big: bool) -> Pos {
        let Some(mut p) = self.prev_pos(st, (self.cy, self.cx)) else {
            return (self.cy, self.cx);
        };
        while self.class_at(st, p, big) == Class::Blank {
            if self.is_empty_line(st, p) {
                return p;
            }
            match self.prev_pos(st, p) {
                Some(q) => p = q,
                None => return p,
            }
        }
        let c0 = self.class_at(st, p, big);
        while let Some(q) = self.prev_pos(st, p) {
            if self.class_at(st, q, big) != c0 {
                break;
            }
            p = q;
        }
        p
    }

    fn word_end(&self, st: &State, big: bool) -> Pos {
        let Some(mut p) = self.next_pos(st, (self.cy, self.cx)) else {
            return (self.cy, self.cx);
        };
        while self.class_at(st, p, big) == Class::Blank {
            match self.next_pos(st, p) {
                Some(n) => p = n,
                None => return p,
            }
        }
        let c0 = self.class_at(st, p, big);
        while let Some(q) = self.next_pos(st, p) {
            if self.class_at(st, q, big) != c0 {
                break;
            }
            p = q;
        }
        p
    }

    // --- searching ---------------------------------------------------------

    /// The whole line that row `i` is part of: its first row, its last row
    /// and every character with where it is.
    fn logical_line(&self, st: &State, i: usize) -> (usize, usize, Vec<(char, Pos)>) {
        let mut start = i;
        while start > 0 && (if start - 1 < self.sb_len { st.sb.is_wrapped(start - 1) } else { self.screen[start - 1 - self.sb_len].wrapped }) {
            start -= 1;
        }
        let mut chars = Vec::new();
        let mut end = start;
        loop {
            let row = self.row(st, end);
            let len = row.copy_len().min(self.cols);
            for col in 0..len {
                if row.cells[col].width != 0 {
                    chars.push((row.cells[col].ch(), (end, col)));
                }
            }
            if !row.wrapped || end + 1 >= self.total() {
                break;
            }
            end += 1;
        }
        (start, end, chars)
    }

    fn matches(line: &[(char, Pos)], pattern: &[char], fold: bool) -> Vec<Pos> {
        let mut found = Vec::new();
        if pattern.is_empty() || line.len() < pattern.len() {
            return found;
        }
        let same = |a: char, b: char| if fold { a.to_lowercase().eq(b.to_lowercase()) } else { a == b };
        for i in 0..=line.len() - pattern.len() {
            if pattern.iter().enumerate().all(|(k, p)| same(line[i + k].0, *p)) {
                found.push(line[i].1);
            }
        }
        found
    }

    /// The nearest match after (or before) the cursor, wrapping around.
    fn search(&self, st: &State, text: &str, forward: bool) -> Option<Pos> {
        let pattern: Vec<char> = text.chars().collect();
        // As in tmux: a pattern without capitals matches any case.
        let fold = !text.chars().any(|c| c.is_uppercase());
        let here = (self.cy, self.cx);
        let total = self.total();
        if forward {
            let (start, mut end, chars) = self.logical_line(st, self.cy);
            if let Some(p) = Self::matches(&chars, &pattern, fold).into_iter().find(|p| *p > here) {
                return Some(p);
            }
            let mut i = end + 1;
            let mut wrapped = false;
            loop {
                if i >= total {
                    if wrapped {
                        return None;
                    }
                    wrapped = true;
                    i = 0;
                }
                if wrapped && i > start {
                    return Self::matches(&chars, &pattern, fold).into_iter().find(|p| *p <= here);
                }
                let (_, e, line) = self.logical_line(st, i);
                end = e;
                if let Some(p) = Self::matches(&line, &pattern, fold).into_iter().next() {
                    if wrapped && p >= here {
                        return None;
                    }
                    return Some(p);
                }
                i = end + 1;
            }
        } else {
            let (mut start, end, chars) = self.logical_line(st, self.cy);
            if let Some(p) = Self::matches(&chars, &pattern, fold).into_iter().rev().find(|p| *p < here) {
                return Some(p);
            }
            let mut wrapped = false;
            loop {
                if start == 0 {
                    if wrapped {
                        return None;
                    }
                    wrapped = true;
                    start = total;
                }
                let (s, e, line) = self.logical_line(st, start - 1);
                if wrapped && e < end {
                    return Self::matches(&chars, &pattern, fold).into_iter().rev().find(|p| *p >= here);
                }
                if let Some(p) = Self::matches(&line, &pattern, fold).into_iter().next_back() {
                    if wrapped && p <= here {
                        return None;
                    }
                    return Some(p);
                }
                start = s;
            }
        }
    }

    fn run_search(&mut self, st: &State, text: String, forward: bool) {
        if text.is_empty() {
            return;
        }
        match self.search(st, &text, forward) {
            Some((line, col)) => {
                self.cy = line;
                self.cx = col;
                self.want = col;
            }
            None => self.message = Some(format!("no match: {text}")),
        }
        self.last_search = Some((text, forward));
    }

    fn jump(&mut self, st: &State, kind: char, target: char) {
        let row = self.row(st, self.cy);
        let len = row.copy_len().min(self.cols);
        let is = |col: usize| row.cells[col].width != 0 && row.cells[col].ch() == target;
        let found = match kind {
            'f' | 't' => (self.cx + 1..len).find(|c| is(*c)).map(|c| if kind == 't' { c.saturating_sub(1).max(self.cx) } else { c }),
            _ => (0..self.cx.min(len)).rev().find(|c| is(*c)).map(|c| if kind == 'T' { (c + 1).min(self.cx) } else { c }),
        };
        if let Some(col) = found {
            self.cx = self.snap(st, (self.cy, col));
            self.want = self.cx;
        }
    }

    // --- selection ---------------------------------------------------------

    /// The selection as (mode, first position, last position), in order.
    fn bounds(&self) -> Option<(SelMode, Pos, Pos)> {
        let (mode, anchor) = self.sel?;
        let cursor = (self.cy, self.cx);
        Some(if anchor <= cursor { (mode, anchor, cursor) } else { (mode, cursor, anchor) })
    }

    /// The columns of `line` that are selected, as a half-open range.
    fn selected_cols(&self, st: &State, line: usize) -> Option<(usize, usize)> {
        let (mode, a, b) = self.bounds()?;
        if line < a.0 || line > b.0 {
            return None;
        }
        let row = self.row(st, line);
        let len = row.copy_len().min(self.cols);
        // A wide character is selected whole.
        let end_of = |col: usize| if col < row.cells.len() && row.cells[col].width == 2 { col + 2 } else { col + 1 };
        Some(match mode {
            SelMode::Line => (0, len.max(1)),
            SelMode::Block => {
                let (lo, hi) = (a.1.min(b.1), a.1.max(b.1));
                (lo, end_of(hi).min(self.cols))
            }
            SelMode::Char => {
                let from = if line == a.0 { a.1 } else { 0 };
                let to = if line == b.0 { end_of(b.1) } else { len.max(1) };
                (from, to.max(from))
            }
        })
    }

    pub fn selection_text(&self, st: &State) -> Option<String> {
        let (mode, a, b) = self.bounds()?;
        let mut out = String::new();
        for line in a.0..=b.0 {
            let row = self.row(st, line);
            let len = row.copy_len().min(self.cols);
            let (from, to) = self.selected_cols(st, line)?;
            row.push_text(&mut out, from.min(len), to.min(len));
            let last = line == b.0;
            match mode {
                // tmux's vi mode copies whole lines with their newline.
                SelMode::Line if !row.wrapped => out.push('\n'),
                SelMode::Line => {}
                SelMode::Block if !last => out.push('\n'),
                SelMode::Block => {}
                SelMode::Char => {
                    if !last && !row.wrapped {
                        out.push('\n');
                    }
                }
            }
        }
        Some(out)
    }

    // --- keys --------------------------------------------------------------

    fn move_to(&mut self, st: &State, (line, col): Pos) {
        self.cy = line.min(self.total() - 1);
        self.cx = self.snap(st, (self.cy, col.min(self.max_cx(st, self.cy))));
        self.want = self.cx;
    }

    fn vertical(&mut self, st: &State, line: usize) {
        self.cy = line.min(self.total() - 1);
        // A block keeps its column even where the line is shorter.
        let limit = if matches!(self.sel, Some((SelMode::Block, _))) { self.cols - 1 } else { self.max_cx(st, self.cy) };
        self.cx = self.snap(st, (self.cy, self.want.min(limit)));
    }

    fn page(&mut self, st: &State, delta: isize) {
        let max_top = self.total().saturating_sub(self.rows) as isize;
        let top = (self.top as isize + delta).clamp(0, max_top);
        let moved = top - self.top as isize;
        self.top = top as usize;
        let line = if moved == 0 {
            // Nothing left to scroll: the cursor goes to the edge.
            if delta < 0 {
                self.top
            } else {
                self.total() - 1
            }
        } else {
            (self.cy as isize + moved).clamp(0, self.total() as isize - 1) as usize
        };
        self.vertical(st, line);
    }

    fn search_key(&mut self, st: &State, forward: bool, mut text: String, key: Key) {
        match key {
            Key::Enter => self.run_search(st, text, forward),
            Key::Esc | Key::Ctrl('c') | Key::Ctrl('g') => {}
            Key::Backspace => {
                if text.pop().is_some() {
                    self.pending = Pending::Search { forward, text };
                }
            }
            Key::Char(c) => {
                text.push(c);
                self.pending = Pending::Search { forward, text };
            }
            _ => self.pending = Pending::Search { forward, text },
        }
    }

    pub fn key(&mut self, st: &State, key: Key) -> Outcome {
        if let Key::Forward(bytes) = key {
            return Outcome::Forward(bytes);
        }
        self.message = None;
        match std::mem::replace(&mut self.pending, Pending::None) {
            Pending::Search { forward, text } => {
                self.search_key(st, forward, text, key);
                self.scroll_into_view();
                return Outcome::Continue;
            }
            Pending::Jump(kind) => {
                if let Key::Char(target) = key {
                    self.last_jump = Some((kind, target));
                    for _ in 0..self.count.max(1) {
                        self.jump(st, kind, target);
                    }
                }
                self.count = 0;
                return Outcome::Continue;
            }
            Pending::None => {}
        }
        match key {
            Key::Char(d @ '1'..='9') => {
                self.count = (self.count * 10 + d as usize - '0' as usize).min(100_000);
                return Outcome::Continue;
            }
            Key::Char('0') if self.count > 0 => {
                self.count = (self.count * 10).min(100_000);
                return Outcome::Continue;
            }
            _ => {}
        }
        let n = self.count.max(1);
        self.count = 0;
        let last = self.total() - 1;
        match key {
            Key::Esc | Key::Char('q') | Key::Ctrl('c') | Key::Ctrl('g') | Key::Alt('C') => return Outcome::Exit,
            Key::Char('y') | Key::Ctrl('k') | Key::Alt('c') => {
                return match self.selection_text(st) {
                    Some(text) => Outcome::Copy(text),
                    None => Outcome::Exit,
                }
            }
            // Selecting. Space and v start a selection or drop it.
            Key::Char(' ') | Key::Char('v') => {
                self.sel = match self.sel {
                    Some(_) => None,
                    None => Some((SelMode::Char, (self.cy, self.cx))),
                };
            }
            Key::Char('V') => {
                self.sel = match self.sel {
                    Some((SelMode::Line, _)) => None,
                    Some((_, anchor)) => Some((SelMode::Line, anchor)),
                    None => Some((SelMode::Line, (self.cy, self.cx))),
                };
            }
            Key::Ctrl('v') => {
                self.sel = match self.sel {
                    Some((SelMode::Block, anchor)) => Some((SelMode::Char, anchor)),
                    Some((_, anchor)) => Some((SelMode::Block, anchor)),
                    None => Some((SelMode::Block, (self.cy, self.cx))),
                };
            }
            Key::Ctrl(' ') => self.sel = None,
            Key::Char('o') => {
                if let Some((mode, anchor)) = self.sel {
                    self.sel = Some((mode, (self.cy, self.cx)));
                    self.cy = anchor.0;
                    self.cx = anchor.1;
                    self.want = self.cx;
                }
            }
            // Moving by one.
            Key::Char('h') | Key::Left | Key::Backspace => {
                for _ in 0..n {
                    if self.cx > 0 {
                        self.cx = self.snap(st, (self.cy, self.cx - 1));
                    } else if self.cy > 0 {
                        self.cy -= 1;
                        self.cx = self.max_cx(st, self.cy);
                    }
                }
                self.want = self.cx;
            }
            Key::Char('l') | Key::Right => {
                for _ in 0..n {
                    let row = self.row(st, self.cy);
                    let step = if self.cx < row.cells.len() && row.cells[self.cx].width == 2 { 2 } else { 1 };
                    // In a block selection the cursor may go past the text.
                    let block = matches!(self.sel, Some((SelMode::Block, _)));
                    let limit = if block { self.cols - 1 } else { self.max_cx(st, self.cy) };
                    if self.cx + step <= limit {
                        self.cx += step;
                    } else if !block && self.cy < last {
                        self.cy += 1;
                        self.cx = 0;
                    }
                }
                self.want = self.cx;
            }
            Key::Char('j') | Key::Down | Key::Ctrl('n') => self.vertical(st, (self.cy + n).min(last)),
            Key::Char('k') | Key::Up | Key::Ctrl('p') => self.vertical(st, self.cy.saturating_sub(n)),
            Key::Enter => {
                self.cy = (self.cy + n).min(last);
                self.cx = 0;
                self.want = 0;
            }
            // Within the line.
            Key::Char('0') | Key::Home => {
                self.cx = 0;
                self.want = 0;
            }
            Key::Char('^') | Key::Alt('m') => {
                let row = self.row(st, self.cy);
                let col = (0..row.copy_len().min(self.cols)).find(|c| !row.cells[*c].is_blank()).unwrap_or(0);
                self.move_to(st, (self.cy, col));
            }
            Key::Char('$') | Key::End => {
                self.cx = self.max_cx(st, self.cy);
                self.want = usize::MAX;
            }
            // By words.
            Key::Char('w') | Key::Tab | Key::Alt('f') | Key::AltRight => {
                for _ in 0..n {
                    let p = self.next_word(st, false);
                    self.move_to(st, p);
                }
            }
            Key::Char('W') => {
                for _ in 0..n {
                    let p = self.next_word(st, true);
                    self.move_to(st, p);
                }
            }
            Key::Char('b') | Key::ShiftTab | Key::Alt('b') | Key::AltLeft => {
                for _ in 0..n {
                    let p = self.prev_word(st, false);
                    self.move_to(st, p);
                }
            }
            Key::Char('B') => {
                for _ in 0..n {
                    let p = self.prev_word(st, true);
                    self.move_to(st, p);
                }
            }
            Key::Char('e') => {
                for _ in 0..n {
                    let p = self.word_end(st, false);
                    self.move_to(st, p);
                }
            }
            Key::Char('E') => {
                for _ in 0..n {
                    let p = self.word_end(st, true);
                    self.move_to(st, p);
                }
            }
            // Around the screen and the history.
            Key::Char('g') => self.move_to(st, (0, 0)),
            Key::Char('G') => {
                self.cy = last;
                self.cx = self.max_cx(st, last);
                self.want = self.cx;
            }
            Key::Char('H') => self.move_to(st, (self.top, 0)),
            Key::Char('M') => self.move_to(st, ((self.top + self.rows / 2).min(last), 0)),
            Key::Char('L') => self.move_to(st, ((self.top + self.rows - 1).min(last), 0)),
            Key::Ctrl('b') | Key::PageUp => self.page(st, -((self.rows.max(2) - 1) as isize) * n as isize),
            Key::Ctrl('f') | Key::PageDown => self.page(st, (self.rows.max(2) - 1) as isize * n as isize),
            Key::Ctrl('u') => self.page(st, -((self.rows / 2).max(1) as isize) * n as isize),
            Key::Ctrl('d') => self.page(st, (self.rows / 2).max(1) as isize * n as isize),
            Key::Ctrl('y') => {
                self.top = self.top.saturating_sub(n);
                if self.cy >= self.top + self.rows {
                    self.vertical(st, self.top + self.rows - 1);
                }
            }
            Key::Ctrl('e') => {
                self.top = (self.top + n).min(self.total().saturating_sub(self.rows));
                if self.cy < self.top {
                    self.vertical(st, self.top);
                }
            }
            // Prompts (iTerm2's marks).
            Key::Char('[') => {
                for _ in 0..n {
                    if let Some(line) = (0..self.cy).rev().find(|l| self.is_prompt(st, *l)) {
                        self.move_to(st, (line, 0));
                    }
                }
            }
            Key::Char(']') => {
                for _ in 0..n {
                    if let Some(line) = (self.cy + 1..=last).find(|l| self.is_prompt(st, *l)) {
                        self.move_to(st, (line, 0));
                    }
                }
            }
            Key::Char('{') => {
                for _ in 0..n {
                    let line = (0..self.cy).rev().find(|l| self.len(st, *l) == 0).unwrap_or(0);
                    self.move_to(st, (line, 0));
                }
            }
            Key::Char('}') => {
                for _ in 0..n {
                    let line = (self.cy + 1..=last).find(|l| self.len(st, *l) == 0).unwrap_or(last);
                    self.move_to(st, (line, 0));
                }
            }
            // Searching and jumping.
            Key::Char('/') => self.pending = Pending::Search { forward: true, text: String::new() },
            Key::Char('?') => self.pending = Pending::Search { forward: false, text: String::new() },
            Key::Char('n') | Key::Char('N') => {
                if let Some((text, forward)) = self.last_search.clone() {
                    let forward = forward == (key == Key::Char('n'));
                    for _ in 0..n {
                        self.run_search(st, text.clone(), forward);
                    }
                    self.last_search = Some((text, self.last_search.as_ref().map_or(true, |s| s.1) == (key == Key::Char('n'))));
                }
            }
            Key::Char(kind @ ('f' | 'F' | 't' | 'T')) => {
                self.count = n;
                self.pending = Pending::Jump(kind);
            }
            Key::Char(';') | Key::Char(',') => {
                if let Some((kind, target)) = self.last_jump {
                    let kind = if key == Key::Char(';') {
                        kind
                    } else {
                        match kind {
                            'f' => 'F',
                            'F' => 'f',
                            't' => 'T',
                            _ => 't',
                        }
                    };
                    for _ in 0..n {
                        self.jump(st, kind, target);
                    }
                }
            }
            _ => {}
        }
        self.scroll_into_view();
        Outcome::Continue
    }

    // --- drawing -----------------------------------------------------------

    /// The picture to show and where the cursor goes on it.
    pub fn frame(&self, st: &State, cfg: &Config) -> (Vec<Row>, (usize, usize)) {
        let mut out = Vec::with_capacity(self.rows);
        for r in 0..self.rows {
            let line = self.top + r;
            let mut row = if line < self.total() { self.row(st, line) } else { Row::new() };
            row.split_wide(self.cols);
            row.cells.truncate(self.cols);
            row.comb.retain(|(c, _)| (*c as usize) < self.cols);
            row.wrapped = false;
            row.prompt = false;
            if let Some((from, to)) = if line < self.total() { self.selected_cols(st, line) } else { None } {
                let to = to.min(self.cols);
                if row.cells.len() < to {
                    row.cells.resize(to, Cell::BLANK);
                }
                for cell in &mut row.cells[from.min(to)..to] {
                    cell.pen = cfg.selection;
                }
            }
            out.push(row);
        }
        // Where we are in the history, as tmux shows it.
        let place = format!("[{}/{}]", self.sb_len.saturating_sub(self.top), self.sb_len);
        self.label(&mut out[0], self.cols.saturating_sub(place.len()), &place, cfg);
        let mut cursor = (self.cy - self.top, self.cx);
        let bottom = self.rows - 1;
        match &self.pending {
            Pending::Search { forward, text } => {
                let prompt = format!("{}{}", if *forward { '/' } else { '?' }, text);
                out[bottom] = Row::new();
                let width = self.label(&mut out[bottom], 0, &prompt, cfg);
                cursor = (bottom, width.min(self.cols - 1));
            }
            _ => {
                if let Some(message) = &self.message {
                    if cursor.0 != bottom {
                        out[bottom] = Row::new();
                        self.label(&mut out[bottom], 0, message, cfg);
                    }
                }
            }
        }
        (out, cursor)
    }

    /// Write `text` into `row` from `col` in the selection colours; returns
    /// the column after it.
    fn label(&self, row: &mut Row, col: usize, text: &str, cfg: &Config) -> usize {
        let mut at = col;
        for c in text.chars() {
            let w = crate::term::cell::char_width(c);
            if w == 0 || at + w > self.cols {
                continue;
            }
            row.split_wide(at);
            row.split_wide(at + w);
            row.put(at, Cell { c, pen: cfg.selection, width: w as u8 });
            if w == 2 {
                row.put(at + 1, Cell { c: ' ', pen: cfg.selection, width: 0 });
            }
            at += w;
        }
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::Term;

    fn setup(rows: usize, cols: usize, bytes: &[u8]) -> (Term, CopyMode) {
        let mut t = Term::new(rows, cols, 1000);
        t.feed(bytes);
        let cm = CopyMode::new(&t.st);
        (t, cm)
    }

    fn keys(cm: &mut CopyMode, t: &Term, text: &str) -> Outcome {
        let mut last = Outcome::Continue;
        for c in text.chars() {
            let key = match c {
                '\x16' => Key::Ctrl('v'),
                '\r' => Key::Enter,
                c => Key::Char(c),
            };
            last = cm.key(&t.st, key);
        }
        last
    }

    #[test]
    fn starts_at_the_cursor_and_copies_characters() {
        let (t, mut cm) = setup(4, 20, b"first line\r\nsecond\r\nthird");
        assert_eq!((cm.cy, cm.cx), (2, 5));
        assert_eq!(keys(&mut cm, &t, "gv$y"), Outcome::Copy("first line".into()));
        let (t, mut cm) = setup(4, 20, b"first line\r\nsecond\r\nthird");
        assert_eq!(keys(&mut cm, &t, "gwvjy"), Outcome::Copy("line\nsecond".into()));
        // Nothing selected: y just leaves.
        let (t, mut cm) = setup(4, 20, b"x");
        assert_eq!(keys(&mut cm, &t, "y"), Outcome::Exit);
        assert_eq!(cm.key(&t.st, Key::Alt('C')), Outcome::Exit);
        assert_eq!(cm.key(&t.st, Key::Esc), Outcome::Exit);
    }

    #[test]
    fn space_and_v_toggle() {
        let (t, mut cm) = setup(2, 20, b"abc");
        keys(&mut cm, &t, " ");
        assert!(cm.sel.is_some());
        keys(&mut cm, &t, " ");
        assert!(cm.sel.is_none());
        keys(&mut cm, &t, "v");
        assert!(cm.sel.is_some());
        cm.key(&t.st, Key::Ctrl(' '));
        assert!(cm.sel.is_none());
    }

    #[test]
    fn wrapped_lines_copy_without_a_break() {
        let (t, mut cm) = setup(4, 10, b"0123456789abcdefghij\r\nnext");
        assert_eq!(keys(&mut cm, &t, "gvjj$y"), Outcome::Copy("0123456789abcdefghij\nnext".into()));
    }

    #[test]
    fn lines_and_blocks() {
        let (t, mut cm) = setup(4, 20, b"alpha one\r\nbeta two\r\ngamma three");
        assert_eq!(keys(&mut cm, &t, "gVjy"), Outcome::Copy("alpha one\nbeta two\n".into()));
        let (t, mut cm) = setup(4, 20, b"alpha one\r\nbeta two\r\ngamma three");
        assert_eq!(keys(&mut cm, &t, "g\x16jjllly"), Outcome::Copy("alph\nbeta\ngamm".into()));
        // A block reaching past short lines takes what is there.
        let (t, mut cm) = setup(4, 20, b"ab\r\nabcdef\r\na");
        assert_eq!(keys(&mut cm, &t, "gl\x16jjllly"), Outcome::Copy("b\nbcde\n".into()));
    }

    #[test]
    fn korean_and_wide_cells() {
        let (t, mut cm) = setup(3, 20, "한글 테스트 abc".as_bytes());
        // l steps over a whole character; the selection takes both cells.
        assert_eq!(keys(&mut cm, &t, "0lvly"), Outcome::Copy("글 ".into()));
        let (t, mut cm) = setup(3, 20, "한글 테스트 abc".as_bytes());
        assert_eq!(keys(&mut cm, &t, "0wvey"), Outcome::Copy("테스트".into()));
    }

    #[test]
    fn words() {
        let (t, mut cm) = setup(3, 40, b"foo.bar  baz_1 (x)\r\n\r\nlast");
        keys(&mut cm, &t, "g");
        let mut cols = Vec::new();
        for _ in 0..7 {
            keys(&mut cm, &t, "w");
            cols.push((cm.cy, cm.cx));
        }
        assert_eq!(cols, [(0, 3), (0, 4), (0, 9), (0, 15), (0, 16), (0, 17), (1, 0)]);
        keys(&mut cm, &t, "w");
        assert_eq!((cm.cy, cm.cx), (2, 0));
        keys(&mut cm, &t, "bb");
        assert_eq!((cm.cy, cm.cx), (0, 17));
        keys(&mut cm, &t, "gW");
        assert_eq!((cm.cy, cm.cx), (0, 9));
        keys(&mut cm, &t, "ge");
        assert_eq!((cm.cy, cm.cx), (0, 2));
        keys(&mut cm, &t, "3w");
        assert_eq!((cm.cy, cm.cx), (0, 9));
    }

    #[test]
    fn line_motions() {
        let (t, mut cm) = setup(3, 20, b"  indented text\r\nx");
        keys(&mut cm, &t, "g$");
        assert_eq!(cm.cx, 15);
        keys(&mut cm, &t, "^");
        assert_eq!(cm.cx, 2);
        keys(&mut cm, &t, "0");
        assert_eq!(cm.cx, 0);
        // Return goes to the start of the next line.
        keys(&mut cm, &t, "$\r");
        assert_eq!((cm.cy, cm.cx), (1, 0));
        // l at the end of a line continues on the next; h goes back.
        keys(&mut cm, &t, "g$l");
        assert_eq!((cm.cy, cm.cx), (1, 0));
        keys(&mut cm, &t, "h");
        assert_eq!((cm.cy, cm.cx), (0, 15));
        // f, t and their repeats.
        keys(&mut cm, &t, "0fd");
        assert_eq!(cm.cx, 4);
        keys(&mut cm, &t, ";");
        assert_eq!(cm.cx, 9);
        keys(&mut cm, &t, ",");
        assert_eq!(cm.cx, 4);
        keys(&mut cm, &t, "0tx");
        assert_eq!(cm.cx, 12);
    }

    #[test]
    fn history_and_paging() {
        let mut bytes = Vec::new();
        for i in 0..50 {
            bytes.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        let (t, mut cm) = setup(5, 20, &bytes);
        assert_eq!(cm.total(), 51);
        assert_eq!(cm.top, 46);
        keys(&mut cm, &t, "g");
        assert_eq!((cm.cy, cm.top), (0, 0));
        keys(&mut cm, &t, "G");
        assert_eq!((cm.cy, cm.top), (50, 46));
        cm.key(&t.st, Key::PageUp);
        assert_eq!((cm.cy, cm.top), (46, 42));
        cm.key(&t.st, Key::Ctrl('u'));
        assert_eq!((cm.cy, cm.top), (44, 40));
        keys(&mut cm, &t, "H");
        assert_eq!(cm.cy, 40);
        keys(&mut cm, &t, "L");
        assert_eq!(cm.cy, 44);
        keys(&mut cm, &t, "10k");
        assert_eq!((cm.cy, cm.top), (34, 34));
        let (frame, cursor) = cm.frame(&t.st, &Config::default());
        assert_eq!(frame[0].text(0, 7), "line 34");
        assert_eq!(cursor, (0, 0));
        assert_eq!(frame[0].text(13, 20), "[12/46]");
    }

    #[test]
    fn prompts() {
        let (t, mut cm) = setup(6, 30, b"\x1b]133;A\x07$ one\r\nout\r\n\x1b]133;A\x07$ two\r\nout\r\nout\r\n\x1b]133;A\x07$ ");
        assert_eq!(cm.cy, 5);
        keys(&mut cm, &t, "[");
        assert_eq!((cm.cy, cm.cx), (2, 0));
        keys(&mut cm, &t, "[");
        assert_eq!(cm.cy, 0);
        keys(&mut cm, &t, "[");
        assert_eq!(cm.cy, 0);
        keys(&mut cm, &t, "]]");
        assert_eq!(cm.cy, 5);
    }

    #[test]
    fn search() {
        let (t, mut cm) = setup(6, 12, b"alpha beta\r\nGamma beta delta wraps here\r\nomega");
        keys(&mut cm, &t, "g/beta\r");
        assert_eq!((cm.cy, cm.cx), (0, 6));
        keys(&mut cm, &t, "n");
        assert_eq!((cm.cy, cm.cx), (1, 6));
        // Wraps around to the first match.
        keys(&mut cm, &t, "n");
        assert_eq!((cm.cy, cm.cx), (0, 6));
        keys(&mut cm, &t, "N");
        assert_eq!((cm.cy, cm.cx), (1, 6));
        // Lower case matches any case; a capital is exact.
        keys(&mut cm, &t, "g/gamma\r");
        assert_eq!((cm.cy, cm.cx), (1, 0));
        keys(&mut cm, &t, "g/Alpha\r");
        assert_eq!((cm.cy, cm.cx), (0, 0));
        assert!(cm.message.is_some());
        // A match may run across a wrapped line.
        keys(&mut cm, &t, "g/delta wraps\r");
        assert_eq!((cm.cy, cm.cx), (1, 11));
        // Searching upward, and the prompt is drawn at the bottom.
        keys(&mut cm, &t, "G?beta");
        let (frame, cursor) = cm.frame(&t.st, &Config::default());
        assert_eq!(frame[5].text(0, 5), "?beta");
        assert_eq!(cursor, (5, 5));
        keys(&mut cm, &t, "\r");
        assert_eq!((cm.cy, cm.cx), (1, 6));
    }

    #[test]
    fn frame_highlights_the_selection() {
        let (t, mut cm) = setup(3, 10, b"abcdef\r\nghi");
        keys(&mut cm, &t, "glvj");
        let cfg = Config::default();
        let (frame, cursor) = cm.frame(&t.st, &cfg);
        assert_eq!(cursor, (1, 1));
        let marked: Vec<Vec<bool>> = frame.iter().map(|r| r.cells.iter().map(|c| c.pen == cfg.selection).collect()).collect();
        assert_eq!(marked[0][..6], [false, true, true, true, true, true]);
        assert_eq!(marked[1][..3], [true, true, false]);
    }

    #[test]
    fn alternate_screen_has_no_history() {
        let (t, mut cm) = setup(3, 10, b"a\r\nb\r\nc\r\nd\x1b[?1049h\x1b[HALT");
        assert_eq!(cm.total(), 3);
        assert_eq!(keys(&mut cm, &t, "gv$y"), Outcome::Copy("ALT".into()));
    }

    #[test]
    fn resize_keeps_the_place_from_the_bottom() {
        let mut bytes = Vec::new();
        for i in 0..30 {
            bytes.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        let (mut t, mut cm) = setup(5, 20, &bytes);
        keys(&mut cm, &t, "5kv");
        let line = cm.row(&t.st, cm.cy).text(0, 7);
        t.st.resize(8, 30);
        t.st.normalize_scrollback();
        cm.resized(&t.st);
        assert_eq!(cm.row(&t.st, cm.cy).text(0, 7), line);
        assert!(cm.sel.is_none());
        assert_eq!((cm.rows, cm.cols), (8, 30));
    }
}
