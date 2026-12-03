//! Settings: `~/.config/copymode/config` (`key = value` lines), overridden by
//! `COPYMODE_*` environment variables.

use std::path::PathBuf;

use crate::term::cell::{Color, Pen};

#[derive(Clone, Debug)]
pub struct Config {
    /// Shell command that receives the copied text on stdin. `None` picks
    /// the first clipboard tool that exists, then OSC 52.
    pub copy_command: Option<String>,
    /// DECSCUSR value of the copy mode cursor.
    pub cursor_style: u16,
    /// OSC 12 colour of the copy mode cursor.
    pub cursor_colour: String,
    pub selection: Pen,
    pub history: usize,
    /// Foreground programs that get the copy mode key themselves.
    pub passthrough: Vec<String>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            copy_command: None,
            cursor_style: 3,
            cursor_colour: "#ff8700".into(),
            // tmux's default mode-style.
            selection: Pen { fg: Color::Idx(0), bg: Color::Idx(3), flags: 0 },
            history: 100_000,
            passthrough: vec!["tmux".into()],
        }
    }
}

/// tmux's names for cursor styles.
pub fn parse_cursor_style(value: &str) -> Option<u16> {
    Some(match value.trim() {
        "default" => 0,
        "blinking-block" => 1,
        "block" => 2,
        "blinking-underline" => 3,
        "underline" => 4,
        "blinking-bar" => 5,
        "bar" => 6,
        other => other.parse().ok().filter(|n| *n <= 6)?,
    })
}

pub fn parse_color(value: &str) -> Option<Color> {
    let v = value.trim().to_ascii_lowercase();
    if let Some(hex) = v.strip_prefix('#') {
        if hex.len() == 6 {
            let n = u32::from_str_radix(hex, 16).ok()?;
            return Some(Color::Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8));
        }
        return None;
    }
    let names = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
    if let Some(i) = names.iter().position(|n| *n == v) {
        return Some(Color::Idx(i as u8));
    }
    match v.as_str() {
        "default" => Some(Color::Default),
        _ => v.strip_prefix("colour").or(v.strip_prefix("color")).unwrap_or(&v).parse::<u8>().ok().map(Color::Idx),
    }
}

/// A colour for OSC 12: `#rrggbb` or an X11 colour name, nothing that could
/// end the sequence early.
fn safe_colour(value: &str) -> Option<String> {
    let v = value.trim();
    let ok = !v.is_empty() && v.len() <= 32 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '#' || c == ':' || c == '/');
    ok.then(|| v.to_string())
}

impl Config {
    fn set(&mut self, key: &str, value: &str) {
        let value = value.trim();
        match key.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "copy-command" => self.copy_command = (!value.is_empty()).then(|| value.to_string()),
            "cursor-style" => {
                if let Some(style) = parse_cursor_style(value) {
                    self.cursor_style = style;
                }
            }
            "cursor-colour" | "cursor-color" => {
                if let Some(colour) = safe_colour(value) {
                    self.cursor_colour = colour;
                }
            }
            "selection-fg" => {
                if let Some(c) = parse_color(value) {
                    self.selection.fg = c;
                }
            }
            "selection-bg" => {
                if let Some(c) = parse_color(value) {
                    self.selection.bg = c;
                }
            }
            "history-limit" => {
                if let Ok(n) = value.parse::<usize>() {
                    self.history = n.min(1_000_000);
                }
            }
            "passthrough" => {
                self.passthrough = value.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
            _ => {}
        }
    }

    pub fn parse_file(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                self.set(key, value);
            }
        }
    }

    pub fn path() -> Option<PathBuf> {
        let base = match std::env::var_os("XDG_CONFIG_HOME") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
        };
        Some(base.join("copymode").join("config"))
    }

    pub fn load() -> Config {
        let mut cfg = Config::default();
        if let Some(text) = Config::path().and_then(|p| std::fs::read_to_string(p).ok()) {
            cfg.parse_file(&text);
        }
        const KEYS: [&str; 8] = [
            "copy-command",
            "cursor-style",
            "cursor-colour",
            "cursor-color",
            "selection-fg",
            "selection-bg",
            "history-limit",
            "passthrough",
        ];
        for key in KEYS {
            let var = format!("COPYMODE_{}", key.to_ascii_uppercase().replace('-', "_"));
            if let Ok(value) = std::env::var(&var) {
                cfg.set(key, &value);
            }
        }
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_and_values() {
        let mut cfg = Config::default();
        cfg.parse_file(
            "# comment\ncopy-command = $HOME/bin/clip --x\ncursor-style = bar\ncursor-colour = #00ff00\n\
             selection-bg = #0087af\nselection-fg = white\nhistory-limit = 5000\npassthrough = tmux, zellij\nbogus = 1\n",
        );
        assert_eq!(cfg.copy_command.as_deref(), Some("$HOME/bin/clip --x"));
        assert_eq!(cfg.cursor_style, 6);
        assert_eq!(cfg.cursor_colour, "#00ff00");
        assert_eq!(cfg.selection, Pen { fg: Color::Idx(7), bg: Color::Rgb(0, 0x87, 0xaf), flags: 0 });
        assert_eq!(cfg.history, 5000);
        assert_eq!(cfg.passthrough, ["tmux", "zellij"]);
    }

    #[test]
    fn bad_values_keep_defaults() {
        let mut cfg = Config::default();
        cfg.parse_file("cursor-style = wobbly\ncursor-colour = red\x07oops\nselection-bg = nope\nhistory-limit = many\n");
        assert_eq!(cfg.cursor_style, 3);
        assert_eq!(cfg.cursor_colour, "#ff8700");
        assert_eq!(cfg.selection.bg, Color::Idx(3));
        assert_eq!(cfg.history, 100_000);
        assert_eq!(parse_color("colour208"), Some(Color::Idx(208)));
        assert_eq!(parse_cursor_style("4"), Some(4));
    }
}
