# linux-terminal-copy-mode: start the copy mode relay around this shell.
#
# Source this first thing in ~/.bashrc (install.sh adds the line). See
# copymode.zsh for what it does and when it stays out of the way.
#
# To turn it off: touch ~/.config/copymode/disabled (new terminals), or set
# COPYMODE_DISABLE=1 for one shell.
_copymode_wrap() {
  [[ $- == *i* && -t 0 && -t 1 ]] || return 0
  # Not `bash -c` and not a script: those have something else to do.
  [[ -z ${BASH_EXECUTION_STRING+x} ]] || return 0
  case ${0##*/} in bash | -bash) ;; *) return 0 ;; esac
  [[ -n ${COPYMODE_TTY-} && /dev/fd/0 -ef ${COPYMODE_TTY-} ]] && return 0
  [[ -z ${TMUX-} && -z ${COPYMODE_DISABLE-} ]] || return 0
  [[ -z ${SSH_CONNECTION-}${SSH_TTY-} || -n ${COPYMODE_FORCE-} ]] || return 0
  case ${TERM:-dumb} in dumb | linux) return 0 ;; esac
  [[ ! -e ${XDG_CONFIG_HOME:-$HOME/.config}/copymode/disabled ]] || return 0
  local bin=${COPYMODE_BIN:-$HOME/.local/bin/copymode}
  [[ -x $bin ]] || return 0
  # A relay that cannot even say its version is left alone.
  "$bin" --version >/dev/null 2>&1 || return 0
  if shopt -q login_shell; then
    exec "$bin" --login -- "$BASH"
  else
    exec "$bin" -- "$BASH"
  fi
}
_copymode_wrap
unset -f _copymode_wrap
