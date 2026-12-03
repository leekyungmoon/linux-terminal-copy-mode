//! What the terminal sends: finding the copy mode key among the bytes going
//! to the child, and turning bytes into keys while copy mode is on.

/// Alt-Shift-C as a terminal sends it.
///
/// Usually `ESC C`. A program that turned on the kitty keyboard protocol or
/// xterm's modifyOtherKeys gets `CSI 99;4u`, `CSI 67;4u` or `CSI 27;4;67~`.
fn csi_key(seq: &[u8]) -> Option<(u32, u32, u32)> {
    // `seq` is a whole CSI sequence. Returns (code, modifiers, event).
    let body = &seq[2..seq.len() - 1];
    if !body.iter().all(|b| b.is_ascii_digit() || *b == b';' || *b == b':') {
        return None;
    }
    let text = std::str::from_utf8(body).ok()?;
    let mut params = text.split(';');
    let num = |s: &str| s.parse::<u32>().ok();
    match seq[seq.len() - 1] {
        b'u' => {
            let mut key = params.next()?.split(':');
            let code = num(key.next()?)?;
            let shifted = key.next().and_then(num);
            let mut mods = params.next().unwrap_or("1").split(':');
            let modifiers = mods.next().and_then(num).unwrap_or(1);
            let event = mods.next().and_then(num).unwrap_or(1);
            // With the shifted key reported, use it: Shift is then part of it.
            Some((shifted.unwrap_or(code), modifiers, event))
        }
        b'~' => {
            if num(params.next()?)? != 27 {
                return None;
            }
            let modifiers = num(params.next()?)?;
            let code = num(params.next()?)?;
            Some((code, modifiers, 1))
        }
        _ => None,
    }
}

const MOD_SHIFT: u32 = 1;
const MOD_ALT: u32 = 2;
/// Ctrl, Super, Hyper and Meta: not part of any key copy mode knows.
const MOD_OTHERS: u32 = 4 | 8 | 16 | 32;

fn is_trigger_csi(seq: &[u8]) -> bool {
    match csi_key(seq) {
        Some((code, modifiers, 1)) => {
            let m = modifiers.saturating_sub(1);
            if m & MOD_ALT == 0 || m & MOD_OTHERS != 0 {
                return false;
            }
            code == 'C' as u32 || (code == 'c' as u32 && m & MOD_SHIFT != 0)
        }
        _ => false,
    }
}

/// Length of the CSI sequence at the start of `buf`, if it is all there.
fn csi_len(buf: &[u8]) -> Option<usize> {
    if buf.len() < 3 || buf[0] != 0x1b || buf[1] != b'[' {
        return None;
    }
    for (i, b) in buf.iter().enumerate().skip(2).take(40) {
        match b {
            0x30..=0x3f | 0x20..=0x2f => {}
            0x40..=0x7e => return Some(i + 1),
            _ => return None,
        }
    }
    None
}

/// Watches the bytes typed while copy mode is off.
#[derive(Default)]
pub struct Scanner {
    /// Inside a bracketed paste: pasted text never triggers copy mode.
    paste: bool,
    /// Progress through `ESC [ 2 0 0|1 ~`.
    marker: u8,
    marker_end: bool,
}

impl Scanner {
    /// The copy mode key in `buf`, as (offset, length). The key has to
    /// arrive whole in one read, which is how a terminal sends it; `ESC`
    /// then `C` typed by hand arrive apart and pass through.
    pub fn find(&mut self, buf: &[u8]) -> Option<(usize, usize)> {
        let mut found = None;
        let mut i = 0;
        while i < buf.len() {
            let b = buf[i];
            if !self.paste && found.is_none() && b == 0x1b && self.marker == 0 {
                if buf.get(i + 1) == Some(&b'C') {
                    found = Some((i, 2));
                } else if let Some(len) = csi_len(&buf[i..]) {
                    if is_trigger_csi(&buf[i..i + len]) {
                        found = Some((i, len));
                    }
                }
            }
            // Track ESC [ 2 0 0 ~ and ESC [ 2 0 1 ~ across reads.
            self.marker = match (self.marker, b) {
                (_, 0x1b) => 1,
                (1, b'[') => 2,
                (2, b'2') => 3,
                (3, b'0') => 4,
                (4, b'0') => {
                    self.marker_end = false;
                    5
                }
                (4, b'1') => {
                    self.marker_end = true;
                    5
                }
                (5, b'~') => {
                    self.paste = !self.marker_end;
                    0
                }
                _ => 0,
            };
            i += 1;
        }
        found
    }

    /// The child turned bracketed paste off or on: no paste is in progress.
    pub fn reset_paste(&mut self) {
        self.paste = false;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Char(char),
    /// Ctrl with a letter (`Ctrl('v')`), or `Ctrl(' ')` for Ctrl-Space.
    Ctrl(char),
    Alt(char),
    Up,
    Down,
    Left,
    Right,
    AltLeft,
    AltRight,
    PageUp,
    PageDown,
    Home,
    End,
    Tab,
    ShiftTab,
    Enter,
    Backspace,
    Esc,
    /// Not a key: an answer from the terminal, or a focus report. It goes
    /// on to the child.
    Forward(Vec<u8>),
}

/// Turns bytes into keys while copy mode is on.
#[derive(Default)]
pub struct KeyParser {
    buf: Vec<u8>,
    paste: bool,
}

enum Step {
    Key(Key, usize),
    Skip(usize),
    Wait,
}

fn modified(code: u32, modifiers: u32) -> Option<Key> {
    let m = modifiers.saturating_sub(1);
    let c = char::from_u32(code)?;
    if m & (8 | 16 | 32) != 0 {
        return None;
    }
    let shifted = |c: char| if m & MOD_SHIFT != 0 { c.to_ascii_uppercase() } else { c };
    Some(match (code, m & MOD_ALT != 0, m & 4 != 0) {
        (27, false, false) => Key::Esc,
        (13, false, false) => Key::Enter,
        (9, false, false) => {
            if m & MOD_SHIFT != 0 {
                Key::ShiftTab
            } else {
                Key::Tab
            }
        }
        (127, false, false) => Key::Backspace,
        (_, false, true) => Key::Ctrl(c.to_ascii_lowercase()),
        (_, true, false) => Key::Alt(shifted(c)),
        (_, false, false) => Key::Char(shifted(c)),
        _ => return None,
    })
}

impl KeyParser {
    pub fn new() -> KeyParser {
        KeyParser::default()
    }

    /// An escape sequence is unfinished: if nothing more comes soon it was
    /// the Esc key.
    pub fn waiting(&self) -> bool {
        !self.buf.is_empty()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Key> {
        self.buf.extend_from_slice(bytes);
        self.drain(false)
    }

    /// Nothing more came: what is waiting is what was typed.
    pub fn timeout(&mut self) -> Vec<Key> {
        self.drain(true)
    }

    fn drain(&mut self, timed_out: bool) -> Vec<Key> {
        let mut keys = Vec::new();
        let mut at = 0;
        while at < self.buf.len() {
            if self.paste {
                // Pasted text is not keys. Drop it up to the end marker.
                const END: &[u8] = b"\x1b[201~";
                match self.buf[at..].windows(END.len()).position(|w| w == END) {
                    Some(p) => {
                        at += p + END.len();
                        self.paste = false;
                    }
                    None => {
                        // Keep a tail that may be the start of the marker.
                        let keep = (self.buf.len() - at).min(END.len() - 1);
                        at = self.buf.len() - keep;
                        break;
                    }
                }
                continue;
            }
            match self.step(&self.buf[at..], timed_out) {
                Step::Key(Key::Forward(bytes), n) if bytes == b"\x1b[200~" => {
                    self.paste = true;
                    at += n;
                }
                Step::Key(key, n) => {
                    keys.push(key);
                    at += n;
                }
                Step::Skip(n) => at += n,
                Step::Wait => break,
            }
        }
        self.buf.drain(..at);
        if timed_out && !self.paste {
            self.buf.clear();
        }
        keys
    }

    fn step(&self, b: &[u8], timed_out: bool) -> Step {
        match b[0] {
            0x1b => self.escape(b, timed_out),
            0x00 => Step::Key(Key::Ctrl(' '), 1),
            0x09 => Step::Key(Key::Tab, 1),
            0x0d | 0x0a => Step::Key(Key::Enter, 1),
            0x7f | 0x08 => Step::Key(Key::Backspace, 1),
            c @ 0x01..=0x1a => Step::Key(Key::Ctrl((b'a' + c - 1) as char), 1),
            0x1c..=0x1f => Step::Skip(1),
            c if c < 0x80 => Step::Key(Key::Char(c as char), 1),
            c => {
                let len = match c {
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf7 => 4,
                    _ => return Step::Skip(1),
                };
                if b.len() < len {
                    return if timed_out { Step::Skip(b.len()) } else { Step::Wait };
                }
                match std::str::from_utf8(&b[..len]).ok().and_then(|s| s.chars().next()) {
                    Some(ch) => Step::Key(Key::Char(ch), len),
                    None => Step::Skip(1),
                }
            }
        }
    }

    fn escape(&self, b: &[u8], timed_out: bool) -> Step {
        if b.len() == 1 {
            return if timed_out { Step::Key(Key::Esc, 1) } else { Step::Wait };
        }
        match b[1] {
            b'[' => self.csi(b, timed_out),
            b'O' => {
                if b.len() < 3 {
                    return if timed_out { Step::Key(Key::Alt('O'), 2) } else { Step::Wait };
                }
                let key = match b[2] {
                    b'A' => Key::Up,
                    b'B' => Key::Down,
                    b'C' => Key::Right,
                    b'D' => Key::Left,
                    b'H' => Key::Home,
                    b'F' => Key::End,
                    b'M' => Key::Enter,
                    _ => return Step::Skip(3),
                };
                Step::Key(key, 3)
            }
            // A string from the terminal (an answer to a query): to the child.
            b']' | b'P' | b'_' | b'^' | b'X' => {
                for i in 2..b.len() {
                    if b[i] == 0x07 && b[1] == b']' {
                        return Step::Key(Key::Forward(b[..=i].to_vec()), i + 1);
                    }
                    if b[i] == 0x1b && b.get(i + 1) == Some(&b'\\') {
                        return Step::Key(Key::Forward(b[..i + 2].to_vec()), i + 2);
                    }
                }
                if timed_out || b.len() > 1 << 20 {
                    Step::Skip(b.len())
                } else {
                    Step::Wait
                }
            }
            0x1b => Step::Key(Key::Esc, 1),
            c if c < 0x20 || c == 0x7f => Step::Skip(2),
            c if c < 0x80 => Step::Key(Key::Alt(c as char), 2),
            _ => match self.step(&b[1..], timed_out) {
                Step::Key(Key::Char(ch), n) => Step::Key(Key::Alt(ch), n + 1),
                Step::Wait => Step::Wait,
                _ => Step::Skip(2),
            },
        }
    }

    fn csi(&self, b: &[u8], timed_out: bool) -> Step {
        // X10 mouse report: three raw bytes follow.
        if b.len() >= 3 && b[2] == b'M' {
            return if b.len() >= 6 {
                Step::Skip(6)
            } else if timed_out {
                Step::Skip(b.len())
            } else {
                Step::Wait
            };
        }
        let Some(len) = csi_len(b) else {
            return if timed_out || b.len() > 44 { Step::Skip(b.len().min(44)) } else { Step::Wait };
        };
        let seq = &b[..len];
        let body = &seq[2..len - 1];
        let last = seq[len - 1];
        // The modifier, when present, is the second parameter.
        let modifier = std::str::from_utf8(body)
            .ok()
            .and_then(|s| s.split(';').nth(1))
            .and_then(|s| s.split(':').next())
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1);
        let alt = modifier.saturating_sub(1) & MOD_ALT != 0;
        let first = std::str::from_utf8(body).ok().and_then(|s| s.split(';').next()).and_then(|s| s.parse::<u32>().ok());
        let key = match (last, first) {
            (b'A', _) => Key::Up,
            (b'B', _) => Key::Down,
            (b'C', _) if alt => Key::AltRight,
            (b'D', _) if alt => Key::AltLeft,
            (b'C', _) => Key::Right,
            (b'D', _) => Key::Left,
            (b'H', _) => Key::Home,
            (b'F', _) => Key::End,
            (b'Z', _) => Key::ShiftTab,
            (b'~', Some(5)) => Key::PageUp,
            (b'~', Some(6)) => Key::PageDown,
            (b'~', Some(1 | 7)) => Key::Home,
            (b'~', Some(4 | 8)) => Key::End,
            (b'~', Some(200)) => Key::Forward(seq.to_vec()),
            (b'u', _) | (b'~', Some(27)) => {
                match csi_key(seq).and_then(|(code, m, event)| if event == 3 { None } else { modified(code, m) }) {
                    Some(key) => key,
                    None => return Step::Skip(len),
                }
            }
            // Focus reports and the terminal's answers belong to the child.
            (b'I' | b'O', None) | (b'R' | b'c' | b'n' | b't' | b'y', _) => Key::Forward(seq.to_vec()),
            _ => return Step::Skip(len),
        };
        Step::Key(key, len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_forms() {
        let mut s = Scanner::default();
        assert_eq!(s.find(b"ls\x1bC"), Some((2, 2)));
        assert_eq!(s.find(b"\x1b[99;4u"), Some((0, 7)));
        assert_eq!(s.find(b"\x1b[67;4u"), Some((0, 7)));
        assert_eq!(s.find(b"\x1b[99:67;4u"), Some((0, 10)));
        assert_eq!(s.find(b"\x1b[99;132u"), Some((0, 9)));
        assert_eq!(s.find(b"\x1b[27;4;67~"), Some((0, 10)));
        // Not the key: plain c, Alt-c, Ctrl-Alt-Shift-c, a release, ESC alone.
        assert_eq!(s.find(b"\x1bc"), None);
        assert_eq!(s.find(b"\x1b[99;3u"), None);
        assert_eq!(s.find(b"\x1b[99;8u"), None);
        assert_eq!(s.find(b"\x1b[99;4:3u"), None);
        assert_eq!(s.find(b"\x1b"), None);
        // ESC and C in separate reads are two keys typed by hand.
        assert_eq!(s.find(b"C"), None);
    }

    #[test]
    fn paste_is_not_a_trigger() {
        let mut s = Scanner::default();
        assert_eq!(s.find(b"\x1b[200~text\x1bC more"), None);
        assert_eq!(s.find(b"still \x1bC pasting"), None);
        assert_eq!(s.find(b"end\x1b[201~\x1bC"), Some((9, 2)));
        // The markers may be split across reads.
        assert_eq!(s.find(b"\x1b[20"), None);
        assert_eq!(s.find(b"0~\x1bC"), None);
        assert_eq!(s.find(b"\x1b[2"), None);
        assert_eq!(s.find(b"01~"), None);
        assert_eq!(s.find(b"\x1bC"), Some((0, 2)));
    }

    fn keys(bytes: &[u8]) -> Vec<Key> {
        let mut p = KeyParser::new();
        let mut out = p.feed(bytes);
        out.extend(p.timeout());
        out
    }

    #[test]
    fn plain_and_control_keys() {
        assert_eq!(keys(b"hj V"), [Key::Char('h'), Key::Char('j'), Key::Char(' '), Key::Char('V')]);
        assert_eq!(keys(b"\x16\x0b\x03\x07\x00"), [Key::Ctrl('v'), Key::Ctrl('k'), Key::Ctrl('c'), Key::Ctrl('g'), Key::Ctrl(' ')]);
        assert_eq!(keys(b"\r\t\x7f"), [Key::Enter, Key::Tab, Key::Backspace]);
        assert_eq!(keys("한글".as_bytes()), [Key::Char('한'), Key::Char('글')]);
    }

    #[test]
    fn escape_sequences() {
        assert_eq!(keys(b"\x1b[A\x1b[B\x1b[C\x1b[D"), [Key::Up, Key::Down, Key::Right, Key::Left]);
        assert_eq!(keys(b"\x1bOA\x1bOD"), [Key::Up, Key::Left]);
        assert_eq!(keys(b"\x1b[5~\x1b[6~\x1b[H\x1b[F\x1b[Z"), [Key::PageUp, Key::PageDown, Key::Home, Key::End, Key::ShiftTab]);
        assert_eq!(keys(b"\x1b[1;3C\x1b[1;3D"), [Key::AltRight, Key::AltLeft]);
        assert_eq!(keys(b"\x1bc\x1bC\x1bb\x1bf\x1bm"), [Key::Alt('c'), Key::Alt('C'), Key::Alt('b'), Key::Alt('f'), Key::Alt('m')]);
        assert_eq!(keys(b"\x1b"), [Key::Esc]);
        assert_eq!(keys(b"\x1b\x1b[A"), [Key::Esc, Key::Up]);
    }

    #[test]
    fn enhanced_key_reports() {
        assert_eq!(keys(b"\x1b[99;4u"), [Key::Alt('C')]);
        assert_eq!(keys(b"\x1b[99;3u"), [Key::Alt('c')]);
        assert_eq!(keys(b"\x1b[118;5u"), [Key::Ctrl('v')]);
        assert_eq!(keys(b"\x1b[27u\x1b[13u\x1b[32u"), [Key::Esc, Key::Enter, Key::Char(' ')]);
        assert_eq!(keys(b"\x1b[27;4;67~"), [Key::Alt('C')]);
        // A key release is not a key.
        assert_eq!(keys(b"\x1b[99;4:3u"), []);
    }

    #[test]
    fn split_sequences_wait() {
        let mut p = KeyParser::new();
        assert_eq!(p.feed(b"\x1b"), []);
        assert!(p.waiting());
        assert_eq!(p.feed(b"[A"), [Key::Up]);
        assert!(!p.waiting());
        assert_eq!(p.feed(b"\x1b"), []);
        assert_eq!(p.timeout(), [Key::Esc]);
        assert_eq!(p.feed(&"한".as_bytes()[..1]), []);
        assert_eq!(p.feed(&"한".as_bytes()[1..]), [Key::Char('한')]);
    }

    #[test]
    fn non_keys() {
        // A paste is dropped whole, even across reads.
        let mut p = KeyParser::new();
        assert_eq!(p.feed(b"j\x1b[200~yy q"), [Key::Char('j')]);
        assert_eq!(p.feed(b"more\x1b[20"), []);
        assert_eq!(p.feed(b"1~k"), [Key::Char('k')]);
        // Mouse reports are dropped; answers from the terminal go on.
        assert_eq!(keys(b"\x1b[<0;10;5M\x1b[M !!x"), [Key::Char('x')]);
        assert_eq!(keys(b"\x1b[12;40R"), [Key::Forward(b"\x1b[12;40R".to_vec())]);
        assert_eq!(keys(b"\x1b]11;rgb:0/0/0\x07y"), [Key::Forward(b"\x1b]11;rgb:0/0/0\x07".to_vec()), Key::Char('y')]);
        assert_eq!(keys(b"\x1b[I"), [Key::Forward(b"\x1b[I".to_vec())]);
    }
}
