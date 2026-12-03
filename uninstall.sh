#!/bin/sh
# Take linux-terminal-copy-mode out again: the marked blocks in ~/.zshenv,
# ~/.bashrc and the tmux configuration, the relay and the installed files.
# Settings in ~/.config/copymode are kept.
#
#   ./uninstall.sh [--prefix DIR]
#
# Terminals that are open keep their relay until they are closed.

set -eu

prefix=${HOME}/.local
while [ $# -gt 0 ]; do
  case $1 in
    --prefix) prefix=$2; shift ;;
    --prefix=*) prefix=${1#*=} ;;
    --help | -h) sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) printf 'uninstall.sh: unknown option: %s\n' "$1" >&2; exit 2 ;;
  esac
  shift
done

data=${XDG_DATA_HOME:-$HOME/.local/share}/linux-terminal-copy-mode
begin='# >>> linux-terminal-copy-mode >>>'
end='# <<< linux-terminal-copy-mode <<<'

drop_block() {
  file=$1
  [ -f "$file" ] || return 0
  grep -qxF "$begin" "$file" || return 0
  if [ -L "$file" ]; then
    file=$(readlink -f "$file" 2>/dev/null || python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$file")
  fi
  tmp=$file.copymode.$$
  awk -v begin="$begin" -v end="$end" '
    $0 == begin { skip = 1; next }
    $0 == end { skip = 0; next }
    !skip { print }
  ' "$file" > "$tmp"
  if [ -s "$tmp" ]; then
    cat "$tmp" > "$file"
  else
    # Nothing else was in it: the installer made the file.
    rm -f "$file"
  fi
  rm -f "$tmp"
  printf 'cleaned %s\n' "$file"
}

drop_block "$HOME/.zshenv"
drop_block "$HOME/.zshrc"
drop_block "$HOME/.bashrc"
drop_block "$HOME/.tmux.conf"
drop_block "${XDG_CONFIG_HOME:-$HOME/.config}/tmux/tmux.conf"

if [ -e "$prefix/bin/copymode" ]; then
  rm -f "$prefix/bin/copymode"
  printf 'removed %s\n' "$prefix/bin/copymode"
fi
case $data in
  */linux-terminal-copy-mode)
    if [ -d "$data" ]; then
      rm -rf -- "$data"
      printf 'removed %s\n' "$data"
    fi
    ;;
esac
