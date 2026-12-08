//! Settings: `~/.config/copymode/config` (`key = value` lines), overridden by
//! `COPYMODE_*` environment variables.

use std::path::PathBuf;

use crate::term::cell::{Color, Pen};

/// How the copy mode cursor is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CursorStyle {
    /// iTerm2's copy mode cursor, as far as cells can draw it: its triangle
    /// on the line above, pointing down at the left edge of the character,
    /// the terminal's bar on that edge, and the character itself in
    /// reverse video.
    Iterm2,
    /// A bar on the left edge of the character, a line over it and over the
    /// character before it, and the character itself in reverse video.
    Tee,
    /// One of the terminal's own cursor shapes (DECSCUSR 0-6) and nothing
    /// else.
    Shape(u16),
}

impl CursorStyle {
    /// The DECSCUSR shape of the terminal's cursor in this style.
    pub fn decscusr(self) -> u16 {
        match self {
            CursorStyle::Iterm2 | CursorStyle::Tee => 6,
            CursorStyle::Shape(n) => n,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Shell command that receives the copied text on stdin. `None` picks
    /// the first clipboard tool that exists, then OSC 52.
    pub copy_command: Option<String>,
    pub cursor_style: CursorStyle,
    /// OSC 12 colour of the copy mode cursor; `None` keeps the terminal's.
    pub cursor_colour: Option<String>,
    /// Its colour while there is a selection (iTerm2 turns it light blue).
    pub cursor_colour_selecting: Option<String>,
    pub selection: Pen,
    pub history: usize,
    /// Foreground programs that get the copy mode key themselves.
    pub passthrough: Vec<String>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            copy_command: None,
            cursor_style: CursorStyle::Iterm2,
            cursor_colour: None,
            cursor_colour_selecting: Some("#c1deff".into()),
            // tmux's default mode-style.
            selection: Pen { fg: Color::Idx(0), bg: Color::Idx(3), flags: 0 },
            history: 100_000,
            passthrough: vec!["tmux".into()],
        }
    }
}

/// `iterm2` (iTerm2's shape), `tee`, or tmux's names for the terminal's own
/// cursor shapes.
pub fn parse_cursor_style(value: &str) -> Option<CursorStyle> {
    Some(CursorStyle::Shape(match value.trim() {
        "iterm2" => return Some(CursorStyle::Iterm2),
        "tee" => return Some(CursorStyle::Tee),
        "default" => 0,
        "blinking-block" => 1,
        "block" => 2,
        "blinking-underline" => 3,
        "underline" => 4,
        "blinking-bar" => 5,
        "bar" => 6,
        other => other.parse().ok().filter(|n| *n <= 6)?,
    }))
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
                if value.is_empty() || value == "default" {
                    self.cursor_colour = None;
                } else if let Some(colour) = safe_colour(value) {
                    self.cursor_colour = Some(colour);
                }
            }
            "cursor-colour-selecting" | "cursor-color-selecting" => {
                if value.is_empty() || value == "default" {
                    self.cursor_colour_selecting = None;
                } else if let Some(colour) = safe_colour(value) {
                    self.cursor_colour_selecting = Some(colour);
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
        const KEYS: [&str; 10] = [
            "copy-command",
            "cursor-style",
            "cursor-colour",
            "cursor-color",
            "cursor-colour-selecting",
            "cursor-color-selecting",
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
        assert_eq!(cfg.cursor_style, CursorStyle::Shape(6));
        assert_eq!(cfg.cursor_colour.as_deref(), Some("#00ff00"));
        cfg.parse_file("cursor-style = tee\ncursor-colour = default\ncursor-colour-selecting = #112233\n");
        assert_eq!(cfg.cursor_style, CursorStyle::Tee);
        cfg.parse_file("cursor-style = iterm2\n");
        assert_eq!(cfg.cursor_style, CursorStyle::Iterm2);
        assert_eq!(cfg.cursor_colour, None);
        assert_eq!(cfg.cursor_colour_selecting.as_deref(), Some("#112233"));
        assert_eq!(cfg.selection, Pen { fg: Color::Idx(7), bg: Color::Rgb(0, 0x87, 0xaf), flags: 0 });
        assert_eq!(cfg.history, 5000);
        assert_eq!(cfg.passthrough, ["tmux", "zellij"]);
    }

    #[test]
    fn bad_values_keep_defaults() {
        let mut cfg = Config::default();
        cfg.parse_file("cursor-style = wobbly\ncursor-colour = red\x07oops\nselection-bg = nope\nhistory-limit = many\n");
        assert_eq!(cfg.cursor_style, CursorStyle::Iterm2);
        assert_eq!(cfg.cursor_colour, None);
        assert_eq!(cfg.cursor_colour_selecting.as_deref(), Some("#c1deff"));
        assert_eq!(cfg.selection.bg, Color::Idx(3));
        assert_eq!(cfg.history, 100_000);
        assert_eq!(parse_color("colour208"), Some(Color::Idx(208)));
        assert_eq!(parse_cursor_style("4"), Some(CursorStyle::Shape(4)));
    }
}
