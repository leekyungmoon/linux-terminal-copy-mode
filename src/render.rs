//! Drawing copy mode on the real terminal, and the sequences that take the
//! terminal into copy mode and back exactly to where the child left it.
//!
//! Only widely implemented sequences are used: the alternate screen
//! (DECSET 1049), cursor addressing, SGR, DECSCUSR and OSC 12/112.

use crate::config::Config;
use crate::copy::Frame;
use crate::term::cell::{push_num, Pen, Row};
use crate::term::{Charset, State};

fn cup(out: &mut Vec<u8>, row: usize, col: usize) {
    out.extend_from_slice(b"\x1b[");
    push_num(out, row as u32 + 1);
    out.push(b';');
    push_num(out, col as u32 + 1);
    out.push(b'H');
}

fn csi_num(out: &mut Vec<u8>, prefix: &[u8], n: u32, suffix: &[u8]) {
    out.extend_from_slice(prefix);
    push_num(out, n);
    out.extend_from_slice(suffix);
}

/// One row, from the current cursor position, then the rest of the line
/// cleared. Each cell after a character outside ASCII is addressed
/// explicitly, so a terminal that measures such a character differently
/// cannot shift the rest of the row.
pub fn emit_row(row: &Row, cols: usize, out: &mut Vec<u8>) {
    let end = row.used_len().min(cols);
    let mut pen: Option<Pen> = None;
    let mut utf8 = [0u8; 4];
    let mut resync = false;
    for col in 0..end {
        let cell = row.cells[col];
        if cell.width == 0 {
            continue;
        }
        if resync {
            csi_num(out, b"\x1b[", col as u32 + 1, b"G");
            resync = false;
        }
        if pen != Some(cell.pen) {
            cell.pen.write_sgr(out);
            pen = Some(cell.pen);
        }
        let c = cell.ch();
        if (c as u32) < 0x20 || (0x7f..0xa0).contains(&(c as u32)) || (cell.width == 2 && col + 2 > cols) {
            out.push(b' ');
            continue;
        }
        out.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
        if let Some(extra) = row.comb_at(col) {
            out.extend_from_slice(extra.as_bytes());
        }
        resync = !c.is_ascii();
    }
    out.extend_from_slice(b"\x1b[0m\x1b[K");
}

#[derive(Default)]
pub struct Renderer {
    shown: Vec<Row>,
    /// The cursor shape and colour last sent.
    look: Option<(u16, Option<String>)>,
}

impl Renderer {
    pub fn new() -> Renderer {
        Renderer::default()
    }

    /// Forget what is on the terminal: the next frame is drawn whole.
    pub fn invalidate(&mut self) {
        self.shown.clear();
        self.look = None;
    }

    /// Draw `frame`, sending only the rows that changed, and the cursor's
    /// shape and colour when they changed.
    pub fn draw(&mut self, frame: Frame, cols: usize, out: &mut Vec<u8>) {
        for (r, row) in frame.rows.iter().enumerate() {
            if self.shown.get(r) == Some(row) {
                continue;
            }
            cup(out, r, 0);
            emit_row(row, cols, out);
        }
        let look = (frame.shape, frame.colour);
        if self.look.as_ref() != Some(&look) {
            csi_num(out, b"\x1b[", look.0 as u32, b" q");
            match &look.1 {
                Some(colour) => {
                    out.extend_from_slice(b"\x1b]12;");
                    out.extend_from_slice(colour.as_bytes());
                    out.push(0x07);
                }
                None => out.extend_from_slice(b"\x1b]112\x07"),
            }
            self.look = Some(look);
        }
        cup(out, frame.cursor.0, frame.cursor.1);
        self.shown = frame.rows;
    }
}

fn mode(out: &mut Vec<u8>, private: bool, n: u16, on: bool) {
    out.extend_from_slice(if private { b"\x1b[?" } else { b"\x1b[" });
    push_num(out, n as u32);
    out.push(if on { b'h' } else { b'l' });
}

/// Take the terminal into copy mode. On the main screen the terminal's own
/// alternate screen is used, so that leaving brings the screen back exactly;
/// when the child is itself on the alternate screen, copy mode draws over it
/// and [`leave`] repaints it.
pub fn enter(st: &State, _cfg: &Config, out: &mut Vec<u8>) {
    if !st.on_alt {
        out.extend_from_slice(b"\x1b[?1049h");
    }
    // Modes of the child that would change what is typed or drawn here.
    for m in &st.modes.mouse {
        mode(out, true, *m, false);
    }
    if !st.modes.bracketed_paste {
        // A paste during copy mode must be recognisable, to be ignored.
        mode(out, true, 2004, true);
    }
    if st.modes.insert {
        mode(out, false, 4, false);
    }
    if st.cur.origin {
        mode(out, true, 6, false);
    }
    if st.modes.modify_other_keys.is_some() {
        out.extend_from_slice(b"\x1b[>4;0m");
    }
    if st.on_alt && st.kitty_flags() != 0 {
        // Kitty keyboard protocol: plain keys while copy mode is on. (The
        // terminal's alternate screen has flags of its own, at zero.)
        out.extend_from_slice(b"\x1b[>0u");
    }
    if st.cur.charsets != [Charset::Ascii; 2] || st.cur.shift != 0 {
        out.extend_from_slice(b"\x1b(B\x0f");
    }
    // The cursor's shape and colour come with the first frame.
    mode(out, true, 25, true);
    out.extend_from_slice(b"\x1b[0m");
}

/// Give the terminal back as the child left it.
pub fn leave(st: &State, out: &mut Vec<u8>) {
    out.extend_from_slice(b"\x1b[0m");
    // The cursor's colour and shape go back to the child's choice, or to
    // the terminal's own.
    match &st.cursor_color {
        Some(colour) => {
            out.extend_from_slice(b"\x1b]12;");
            out.extend_from_slice(colour);
            out.push(0x07);
        }
        None => out.extend_from_slice(b"\x1b]112\x07"),
    }
    csi_num(out, b"\x1b[", st.cursor_style.unwrap_or(0) as u32, b" q");
    if st.on_alt {
        // Repaint the child's alternate screen from the model.
        for (r, row) in st.grid().iter().enumerate() {
            cup(out, r, 0);
            emit_row(row, st.cols, out);
        }
        if st.kitty_flags() != 0 {
            out.extend_from_slice(b"\x1b[<u");
        }
        out.extend_from_slice(if st.cur.charsets[0] == Charset::Graphics { b"\x1b(0" } else { b"\x1b(B" });
        out.extend_from_slice(if st.cur.charsets[1] == Charset::Graphics { b"\x1b)0" } else { b"\x1b)B" });
        out.push(if st.cur.shift == 1 { 0x0e } else { 0x0f });
        if st.cur.origin {
            mode(out, true, 6, true);
        }
        // Cursor addressing is relative to the margins in origin mode.
        let row = if st.cur.origin { st.cur.row.saturating_sub(st.top) } else { st.cur.row };
        if st.cur.pending {
            // The cursor stood just past the last column. Writing the last
            // character again puts it back there.
            let line = &st.grid()[st.cur.row];
            let mut col = st.cols - 1;
            if col > 0 && col < line.cells.len() && line.cells[col].width == 0 {
                col -= 1;
            }
            let mut tail = Row::new();
            tail.cells = line.cells.get(col..).map(|c| c.to_vec()).unwrap_or_default();
            if let Some(extra) = line.comb_at(col) {
                tail.comb.push((0, extra.to_string()));
            }
            cup(out, row, col);
            if tail.cells.is_empty() {
                out.push(b' ');
            } else {
                emit_cells(&tail, out);
            }
        } else {
            cup(out, row, st.cur.col);
        }
        st.cur.pen.write_sgr(out);
        if st.modes.insert {
            mode(out, false, 4, true);
        }
    } else {
        if st.cur.origin {
            mode(out, true, 6, true);
        }
        if st.modes.insert {
            mode(out, false, 4, true);
        }
        out.extend_from_slice(b"\x1b[?1049l");
    }
    if !st.modes.cursor_visible {
        mode(out, true, 25, false);
    }
    for m in &st.modes.mouse {
        mode(out, true, *m, true);
    }
    if !st.modes.bracketed_paste {
        mode(out, true, 2004, false);
    }
    if let Some(level) = st.modes.modify_other_keys {
        csi_num(out, b"\x1b[>4;", level as u32, b"m");
    }
}

/// The cells of `row` with their rendition and nothing after them.
fn emit_cells(row: &Row, out: &mut Vec<u8>) {
    let mut utf8 = [0u8; 4];
    for (col, cell) in row.cells.iter().enumerate() {
        if cell.width == 0 {
            continue;
        }
        cell.pen.write_sgr(out);
        out.extend_from_slice(cell.ch().encode_utf8(&mut utf8).as_bytes());
        if let Some(extra) = row.comb_at(col) {
            out.extend_from_slice(extra.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::Term;

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).replace('\x1b', "E").replace('\x07', "B")
    }

    #[test]
    fn main_screen_round_trip() {
        let mut t = Term::new(4, 20, 100);
        t.feed(b"$ ls\r\nfile");
        let cfg = Config::default();
        let mut out = Vec::new();
        enter(&t.st, &cfg, &mut out);
        assert_eq!(text(&out), "E[?1049hE[?2004hE[?25hE[0m");
        out.clear();
        leave(&t.st, &mut out);
        assert_eq!(text(&out), "E[0mE]112BE[0 qE[?1049lE[?2004l");
    }

    #[test]
    fn child_modes_are_put_back() {
        let mut t = Term::new(4, 20, 100);
        t.feed(b"\x1b[?2004h\x1b[?1000h\x1b[?1006h\x1b[?25l\x1b[5 q\x1b]12;red\x07\x1b[>4;2m");
        let cfg = Config::default();
        let mut out = Vec::new();
        enter(&t.st, &cfg, &mut out);
        assert_eq!(text(&out), "E[?1049hE[?1000lE[?1006lE[>4;0mE[?25hE[0m");
        out.clear();
        leave(&t.st, &mut out);
        assert_eq!(text(&out), "E[0mE]12;redBE[5 qE[?1049lE[?25lE[?1000hE[?1006hE[>4;2m");
    }

    #[test]
    fn alternate_screen_is_repainted() {
        let mut t = Term::new(2, 6, 100);
        t.feed(b"\x1b[?1049h\x1b[31mred\x1b[m\r\n\x1b[1mab");
        let cfg = Config::default();
        let mut out = Vec::new();
        enter(&t.st, &cfg, &mut out);
        assert!(!text(&out).contains("1049"));
        out.clear();
        leave(&t.st, &mut out);
        assert_eq!(
            text(&out),
            "E[0mE]112BE[0 qE[1;1HE[0;31mredE[0mE[KE[2;1HE[0;1mabE[0mE[KE(BE)B\x0fE[2;3HE[0;1mE[?2004l"
        );
    }

    #[test]
    fn pending_wrap_is_recreated() {
        let mut t = Term::new(2, 4, 100);
        t.feed(b"\x1b[?1049habcd");
        assert!(t.st.cur.pending);
        let mut out = Vec::new();
        leave(&t.st, &mut out);
        assert!(text(&out).contains("E[1;4HE[0md"));
    }

    #[test]
    fn frames_are_drawn_by_difference() {
        let mut t = Term::new(3, 10, 100);
        t.feed("one\r\n한글 x\r\nthree".as_bytes());
        let rows: Vec<Row> = t.st.grid().iter().cloned().collect();
        let frame = |rows: Vec<Row>, cursor, colour: Option<&str>| Frame { rows, cursor, shape: 6, colour: colour.map(str::to_string) };
        let mut r = Renderer::new();
        let mut out = Vec::new();
        r.draw(frame(rows.clone(), (2, 5), None), 10, &mut out);
        assert_eq!(
            text(&out),
            "E[1;1HE[0moneE[0mE[KE[2;1HE[0m한E[3G글E[5G xE[0mE[KE[3;1HE[0mthreeE[0mE[KE[6 qE]112BE[3;6H"
        );
        out.clear();
        let mut changed = rows.clone();
        changed[0].cells[0].c = 'O';
        r.draw(frame(changed.clone(), (0, 0), None), 10, &mut out);
        assert_eq!(text(&out), "E[1;1HE[0mOneE[0mE[KE[1;1H");
        // The cursor's colour is sent again only when it changes.
        out.clear();
        r.draw(frame(changed, (0, 1), Some("#c1deff")), 10, &mut out);
        assert_eq!(text(&out), "E[6 qE]12;#c1deffBE[1;2H");
    }
}
