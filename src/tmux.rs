//! Copy mode for a tmux pane.
//!
//! tmux draws its panes itself, so the relay outside tmux cannot show a
//! pane's history. Instead Alt-Shift-C in tmux runs `copymode --tmux-open`,
//! which opens this same copy mode in a popup without borders laid exactly
//! over the pane (`copymode --tmux-view`). The popup shows the pane and its
//! history as `tmux capture-pane` gives them, so copy mode looks and behaves
//! the same inside tmux as outside it. Where that cannot be done, tmux's own
//! copy mode opens instead.

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;

use crate::clipboard;
use crate::config::Config;
use crate::copy::{CopyMode, Outcome};
use crate::input::KeyParser;
use crate::render::Renderer;
use crate::sys;
use crate::term::Term;

/// Milliseconds to wait for the rest of an escape sequence.
const ESC_WAIT: i32 = 25;

/// The tmux of the server this runs under: the server's own program when
/// it can be found (the `tmux` on PATH may be another version), else `tmux`.
fn program() -> OsString {
    if let Some(var) = std::env::var_os("TMUX") {
        let var = var.to_string_lossy().into_owned();
        if let Some(pid) = var.split(',').nth(1).filter(|p| p.chars().all(|c| c.is_ascii_digit())) {
            if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
                if exe.is_file() {
                    return exe.into_os_string();
                }
            }
        }
    }
    "tmux".into()
}

fn tmux(args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new(program()).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn tmux_text(args: &[&str]) -> Option<String> {
    tmux(args).map(|out| String::from_utf8_lossy(&out).trim_end_matches('\n').to_string())
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// tmux's own copy mode, when this one cannot be had.
fn fallback(pane: &str) {
    let _ = Command::new(program())
        .args(["copy-mode", "-t", pane])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// `copymode --tmux-open PANE CLIENT`, run by the Alt-Shift-C binding: the
/// popup over PANE on CLIENT. It returns when the popup has closed.
pub fn open(pane: &str, client: &str) -> i32 {
    let opened = (|| {
        let size = tmux_text(&["display-message", "-p", "-t", pane, "#{pane_width} #{pane_height}"])?;
        let mut it = size.split_whitespace();
        let (width, height) = (it.next()?.to_string(), it.next()?.to_string());
        let exe = std::env::current_exe().ok()?;
        let command = format!("exec {} --tmux-view {}", quote(&exe.to_string_lossy()), quote(pane));
        // The popup's left edge and bottom line are the pane's; tmux works
        // out where those are on the client, status line included.
        let status = Command::new(program())
            .args(["display-popup", "-B", "-E", "-c", client, "-t", pane])
            .args(["-x", "#{popup_pane_left}", "-y", "#{popup_pane_bottom}", "-w", &width, "-h", &height])
            .arg(&command)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?;
        status.success().then_some(())
    })();
    if opened.is_none() {
        // An old tmux, or a pane larger than the client's terminal.
        fallback(pane);
    }
    0
}

/// `copymode --tmux-view PANE`, inside the popup.
pub fn view(pane: &str) -> i32 {
    match run(pane) {
        Some(()) => 0,
        None => {
            fallback(pane);
            1
        }
    }
}

/// The model of a captured pane: `capture-pane -p -e -J` output, one
/// logical line per line, wrapped again at the pane's width.
fn model(captured: &[u8], rows: usize, cols: usize, history: usize) -> Term {
    let mut term = Term::new(rows, cols, history);
    let mut lines: Vec<&[u8]> = captured.split(|b| *b == b'\n').collect();
    if lines.last().map_or(false, |l| l.is_empty()) {
        lines.pop();
    }
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            term.feed(b"\r\n");
        }
        term.feed(line);
    }
    term.st.normalize_scrollback();
    term
}

fn run(pane: &str) -> Option<()> {
    let mut cfg = Config::load();
    if cfg.copy_command.is_none() {
        // Copies go where tmux sends its own.
        cfg.copy_command = tmux_text(&["show-options", "-sv", "copy-command"]).filter(|c| !c.trim().is_empty());
    }
    let info = tmux_text(&["display-message", "-p", "-t", pane, "#{pane_width} #{pane_height} #{cursor_x} #{cursor_y} #{history_size}"])?;
    let n: Vec<usize> = info.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let [cols, pane_rows, cursor_x, cursor_y, history] = n[..] else { return None };
    // The popup should be the pane's size; if tmux made it smaller, show
    // the bottom of the pane.
    let rows = sys::get_winsize(1).map(|ws| ws.ws_row as usize).filter(|r| *r > 0).unwrap_or(pane_rows).min(pane_rows);
    if cols == 0 || rows == 0 {
        return None;
    }
    // What the pane shows, with its colours and each wrapped line in one
    // piece, comes first. Its history (a fifth of a second for 100,000
    // lines) follows while copy mode is already on.
    let limit = cfg.history.max(history + pane_rows);
    let shown = tmux(&["capture-pane", "-p", "-e", "-J", "-S", "0", "-E", "-", "-t", pane])?;
    let mut term = model(&shown, rows, cols, limit);
    let (history_tx, history_rx) = mpsc::channel::<Term>();
    let (wake, woken) = sys::pipe().ok()?;
    sys::set_nonblocking(wake);
    if history > 0 {
        let pane = pane.to_string();
        std::thread::spawn(move || {
            if let Some(all) = tmux(&["capture-pane", "-p", "-e", "-J", "-S", "-", "-E", "-", "-t", &pane]) {
                let _ = history_tx.send(model(&all, rows, cols, limit));
            }
            let _ = sys::write(woken, b"!");
        });
    }
    let mut copy = CopyMode::new(&term.st);
    // The pane's cursor, counted from the end like everything else.
    let line = (term.st.sb.len() + rows + cursor_y).checked_sub(pane_rows).unwrap_or(0);
    copy.place(&term.st, line, cursor_x);

    let saved = sys::get_termios(0)?;
    sys::set_termios(0, &sys::raw(&saved));
    let winch = sys::signal_pipe(&[libc::SIGWINCH]).ok();
    let mut keys = KeyParser::new();
    let mut renderer = Renderer::new();
    let mut out = b"\x1b[?25h\x1b[0m".to_vec();
    renderer.draw(copy.frame(&term.st, &cfg), copy.cols, &mut out);
    sys::write_all(1, &out, 1000);
    let mut buf = [0u8; 4096];
    let copied = 'keys: loop {
        let mut fds = vec![
            libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: wake, events: libc::POLLIN, revents: 0 },
        ];
        if let Some(fd) = winch {
            fds.push(libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
        }
        let ready = sys::poll(&mut fds, if keys.waiting() { ESC_WAIT } else { -1 }).ok()?;
        if fds.len() > 2 && fds[2].revents != 0 {
            // The client changed size: copy mode ends here, as the popup no
            // longer lies over the pane.
            break None;
        }
        let mut batch = Vec::new();
        if fds[1].revents != 0 {
            let _ = sys::read(wake, &mut buf);
            if let Ok(full) = history_rx.try_recv() {
                // The history came: it goes above what is shown, unless the
                // pane changed meanwhile.
                if copy.add_history(&term.st, &full.st) {
                    term = full;
                }
            }
        }
        if ready == 0 {
            batch = keys.timeout();
        } else if fds[0].revents & libc::POLLIN != 0 {
            match sys::read(0, &mut buf) {
                Ok(n) if n > 0 => batch = keys.feed(&buf[..n]),
                _ => break None,
            }
        } else if fds[0].revents != 0 {
            break None;
        }
        for key in batch {
            match copy.key(&term.st, key) {
                Outcome::Continue | Outcome::Forward(_) => {}
                Outcome::Exit => break 'keys None,
                Outcome::Copy(text) => break 'keys Some(text),
            }
        }
        let mut out = Vec::new();
        renderer.draw(copy.frame(&term.st, &cfg), copy.cols, &mut out);
        sys::write_all(1, &out, 1000);
    };
    sys::set_termios(0, &saved);
    if let Some(text) = copied {
        let done = clipboard::copy_wait(&cfg, &text);
        // tmux's paste buffer gets it too, as with tmux's own copy; and its
        // clipboard (OSC 52) when no command took the text.
        let mut load = Command::new(program());
        load.args(if done { &["load-buffer", "-"][..] } else { &["load-buffer", "-w", "-"][..] });
        if let Ok(mut child) = load.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
    }
    Some(())
}

/// Run `command` for the copy in a session of its own: a clipboard tool
/// that stays behind to serve the selection (wl-copy, xclip) must outlive
/// the popup.
pub fn detached(command: &mut Command) -> &mut Command {
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        })
    }
}
