//! Lines that scrolled off the top of the screen, stored compactly.
//!
//! A line is a flag byte followed by its text in UTF-8. A pen change is
//! written inline as `PEN_MARK` and ten bytes; cell text never contains a
//! control character, so the mark cannot be confused with text. Trailing
//! blanks are dropped. Lines live in chunks of `CHUNK` lines, each chunk one
//! allocation, so a hundred thousand lines cost little more than their text.

use std::collections::VecDeque;

use super::cell::{char_width, Cell, Color, Pen, Row};

const CHUNK: usize = 128;
const PEN_MARK: u8 = 0x01;
const FLAG_WRAPPED: u8 = 1;
const FLAG_PROMPT: u8 = 2;

#[derive(Default)]
struct Chunk {
    data: Vec<u8>,
    ends: Vec<u32>,
}

impl Chunk {
    fn line(&self, i: usize) -> &[u8] {
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.data[start..self.ends[i] as usize]
    }
}

pub struct Scrollback {
    chunks: VecDeque<Chunk>,
    len: usize,
    limit: usize,
}

fn encode_color(out: &mut Vec<u8>, color: Color) {
    match color {
        Color::Default => out.extend_from_slice(&[0, 0, 0, 0]),
        Color::Idx(i) => out.extend_from_slice(&[1, i, 0, 0]),
        Color::Rgb(r, g, b) => out.extend_from_slice(&[2, r, g, b]),
    }
}

fn decode_color(b: &[u8]) -> Color {
    match b[0] {
        1 => Color::Idx(b[1]),
        2 => Color::Rgb(b[1], b[2], b[3]),
        _ => Color::Default,
    }
}

fn encode_row(row: &Row, out: &mut Vec<u8>) {
    let mut flags = 0;
    if row.wrapped {
        flags |= FLAG_WRAPPED;
    }
    if row.prompt {
        flags |= FLAG_PROMPT;
    }
    out.push(flags);
    // Erased cells at the end are kept: a resize rewraps a row with them.
    let used = row.cells.len();
    let mut pen = Pen::default();
    let mut utf8 = [0u8; 4];
    for (col, cell) in row.cells[..used].iter().enumerate() {
        if cell.width == 0 {
            continue;
        }
        if cell.pen != pen {
            pen = cell.pen;
            out.push(PEN_MARK);
            out.extend_from_slice(&pen.flags.to_le_bytes());
            encode_color(out, pen.fg);
            encode_color(out, pen.bg);
        }
        out.extend_from_slice(cell.c.encode_utf8(&mut utf8).as_bytes());
        if !row.comb.is_empty() {
            if let Some(extra) = row.comb_at(col) {
                out.extend_from_slice(extra.as_bytes());
            }
        }
    }
}

fn decode_row(bytes: &[u8]) -> Row {
    let mut row = Row::new();
    if bytes.is_empty() {
        return row;
    }
    row.wrapped = bytes[0] & FLAG_WRAPPED != 0;
    row.prompt = bytes[0] & FLAG_PROMPT != 0;
    let mut pen = Pen::default();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == PEN_MARK {
            if i + 11 > bytes.len() {
                break;
            }
            pen.flags = u16::from_le_bytes([bytes[i + 1], bytes[i + 2]]);
            pen.fg = decode_color(&bytes[i + 3..i + 7]);
            pen.bg = decode_color(&bytes[i + 7..i + 11]);
            i += 11;
            continue;
        }
        let len = match bytes[i] {
            b if b < 0x80 => 1,
            b if b >= 0xf0 => 4,
            b if b >= 0xe0 => 3,
            _ => 2,
        };
        if i + len > bytes.len() {
            break;
        }
        let c = match std::str::from_utf8(&bytes[i..i + len]) {
            Ok(s) => s.chars().next().unwrap_or(' '),
            Err(_) => ' ',
        };
        i += len;
        if c == '\0' {
            row.cells.push(Cell::blank(pen));
            continue;
        }
        match char_width(c) {
            0 => {
                let col = row.cells.len();
                if col > 0 {
                    let base = if row.cells[col - 1].width == 0 && col > 1 { col - 2 } else { col - 1 };
                    row.add_comb(base, c);
                }
            }
            1 => row.cells.push(Cell { c, pen, width: 1 }),
            _ => {
                row.cells.push(Cell { c, pen, width: 2 });
                row.cells.push(Cell { c: ' ', pen, width: 0 });
            }
        }
    }
    row
}

impl Scrollback {
    pub fn new(limit: usize) -> Scrollback {
        Scrollback { chunks: VecDeque::new(), len: 0, limit }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn clear(&mut self) {
        self.chunks.clear();
        self.len = 0;
    }

    pub fn push(&mut self, row: &Row) {
        if self.limit == 0 {
            return;
        }
        if self.chunks.back().map_or(true, |c| c.ends.len() >= CHUNK) {
            self.chunks.push_back(Chunk::default());
        }
        let chunk = self.chunks.back_mut().unwrap();
        encode_row(row, &mut chunk.data);
        chunk.ends.push(chunk.data.len() as u32);
        self.len += 1;
        // Whole chunks leave at the front, so every chunk but the last stays
        // full and a line is found by division.
        if self.len > self.limit + CHUNK {
            if let Some(front) = self.chunks.pop_front() {
                self.len -= front.ends.len();
            }
        }
    }

    fn raw(&self, i: usize) -> &[u8] {
        self.chunks[i / CHUNK].line(i % CHUNK)
    }

    pub fn get(&self, i: usize) -> Row {
        decode_row(self.raw(i))
    }

    pub fn is_wrapped(&self, i: usize) -> bool {
        self.raw(i).first().map_or(false, |f| f & FLAG_WRAPPED != 0)
    }

    pub fn is_prompt(&self, i: usize) -> bool {
        self.raw(i).first().map_or(false, |f| f & FLAG_PROMPT != 0)
    }

    pub fn last_wrapped(&self) -> bool {
        self.len > 0 && self.is_wrapped(self.len - 1)
    }

    /// The last line no longer continues on the screen.
    pub fn clear_last_wrapped(&mut self) {
        if self.len == 0 {
            return;
        }
        let chunk = self.chunks.back_mut().unwrap();
        let i = chunk.ends.len() - 1;
        let start = if i == 0 { 0 } else { chunk.ends[i - 1] as usize };
        if start < chunk.data.len() {
            chunk.data[start] &= !FLAG_WRAPPED;
        }
    }

    pub fn pop(&mut self) -> Option<Row> {
        if self.len == 0 {
            return None;
        }
        let row = self.get(self.len - 1);
        let chunk = self.chunks.back_mut().unwrap();
        chunk.ends.pop();
        let end = chunk.ends.last().copied().unwrap_or(0) as usize;
        chunk.data.truncate(end);
        if chunk.ends.is_empty() {
            self.chunks.pop_back();
        }
        self.len -= 1;
        Some(row)
    }

    /// Bytes held.
    #[cfg(test)]
    pub fn memory(&self) -> usize {
        self.chunks.iter().map(|c| c.data.capacity() + c.ends.capacity() * 4).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::cell::attr;

    fn row_of(text: &str, pen: Pen) -> Row {
        let mut row = Row::new();
        for c in text.chars() {
            match char_width(c) {
                0 => {
                    let n = row.cells.len();
                    row.add_comb(n - 1, c);
                }
                1 => row.cells.push(Cell { c, pen, width: 1 }),
                _ => {
                    row.cells.push(Cell { c, pen, width: 2 });
                    row.cells.push(Cell { c: ' ', pen, width: 0 });
                }
            }
        }
        row
    }

    #[test]
    fn round_trip() {
        let mut sb = Scrollback::new(1000);
        let bold = Pen { fg: Color::Idx(2), bg: Color::Rgb(9, 8, 7), flags: attr::BOLD };
        let mut a = row_of("hello 한글 e\u{301}!", Pen::default());
        a.cells.extend(row_of("tail", bold).cells);
        a.prompt = true;
        let mut b = row_of("wrapped   ", Pen::default());
        b.wrapped = true;
        let mut c = row_of("trailing", Pen::default());
        c.cells.resize(11, Cell::BLANK);
        sb.push(&a);
        sb.push(&b);
        sb.push(&c);
        assert_eq!(sb.len(), 3);
        assert_eq!(sb.get(0), a);
        assert!(sb.is_prompt(0) && !sb.is_wrapped(0));
        assert_eq!(sb.get(1), b);
        assert!(sb.last_wrapped() == false && sb.is_wrapped(1));
        assert_eq!(sb.get(2).text(0, 8), "trailing");
        assert_eq!((sb.get(2).cells.len(), sb.get(2).content_len()), (11, 8));
        assert_eq!(sb.pop().unwrap().text(0, 8), "trailing");
        assert!(sb.last_wrapped());
        assert_eq!(sb.len(), 2);
    }

    #[test]
    fn limit_and_index() {
        let mut sb = Scrollback::new(300);
        for i in 0..2000 {
            sb.push(&row_of(&format!("line {i}"), Pen::default()));
        }
        assert!(sb.len() >= 300 && sb.len() <= 300 + CHUNK);
        let last = sb.len() - 1;
        assert_eq!(sb.get(last).text(0, 9), "line 1999");
        assert_eq!(sb.get(last - 250).text(0, 9), "line 1749");
        for _ in 0..200 {
            sb.pop();
        }
        assert_eq!(sb.get(sb.len() - 1).text(0, 9), "line 1799");
        sb.push(&row_of("again", Pen::default()));
        assert_eq!(sb.get(sb.len() - 1).text(0, 5), "again");
        assert_eq!(sb.get(sb.len() - 2).text(0, 9), "line 1799");
    }

    #[test]
    fn compact() {
        let mut sb = Scrollback::new(100_000);
        let row = row_of("the quick brown fox jumps over the lazy dog 0123456789", Pen::default());
        for _ in 0..100_000 {
            sb.push(&row);
        }
        // 54 characters of text: well under 100 bytes a line all told.
        assert!(sb.memory() < 100_000 * 100, "{}", sb.memory());
    }
}
