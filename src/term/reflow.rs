//! Rewrapping lines when the width changes, as VTE and tmux do.

use std::collections::VecDeque;

use super::cell::{Cell, Row};
use super::scrollback::Scrollback;
use super::{default_tabs, Cursor, State};

/// Rewrap physical `rows` to `cols` columns. Rows whose `wrapped` flag is set
/// are joined with the next one before being split again. Each point in
/// `points` is a (row, column) position that is moved with its text.
pub fn rewrap(rows: Vec<Row>, cols: usize, points: &mut [(usize, usize)]) -> Vec<Row> {
    let cols = cols.max(1);
    let mut out: Vec<Row> = Vec::with_capacity(rows.len());
    let mut new_points: Vec<Option<(usize, usize)>> = vec![None; points.len()];
    let mut start = 0;
    while start < rows.len() {
        let mut end = start;
        while end + 1 < rows.len() && rows[end].wrapped {
            end += 1;
        }
        // Flatten the logical line: one entry per character (wide ones once).
        let mut cells: Vec<(Cell, Option<&str>)> = Vec::new();
        // For each source row: index of its first cell in `cells`.
        let mut row_start: Vec<usize> = Vec::with_capacity(end - start + 1);
        // Tracked points on this line: (point index, cell index, columns
        // past the text, 1 when on the second half of a wide character).
        let mut tracked: Vec<(usize, usize, usize, usize)> = Vec::new();
        for (r, row) in rows[start..=end].iter().enumerate() {
            let first = cells.len();
            row_start.push(first);
            // The whole row, erased cells included, as VTE rewraps it.
            let used = row.cells.len();
            let mut col_to_cell = Vec::with_capacity(used + 1);
            for col in 0..used {
                let cell = row.cells[col];
                if cell.width == 0 {
                    col_to_cell.push(cells.len().saturating_sub(1).max(first));
                    continue;
                }
                col_to_cell.push(cells.len());
                cells.push((cell, row.comb_at(col)));
            }
            for (i, p) in points.iter().enumerate() {
                if p.0 != start + r {
                    continue;
                }
                if p.1 < used {
                    tracked.push((i, col_to_cell[p.1], 0, (row.cells[p.1].width == 0) as usize));
                } else {
                    tracked.push((i, cells.len(), p.1 - used, 0));
                }
            }
        }
        let prompt_cells: Vec<usize> = rows[start..=end]
            .iter()
            .zip(&row_start)
            .filter(|(row, _)| row.prompt)
            .map(|(_, first)| *first)
            .collect();

        // Lay the cells out again.
        let first_out = out.len();
        let mut row = Row::new();
        let mut width = 0;
        // Output position of each cell index, and of the end of the text.
        let mut pos: Vec<(usize, usize)> = Vec::with_capacity(cells.len() + 1);
        for (cell, comb) in &cells {
            let w = cell.width as usize;
            if width + w > cols {
                row.wrapped = true;
                out.push(std::mem::take(&mut row));
                width = 0;
            }
            pos.push((out.len(), width));
            let col = row.cells.len();
            row.cells.push(*cell);
            if w == 2 {
                row.cells.push(Cell { c: ' ', pen: cell.pen, width: 0 });
            }
            if let Some(extra) = comb {
                row.comb.push((col as u16, (*extra).to_string()));
            }
            width += w;
        }
        pos.push((out.len(), width));
        out.push(row);
        for first in prompt_cells {
            let target = pos[first.min(pos.len() - 1)].0;
            out[target.max(first_out)].prompt = true;
        }
        for (i, cell, past, half) in tracked {
            let (r, c) = pos[cell.min(pos.len() - 1)];
            // A point standing past the text keeps its distance from it; at
            // the right edge it waits just past the last column, so that
            // what is written next wraps.
            new_points[i] = Some(if past > 0 { (r, (c + past).min(cols)) } else { (r, c + half) });
        }
        start = end + 1;
    }
    for (p, n) in points.iter_mut().zip(new_points) {
        *p = n.unwrap_or((out.len().saturating_sub(1), 0));
    }
    out
}

impl State {
    /// Follow a change of the terminal's size, the way VTE does: the text is
    /// rewrapped and stays anchored at the bottom, and rows below the
    /// cursor's line give way before the top scrolls off.
    pub fn resize(&mut self, rows: usize, cols: usize) {
        let rows = rows.max(1);
        let cols = cols.max(1);
        if rows == self.rows && cols == self.cols {
            return;
        }
        let old_cols = self.cols;
        if cols != old_cols && !self.sb.is_empty() {
            self.sb_mixed = true;
        }
        let point = |c: &Cursor| (c.row, if c.pending { old_cols } else { c.col });
        // The main screen's cursor is the live one, or the one saved when
        // the alternate screen took over.
        let saved = self.screens[0].saved.clone();
        let mut points = vec![if self.on_alt { saved.as_ref().map_or((0, 0), point) } else { point(&self.cur) }];
        if !self.on_alt {
            if let Some(saved) = saved.as_ref() {
                points.push(point(saved));
            }
        }
        self.resize_main(rows, cols, &mut points);
        let mut alt_cursor = (self.cur.row, self.cur.col);
        self.resize_alt(rows, cols, &mut alt_cursor);

        self.rows = rows;
        self.cols = cols;
        self.tabs = default_tabs(cols);
        self.top = 0;
        self.bot = rows - 1;
        let place = |c: &mut Cursor, p: (usize, usize)| {
            c.row = p.0.min(rows - 1);
            c.pending = p.1 >= cols;
            c.col = p.1.min(cols - 1);
        };
        if self.on_alt {
            self.cur.row = alt_cursor.0.min(rows - 1);
            self.cur.col = alt_cursor.1.min(cols - 1);
            self.cur.pending = false;
            if let Some(saved) = self.screens[0].saved.as_mut() {
                place(saved, points[0]);
            }
        } else {
            place(&mut self.cur, points[0]);
            if let Some(saved) = self.screens[0].saved.as_mut() {
                place(saved, points[1]);
            }
        }
        if let Some(saved) = self.screens[1].saved.as_mut() {
            saved.row = saved.row.min(rows - 1);
            saved.col = saved.col.min(cols - 1);
            saved.pending = false;
        }
    }

    /// Take rows from the end of the scrollback, whole lines at a time and
    /// rewrapped to `cols`, until `want` rows are in hand; what is left over
    /// goes back.
    fn pull_history(&mut self, want: usize, cols: usize) -> Vec<Row> {
        let mut pulled: Vec<Row> = Vec::new();
        while pulled.len() < want && !self.sb.is_empty() {
            let last = self.sb.pop().unwrap();
            let continues = last.wrapped;
            let mut line = vec![last];
            while self.sb.last_wrapped() {
                line.push(self.sb.pop().unwrap());
            }
            line.reverse();
            let mut rows = rewrap(line, cols, &mut []);
            if continues {
                if let Some(end) = rows.last_mut() {
                    end.wrapped = true;
                }
            }
            rows.extend(pulled);
            pulled = rows;
        }
        let extra = pulled.len().saturating_sub(want);
        for row in pulled.drain(..extra) {
            self.sb.push(&row);
        }
        pulled
    }

    /// `points[0]` is the cursor; the rest are moved along with their text.
    fn resize_main(&mut self, rows: usize, cols: usize, points: &mut [(usize, usize)]) {
        let old_rows = self.rows;
        let grid = std::mem::take(&mut self.screens[0].grid);
        // Rows that exist, in VTE's sense: every row touched so far, down
        // to the cursor's.
        let content = self.ring_rows.max(points[0].0 + 1).clamp(1, old_rows);
        for p in points.iter_mut() {
            p.0 = p.0.min(content - 1);
        }
        // The row just below the cursor's line, counted from the screen top.
        let mut below = (points[0].0 + 1).min(content);
        while below < content && grid[below - 1].wrapped {
            below += 1;
        }
        let old_top_lines = below as isize;

        let mut lines: Vec<Row> = Vec::new();
        if cols != self.cols {
            while self.sb.last_wrapped() {
                lines.push(self.sb.pop().unwrap());
            }
            lines.reverse();
        }
        let pulled = lines.len();
        lines.extend(grid.into_iter().take(content));
        let mut below = below + pulled;
        if cols != self.cols {
            let at_end = below >= lines.len();
            let mut tracked: Vec<(usize, usize)> = points.iter().map(|p| (p.0 + pulled, p.1)).collect();
            tracked.push((below.min(lines.len().saturating_sub(1)), 0));
            lines = rewrap(lines, cols, &mut tracked);
            let marker = tracked.pop().unwrap();
            // The cursor's row exists, even past the last line of text.
            while lines.len() <= tracked[0].0 {
                lines.push(Row::new());
            }
            below = if at_end { lines.len() } else { marker.0 };
            for (p, t) in points.iter_mut().zip(tracked) {
                *p = t;
            }
        } else {
            for p in points.iter_mut() {
                p.0 += pulled;
            }
        }

        if cols != self.cols && self.sb.len() <= 4 * rows.max(old_rows) {
            // Whether everything fits on the screen depends on how long a
            // short scrollback is at the new width: rewrap it now. A long
            // one is rewrapped when copy mode first needs it.
            self.normalize_scrollback_to(cols);
        }
        let total = self.sb.len() + lines.len();
        if total > rows {
            // Too much for the screen: keep the bottom in view, but let rows
            // below the cursor's line go first so that the line stays put.
            let new_top_lines = below as isize - (lines.len() as isize - rows as isize);
            let drop = ((total - rows) as isize)
                .min((lines.len() - below.min(lines.len())) as isize)
                .min(old_top_lines - new_top_lines);
            if drop > 0 {
                lines.truncate(lines.len() - drop as usize);
            }
        }
        let total = self.sb.len() + lines.len();
        if lines.len() > rows {
            let extra = lines.len() - rows;
            for row in lines.drain(..extra) {
                self.sb.push(&row);
            }
            for p in points.iter_mut() {
                p.0 = p.0.saturating_sub(extra);
            }
        } else if lines.len() < rows && !self.sb.is_empty() {
            // Room to spare: lines come back from the scrollback.
            let want = (rows - lines.len()).min(total.saturating_sub(lines.len()));
            let mut more = self.pull_history(want, cols);
            for p in points.iter_mut() {
                p.0 += more.len();
            }
            more.extend(lines);
            lines = more;
            if lines.len() > rows {
                let extra = lines.len() - rows;
                for row in lines.drain(..extra) {
                    self.sb.push(&row);
                }
                for p in points.iter_mut() {
                    p.0 = p.0.saturating_sub(extra);
                }
            }
        }
        self.ring_rows = lines.len().clamp(1, rows);
        for p in points.iter_mut() {
            p.0 = p.0.min(self.ring_rows - 1);
        }
        let mut grid: VecDeque<Row> = lines.into();
        while grid.len() < rows {
            grid.push_back(Row::new());
        }
        self.screens[0].grid = grid;
    }

    /// The alternate screen is not rewrapped: its application redraws.
    fn resize_alt(&mut self, rows: usize, cols: usize, cursor: &mut (usize, usize)) {
        let old_rows = self.rows;
        let grid = &mut self.screens[1].grid;
        if cols < self.cols {
            for row in grid.iter_mut() {
                row.split_wide(cols);
                row.cells.truncate(cols);
                row.comb.retain(|(c, _)| (*c as usize) < cols);
                row.wrapped = false;
            }
        }
        if rows < old_rows {
            let content = grid.iter().rposition(|r| !r.is_empty()).map_or(0, |i| i + 1).max(cursor.0 + 1);
            let mut excess = old_rows - rows;
            let blank = (old_rows - content).min(excess);
            grid.truncate(old_rows - blank);
            excess -= blank;
            for _ in 0..excess {
                grid.pop_front();
            }
            cursor.0 = cursor.0.saturating_sub(excess);
        }
        while grid.len() < rows {
            grid.push_back(Row::new());
        }
    }

    /// Rewrap the whole scrollback to the current width. Rows are captured
    /// at whatever width the screen had; this is done once, when copy mode
    /// is about to show them.
    pub fn normalize_scrollback(&mut self) {
        self.normalize_scrollback_to(self.cols);
    }

    fn normalize_scrollback_to(&mut self, cols: usize) {
        if !self.sb_mixed {
            return;
        }
        self.sb_mixed = false;
        let mut fresh = Scrollback::new(self.sb.limit());
        let mut line: Vec<Row> = Vec::new();
        let len = self.sb.len();
        for i in 0..len {
            let row = self.sb.get(i);
            let wrapped = row.wrapped;
            line.push(row);
            if !wrapped || i + 1 == len {
                // The last line may continue on the screen: keep its flag.
                let continues = wrapped;
                let mut rows = rewrap(std::mem::take(&mut line), cols, &mut []);
                if continues {
                    if let Some(last) = rows.last_mut() {
                        last.wrapped = true;
                    }
                }
                for r in &rows {
                    fresh.push(r);
                }
            }
        }
        self.sb = fresh;
    }
}

#[cfg(test)]
mod tests {
    use super::super::Term;

    fn screen(t: &Term) -> Vec<String> {
        t.st.screen_text()
    }

    fn history(t: &Term) -> Vec<String> {
        (0..t.st.sb.len()).map(|i| { let r = t.st.sb.get(i); r.text(0, r.text_len()) }).collect()
    }

    #[test]
    fn narrower_then_wider() {
        let mut t = Term::new(4, 10, 100);
        t.feed(b"0123456789abcde\r\nxy");
        assert_eq!(screen(&t), ["0123456789", "abcde", "xy", ""]);
        t.st.resize(4, 5);
        assert_eq!(screen(&t), ["01234", "56789", "abcde", "xy"]);
        assert!(t.st.grid()[0].wrapped && t.st.grid()[1].wrapped && !t.st.grid()[2].wrapped);
        assert_eq!((t.st.cur.row, t.st.cur.col), (3, 2));
        t.st.resize(4, 20);
        assert_eq!(screen(&t), ["0123456789abcde", "xy", "", ""]);
        assert_eq!((t.st.cur.row, t.st.cur.col), (1, 2));
    }

    #[test]
    fn narrowing_pushes_top_to_history() {
        let mut t = Term::new(2, 6, 100);
        t.feed(b"abcdef\r\n123");
        t.st.resize(2, 3);
        assert_eq!(history(&t), ["abc"]);
        assert_eq!(screen(&t), ["def", "123"]);
        assert_eq!((t.st.cur.row, t.st.cur.col), (1, 2));
        // Wider again: the line is whole and the history line comes back.
        t.st.resize(2, 6);
        assert_eq!(history(&t), Vec::<String>::new());
        assert_eq!(screen(&t), ["abcdef", "123"]);
    }

    #[test]
    fn wide_characters_rewrap_whole() {
        let mut t = Term::new(3, 6, 100);
        t.feed("한글한글".as_bytes());
        assert_eq!(screen(&t), ["한글한", "글", ""]);
        t.st.resize(3, 5);
        assert_eq!(screen(&t), ["한글", "한글", ""]);
        t.st.resize(3, 8);
        assert_eq!(screen(&t), ["한글한글", "", ""]);
    }

    #[test]
    fn rows_change() {
        let mut t = Term::new(3, 10, 100);
        t.feed(b"a\r\nb\r\nc\r\nd");
        assert_eq!(history(&t), ["a"]);
        t.st.resize(2, 10);
        assert_eq!(history(&t), ["a", "b"]);
        assert_eq!(screen(&t), ["c", "d"]);
        assert_eq!(t.st.cur.row, 1);
        t.st.resize(4, 10);
        assert_eq!(history(&t), Vec::<String>::new());
        assert_eq!(screen(&t), ["a", "b", "c", "d"]);
        assert_eq!(t.st.cur.row, 3);
        // Empty rows below the cursor are dropped before anything scrolls.
        let mut t = Term::new(4, 10, 100);
        t.feed(b"a\r\nb");
        t.st.resize(2, 10);
        assert_eq!(screen(&t), ["a", "b"]);
        assert_eq!(history(&t), Vec::<String>::new());
    }

    #[test]
    fn scrollback_is_normalised_on_demand() {
        // A short scrollback is rewrapped at once.
        let mut t = Term::new(2, 10, 100);
        t.feed(b"0123456789abcdefghij\r\nshort\r\nx\r\ny");
        assert_eq!(history(&t), ["0123456789", "abcdefghij", "short"]);
        t.st.resize(2, 5);
        assert!(!t.st.sb_mixed);
        assert_eq!(history(&t), ["01234", "56789", "abcde", "fghij", "short"]);
        assert!(t.st.sb.is_wrapped(0) && t.st.sb.is_wrapped(2) && !t.st.sb.is_wrapped(3));
        t.st.resize(2, 20);
        assert_eq!(history(&t), ["0123456789abcdefghij", "short"]);

        // A long one waits until it is needed.
        let mut t = Term::new(2, 10, 1000);
        for i in 0..40 {
            t.feed(format!("line {i} 0123456789\r\n").as_bytes());
        }
        t.st.resize(2, 5);
        assert!(t.st.sb_mixed);
        // The oldest line is still as wide as it was written.
        assert_eq!(history(&t)[0], "line 0 012");
        t.st.normalize_scrollback();
        assert!(!t.st.sb_mixed);
        assert_eq!(history(&t)[..4], ["line", "0 012", "34567", "89"]);
    }

    #[test]
    fn prompt_mark_survives() {
        let mut t = Term::new(3, 10, 100);
        t.feed(b"out\r\n\x1b]133;A\x07$ a long command");
        assert!(t.st.grid()[1].prompt);
        t.st.resize(3, 6);
        let marks: Vec<bool> = t.st.grid().iter().map(|r| r.prompt).collect();
        let hist: Vec<bool> = (0..t.st.sb.len()).map(|i| t.st.sb.is_prompt(i)).collect();
        assert_eq!(history(&t), ["out"]);
        assert_eq!(hist, [false]);
        assert_eq!(marks, [true, false, false]);
    }
}
