//! The screen model: what the terminal is showing, kept in step with the
//! bytes the child writes. The real terminal draws those same bytes itself;
//! this copy exists so that copy mode has text to show and select.

pub mod cell;
pub mod reflow;
pub mod scrollback;

use std::collections::VecDeque;

use vte::{Params, ParamsIter, Perform};

use cell::{attr, char_width, Cell, Color, Pen, Row};
use scrollback::Scrollback;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Charset {
    #[default]
    Ascii,
    Graphics,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub pen: Pen,
    /// A character was written in the last column: the next one wraps first.
    pub pending: bool,
    pub origin: bool,
    pub charsets: [Charset; 2],
    pub shift: usize,
}

impl Default for Cursor {
    fn default() -> Cursor {
        Cursor {
            row: 0,
            col: 0,
            pen: Pen::default(),
            pending: false,
            origin: false,
            charsets: [Charset::Ascii; 2],
            shift: 0,
        }
    }
}

/// Terminal modes the child may have changed. Copy mode needs some of them
/// off while it runs and puts them back when it leaves.
#[derive(Clone, Debug, PartialEq)]
pub struct Modes {
    pub app_cursor: bool,
    pub autowrap: bool,
    pub insert: bool,
    pub newline: bool,
    pub cursor_visible: bool,
    /// Mouse reporting and encoding modes that are on (9, 1000, 1002, ...).
    pub mouse: Vec<u16>,
    pub focus: bool,
    pub alt_scroll: Option<bool>,
    pub bracketed_paste: bool,
    pub keypad_app: bool,
    pub modify_other_keys: Option<u16>,
}

impl Default for Modes {
    fn default() -> Modes {
        Modes {
            app_cursor: false,
            autowrap: true,
            insert: false,
            newline: false,
            cursor_visible: true,
            mouse: Vec::new(),
            focus: false,
            alt_scroll: None,
            bracketed_paste: false,
            keypad_app: false,
            modify_other_keys: None,
        }
    }
}

const MOUSE_MODES: [u16; 8] = [9, 1000, 1002, 1003, 1005, 1006, 1015, 1016];

#[derive(Default)]
pub struct Screen {
    pub grid: VecDeque<Row>,
    pub saved: Option<Cursor>,
    /// Kitty keyboard protocol flags; the current ones are last.
    pub kitty: Vec<u16>,
}

pub struct State {
    pub cols: usize,
    pub rows: usize,
    pub screens: [Screen; 2],
    pub on_alt: bool,
    pub cur: Cursor,
    /// Where the cursor of the screen that is not showing was left.
    parked: (usize, usize),
    /// Scroll region, both inclusive.
    pub top: usize,
    pub bot: usize,
    pub sb: Scrollback,
    /// Some scrollback rows were captured at another width.
    pub sb_mixed: bool,
    /// How many rows of the main screen exist, in VTE's sense: every row
    /// down to the lowest one touched since the screen was last cleared.
    /// VTE resizes by this, not by what the rows hold.
    pub ring_rows: usize,
    pub modes: Modes,
    tabs: Vec<bool>,
    last_char: Option<char>,
    /// DECSCUSR value the child chose, if any.
    pub cursor_style: Option<u16>,
    /// OSC 12 colour the child chose, if any.
    pub cursor_color: Option<Vec<u8>>,
}

pub struct Term {
    parser: vte::Parser,
    track: Boundary,
    pub st: State,
}

/// Plain text: handled without the escape sequence parser.
#[inline]
fn is_plain(b: u8) -> bool {
    (0x20..0x7f).contains(&b) || matches!(b, b'\r' | b'\n' | 0x08 | b'\t')
}

impl Term {
    pub fn new(rows: usize, cols: usize, history: usize) -> Term {
        Term { parser: vte::Parser::new(), track: Boundary::default(), st: State::new(rows, cols, history) }
    }

    /// Take in what the child wrote. Most of it is plain text between
    /// escape sequences; that goes straight to the screen, a run at a time,
    /// and only the rest through the parser.
    pub fn feed(&mut self, bytes: &[u8]) {
        let n = bytes.len();
        let mut i = 0;
        while i < n {
            if self.track.at_boundary() {
                let b = bytes[i];
                if (0x20..0x7f).contains(&b) {
                    let mut j = i + 1;
                    while j < n && (0x20..0x7f).contains(&bytes[j]) {
                        j += 1;
                    }
                    self.st.print_ascii(&bytes[i..j]);
                    i = j;
                    continue;
                }
                if is_plain(b) {
                    self.st.execute(b);
                    i += 1;
                    continue;
                }
            }
            let start = i;
            loop {
                self.track.feed(bytes[i]);
                i += 1;
                if i == n || (self.track.at_boundary() && is_plain(bytes[i])) {
                    break;
                }
            }
            self.parser.advance(&mut self.st, &bytes[start..i]);
        }
    }

    /// The stream stands between escape sequences and characters. Copy mode
    /// must not start in the middle of one: its own output would be read as
    /// the rest of it.
    pub fn at_boundary(&self) -> bool {
        self.track.at_boundary()
    }
}

/// Follows the bytes the child writes far enough to know whether the parser
/// is between sequences. It errs on one side only: it may say "inside" a
/// little longer than true, never "between" while a sequence is open.
#[derive(Default)]
pub struct Boundary {
    state: BState,
    utf8_left: u8,
}

#[derive(Default, PartialEq, Clone, Copy)]
enum BState {
    #[default]
    Ground,
    Esc,
    EscInter,
    Csi,
    /// OSC: runs to BEL or ST.
    Osc,
    /// DCS, APC, PM, SOS: run to ST.
    Str,
    /// ESC inside a string: `\` ends it.
    StrEsc,
}

impl Boundary {
    #[inline]
    pub fn feed(&mut self, b: u8) {
        self.state = match (self.state, b) {
            (BState::Ground, 0x1b) => {
                self.utf8_left = 0;
                BState::Esc
            }
            (BState::Ground, _) => {
                self.utf8_left = match b {
                    0xc0..=0xdf => 1,
                    0xe0..=0xef => 2,
                    0xf0..=0xf7 => 3,
                    0x80..=0xbf => self.utf8_left.saturating_sub(1),
                    _ => 0,
                };
                BState::Ground
            }
            // CAN and SUB abandon a sequence; ESC starts another.
            (BState::Esc | BState::EscInter | BState::Csi, 0x18 | 0x1a) => BState::Ground,
            (BState::Esc | BState::EscInter | BState::Csi, 0x1b) => BState::Esc,
            (BState::Esc, b'[') => BState::Csi,
            (BState::Esc, b']') => BState::Osc,
            (BState::Esc, b'P' | b'_' | b'^' | b'X') => BState::Str,
            (BState::Esc, 0x20..=0x2f) => BState::EscInter,
            (BState::Esc | BState::EscInter, 0x30..=0x7e) => BState::Ground,
            // Other controls are carried out and the sequence goes on.
            (BState::Esc, _) => BState::Esc,
            (BState::EscInter, _) => BState::EscInter,
            (BState::Csi, 0x40..=0x7e) => BState::Ground,
            (BState::Csi, _) => BState::Csi,
            (BState::Osc, 0x07) => BState::Ground,
            (BState::Osc | BState::Str, 0x18 | 0x1a) => BState::Ground,
            (BState::Osc | BState::Str, 0x1b) => BState::StrEsc,
            (BState::Osc, _) => BState::Osc,
            (BState::Str, _) => BState::Str,
            (BState::StrEsc, b'\\') => BState::Ground,
            (BState::StrEsc, 0x1b) => BState::StrEsc,
            // ESC not followed by a backslash ends the string and starts a
            // new sequence.
            (BState::StrEsc, b'[') => BState::Csi,
            (BState::StrEsc, b']') => BState::Osc,
            (BState::StrEsc, b'P' | b'_' | b'^' | b'X') => BState::Str,
            (BState::StrEsc, 0x20..=0x2f) => BState::EscInter,
            (BState::StrEsc, 0x30..=0x7e) => BState::Ground,
            (BState::StrEsc, _) => BState::Esc,
        };
    }

    #[inline]
    pub fn at_boundary(&self) -> bool {
        self.state == BState::Ground && self.utf8_left == 0
    }
}

fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|c| c % 8 == 0).collect()
}

fn graphics_or(c: char, charset: Charset) -> char {
    if charset == Charset::Graphics {
        graphics(c)
    } else {
        c
    }
}

fn graphics(c: char) -> char {
    match c {
        '_' => ' ',
        '`' => '◆',
        'a' => '▒',
        'b' => '␉',
        'c' => '␌',
        'd' => '␍',
        'e' => '␊',
        'f' => '°',
        'g' => '±',
        'h' => '␤',
        'i' => '␋',
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'o' => '⎺',
        'p' => '⎻',
        'q' => '─',
        'r' => '⎼',
        's' => '⎽',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        'y' => '≤',
        'z' => '≥',
        '{' => 'π',
        '|' => '≠',
        '}' => '£',
        '~' => '·',
        other => other,
    }
}

impl State {
    pub fn new(rows: usize, cols: usize, history: usize) -> State {
        let rows = rows.max(1);
        let cols = cols.max(1);
        let grid = || (0..rows).map(|_| Row::new()).collect::<VecDeque<Row>>();
        State {
            cols,
            rows,
            screens: [
                Screen { grid: grid(), saved: None, kitty: Vec::new() },
                Screen { grid: grid(), saved: None, kitty: Vec::new() },
            ],
            on_alt: false,
            cur: Cursor::default(),
            parked: (0, 0),
            top: 0,
            bot: rows - 1,
            sb: Scrollback::new(history),
            sb_mixed: false,
            ring_rows: 1,
            modes: Modes::default(),
            tabs: default_tabs(cols),
            last_char: None,
            cursor_style: None,
            cursor_color: None,
        }
    }

    #[inline]
    pub fn grid(&self) -> &VecDeque<Row> {
        &self.screens[self.on_alt as usize].grid
    }

    #[inline]
    fn grid_mut(&mut self) -> &mut VecDeque<Row> {
        &mut self.screens[self.on_alt as usize].grid
    }

    #[inline]
    fn row_mut(&mut self) -> &mut Row {
        let r = self.cur.row;
        &mut self.screens[self.on_alt as usize].grid[r]
    }

    /// Kitty keyboard flags in force on the active screen.
    pub fn kitty_flags(&self) -> u16 {
        self.screens[self.on_alt as usize].kitty.last().copied().unwrap_or(0)
    }

    /// The text of each visible row.
    #[cfg(test)]
    pub fn screen_text(&self) -> Vec<String> {
        self.grid().iter().map(|r| r.text(0, r.text_len())).collect()
    }

    /// Place the cursor where the real terminal reports it (start-up only).
    pub fn set_cursor(&mut self, row: usize, col: usize) {
        self.cur.row = row.min(self.rows - 1);
        self.cur.col = col.min(self.cols - 1);
        self.cur.pending = false;
    }

    // --- scrolling --------------------------------------------------------

    /// Scroll the rows `top..=bot` up. `fill` gives the new rows the current
    /// background; VTE does that for an explicit scroll but not when text
    /// merely wrapped off the bottom. Rows leaving at the top of the main
    /// screen go to the scrollback.
    fn scroll_up(&mut self, top: usize, bot: usize, n: usize, fill: bool) {
        let n = n.min(bot + 1 - top);
        let to_history = !self.on_alt && top == 0;
        let pen = if fill { self.cur.pen } else { Pen::default() };
        let cols = self.cols;
        let whole = top == 0 && bot + 1 == self.rows;
        if !self.on_alt {
            self.ring_rows = self.ring_rows.max(bot + 1);
        }
        let screen = &mut self.screens[self.on_alt as usize];
        if !whole {
            // Lines no longer continue across the edges of the region.
            if top > 0 {
                screen.grid[top - 1].wrapped = false;
            }
            screen.grid[bot].wrapped = false;
        }
        for _ in 0..n {
            let mut row = if top == 0 {
                screen.grid.pop_front().unwrap()
            } else {
                screen.grid.remove(top).unwrap()
            };
            if to_history {
                self.sb.push(&row);
            }
            row.clear(pen, cols);
            screen.grid.insert(bot, row);
        }
    }

    fn scroll_down(&mut self, top: usize, bot: usize, n: usize, fill: bool) {
        let n = n.min(bot + 1 - top);
        let pen = if fill { self.cur.pen } else { Pen::default() };
        let cols = self.cols;
        if !self.on_alt {
            self.ring_rows = self.ring_rows.max(bot + 1);
        }
        let screen = &mut self.screens[self.on_alt as usize];
        for _ in 0..n {
            let mut row = screen.grid.remove(bot).unwrap();
            row.clear(pen, cols);
            screen.grid.insert(top, row);
        }
        if top > 0 {
            screen.grid[top - 1].wrapped = false;
        } else if !self.on_alt {
            self.sb.clear_last_wrapped();
        }
        screen.grid[bot].wrapped = false;
    }

    fn cursor_down(&mut self, fill: bool) {
        if self.cur.row == self.bot {
            self.scroll_up(self.top, self.bot, 1, fill);
        } else if self.cur.row + 1 < self.rows {
            self.cur.row += 1;
        }
    }

    fn linefeed(&mut self) {
        self.cur.pending = false;
        self.cursor_down(true);
    }

    fn reverse_index(&mut self) {
        self.cur.pending = false;
        if self.cur.row == self.top {
            self.scroll_down(self.top, self.bot, 1, true);
        } else if self.cur.row > 0 {
            self.cur.row -= 1;
        }
    }

    // --- printing ---------------------------------------------------------

    fn combine(&mut self, c: char) {
        let col = self.cur.col;
        let pending = self.cur.pending;
        let row = self.row_mut();
        // The base is the cell just written: under the cursor when a wrap is
        // pending, otherwise the one before it.
        let mut base = if pending { col } else if col > 0 { col - 1 } else { return };
        if base < row.cells.len() && row.cells[base].width == 0 && base > 0 {
            base -= 1;
        }
        row.add_comb(base, c);
    }

    /// A run of printable ASCII: what `put_char` does for each, a row at a
    /// time.
    fn print_ascii(&mut self, run: &[u8]) {
        if self.modes.insert || self.cur.charsets[self.cur.shift] == Charset::Graphics {
            for &b in run {
                self.put_char(graphics_or(b as char, self.cur.charsets[self.cur.shift]), 1);
            }
            return;
        }
        let cols = self.cols;
        let mut rest = run;
        while !rest.is_empty() {
            if self.cur.pending {
                self.cur.pending = false;
                if self.modes.autowrap {
                    self.row_mut().wrapped = true;
                    self.cur.col = 0;
                    self.cursor_down(false);
                } else {
                    self.cur.col = cols - 1;
                }
            }
            let col = self.cur.col;
            let n = rest.len().min(cols - col);
            let pen = self.cur.pen;
            self.touch_row();
            self.row_mut().put_ascii(col, &rest[..n], pen);
            rest = &rest[n..];
            if col + n >= cols {
                self.cur.col = cols - 1;
                self.cur.pending = true;
            } else {
                self.cur.col = col + n;
            }
        }
        self.last_char = run.last().map(|b| *b as char);
    }

    fn put_char(&mut self, c: char, w: usize) {
        let cols = self.cols;
        if w > cols {
            return;
        }
        // `pending` is the cursor standing just past the last column.
        let at = if self.cur.pending { cols } else { self.cur.col };
        if at + w > cols {
            self.cur.pending = false;
            if self.modes.autowrap {
                self.row_mut().wrapped = true;
                self.cur.col = 0;
                self.cursor_down(false);
            } else {
                self.cur.col = cols - w;
            }
        }
        let col = self.cur.col;
        let pen = self.cur.pen;
        let insert = self.modes.insert;
        self.touch_row();
        let row = self.row_mut();
        if insert {
            row.insert_blanks(col, w, pen, cols);
        }
        // Writing over half of a wide character blanks its other half.
        row.split_wide(col);
        row.split_wide(col + w);
        row.put(col, Cell { c, pen, width: w as u8 });
        if w == 2 {
            row.put(col + 1, Cell { c: ' ', pen, width: 0 });
        }
        self.last_char = Some(c);
        if col + w >= cols {
            self.cur.col = cols - 1;
            self.cur.pending = true;
        } else {
            self.cur.col = col + w;
        }
    }

    // --- cursor movement --------------------------------------------------

    fn goto(&mut self, row: usize, col: usize) {
        let (lo, hi) = if self.cur.origin { (self.top, self.bot) } else { (0, self.rows - 1) };
        self.cur.row = (lo + row).min(hi);
        self.cur.col = col.min(self.cols - 1);
        self.cur.pending = false;
    }

    fn move_up(&mut self, n: usize) {
        let limit = if self.cur.row >= self.top { self.top } else { 0 };
        self.cur.row = self.cur.row.saturating_sub(n).max(limit);
        self.cur.pending = false;
    }

    fn move_down(&mut self, n: usize) {
        let limit = if self.cur.row <= self.bot { self.bot } else { self.rows - 1 };
        self.cur.row = (self.cur.row + n).min(limit);
        self.cur.pending = false;
    }

    fn tab_forward(&mut self, n: usize) {
        if self.cur.pending {
            return;
        }
        let from = self.cur.col;
        for _ in 0..n {
            let mut c = self.cur.col + 1;
            while c < self.cols && !self.tabs[c] {
                c += 1;
            }
            self.cur.col = c.min(self.cols - 1);
        }
        if self.cur.col != from {
            // The cells skipped over exist from now on, as in VTE.
            let to = self.cur.col;
            self.touch_row();
            let row = self.row_mut();
            if row.cells.len() < to {
                row.cells.resize(to, Cell::BLANK);
            }
        }
    }

    fn tab_backward(&mut self, n: usize) {
        for _ in 0..n {
            let mut c = self.cur.col;
            while c > 0 {
                c -= 1;
                if self.tabs[c] {
                    break;
                }
            }
            self.cur.col = c;
        }
        self.cur.pending = false;
    }

    // --- erasing ----------------------------------------------------------

    /// The cursor's row exists from now on.
    #[inline]
    fn touch_row(&mut self) {
        if !self.on_alt && self.ring_rows <= self.cur.row {
            self.ring_rows = self.cur.row + 1;
        }
    }

    fn erase_display(&mut self, mode: usize) {
        let cols = self.cols;
        let pen = self.cur.pen;
        match mode {
            0 => {
                self.cur.pending = false;
                let (row, col) = (self.cur.row, self.cur.col);
                if !self.on_alt {
                    self.ring_rows = self.rows;
                }
                let grid = self.grid_mut();
                grid[row].erase_to_end(col, pen, cols);
                grid[row].wrapped = false;
                for r in grid.iter_mut().skip(row + 1) {
                    r.clear(pen, cols);
                }
            }
            1 => {
                if !self.on_alt {
                    self.sb.clear_last_wrapped();
                }
                // Rows VTE has not created yet stay untouched.
                let existing = if self.on_alt { self.rows } else { self.ring_rows };
                let row = self.cur.row.min(existing);
                for r in self.grid_mut().iter_mut().take(row) {
                    r.erase_all(pen, cols);
                    r.wrapped = false;
                }
                self.erase_line(1);
            }
            2 => {
                self.cur.pending = false;
                if !self.on_alt {
                    // Like VTE and tmux: what was on the screen stays
                    // reachable in the scrollback.
                    let used = self.ring_rows.min(self.rows);
                    for r in self.screens[0].grid.iter().take(used) {
                        self.sb.push(r);
                    }
                    self.ring_rows = self.rows;
                }
                for r in self.grid_mut().iter_mut() {
                    r.clear(pen, cols);
                }
            }
            // The scrollback goes, whichever screen is showing.
            3 => self.sb.clear(),
            _ => {}
        }
    }

    fn erase_line(&mut self, mode: usize) {
        let cols = self.cols;
        let pen = self.cur.pen;
        if mode == 2 && !self.on_alt && self.ring_rows <= self.cur.row {
            // VTE erases a whole line only if the line exists already.
            self.cur.pending = false;
            return;
        }
        self.touch_row();
        match mode {
            0 => {
                // As in VTE: with the cursor past the last column there is
                // nothing to erase, and the pending wrap stays.
                let (col, pending) = (self.cur.col, self.cur.pending);
                let row = self.row_mut();
                row.erase_to_end(if pending { cols } else { col }, pen, cols);
                row.wrapped = false;
            }
            1 => {
                self.cur.pending = false;
                let col = self.cur.col;
                self.row_mut().erase(0, col + 1, pen, cols);
            }
            2 => {
                self.cur.pending = false;
                let row = self.row_mut();
                row.erase_all(pen, cols);
                row.wrapped = false;
            }
            _ => {}
        }
    }

    fn insert_lines(&mut self, n: usize) {
        if self.cur.row < self.top || self.cur.row > self.bot {
            return;
        }
        self.cur.col = 0;
        self.cur.pending = false;
        self.scroll_down(self.cur.row, self.bot, n, true);
    }

    fn delete_lines(&mut self, n: usize) {
        if self.cur.row < self.top || self.cur.row > self.bot {
            return;
        }
        self.cur.col = 0;
        self.cur.pending = false;
        self.scroll_up(self.cur.row, self.bot, n, true);
    }

    // --- screens and cursor state ----------------------------------------

    fn save_cursor(&mut self) {
        self.screens[self.on_alt as usize].saved = Some(self.cur.clone());
    }

    fn restore_cursor(&mut self) {
        let saved = self.screens[self.on_alt as usize].saved.clone().unwrap_or_default();
        self.cur = saved;
        self.cur.row = self.cur.row.min(self.rows - 1);
        self.cur.col = self.cur.col.min(self.cols - 1);
    }

    fn set_alt(&mut self, on: bool, clear: bool) {
        if on && clear {
            let cols = self.cols;
            for r in self.screens[1].grid.iter_mut() {
                r.clear(Pen::default(), cols);
            }
            // Clearing a screen takes the cursor back from just past the
            // last column, as ED 2 does.
            self.cur.pending = false;
        }
        // The cursor, pending wrap included, carries over to the other
        // screen, and its row exists from now on (VTE makes sure of that on
        // a switch).
        if on != self.on_alt {
            self.parked = (self.cur.row, self.cur.col);
            self.on_alt = on;
        }
        self.touch_row();
    }

    fn full_reset(&mut self) {
        let history = self.sb.limit();
        *self = State::new(self.rows, self.cols, history);
    }

    /// DECSTR, as VTE does it: modes, rendition and margins go back to
    /// their defaults, the screen and the cursor position stay, and the
    /// saved cursors become the current one.
    fn soft_reset(&mut self) {
        self.modes = Modes::default();
        self.cur.origin = false;
        self.cur.pen = Pen::default();
        self.cur.charsets = [Charset::Ascii; 2];
        self.cur.shift = 0;
        self.top = 0;
        self.bot = self.rows - 1;
        self.cursor_style = None;
        let mut parked = self.cur.clone();
        parked.row = self.parked.0.min(self.rows - 1);
        parked.col = self.parked.1.min(self.cols - 1);
        parked.pending = false;
        let active = self.on_alt as usize;
        self.screens[active].saved = Some(self.cur.clone());
        self.screens[1 - active].saved = Some(parked);
    }

    fn set_private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            1 => self.modes.app_cursor = on,
            6 => {
                self.cur.origin = on;
                self.goto(0, 0);
            }
            7 => {
                self.modes.autowrap = on;
                if !on {
                    self.cur.pending = false;
                }
            }
            25 => self.modes.cursor_visible = on,
            47 => self.set_alt(on, false),
            66 => self.modes.keypad_app = on,
            1004 => self.modes.focus = on,
            1007 => self.modes.alt_scroll = Some(on),
            1047 => {
                if !on && self.on_alt {
                    self.set_alt(true, true);
                }
                self.set_alt(on, false);
            }
            1048 => {
                if on {
                    self.save_cursor();
                } else {
                    self.restore_cursor();
                }
            }
            1049 => {
                if on {
                    self.save_cursor();
                    self.set_alt(true, true);
                } else {
                    self.set_alt(false, false);
                    self.restore_cursor();
                }
            }
            2004 => self.modes.bracketed_paste = on,
            m if MOUSE_MODES.contains(&m) => {
                self.modes.mouse.retain(|x| *x != m);
                if on {
                    self.modes.mouse.push(m);
                }
            }
            _ => {}
        }
    }

    fn sgr(&mut self, params: &Params) {
        let mut it = params.iter();
        while let Some(p) = it.next() {
            let pen = &mut self.cur.pen;
            match p[0] {
                0 => *pen = Pen::default(),
                1 => pen.flags |= attr::BOLD,
                2 => pen.flags |= attr::DIM,
                3 => pen.flags |= attr::ITALIC,
                4 => {
                    let style = if p.len() > 1 { p[1] } else { 1 };
                    pen.set_underline(style);
                }
                5 | 6 => pen.flags |= attr::BLINK,
                7 => pen.flags |= attr::INVERSE,
                8 => pen.flags |= attr::HIDDEN,
                9 => pen.flags |= attr::STRIKE,
                21 => pen.set_underline(2),
                22 => pen.flags &= !(attr::BOLD | attr::DIM),
                23 => pen.flags &= !attr::ITALIC,
                24 => pen.set_underline(0),
                25 => pen.flags &= !attr::BLINK,
                27 => pen.flags &= !attr::INVERSE,
                28 => pen.flags &= !attr::HIDDEN,
                29 => pen.flags &= !attr::STRIKE,
                53 => pen.flags |= attr::OVERLINE,
                55 => pen.flags &= !attr::OVERLINE,
                n @ 30..=37 => pen.fg = Color::Idx((n - 30) as u8),
                38 => {
                    if let Some(c) = parse_color(p, &mut it) {
                        self.cur.pen.fg = c;
                    }
                }
                39 => pen.fg = Color::Default,
                n @ 40..=47 => pen.bg = Color::Idx((n - 40) as u8),
                48 => {
                    if let Some(c) = parse_color(p, &mut it) {
                        self.cur.pen.bg = c;
                    }
                }
                49 => pen.bg = Color::Default,
                58 => {
                    // Underline colour: parsed so its arguments are not
                    // mistaken for other attributes, then dropped.
                    let _ = parse_color(p, &mut it);
                }
                n @ 90..=97 => pen.fg = Color::Idx((n - 90 + 8) as u8),
                n @ 100..=107 => pen.bg = Color::Idx((n - 100 + 8) as u8),
                _ => {}
            }
        }
    }
}

fn parse_color(p: &[u16], it: &mut ParamsIter<'_>) -> Option<Color> {
    let byte = |v: u16| v.min(255) as u8;
    if p.len() > 1 {
        // Colon form: 38:5:n, 38:2:r:g:b or 38:2::r:g:b.
        return match p[1] {
            5 if p.len() > 2 => Some(Color::Idx(byte(p[2]))),
            2 if p.len() >= 6 => Some(Color::Rgb(byte(p[3]), byte(p[4]), byte(p[5]))),
            2 if p.len() == 5 => Some(Color::Rgb(byte(p[2]), byte(p[3]), byte(p[4]))),
            _ => None,
        };
    }
    match it.next()?[0] {
        5 => Some(Color::Idx(byte(it.next()?[0]))),
        2 => {
            let r = byte(it.next()?[0]);
            let g = byte(it.next()?[0]);
            let b = byte(it.next()?[0]);
            Some(Color::Rgb(r, g, b))
        }
        _ => None,
    }
}

impl Perform for State {
    #[inline]
    fn print(&mut self, c: char) {
        if (c as u32) < 0x7f {
            let c = if self.cur.charsets[self.cur.shift] == Charset::Graphics { graphics(c) } else { c };
            self.put_char(c, 1);
            return;
        }
        match char_width(c) {
            0 => self.combine(c),
            w => self.put_char(c, w),
        }
    }

    fn execute(&mut self, byte: u8) {
        self.last_char = None;
        match byte {
            0x08 => {
                self.cur.col = self.cur.col.saturating_sub(1);
                self.cur.pending = false;
            }
            0x09 => self.tab_forward(1),
            0x0a..=0x0c => {
                if self.modes.newline {
                    self.cur.col = 0;
                }
                self.linefeed();
            }
            0x0d => {
                self.cur.col = 0;
                self.cur.pending = false;
            }
            0x0e => self.cur.shift = 1,
            0x0f => self.cur.shift = 0,
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        match params.first().copied() {
            Some(b"133") => {
                if params.get(1).map_or(false, |p| p.first() == Some(&b'A')) {
                    self.row_mut().prompt = true;
                }
            }
            Some(b"12") => {
                if let Some(color) = params.get(1) {
                    if *color != b"?" {
                        self.cursor_color = Some(color.to_vec());
                    }
                }
            }
            Some(b"112") => self.cursor_color = None,
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, inter: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let mut ps = [0u16; 16];
        let mut n = 0;
        for p in params.iter() {
            if n < ps.len() {
                ps[n] = p[0];
                n += 1;
            }
        }
        let arg = |i: usize, default: usize| -> usize {
            let v = if i < n { ps[i] as usize } else { 0 };
            if v == 0 {
                default
            } else {
                v
            }
        };
        let (cols, pen) = (self.cols, self.cur.pen);
        // Only a character printed just before can be repeated (REP).
        let last_char = self.last_char.take();
        match (inter, action) {
            (b"", '@') => {
                self.cur.pending = false;
                let col = self.cur.col;
                self.touch_row();
                self.row_mut().insert_blanks(col, arg(0, 1), pen, cols);
            }
            (b"", 'A') => self.move_up(arg(0, 1)),
            (b"", 'B') | (b"", 'e') => self.move_down(arg(0, 1)),
            (b"", 'C') | (b"", 'a') => {
                self.cur.col = (self.cur.col + arg(0, 1)).min(cols - 1);
                self.cur.pending = false;
            }
            (b"", 'D') => {
                self.cur.col = self.cur.col.saturating_sub(arg(0, 1));
                self.cur.pending = false;
            }
            (b"", 'E') => {
                self.move_down(arg(0, 1));
                self.cur.col = 0;
            }
            (b"", 'F') => {
                self.move_up(arg(0, 1));
                self.cur.col = 0;
            }
            (b"", 'G') | (b"", '`') => {
                self.cur.col = (arg(0, 1) - 1).min(cols - 1);
                self.cur.pending = false;
            }
            (b"", 'H') | (b"", 'f') => self.goto(arg(0, 1) - 1, arg(1, 1) - 1),
            (b"", 'I') => self.tab_forward(arg(0, 1)),
            (b"", 'J') | (b"?", 'J') => self.erase_display(if n > 0 { ps[0] as usize } else { 0 }),
            (b"", 'K') | (b"?", 'K') => self.erase_line(if n > 0 { ps[0] as usize } else { 0 }),
            (b"", 'L') => self.insert_lines(arg(0, 1)),
            (b"", 'M') => self.delete_lines(arg(0, 1)),
            (b"", 'P') => {
                self.cur.pending = false;
                let col = self.cur.col;
                self.touch_row();
                let row = self.row_mut();
                row.delete_cells(col, arg(0, 1), pen, cols);
                row.wrapped = false;
            }
            (b"", 'S') => self.scroll_up(self.top, self.bot, arg(0, 1), true),
            (b"", 'T') if n <= 1 => self.scroll_down(self.top, self.bot, arg(0, 1), true),
            (b"", 'X') => {
                self.cur.pending = false;
                let col = self.cur.col;
                self.touch_row();
                self.row_mut().erase(col, col + arg(0, 1), pen, cols);
            }
            (b"", 'Z') => self.tab_backward(arg(0, 1)),
            (b"", 'b') => {
                if let Some(c) = last_char {
                    // As in VTE: no further than the end of the row.
                    let room = if self.cur.pending { 1 } else { cols - self.cur.col };
                    let w = char_width(c).max(1);
                    for _ in 0..arg(0, 1).min(room) {
                        self.put_char(c, w);
                    }
                    self.last_char = None;
                }
            }
            (b"", 'd') => {
                let col = self.cur.col;
                self.goto(arg(0, 1) - 1, col);
            }
            (b"", 'g') => match if n > 0 { ps[0] } else { 0 } {
                0 => {
                    let col = self.cur.col;
                    self.tabs[col] = false;
                }
                3 => self.tabs.iter_mut().for_each(|t| *t = false),
                _ => {}
            },
            (b"", 'h') | (b"", 'l') => {
                for &mode in &ps[..n] {
                    match mode {
                        4 => self.modes.insert = action == 'h',
                        20 => self.modes.newline = action == 'h',
                        _ => {}
                    }
                }
            }
            (b"?", 'h') | (b"?", 'l') => {
                for &mode in &ps[..n] {
                    self.set_private_mode(mode, action == 'h');
                }
            }
            (b"", 'm') => self.sgr(params),
            (b">", 'm') => {
                if n > 0 && ps[0] == 4 {
                    let value = if n > 1 { ps[1] } else { 0 };
                    self.modes.modify_other_keys = if value == 0 { None } else { Some(value) };
                }
            }
            (b"", 'r') => {
                let top = arg(0, 1) - 1;
                let bot = arg(1, self.rows).min(self.rows) - 1;
                if top < bot {
                    self.top = top;
                    self.bot = bot;
                    if !self.on_alt && (top > 0 || bot + 1 < self.rows) {
                        self.ring_rows = self.rows;
                    }
                    self.goto(0, 0);
                }
            }
            (b"", 's') if n == 0 || (n == 1 && ps[0] == 0) => self.save_cursor(),
            (b"", 'u') => self.restore_cursor(),
            (b">", 'u') => {
                let stack = &mut self.screens[self.on_alt as usize].kitty;
                if stack.len() < 32 {
                    stack.push(if n > 0 { ps[0] } else { 0 });
                }
            }
            (b"<", 'u') => {
                let stack = &mut self.screens[self.on_alt as usize].kitty;
                for _ in 0..arg(0, 1) {
                    stack.pop();
                }
            }
            (b"=", 'u') => {
                let stack = &mut self.screens[self.on_alt as usize].kitty;
                let flags = if n > 0 { ps[0] } else { 0 };
                let current = stack.last().copied().unwrap_or(0);
                let next = match if n > 1 { ps[1] } else { 1 } {
                    2 => current | flags,
                    3 => current & !flags,
                    _ => flags,
                };
                match stack.last_mut() {
                    Some(top) => *top = next,
                    None => stack.push(next),
                }
            }
            (b" ", 'q') => {
                let style = if n > 0 { ps[0] } else { 0 };
                self.cursor_style = if style == 0 { None } else { Some(style) };
            }
            (b"!", 'p') => self.soft_reset(),
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, inter: &[u8], ignore: bool, byte: u8) {
        self.last_char = None;
        if ignore {
            return;
        }
        match (inter, byte) {
            (b"", b'7') => self.save_cursor(),
            (b"", b'8') => self.restore_cursor(),
            (b"#", b'8') => {
                let (cols, rows) = (self.cols, self.rows);
                for r in self.grid_mut().iter_mut() {
                    r.clear(Pen::default(), cols);
                    r.cells.resize(cols, Cell { c: 'E', pen: Pen::default(), width: 1 });
                }
                self.top = 0;
                self.bot = rows - 1;
                self.goto(0, 0);
            }
            (b"", b'D') => self.linefeed(),
            (b"", b'E') => {
                self.cur.col = 0;
                self.linefeed();
            }
            (b"", b'H') => {
                let col = self.cur.col;
                self.tabs[col] = true;
            }
            (b"", b'M') => self.reverse_index(),
            (b"", b'c') => self.full_reset(),
            (b"", b'=') => self.modes.keypad_app = true,
            (b"", b'>') => self.modes.keypad_app = false,
            (b"(", b) => self.cur.charsets[0] = if b == b'0' { Charset::Graphics } else { Charset::Ascii },
            (b")", b) => self.cur.charsets[1] = if b == b'0' { Charset::Graphics } else { Charset::Ascii },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(rows: usize, cols: usize) -> Term {
        Term::new(rows, cols, 1000)
    }

    fn lines(t: &Term) -> Vec<String> {
        t.st.screen_text()
    }

    #[test]
    fn plain_text_and_wrap() {
        let mut t = term(3, 5);
        t.feed(b"abcdefg\r\nxy");
        assert_eq!(lines(&t), ["abcde", "fg", "xy"]);
        assert!(t.st.grid()[0].wrapped);
        assert!(!t.st.grid()[1].wrapped);
        assert_eq!((t.st.cur.row, t.st.cur.col), (2, 2));
    }

    #[test]
    fn scroll_into_history() {
        let mut t = term(2, 10);
        t.feed(b"one\r\ntwo\r\nthree\r\nfour");
        assert_eq!(lines(&t), ["three", "four"]);
        assert_eq!(t.st.sb.len(), 2);
        assert_eq!(t.st.sb.get(0).text(0, 3), "one");
        assert_eq!(t.st.sb.get(1).text(0, 3), "two");
    }

    #[test]
    fn wide_and_combining() {
        let mut t = term(2, 6);
        t.feed("한글e\u{301}!".as_bytes());
        assert_eq!(lines(&t)[0], "한글e\u{301}!");
        // 2 + 2 + 1 + 1 columns fill the row: the cursor waits in the last one.
        assert_eq!(t.st.cur.col, 5);
        assert!(t.st.cur.pending);
        // A wide character that does not fit wraps whole.
        let mut t = term(2, 5);
        t.feed("ab한글".as_bytes());
        assert_eq!(lines(&t), ["ab한", "글"]);
        assert!(t.st.grid()[0].wrapped);
        assert_eq!(t.st.grid()[0].cells.len(), 4);
    }

    #[test]
    fn overwrite_half_of_wide() {
        let mut t = term(1, 6);
        t.feed("한글".as_bytes());
        t.feed(b"\x1b[1;2Hx");
        assert_eq!(lines(&t)[0], " x글");
        t.feed(b"\x1b[1;3Hy");
        assert_eq!(lines(&t)[0], " xy");
    }

    #[test]
    fn cursor_and_erase() {
        let mut t = term(3, 10);
        t.feed(b"0123456789\x1b[1;4H\x1b[K");
        assert_eq!(lines(&t)[0], "012");
        t.feed(b"\x1b[2;1Hsecond\x1b[3;1Hthird\x1b[2;3H\x1b[J");
        assert_eq!(lines(&t), ["012", "se", ""]);
        t.feed(b"\x1b[1;1H\x1b[1J\x1b[2;1H\x1b[2K");
        assert_eq!(lines(&t), [" 12", "", ""]);
    }

    #[test]
    fn clear_screen_keeps_history() {
        let mut t = term(3, 10);
        t.feed(b"a\r\nb\x1b[H\x1b[2J");
        assert_eq!(lines(&t), ["", "", ""]);
        assert_eq!(t.st.sb.len(), 2);
        t.feed(b"\x1b[3J");
        assert_eq!(t.st.sb.len(), 0);
    }

    #[test]
    fn scroll_region() {
        let mut t = term(4, 5);
        t.feed(b"a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[3;1H\n");
        assert_eq!(lines(&t), ["a", "c", "", "d"]);
        assert_eq!(t.st.sb.len(), 0);
        t.feed(b"\x1b[2;1H\x1bM");
        assert_eq!(lines(&t), ["a", "", "c", "d"]);
        t.feed(b"\x1b[r\x1b[1;1H\x1b[L");
        assert_eq!(lines(&t), ["", "a", "", "c"]);
        t.feed(b"\x1b[M");
        assert_eq!(lines(&t), ["a", "", "c", ""]);
    }

    #[test]
    fn alt_screen() {
        let mut t = term(2, 10);
        t.feed(b"main\x1b[?1049hALT\r\nx\r\ny\r\nz");
        assert!(t.st.on_alt);
        assert_eq!(lines(&t), ["y", "z"]);
        assert_eq!(t.st.sb.len(), 0);
        t.feed(b"\x1b[?1049l");
        assert!(!t.st.on_alt);
        assert_eq!(lines(&t), ["main", ""]);
        assert_eq!((t.st.cur.row, t.st.cur.col), (0, 4));
    }

    #[test]
    fn alt_screen_from_the_last_column() {
        // The cursor stood just past the last column; the cleared alternate
        // screen has it in the last column, and the saved one comes back
        // as it was.
        let mut t = term(3, 5);
        t.feed(b"abcde\x1b[?1049hX");
        assert_eq!(lines(&t), ["    X", "", ""]);
        t.feed(b"\x1b[?1049lY");
        assert_eq!(lines(&t), ["abcde", "Y", ""]);
    }

    #[test]
    fn sgr_and_modes() {
        let mut t = term(1, 20);
        t.feed(b"\x1b[1;31;48;5;200mA\x1b[0;38;2;1;2;3mB\x1b[4:3mC\x1b[m");
        let row = &t.st.grid()[0];
        assert_eq!(row.cells[0].pen, Pen { fg: Color::Idx(1), bg: Color::Idx(200), flags: attr::BOLD });
        assert_eq!(row.cells[1].pen.fg, Color::Rgb(1, 2, 3));
        assert_eq!(row.cells[2].pen.underline(), 3);
        t.feed(b"\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?25l\x1b[4 q\x1b]12;#123456\x07\x1b[>1u");
        assert_eq!(t.st.modes.mouse, [1000, 1006]);
        assert!(t.st.modes.bracketed_paste && !t.st.modes.cursor_visible);
        assert_eq!(t.st.cursor_style, Some(4));
        assert_eq!(t.st.cursor_color.as_deref(), Some(&b"#123456"[..]));
        assert_eq!(t.st.kitty_flags(), 1);
        t.feed(b"\x1b[?1000l\x1b[0 q\x1b]112\x07\x1b[<u");
        assert_eq!(t.st.modes.mouse, [1006]);
        assert_eq!(t.st.cursor_style, None);
        assert_eq!(t.st.cursor_color, None);
        assert_eq!(t.st.kitty_flags(), 0);
    }

    #[test]
    fn prompt_marks() {
        let mut t = term(3, 20);
        t.feed(b"\x1b]133;A\x07$ ls\r\nout\r\n\x1b]133;A\x1b\\$ ");
        assert!(t.st.grid()[0].prompt);
        assert!(!t.st.grid()[1].prompt);
        assert!(t.st.grid()[2].prompt);
        t.feed(b"\r\n\r\n");
        assert!(t.st.sb.is_prompt(0));
        assert!(!t.st.sb.is_prompt(1));
    }

    #[test]
    fn line_drawing() {
        let mut t = term(1, 10);
        t.feed(b"\x1b(0lqk\x1b(Blqk\x0e\x1b)0x\x0fx");
        assert_eq!(lines(&t)[0], "┌─┐lqk│x");
    }

    #[test]
    fn boundaries() {
        let feed = |b: &mut Boundary, bytes: &[u8]| bytes.iter().for_each(|x| b.feed(*x));
        let mut b = Boundary::default();
        assert!(b.at_boundary());
        feed(&mut b, b"text\x1b[31");
        assert!(!b.at_boundary());
        feed(&mut b, b"mmore");
        assert!(b.at_boundary());
        feed(&mut b, b"\x1b]0;title");
        assert!(!b.at_boundary());
        feed(&mut b, b"\x07");
        assert!(b.at_boundary());
        // BEL does not end a DCS; ST does.
        feed(&mut b, b"\x1bP1$r\x07");
        assert!(!b.at_boundary());
        feed(&mut b, b"\x1b");
        assert!(!b.at_boundary());
        feed(&mut b, b"\\");
        assert!(b.at_boundary());
        feed(&mut b, &"한".as_bytes()[..2]);
        assert!(!b.at_boundary());
        feed(&mut b, &"한".as_bytes()[2..]);
        assert!(b.at_boundary());
        feed(&mut b, b"\x1b(");
        assert!(!b.at_boundary());
        feed(&mut b, b"0");
        assert!(b.at_boundary());
        // A control inside a sequence does not end it.
        feed(&mut b, b"\x1b[1\r");
        assert!(!b.at_boundary());
        feed(&mut b, b"m");
        assert!(b.at_boundary());
    }

    #[test]
    fn fast_path_matches_the_parser() {
        // The same bytes whole (plain runs skip the parser) and one at a
        // time must give the same screen.
        let stream = "plain text that wraps around the margin\r\nnext\tline\x08!\x1b[1;31mred\x1b[0m 한글 mixed \x1b(0lqk\x1b(B end\x1b[4hINS\x1b[4l\x1b[?7lno wrap past the edge of the row\x1b[?7h\r\n\x1b]0;t\x07after".as_bytes();
        let mut whole = term(6, 20);
        whole.feed(stream);
        let mut single = term(6, 20);
        for b in stream {
            single.feed(std::slice::from_ref(b));
        }
        let mut parsed = term(6, 20);
        parsed.parser.advance(&mut parsed.st, stream);
        assert_eq!(lines(&whole), lines(&parsed));
        assert_eq!(lines(&single), lines(&parsed));
        assert_eq!(whole.st.cur, parsed.st.cur);
        let cells = |t: &Term| t.st.grid().iter().cloned().collect::<Vec<_>>();
        assert_eq!(cells(&whole), cells(&parsed));
        assert_eq!(whole.st.sb.len(), parsed.st.sb.len());
    }

    #[test]
    fn split_utf8_and_sequences() {
        let mut t = term(1, 10);
        let bytes = "한\x1b[31m글".as_bytes();
        for b in bytes {
            t.feed(std::slice::from_ref(b));
        }
        assert_eq!(lines(&t)[0], "한글");
        assert_eq!(t.st.grid()[0].cells[2].pen.fg, Color::Idx(1));
    }
}
