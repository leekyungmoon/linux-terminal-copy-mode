//! The relay. Bytes pass between the real terminal and the child's
//! pseudo-terminal untouched; a screen model follows what the child writes.
//! The copy mode key is the one thing taken out of the input: it freezes the
//! model, shows it on the terminal's alternate screen and lets the user
//! select from it, while the child's output waits.

use std::ffi::CString;
use std::io;
use std::os::unix::io::RawFd;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use crate::clipboard;
use crate::config::Config;
use crate::copy::{CopyMode, Outcome};
use crate::input::{Key, KeyParser, Scanner};
use crate::render::{self, Renderer};
use crate::sys;
use crate::term::Term;

const READ_CHUNK: usize = 64 * 1024;
/// Stop reading the child while this much of its output is still unsent, so
/// that Ctrl-C stops a flood as promptly as without the relay.
const OUT_HIGH: usize = 256 * 1024;
const IN_MAX: usize = 1024 * 1024;
/// Output held back during copy mode; beyond this the child waits.
const HELD_MAX: usize = 16 * 1024 * 1024;
/// How long Esc waits for the rest of an escape sequence.
const ESC_WAIT: i32 = 25;

/// Messages to the anchor process.
pub const MSG_STARTED: u8 = b'S';
pub const MSG_FAILED: u8 = b'F';
pub const MSG_BUSY: u8 = b'B';
pub const MSG_IDLE: u8 = b'I';

pub struct Setup {
    pub argv: Vec<CString>,
    pub login: bool,
    /// The real terminal.
    pub tty_path: CString,
    /// Its settings before the relay touched it.
    pub termios: libc::termios,
    /// Write end of the pipe to the anchor, or -1.
    pub ctl: RawFd,
    /// Read end of a pipe the anchor holds open, or -1: it closes when the
    /// anchor is gone.
    pub life: RawFd,
}

/// Bytes waiting for a descriptor.
#[derive(Default)]
struct Queue {
    buf: Vec<u8>,
    pos: usize,
}

impl Queue {
    fn push(&mut self, bytes: &[u8]) {
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    fn len(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Write as much as the descriptor takes now. `Err` when it is gone.
    fn flush(&mut self, fd: RawFd) -> io::Result<()> {
        while self.pos < self.buf.len() {
            match sys::write(fd, &self.buf[self.pos..]) {
                Ok(n) => self.pos += n,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) => return Err(err),
            }
        }
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        } else if self.pos > OUT_HIGH {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        Ok(())
    }

    fn pending(&self) -> &[u8] {
        &self.buf[self.pos..]
    }
}

struct Session {
    copy: CopyMode,
    keys: KeyParser,
    renderer: Renderer,
    /// What gives the terminal back to the child, worked out on the way in.
    leave: Vec<u8>,
    /// The child is on the alternate screen: copy mode drew over it.
    alt: bool,
}

struct Relay {
    tty: RawFd,
    master: RawFd,
    child: libc::pid_t,
    sig: RawFd,
    life: RawFd,
    ctl: RawFd,
    cfg: Config,
    term: Term,
    /// The model failed: from then on this is a plain relay.
    broken: bool,
    scanner: Scanner,
    out: Queue,
    inp: Queue,
    held: Vec<u8>,
    session: Option<Session>,
    /// The copy mode key was typed; waiting for the child's output to reach
    /// the end of an escape sequence.
    want_copy: Option<Instant>,
    /// Typed after the key, before copy mode was up.
    early_keys: Vec<u8>,
    saved: libc::termios,
    raw: libc::termios,
    ws: libc::winsize,
    child_status: Option<i32>,
    master_open: bool,
    tty_gone: bool,
    /// Our cursor position query has not been answered yet.
    cpr_pending: bool,
    /// Tests only (COPYMODE_TEST_FAULT): fail in the model when the child
    /// writes this text, to prove that the shell survives it.
    fault: Option<Vec<u8>>,
    busy: Option<bool>,
    active: bool,
    last_busy_check: Instant,
}

/// `ESC [ row ; col R` in `data`: (row, col, start, end).
fn find_cpr(data: &[u8]) -> Option<(usize, usize, usize, usize)> {
    let mut i = 0;
    while i + 5 < data.len() + 1 {
        if data[i] == 0x1b && data.get(i + 1) == Some(&b'[') {
            let mut j = i + 2;
            let mut nums = [0usize; 2];
            let mut k = 0;
            let mut digits = 0;
            while j < data.len() {
                match data[j] {
                    b @ b'0'..=b'9' => {
                        nums[k] = nums[k].saturating_mul(10).saturating_add((b - b'0') as usize);
                        digits += 1;
                    }
                    b';' if k == 0 && digits > 0 => {
                        k = 1;
                        digits = 0;
                    }
                    b'R' if k == 1 && digits > 0 => return Some((nums[0], nums[1], i, j + 1)),
                    _ => break,
                }
                j += 1;
            }
        }
        i += 1;
    }
    None
}

/// Ask the terminal where its cursor is, so that the model starts in step
/// with a screen that already has something on it. Returns the position
/// (zero-based), what else was typed meanwhile, and whether the answer is
/// still to come.
fn query_cursor(tty: RawFd) -> (Option<(usize, usize)>, Vec<u8>, bool) {
    if !sys::write_all(tty, b"\x1b[6n", 100) {
        return (None, Vec::new(), false);
    }
    let deadline = Instant::now() + Duration::from_millis(150);
    let mut got = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
        if left <= 0 {
            return (None, got, true);
        }
        let mut fds = [libc::pollfd { fd: tty, events: libc::POLLIN, revents: 0 }];
        if sys::poll(&mut fds, left).unwrap_or(0) == 0 {
            continue;
        }
        match sys::read(tty, &mut buf) {
            Ok(0) => return (None, got, false),
            Ok(n) => got.extend_from_slice(&buf[..n]),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(_) => return (None, got, false),
        }
        if let Some((row, col, start, end)) = find_cpr(&got) {
            got.drain(start..end);
            return (Some((row.saturating_sub(1), col.saturating_sub(1))), got, false);
        }
    }
}

fn send(ctl: RawFd, message: u8) {
    if ctl >= 0 {
        let _ = sys::write(ctl, &[message]);
    }
}

/// Run the relay. Returns the exit code of the child, or 125 after telling
/// the anchor that the relay could not start (it then runs the command
/// directly on the terminal).
pub fn run(setup: Setup, cfg: Config) -> i32 {
    let failed = |ctl: RawFd| {
        send(ctl, MSG_FAILED);
        125
    };
    // A failure inside the relay is handled below; it must never be printed
    // over the user's screen. It is noted in a file instead.
    std::panic::set_hook(Box::new(|info| {
        let dir = match std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
            Some(dir) => std::path::PathBuf::from(dir),
            None => match std::env::var_os("HOME") {
                Some(home) => std::path::PathBuf::from(home).join(".local/state"),
                None => return,
            },
        }
        .join("copymode");
        let path = dir.join("failures.log");
        if std::fs::metadata(&path).map_or(false, |m| m.len() > 256 * 1024) {
            return;
        }
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let _ = writeln!(file, "copymode {}: {info}", env!("CARGO_PKG_VERSION"));
        }
    }));
    let Ok(tty) = sys::open_tty(&setup.tty_path) else { return failed(setup.ctl) };
    let ws = sys::get_winsize(tty).filter(|ws| ws.ws_row > 0 && ws.ws_col > 0).unwrap_or(libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    });
    let Ok((master, slave)) = sys::open_pty() else { return failed(setup.ctl) };
    sys::set_nonblocking(master);
    let Ok(sig) = sys::signal_pipe(&[libc::SIGWINCH, libc::SIGCHLD, libc::SIGHUP, libc::SIGTERM, libc::SIGCONT]) else {
        return failed(setup.ctl);
    };
    for s in [libc::SIGINT, libc::SIGQUIT, libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU, libc::SIGPIPE] {
        sys::ignore_signal(s);
    }
    // The shell start-up files check this to see that they are wrapped.
    std::env::set_var("COPYMODE_TTY", slave.to_string_lossy().as_ref());
    let Ok(child) = sys::spawn_on_pty(&setup.argv, setup.login, &slave, &setup.termios, &ws) else {
        return failed(setup.ctl);
    };
    send(setup.ctl, MSG_STARTED);

    let raw = sys::raw(&setup.termios);
    sys::set_termios(tty, &raw);
    let (cursor, typed, cpr_pending) = query_cursor(tty);
    let mut term = Term::new(ws.ws_row as usize, ws.ws_col as usize, cfg.history);
    if let Some((row, col)) = cursor {
        term.st.set_cursor(row, col);
    }
    let mut relay = Relay {
        tty,
        master,
        child,
        sig,
        life: setup.life,
        ctl: setup.ctl,
        cfg,
        term,
        broken: false,
        scanner: Scanner::default(),
        out: Queue::default(),
        inp: Queue::default(),
        held: Vec::new(),
        session: None,
        want_copy: None,
        early_keys: Vec::new(),
        saved: setup.termios,
        raw,
        ws,
        child_status: None,
        master_open: true,
        tty_gone: false,
        cpr_pending,
        fault: std::env::var_os("COPYMODE_TEST_FAULT").map(|v| v.to_string_lossy().into_owned().into_bytes()).filter(|v| !v.is_empty()),
        busy: None,
        active: true,
        last_busy_check: Instant::now(),
    };
    relay.inp.push(&typed);
    let mut failures = 0;
    loop {
        // Whatever goes wrong in the model or in copy mode must not take
        // the user's shell down with it: fall back to relaying only.
        match catch_unwind(AssertUnwindSafe(|| relay.main_loop())) {
            Ok(code) => return code,
            Err(_) => {
                failures += 1;
                relay.broken = true;
                relay.abandon_copy();
                if failures > 3 {
                    return relay.terminate(libc::SIGTERM);
                }
            }
        }
    }
}

impl Relay {
    fn main_loop(&mut self) -> i32 {
        let mut buf = vec![0u8; READ_CHUNK];
        loop {
            if let Some(code) = self.child_status {
                return self.finish(code, &mut buf);
            }
            if self.tty_gone {
                return self.terminate(libc::SIGHUP);
            }
            let copying = self.session.is_some();
            let mut tty_events = 0;
            if self.inp.len() < IN_MAX {
                tty_events |= libc::POLLIN;
            }
            if !self.out.is_empty() {
                tty_events |= libc::POLLOUT;
            }
            let mut master_events = 0;
            if if copying { self.held.len() < HELD_MAX } else { self.out.len() < OUT_HIGH } {
                master_events |= libc::POLLIN;
            }
            if !self.inp.is_empty() {
                master_events |= libc::POLLOUT;
            }
            let mut fds = [
                libc::pollfd { fd: self.sig, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: self.life, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: self.tty, events: tty_events, revents: 0 },
                libc::pollfd { fd: if self.master_open { self.master } else { -1 }, events: master_events, revents: 0 },
            ];
            let timeout = if self.session.as_ref().map_or(false, |s| s.keys.waiting()) {
                ESC_WAIT
            } else if self.want_copy.is_some() {
                20
            } else if self.active {
                250
            } else {
                -1
            };
            match sys::poll(&mut fds, timeout) {
                Ok(0) => {
                    self.on_timeout();
                    continue;
                }
                Ok(_) => {}
                Err(_) => return self.terminate(libc::SIGTERM),
            }
            if fds[0].revents != 0 {
                if let Some(code) = self.on_signals() {
                    return code;
                }
            }
            if fds[1].revents != 0 {
                // The anchor is gone, and the terminal with it.
                return self.terminate(libc::SIGHUP);
            }
            if fds[3].revents & libc::POLLIN != 0 {
                self.on_child_output(&mut buf);
            } else if fds[3].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                self.master_open = false;
            }
            if fds[2].revents & libc::POLLIN != 0 {
                self.on_terminal_input(&mut buf);
            } else if fds[2].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                self.tty_gone = true;
            }
            if fds[3].revents & libc::POLLOUT != 0 && self.inp.flush(self.master).is_err() {
                self.master_open = false;
            }
            if !self.out.is_empty() && self.out.flush(self.tty).is_err() {
                self.tty_gone = true;
            }
            if self.active && self.last_busy_check.elapsed() >= Duration::from_millis(250) {
                self.report_busy();
            }
        }
    }

    fn on_timeout(&mut self) {
        if self.session.as_ref().map_or(false, |s| s.keys.waiting()) {
            let keys = self.session.as_mut().map(|s| s.keys.timeout()).unwrap_or_default();
            self.handle_keys(keys);
            self.flush();
            return;
        }
        if self.want_copy.is_some() {
            self.try_enter();
            self.flush();
            return;
        }
        if self.active {
            self.active = false;
            self.report_busy();
        }
    }

    fn flush(&mut self) {
        if !self.out.is_empty() && self.out.flush(self.tty).is_err() {
            self.tty_gone = true;
        }
        if !self.inp.is_empty() && self.master_open && self.inp.flush(self.master).is_err() {
            self.master_open = false;
        }
    }

    /// Tell the anchor whether a program other than the child itself is in
    /// the foreground, so that the terminal can warn before closing.
    fn report_busy(&mut self) {
        self.last_busy_check = Instant::now();
        let busy = sys::foreground(self.master).map_or(false, |fg| fg != self.child);
        if self.busy != Some(busy) {
            self.busy = Some(busy);
            send(self.ctl, if busy { MSG_BUSY } else { MSG_IDLE });
        }
    }

    fn on_signals(&mut self) -> Option<i32> {
        let mut buf = [0u8; 64];
        let n = sys::read(self.sig, &mut buf).unwrap_or(0);
        for &sig in &buf[..n] {
            match sig as libc::c_int {
                libc::SIGWINCH => self.resize(),
                libc::SIGCHLD => {
                    while let Some((pid, code)) = sys::reap() {
                        if pid == self.child {
                            self.child_status = Some(code);
                        }
                    }
                }
                libc::SIGCONT => {
                    sys::set_termios(self.tty, &self.raw);
                }
                sig @ (libc::SIGHUP | libc::SIGTERM) => return Some(self.terminate(sig)),
                _ => {}
            }
        }
        None
    }

    /// Run `f` on the model. A panic there turns the model off for good.
    fn guard(&mut self, f: impl FnOnce(&mut Relay)) -> bool {
        if self.broken {
            return false;
        }
        if catch_unwind(AssertUnwindSafe(|| f(self))).is_ok() {
            return true;
        }
        self.broken = true;
        self.abandon_copy();
        false
    }

    /// Feed the child's output to the model.
    fn absorb(&mut self, data: &[u8]) {
        let pasting = self.term.st.modes.bracketed_paste;
        self.guard(|r| {
            if let Some(mark) = &r.fault {
                if data.windows(mark.len()).any(|w| w == &mark[..]) {
                    panic!("fault requested by COPYMODE_TEST_FAULT");
                }
            }
            r.term.feed(data)
        });
        if pasting != self.term.st.modes.bracketed_paste {
            self.scanner.reset_paste();
        }
    }

    fn on_child_output(&mut self, buf: &mut [u8]) {
        let n = match sys::read(self.master, buf) {
            Ok(0) => {
                self.master_open = false;
                return;
            }
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => return,
            Err(_) => {
                self.master_open = false;
                return;
            }
        };
        self.active = true;
        let data = &buf[..n];
        if self.session.is_some() {
            self.held.extend_from_slice(data);
            return;
        }
        // To the terminal first: it draws while the model catches up.
        self.out.push(data);
        if self.out.flush(self.tty).is_err() {
            self.tty_gone = true;
        }
        self.absorb(data);
        if self.want_copy.is_some() {
            self.try_enter();
        }
    }

    fn on_terminal_input(&mut self, buf: &mut [u8]) {
        let n = match sys::read(self.tty, buf) {
            Ok(0) => {
                self.tty_gone = true;
                return;
            }
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => return,
            Err(_) => {
                self.tty_gone = true;
                return;
            }
        };
        self.active = true;
        let mut data = &buf[..n];
        let mut spliced;
        if self.cpr_pending {
            // The late answer to our own question is not for the child.
            if let Some((row, col, start, end)) = find_cpr(data) {
                self.cpr_pending = false;
                spliced = data[..start].to_vec();
                spliced.extend_from_slice(&data[end..]);
                data = &spliced;
                let _ = (row, col);
            }
        }
        if self.session.is_some() {
            let keys = self.session.as_mut().map(|s| s.keys.feed(data)).unwrap_or_default();
            self.handle_keys(keys);
        } else if self.want_copy.is_some() {
            self.early_keys.extend_from_slice(data);
        } else {
            match self.scanner.find(data) {
                Some((at, len)) if self.copy_allowed() => {
                    self.inp.push(&data[..at]);
                    self.early_keys.extend_from_slice(&data[at + len..]);
                    self.want_copy = Some(Instant::now());
                    self.try_enter();
                }
                _ => self.inp.push(data),
            }
        }
        self.flush();
    }

    /// Whether the copy mode key is ours: not when the model is off, and
    /// not when the program in the foreground wants the key for itself
    /// (tmux has its own copy mode on the same key).
    fn copy_allowed(&self) -> bool {
        if self.broken || self.child_status.is_some() {
            return false;
        }
        let name = sys::foreground(self.master).and_then(sys::process_name).unwrap_or_default();
        !self.cfg.passthrough.iter().any(|p| name == *p || name.starts_with(&format!("{p}:")))
    }

    /// Enter copy mode once the child's output stands between sequences, or
    /// when it has kept us waiting too long.
    fn try_enter(&mut self) {
        let Some(since) = self.want_copy else { return };
        if !self.term.at_boundary() && since.elapsed() < Duration::from_millis(100) {
            return;
        }
        self.want_copy = None;
        let entered = self.guard(|r| {
            r.term.st.normalize_scrollback();
            let st = &r.term.st;
            let copy = CopyMode::new(st);
            let mut leave = Vec::new();
            render::leave(st, &mut leave);
            let mut out = Vec::new();
            render::enter(st, &r.cfg, &mut out);
            let mut renderer = Renderer::new();
            let (frame, cursor) = copy.frame(st, &r.cfg);
            renderer.draw(frame, cursor, copy.cols, &mut out);
            r.out.push(&out);
            r.session = Some(Session { copy, keys: KeyParser::new(), renderer, leave, alt: st.on_alt });
        });
        let early = std::mem::take(&mut self.early_keys);
        if entered && !early.is_empty() {
            let keys = self.session.as_mut().map(|s| s.keys.feed(&early)).unwrap_or_default();
            self.handle_keys(keys);
        }
    }

    fn handle_keys(&mut self, keys: Vec<Key>) {
        if keys.is_empty() {
            return;
        }
        let mut leaving: Option<Option<String>> = None;
        let mut forward = Vec::new();
        let ok = self.guard(|r| {
            let st = &r.term.st;
            let Some(session) = r.session.as_mut() else { return };
            for key in keys {
                match session.copy.key(st, key) {
                    Outcome::Continue => {}
                    Outcome::Exit => {
                        leaving = Some(None);
                        break;
                    }
                    Outcome::Copy(text) => {
                        leaving = Some(Some(text));
                        break;
                    }
                    Outcome::Forward(bytes) => forward.extend_from_slice(&bytes),
                }
            }
            if leaving.is_none() {
                let mut out = Vec::new();
                let (frame, cursor) = session.copy.frame(st, &r.cfg);
                session.renderer.draw(frame, cursor, session.copy.cols, &mut out);
                r.out.push(&out);
            }
        });
        self.inp.push(&forward);
        if ok {
            if let Some(text) = leaving {
                self.leave_copy(text);
            }
        }
    }

    /// Leave copy mode: the terminal goes back to the child, the text (if
    /// any) to the clipboard, and what the child wrote meanwhile follows.
    fn leave_copy(&mut self, text: Option<String>) {
        let Some(session) = self.session.take() else { return };
        self.out.push(&session.leave);
        if let Some(text) = text {
            let mut osc = Vec::new();
            clipboard::copy(&self.cfg, text, &mut osc);
            self.out.push(&osc);
        }
        let held = std::mem::take(&mut self.held);
        if !held.is_empty() {
            self.out.push(&held);
            self.absorb(&held);
        }
        if session.alt {
            // The application's screen was repainted from the model; a
            // window-size signal makes most applications draw it again
            // themselves.
            if let Some(fg) = sys::foreground(self.master) {
                sys::kill(-fg, libc::SIGWINCH);
            }
        }
    }

    /// Copy mode cannot go on (the model failed): give the terminal back.
    fn abandon_copy(&mut self) {
        self.want_copy = None;
        self.early_keys.clear();
        if let Some(session) = self.session.take() {
            self.out.push(&session.leave);
        }
        let held = std::mem::take(&mut self.held);
        self.out.push(&held);
    }

    fn resize(&mut self) {
        let Some(ws) = sys::get_winsize(self.tty) else { return };
        let same = ws.ws_row == self.ws.ws_row && ws.ws_col == self.ws.ws_col;
        self.ws = ws;
        sys::set_winsize(self.master, &ws);
        if same || ws.ws_row == 0 || ws.ws_col == 0 {
            return;
        }
        let (rows, cols) = (ws.ws_row as usize, ws.ws_col as usize);
        self.guard(|r| {
            r.term.st.resize(rows, cols);
            let Some(session) = r.session.as_mut() else { return };
            r.term.st.normalize_scrollback();
            let st = &r.term.st;
            session.copy.resized(st);
            session.leave.clear();
            render::leave(st, &mut session.leave);
            // What the terminal shows after a resize is its own business:
            // clear and draw afresh.
            session.renderer.invalidate();
            let mut out = b"\x1b[0m\x1b[2J".to_vec();
            let (frame, cursor) = session.copy.frame(st, &r.cfg);
            session.renderer.draw(frame, cursor, session.copy.cols, &mut out);
            r.out.push(&out);
        });
        self.flush();
    }

    /// The child has ended: pass on what it wrote last and return its code.
    fn finish(&mut self, code: i32, buf: &mut [u8]) -> i32 {
        while self.master_open {
            match sys::read(self.master, buf) {
                Ok(n) if n > 0 => {
                    if self.session.is_some() {
                        self.held.extend_from_slice(&buf[..n]);
                    } else {
                        self.out.push(&buf[..n]);
                    }
                }
                _ => break,
            }
        }
        self.broken = true; // nothing reads the model any more
        self.abandon_copy();
        sys::write_all(self.tty, self.out.pending(), 2000);
        sys::set_termios(self.tty, &self.saved);
        code
    }

    /// The terminal is closing or we were told to stop: hang up the child's
    /// terminal, as a terminal emulator does, and go.
    fn terminate(&mut self, sig: libc::c_int) -> i32 {
        self.broken = true;
        self.abandon_copy();
        if !self.tty_gone {
            sys::write_all(self.tty, self.out.pending(), 200);
            sys::set_termios(self.tty, &self.saved);
        }
        sys::kill(self.child, libc::SIGHUP);
        sys::close(self.master);
        self.master_open = false;
        let deadline = Instant::now() + Duration::from_millis(500);
        while self.child_status.is_none() && Instant::now() < deadline {
            while let Some((pid, code)) = sys::reap() {
                if pid == self.child {
                    self.child_status = Some(code);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        128 + sig
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_reports() {
        assert_eq!(find_cpr(b"\x1b[12;40R"), Some((12, 40, 0, 8)));
        assert_eq!(find_cpr(b"ls\x1b[1;1Rx"), Some((1, 1, 2, 8)));
        assert_eq!(find_cpr(b"\x1b[A\x1b[3;7R"), Some((3, 7, 3, 9)));
        assert_eq!(find_cpr(b"\x1b[12R"), None);
        assert_eq!(find_cpr(b"\x1b[;5R"), None);
        assert_eq!(find_cpr(b"\x1b[1;2"), None);
    }

    #[test]
    fn queue() {
        let mut q = Queue::default();
        q.push(b"abc");
        q.pos = 2;
        assert_eq!((q.len(), q.pending()), (1, &b"c"[..]));
        q.pos = 3;
        q.push(b"de");
        assert_eq!((q.pos, q.pending()), (0, &b"de"[..]));
    }
}
