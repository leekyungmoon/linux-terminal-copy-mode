//! Cells, pens and rows of the screen model.

use unicode_width::UnicodeWidthChar;

/// Display width of a character: 0 (combining), 1 or 2.
#[inline]
pub fn char_width(c: char) -> usize {
    let u = c as u32;
    if (0x20..0x7f).contains(&u) {
        return 1;
    }
    match UnicodeWidthChar::width(c) {
        Some(w) => w.min(2),
        None => 0,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Color {
    #[default]
    Default,
    Idx(u8),
    Rgb(u8, u8, u8),
}

pub mod attr {
    pub const BOLD: u16 = 1 << 0;
    pub const DIM: u16 = 1 << 1;
    pub const ITALIC: u16 = 1 << 2;
    pub const BLINK: u16 = 1 << 3;
    pub const INVERSE: u16 = 1 << 4;
    pub const HIDDEN: u16 = 1 << 5;
    pub const STRIKE: u16 = 1 << 6;
    pub const OVERLINE: u16 = 1 << 7;
    /// Underline style lives in three bits: 0 none, 1 single, 2 double,
    /// 3 curly, 4 dotted, 5 dashed.
    pub const UL_SHIFT: u16 = 8;
    pub const UL_MASK: u16 = 0b111 << UL_SHIFT;
}

/// The graphic rendition of a cell.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Pen {
    pub fg: Color,
    pub bg: Color,
    pub flags: u16,
}

impl Pen {
    #[inline]
    pub fn underline(&self) -> u16 {
        (self.flags & attr::UL_MASK) >> attr::UL_SHIFT
    }

    #[inline]
    pub fn set_underline(&mut self, style: u16) {
        self.flags = (self.flags & !attr::UL_MASK) | ((style.min(5)) << attr::UL_SHIFT);
    }

    /// The pen an erased cell gets: only the background survives.
    #[inline]
    pub fn erased(&self) -> Pen {
        Pen { fg: Color::Default, bg: self.bg, flags: 0 }
    }

    /// Whether a blank cell with this pen looks different from nothing.
    #[inline]
    pub fn shows_on_blank(&self) -> bool {
        self.bg != Color::Default
            || self.flags & (attr::INVERSE | attr::STRIKE | attr::OVERLINE | attr::UL_MASK) != 0
    }

    /// Append the SGR sequence that selects exactly this pen.
    pub fn write_sgr(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"\x1b[0");
        let f = self.flags;
        if f & attr::BOLD != 0 {
            out.extend_from_slice(b";1");
        }
        if f & attr::DIM != 0 {
            out.extend_from_slice(b";2");
        }
        if f & attr::ITALIC != 0 {
            out.extend_from_slice(b";3");
        }
        match self.underline() {
            0 => {}
            1 => out.extend_from_slice(b";4"),
            2 => out.extend_from_slice(b";21"),
            n => {
                out.extend_from_slice(b";4:");
                push_num(out, n as u32);
            }
        }
        if f & attr::BLINK != 0 {
            out.extend_from_slice(b";5");
        }
        if f & attr::INVERSE != 0 {
            out.extend_from_slice(b";7");
        }
        if f & attr::HIDDEN != 0 {
            out.extend_from_slice(b";8");
        }
        if f & attr::STRIKE != 0 {
            out.extend_from_slice(b";9");
        }
        if f & attr::OVERLINE != 0 {
            out.extend_from_slice(b";53");
        }
        write_color(out, self.fg, 30);
        write_color(out, self.bg, 40);
        out.push(b'm');
    }
}

pub fn push_num(out: &mut Vec<u8>, n: u32) {
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    let mut n = n;
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}

fn write_color(out: &mut Vec<u8>, color: Color, base: u32) {
    match color {
        Color::Default => {}
        Color::Idx(i) if i < 8 => {
            out.push(b';');
            push_num(out, base + i as u32);
        }
        Color::Idx(i) if i < 16 => {
            out.push(b';');
            push_num(out, base + 60 + (i as u32 - 8));
        }
        Color::Idx(i) => {
            out.push(b';');
            push_num(out, base + 8);
            out.extend_from_slice(b";5;");
            push_num(out, i as u32);
        }
        Color::Rgb(r, g, b) => {
            out.push(b';');
            push_num(out, base + 8);
            out.extend_from_slice(b";2;");
            push_num(out, r as u32);
            out.push(b';');
            push_num(out, g as u32);
            out.push(b';');
            push_num(out, b as u32);
        }
    }
}

/// One column of the screen. `width` is 1, 2 for the first half of a wide
/// character, or 0 for its second half. A cell that was never written, or
/// was erased, holds NUL: unlike a written space it does not count as text
/// when a wrapped line is joined (this is how VTE tells them apart too).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub c: char,
    pub pen: Pen,
    pub width: u8,
}

impl Cell {
    pub const BLANK: Cell = Cell { c: '\0', pen: Pen { fg: Color::Default, bg: Color::Default, flags: 0 }, width: 1 };

    /// An erased cell.
    #[inline]
    pub fn blank(pen: Pen) -> Cell {
        Cell { c: '\0', pen, width: 1 }
    }

    /// A written space, as a wide character leaves behind when half of it
    /// is overwritten.
    #[inline]
    pub fn space(pen: Pen) -> Cell {
        Cell { c: ' ', pen, width: 1 }
    }

    /// Never written, or erased.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.c == '\0'
    }

    /// Shows no glyph: empty or a space.
    #[inline]
    pub fn is_blank(&self) -> bool {
        (self.c == '\0' || self.c == ' ') && self.width == 1
    }

    /// The character to show or copy.
    #[inline]
    pub fn ch(&self) -> char {
        if self.c == '\0' {
            ' '
        } else {
            self.c
        }
    }
}

/// A physical row. Cells past `cells.len()` are default blanks. Combining
/// characters hang off their base cell in `comb`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub comb: Vec<(u16, String)>,
    /// The line continues on the next row (it wrapped at the right margin).
    pub wrapped: bool,
    /// A shell prompt starts on this row (OSC 133;A).
    pub prompt: bool,
}

impl Row {
    pub fn new() -> Row {
        Row::default()
    }

    pub fn comb_at(&self, col: usize) -> Option<&str> {
        if self.comb.is_empty() {
            return None;
        }
        self.comb.iter().find(|(c, _)| *c as usize == col).map(|(_, s)| s.as_str())
    }

    #[inline]
    fn ensure_len(&mut self, len: usize) {
        if self.cells.len() < len {
            self.cells.resize(len, Cell::BLANK);
        }
    }

    fn drop_comb(&mut self, from: usize, to: usize) {
        if !self.comb.is_empty() {
            self.comb.retain(|(c, _)| (*c as usize) < from || (*c as usize) >= to);
        }
    }

    /// Store `cell` at `col`.
    #[inline]
    pub fn put(&mut self, col: usize, cell: Cell) {
        self.ensure_len(col + 1);
        self.cells[col] = cell;
        if !self.comb.is_empty() {
            self.drop_comb(col, col + 1);
        }
    }

    /// Store a run of ASCII characters from `col` on.
    pub fn put_ascii(&mut self, col: usize, bytes: &[u8], pen: Pen) {
        let end = col + bytes.len();
        let len = self.cells.len();
        if col < len {
            self.split_wide(col);
            self.split_wide(end);
            if !self.comb.is_empty() {
                self.drop_comb(col, end);
            }
        } else if len < col {
            self.cells.resize(col, Cell::BLANK);
        }
        let over = len.min(end).saturating_sub(col);
        for (cell, &b) in self.cells[col..col + over].iter_mut().zip(bytes) {
            *cell = Cell { c: b as char, pen, width: 1 };
        }
        self.cells.extend(bytes[over..].iter().map(|&b| Cell { c: b as char, pen, width: 1 }));
    }

    pub fn add_comb(&mut self, col: usize, c: char) {
        if col >= self.cells.len() {
            return;
        }
        match self.comb.iter_mut().find(|(k, _)| *k as usize == col) {
            // A runaway stream of combining marks must not grow without bound.
            Some((_, s)) if s.len() < 32 => s.push(c),
            Some(_) => {}
            None => self.comb.push((col as u16, c.to_string())),
        }
    }

    /// Make the row empty. A coloured background fills `cols` cells.
    pub fn clear(&mut self, pen: Pen, cols: usize) {
        self.cells.clear();
        self.comb.clear();
        self.wrapped = false;
        self.prompt = false;
        if pen.bg != Color::Default {
            self.cells.resize(cols, Cell::blank(pen.erased()));
        }
    }

    /// Make `col` a clean boundary: a wide character lying across it turns
    /// into two spaces.
    pub fn split_wide(&mut self, col: usize) {
        if col > 0 && col < self.cells.len() && self.cells[col].width == 0 {
            let pen = self.cells[col - 1].pen;
            self.cells[col - 1] = Cell::space(pen);
            self.cells[col] = Cell::space(pen);
            self.drop_comb(col - 1, col + 1);
        }
    }

    // The erasing operations below leave the row exactly as long as VTE
    // does. The length matters when the terminal is resized: a row is
    // rewrapped with its erased cells.

    /// Cut the row at `from` (erase to end of line). A coloured background
    /// fills the row out to `cols`.
    pub fn erase_to_end(&mut self, from: usize, pen: Pen, cols: usize) {
        if from < self.cells.len() {
            self.split_wide(from);
            self.drop_comb(from, usize::MAX);
            self.cells.truncate(from);
        } else {
            // The row reaches up to the cursor from now on.
            self.cells.resize(from, Cell::BLANK);
        }
        if pen.bg != Color::Default {
            self.cells.resize(cols.max(self.cells.len()), Cell::blank(pen.erased()));
        }
        if from == 0 {
            self.prompt = false;
        }
    }

    /// Erase the columns `from..to` (to is exclusive, clamped to `cols`),
    /// creating them if the row was shorter.
    pub fn erase(&mut self, from: usize, to: usize, pen: Pen, cols: usize) {
        let to = to.min(cols);
        if from >= to {
            return;
        }
        self.ensure_len(to);
        self.split_wide(from);
        self.split_wide(to);
        self.drop_comb(from, to);
        self.cells[from..to].fill(Cell::blank(pen.erased()));
        if from == 0 {
            self.prompt = false;
        }
    }

    /// The whole row becomes `cols` erased cells.
    pub fn erase_all(&mut self, pen: Pen, cols: usize) {
        self.cells.clear();
        self.comb.clear();
        self.cells.resize(cols, Cell::blank(pen.erased()));
        self.prompt = false;
    }

    /// Insert `n` blanks at `col`, pushing the rest right and off the edge.
    pub fn insert_blanks(&mut self, col: usize, n: usize, pen: Pen, cols: usize) {
        if col >= cols || n == 0 {
            return;
        }
        let n = n.min(cols - col);
        self.ensure_len(cols);
        self.split_wide(col);
        let blank = Cell::blank(pen.erased());
        for _ in 0..n {
            self.cells.insert(col, blank);
        }
        self.cells.truncate(cols);
        // A wide character cut in half at the edge is gone.
        if self.cells[cols - 1].width == 2 {
            self.cells[cols - 1] = Cell::space(self.cells[cols - 1].pen);
        }
        self.comb.retain_mut(|(c, _)| {
            if (*c as usize) >= col {
                *c += n as u16;
            }
            (*c as usize) < cols
        });
    }

    /// Delete `n` cells at `col`, pulling the rest left.
    pub fn delete_cells(&mut self, col: usize, n: usize, pen: Pen, cols: usize) {
        if col >= cols || n == 0 {
            return;
        }
        let n = n.min(cols - col);
        self.ensure_len(cols);
        self.split_wide(col);
        self.split_wide(col + n);
        self.cells.drain(col..col + n);
        self.cells.resize(cols, Cell::blank(pen.erased()));
        self.comb.retain_mut(|(c, _)| {
            let k = *c as usize;
            if k >= col && k < col + n {
                return false;
            }
            if k >= col + n {
                *c -= n as u16;
            }
            true
        });
    }

    /// Number of columns up to and including the last one that was written
    /// or shows a colour: what has to be kept to redraw the row.
    pub fn used_len(&self) -> usize {
        let mut n = self.cells.len();
        while n > 0 {
            let cell = &self.cells[n - 1];
            if cell.is_empty() && !cell.pen.shows_on_blank() {
                n -= 1;
            } else {
                break;
            }
        }
        n
    }

    /// Number of columns up to and including the last written one. When
    /// the row wrapped, its text ends here and the next row continues it.
    pub fn content_len(&self) -> usize {
        let mut n = self.cells.len();
        while n > 0 && self.cells[n - 1].is_empty() {
            n -= 1;
        }
        n
    }

    /// Where the text of the row ends for copying: the whole content of a
    /// wrapped row, otherwise up to the last character that is not a space.
    pub fn copy_len(&self) -> usize {
        if self.wrapped {
            self.content_len()
        } else {
            self.text_len()
        }
    }

    /// Number of columns up to and including the last non-space character,
    /// whatever its colours. This is where the text of the row ends.
    pub fn text_len(&self) -> usize {
        let mut n = self.cells.len();
        while n > 0 && self.cells[n - 1].is_blank() {
            n -= 1;
        }
        n
    }

    pub fn is_empty(&self) -> bool {
        self.used_len() == 0
    }

    /// Text of the columns `from..to`, without the second halves of wide
    /// characters.
    pub fn text(&self, from: usize, to: usize) -> String {
        let mut s = String::new();
        self.push_text(&mut s, from, to);
        s
    }

    pub fn push_text(&self, s: &mut String, from: usize, to: usize) {
        for col in from..to {
            match self.cells.get(col) {
                Some(cell) if cell.width == 0 => {}
                Some(cell) => {
                    s.push(cell.ch());
                    if let Some(extra) = self.comb_at(col) {
                        s.push_str(extra);
                    }
                }
                None => s.push(' '),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        assert_eq!(char_width('a'), 1);
        assert_eq!(char_width('한'), 2);
        assert_eq!(char_width('\u{301}'), 0);
        assert_eq!(char_width('😀'), 2);
    }

    #[test]
    fn sgr_round() {
        let mut pen = Pen { fg: Color::Idx(1), bg: Color::Rgb(1, 2, 3), flags: attr::BOLD };
        pen.set_underline(3);
        let mut out = Vec::new();
        pen.write_sgr(&mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "\x1b[0;1;4:3;31;48;2;1;2;3m");
        let mut out = Vec::new();
        Pen { fg: Color::Idx(12), bg: Color::Idx(200), flags: 0 }.write_sgr(&mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "\x1b[0;94;48;5;200m");
    }

    #[test]
    fn row_edit() {
        let mut row = Row::new();
        for (i, c) in "hello".chars().enumerate() {
            row.put(i, Cell { c, pen: Pen::default(), width: 1 });
        }
        assert_eq!(row.text(0, 7), "hello  ");
        assert_eq!((row.content_len(), row.text_len()), (5, 5));
        row.insert_blanks(1, 2, Pen::default(), 6);
        assert_eq!(row.text(0, 6), "h  ell");
        row.delete_cells(0, 3, Pen::default(), 6);
        assert_eq!(row.text(0, 6), "ell   ");
        assert_eq!((row.cells.len(), row.content_len()), (6, 3));
        row.erase_to_end(1, Pen::default(), 6);
        assert_eq!((row.cells.len(), row.used_len()), (1, 1));
        let red = Pen { bg: Color::Idx(1), ..Pen::default() };
        row.erase_to_end(0, red, 6);
        assert_eq!(row.used_len(), 6);
        assert_eq!(row.text_len(), 0);
        row.erase_all(Pen::default(), 6);
        assert_eq!((row.cells.len(), row.used_len(), row.content_len()), (6, 0, 0));
    }
}
