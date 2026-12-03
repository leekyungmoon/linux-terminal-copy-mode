#!/bin/sh
# Install linux-terminal-copy-mode for the current user. No sudo.
#
#   ./install.sh [options]
#
# What it does, each step safe to repeat:
#   1. builds the relay (copymode) with cargo and puts it in PREFIX/bin
#   2. copies the tmux configuration and the shell snippets to
#      ${XDG_DATA_HOME:-~/.local/share}/linux-terminal-copy-mode
#   3. adds one marked block at the top of ~/.zshenv and ~/.bashrc that
#      starts the relay around each new interactive shell
#   4. adds one marked block to the tmux configuration that sources
#      tmux/copy-mode.conf
#
# Options:
#   --prefix DIR    where bin/copymode goes (default: ~/.local)
#   --binary FILE   install this copymode binary instead of building one
#   --no-relay      tmux configuration only (the default on macOS, where
#                   iTerm2 has copy mode itself)
#   --relay         build and install the relay even on macOS
#   --no-shell      do not touch ~/.zshenv and ~/.bashrc
#   --no-tmux       do not touch the tmux configuration
#   --help          print this text
#
# uninstall.sh takes all of it out again.

set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
prefix=${HOME}/.local
binary=
relay=auto
shell_rc=1
tmux_conf=1

while [ $# -gt 0 ]; do
  case $1 in
    --prefix) prefix=$2; shift ;;
    --prefix=*) prefix=${1#*=} ;;
    --binary) binary=$2; shift ;;
    --binary=*) binary=${1#*=} ;;
    --no-relay) relay=no ;;
    --relay) relay=yes ;;
    --no-shell) shell_rc=0 ;;
    --no-tmux) tmux_conf=0 ;;
    --help | -h) sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) printf 'install.sh: unknown option: %s\n' "$1" >&2; exit 2 ;;
  esac
  shift
done

if [ "$relay" = auto ]; then
  case $(uname -s) in
    Darwin) relay=no ;;
    *) relay=yes ;;
  esac
fi

data=${XDG_DATA_HOME:-$HOME/.local/share}/linux-terminal-copy-mode
# The same directory as the shell and tmux will spell it, so that the lines
# written below keep working if the home directory moves.
if [ -n "${XDG_DATA_HOME:-}" ]; then
  data_ref=$data
else
  data_ref='$HOME/.local/share/linux-terminal-copy-mode'
fi
begin='# >>> linux-terminal-copy-mode >>>'
end='# <<< linux-terminal-copy-mode <<<'

say() { printf '%s\n' "$*"; }

# --- 1. the relay ------------------------------------------------------------

if [ "$relay" = yes ]; then
  if [ -z "$binary" ]; then
    cargo=$(command -v cargo 2>/dev/null || true)
    [ -n "$cargo" ] || { [ -x "$HOME/.cargo/bin/cargo" ] && cargo=$HOME/.cargo/bin/cargo; } || true
    if [ -z "$cargo" ]; then
      say "install.sh: cargo (Rust) is needed to build the relay." >&2
      say "  Get it from https://rustup.rs (it installs under your home directory)," >&2
      say "  or pass --binary FILE, or --no-relay for the tmux part alone." >&2
      exit 1
    fi
    say "building the relay (cargo build --release)"
    (cd "$here" && "$cargo" build --release --locked --quiet)
    binary=$here/target/release/copymode
  fi
  "$binary" --version >/dev/null 2>&1 || { say "install.sh: $binary does not run" >&2; exit 1; }
  mkdir -p "$prefix/bin"
  # Into place in one step: relays already running keep the old file.
  cp "$binary" "$prefix/bin/.copymode.new.$$"
  chmod 755 "$prefix/bin/.copymode.new.$$"
  mv -f "$prefix/bin/.copymode.new.$$" "$prefix/bin/copymode"
  say "installed $prefix/bin/copymode ($("$prefix/bin/copymode" --version))"
fi

# --- 2. the files ------------------------------------------------------------

mkdir -p "$data/tmux" "$data/shell" "$data/wezterm"
cp "$here/tmux/copy-mode.conf" "$data/tmux/"
cp "$here/shell/copymode.zsh" "$here/shell/copymode.bash" "$here/shell/prompt-marks.zsh" "$here/shell/prompt-marks.bash" "$data/shell/"
cp "$here/wezterm/iterm2_copy_mode.lua" "$data/wezterm/"
cp "$here/README.md" "$data/"
say "installed $data"

# Put the marked block into FILE: at the top ($1 = top) or at the end.
# A block that is already there is replaced, so repeating changes nothing.
put_block() {
  where=$1 file=$2 block=$3
  # Write through a symbolic link, not over it.
  if [ -L "$file" ]; then
    file=$(readlink -f "$file" 2>/dev/null || python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$file")
  fi
  tmp=$file.copymode.$$
  if [ -f "$file" ]; then
    awk -v begin="$begin" -v end="$end" '
      $0 == begin { skip = 1; next }
      $0 == end { skip = 0; next }
      !skip { print }
    ' "$file" > "$tmp.rest"
  else
    : > "$tmp.rest"
  fi
  {
    if [ "$where" = top ]; then
      printf '%s\n%s\n%s\n' "$begin" "$block" "$end"
      cat "$tmp.rest"
    else
      cat "$tmp.rest"
      printf '%s\n%s\n%s\n' "$begin" "$block" "$end"
    fi
  } > "$tmp"
  rm -f "$tmp.rest"
  if [ -f "$file" ] && cmp -s "$tmp" "$file"; then
    rm -f "$tmp"
  else
    # Keep the file's own permissions.
    [ -f "$file" ] && cat "$tmp" > "$file" && rm -f "$tmp" || mv -f "$tmp" "$file"
  fi
}

# --- 3. the shells -----------------------------------------------------------

if [ "$relay" = yes ] && [ "$shell_rc" = 1 ]; then
  bin_line=
  [ "$prefix" = "$HOME/.local" ] || bin_line="COPYMODE_BIN=\"$prefix/bin/copymode\"
"
  # zsh: in ~/.zshenv, the first file it reads, so that the system's and
  # the user's zshrc run once (inside the relay) and not twice. Every zsh
  # reads that file; one that is not interactive stops at the first test.
  for sh in zsh bash; do
    case $sh in
      zsh) rc=$HOME/.zshenv; test='[[ -o interactive ]] && ' ;;
      *) rc=$HOME/.bashrc; test= ;;
    esac
    # A shell is set up if it is installed or already has its file.
    command -v "$sh" >/dev/null 2>&1 || [ -e "$rc" ] || continue
    put_block top "$rc" "# Keyboard copy mode (Alt-Shift-C) in every terminal. See $data_ref/README.md
${bin_line}${test}[ -r \"$data_ref/shell/copymode.$sh\" ] && . \"$data_ref/shell/copymode.$sh\""
    say "set up $rc"
  done
fi

# --- 4. tmux -----------------------------------------------------------------

if [ "$tmux_conf" = 1 ]; then
  conf=
  if [ -e "$HOME/.tmux.conf" ]; then
    conf=$HOME/.tmux.conf
  elif [ -e "${XDG_CONFIG_HOME:-$HOME/.config}/tmux/tmux.conf" ]; then
    conf=${XDG_CONFIG_HOME:-$HOME/.config}/tmux/tmux.conf
  elif command -v tmux >/dev/null 2>&1; then
    conf=$HOME/.tmux.conf
  fi
  if [ -n "$conf" ]; then
    put_block end "$conf" "# iTerm2-style copy mode: Alt-Shift-C, Space, y. See $data_ref/README.md
source-file -q \"$data_ref/tmux/copy-mode.conf\""
    say "set up $conf"
  fi
fi

# --- what is left to the user ------------------------------------------------

clip=
if [ -n "${WAYLAND_DISPLAY:-}" ] && command -v wl-copy >/dev/null 2>&1; then
  clip=wl-copy
elif [ -n "${DISPLAY:-}" ] && command -v xclip >/dev/null 2>&1; then
  clip=xclip
elif [ -n "${DISPLAY:-}" ] && command -v xsel >/dev/null 2>&1; then
  clip=xsel
elif command -v pbcopy >/dev/null 2>&1; then
  clip=pbcopy
fi
say
if [ -n "$clip" ]; then
  say "Copies go to the clipboard with $clip."
else
  say "No clipboard tool found (wl-copy, xclip, xsel, pbcopy): copies are sent"
  say "to the terminal with OSC 52, which not every terminal accepts. Install"
  say "one, or set copy-command in ~/.config/copymode/config."
fi
if [ "$relay" = yes ] && [ "$shell_rc" = 1 ]; then
  say "Open a new terminal: Alt-Shift-C enters copy mode, Space selects, y copies."
  say "To turn the relay off for new terminals: touch ~/.config/copymode/disabled"
fi
[ "$tmux_conf" = 1 ] && say "A running tmux picks the keys up with: tmux source-file $data/tmux/copy-mode.conf"
say "For [ and ] (jump between prompts) the shell has to mark its prompts:"
say "  powerlevel10k: typeset -g POWERLEVEL9K_TERM_SHELL_INTEGRATION=true in ~/.p10k.zsh"
say "  otherwise:     source $data/shell/prompt-marks.zsh (or .bash) from the shell's rc file"
