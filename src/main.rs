//! copymode: iTerm2-style keyboard copy mode for any terminal.
//!
//! A transparent relay between the terminal and the shell. Everything the
//! shell writes goes to the terminal untouched, and a model of the screen
//! is kept alongside. Alt-Shift-C shows that model on the terminal's
//! alternate screen, where text is selected with the keyboard and copied.

mod anchor;
mod clipboard;
mod config;
mod copy;
mod input;
mod relay;
mod render;
mod sys;
mod term;
mod tmux;

mod debug {
    //! `copymode __model ROWS COLS`: drive the screen model from a script on
    //! stdin and print its state as JSON. Used by the tests that compare the
    //! model with a real terminal.
    use std::io::{BufRead, Write};

    use crate::term::Term;

    fn json_str(out: &mut String, s: &str) {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
    }

    fn json_list<T>(out: &mut String, items: impl Iterator<Item = T>, mut each: impl FnMut(&mut String, T)) {
        out.push('[');
        for (i, item) in items.enumerate() {
            if i > 0 {
                out.push(',');
            }
            each(out, item);
        }
        out.push(']');
    }

    pub fn dump(t: &Term) -> String {
        let st = &t.st;
        let mut out = String::from("{");
        out.push_str("\"rows\":");
        json_list(&mut out, st.grid().iter(), |o, r| json_str(o, &r.text(0, r.copy_len())));
        out.push_str(",\"wrapped\":");
        json_list(&mut out, st.grid().iter(), |o, r| o.push_str(if r.wrapped { "true" } else { "false" }));
        out.push_str(",\"prompts\":");
        json_list(&mut out, st.grid().iter(), |o, r| o.push_str(if r.prompt { "true" } else { "false" }));
        out.push_str(",\"history\":");
        json_list(&mut out, 0..st.sb.len(), |o, i| {
            let r = st.sb.get(i);
            json_str(o, &r.text(0, r.copy_len()))
        });
        out.push_str(",\"history_wrapped\":");
        json_list(&mut out, 0..st.sb.len(), |o, i| o.push_str(if st.sb.is_wrapped(i) { "true" } else { "false" }));
        out.push_str(&format!(
            ",\"cursor\":[{},{}],\"pending\":{},\"alt\":{},\"size\":[{},{}],\"origin\":{},\"region\":[{},{}]}}",
            st.cur.row, st.cur.col, st.cur.pending, st.on_alt, st.rows, st.cols, st.cur.origin, st.top, st.bot
        ));
        out
    }

    fn unhex(s: &str) -> Vec<u8> {
        let b = s.as_bytes();
        (0..b.len() / 2).filter_map(|i| u8::from_str_radix(std::str::from_utf8(&b[2 * i..2 * i + 2]).ok()?, 16).ok()).collect()
    }

    pub fn run(args: &[String]) -> i32 {
        let rows = args.first().and_then(|s| s.parse().ok()).unwrap_or(24);
        let cols = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(80);
        let history = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(100_000);
        let mut term = Term::new(rows, cols, history);
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            let mut words = line.split_whitespace();
            match words.next() {
                Some("feed") => term.feed(&unhex(words.next().unwrap_or(""))),
                Some("resize") => {
                    let r = words.next().and_then(|s| s.parse().ok()).unwrap_or(rows);
                    let c = words.next().and_then(|s| s.parse().ok()).unwrap_or(cols);
                    term.st.resize(r, c);
                }
                Some("normalize") => term.st.normalize_scrollback(),
                Some("dump") => {
                    let _ = writeln!(out, "{}", dump(&term));
                }
                _ => {}
            }
        }
        0
    }
}

const USAGE: &str = "\
copymode: keyboard copy mode (Alt-Shift-C) for any terminal

usage: copymode [--login] [--] [COMMAND [ARG...]]

Runs COMMAND (default: $SHELL) behind a transparent relay. Alt-Shift-C
enters copy mode: move with the arrows or h j k l, select with Space or v,
copy with y or Alt-C, leave with Esc.

  --login      start COMMAND as a login shell
  --version    print the version
  --help       print this text

Settings: ~/.config/copymode/config and COPYMODE_* variables; see README.
COPYMODE_DISABLE=1 runs COMMAND without the relay.

In tmux, Alt-Shift-C runs `copymode --tmux-open PANE CLIENT`, which shows
the same copy mode in a popup over the pane (tmux/copy-mode.conf).
";

fn main() {
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if args.first().map_or(false, |a| a == "__model") {
        let rest: Vec<String> = args[1..].iter().map(|a| a.to_string_lossy().into_owned()).collect();
        std::process::exit(debug::run(&rest));
    }
    // Inside tmux (see tmux/copy-mode.conf): the popup over a pane.
    let text = |i: usize| args.get(i).map(|a| a.to_string_lossy().into_owned());
    match (text(0).as_deref(), text(1), text(2)) {
        (Some("--tmux-open"), Some(pane), Some(client)) => std::process::exit(tmux::open(&pane, &client)),
        (Some("--tmux-view"), Some(pane), _) => std::process::exit(tmux::view(&pane)),
        _ => {}
    }
    let mut login = false;
    while let Some(first) = args.first() {
        match first.to_str() {
            Some("--login") => login = true,
            Some("--version") => {
                println!("copymode {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            Some("--help") | Some("-h") => {
                print!("{USAGE}");
                return;
            }
            Some("--") => {
                args.remove(0);
                break;
            }
            Some(option) if option.starts_with('-') => {
                eprintln!("copymode: unknown option {option}\n\n{USAGE}");
                std::process::exit(2);
            }
            _ => break,
        }
        args.remove(0);
    }
    std::process::exit(anchor::run(args, login));
}
