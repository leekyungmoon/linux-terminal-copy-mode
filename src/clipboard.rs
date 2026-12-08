//! Putting the copied text on the clipboard.

use std::io::Write;
use std::process::{Command, Stdio};

use crate::config::Config;

fn in_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()))
        .unwrap_or(false)
}

fn has(var: &str) -> bool {
    std::env::var_os(var).map_or(false, |v| !v.is_empty())
}

/// The first clipboard tool that can work here, as tmux/copy-mode.conf
/// chooses it: Wayland, then X11, then macOS.
pub fn default_tool() -> Option<&'static str> {
    if has("WAYLAND_DISPLAY") && in_path("wl-copy") {
        Some("wl-copy")
    } else if has("DISPLAY") && in_path("xclip") {
        Some("xclip -selection clipboard")
    } else if has("DISPLAY") && in_path("xsel") {
        Some("xsel --clipboard --input")
    } else if in_path("pbcopy") {
        Some("pbcopy")
    } else {
        None
    }
}

pub fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Copy `text`. A command receives it on its standard input; without one,
/// the terminal is asked with OSC 52 (appended to `to_terminal`), which
/// also works over SSH where the terminal allows it.
pub fn copy(cfg: &Config, text: String, to_terminal: &mut Vec<u8>) {
    let command = cfg.copy_command.clone().or_else(|| default_tool().map(str::to_string));
    let Some(command) = command else {
        if text.len() <= 100_000 {
            to_terminal.extend_from_slice(b"\x1b]52;c;");
            to_terminal.extend_from_slice(base64(text.as_bytes()).as_bytes());
            to_terminal.push(0x07);
        }
        return;
    };
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg(&command)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        // Off the relay's loop: a command that is slow to read must not
        // hold up the terminal.
        std::thread::spawn(move || {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        });
    }
}

/// Copy `text` with the copy command (or the first clipboard tool found)
/// and wait for it; false when there is none or it failed. The command runs
/// in a session of its own, so that a tool that stays behind to serve the
/// selection outlives the caller.
pub fn copy_wait(cfg: &Config, text: &str) -> bool {
    let Some(command) = cfg.copy_command.clone().or_else(|| default_tool().map(str::to_string)) else {
        return false;
    };
    let mut command_line = Command::new("/bin/sh");
    command_line.arg("-c").arg(&command).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    let Ok(mut child) = crate::tmux::detached(&mut command_line).spawn() else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    child.wait().map_or(false, |status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64("한글".as_bytes()), "7ZWc6riA");
    }
}
