# linux-terminal-copy-mode: start the copy mode relay around this shell.
#
# Source this first thing in ~/.zshenv (install.sh adds the line), so that
# nothing is started twice: the shell replaces itself with the relay, which
# starts the shell again inside. From then on Alt-Shift-C opens copy mode in
# this terminal. It happens once per terminal: the shell inside finds
# COPYMODE_TTY naming its own terminal and carries on.
#
# Left alone: shells that are not interactive or were given a command or a
# script to run, tmux panes (tmux has its own copy mode on the same key, see
# tmux/copy-mode.conf), SSH logins (run the relay where the terminal is),
# the Linux console.
#
# To turn it off: touch ~/.config/copymode/disabled (new terminals), or set
# COPYMODE_DISABLE=1 for one shell.
() {
  [[ -o interactive && -t 0 && -t 1 ]] || return 0
  # Not `zsh -c` and not a script: those have something else to do.
  (( ! ${+ZSH_EXECUTION_STRING} && ! ${+ZSH_SCRIPT} )) || return 0
  [[ -n ${COPYMODE_TTY-} && /dev/fd/0 -ef ${COPYMODE_TTY-} ]] && return 0
  [[ -z ${TMUX-} && -z ${COPYMODE_DISABLE-} ]] || return 0
  [[ -z ${SSH_CONNECTION-}${SSH_TTY-} || -n ${COPYMODE_FORCE-} ]] || return 0
  [[ ${TERM:-dumb} != (dumb|linux) ]] || return 0
  [[ ! -e ${XDG_CONFIG_HOME:-$HOME/.config}/copymode/disabled ]] || return 0
  local bin=${COPYMODE_BIN:-$HOME/.local/bin/copymode}
  [[ -x $bin ]] || return 0
  # zsh ends when exec fails. A relay that cannot even say its version
  # must not take every new terminal down with it.
  $bin --version >/dev/null 2>&1 || return 0
  # The shell that is running, not whichever zsh comes first in PATH.
  local shell=${${:-/proc/$$/exe}:A}
  [[ -x $shell && $shell != /proc/* ]] || shell=${commands[zsh]:-zsh}
  if [[ -o login ]]; then
    exec $bin --login -- $shell
  else
    exec $bin -- $shell
  fi
}
