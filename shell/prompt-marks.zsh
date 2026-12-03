# linux-terminal-copy-mode: mark each prompt (OSC 133;A) so that [ and ] in
# copy mode jump between prompts. Optional: source it from ~/.zshrc.
#
# Not needed with powerlevel10k: set
#   typeset -g POWERLEVEL9K_TERM_SHELL_INTEGRATION=true
# in ~/.p10k.zsh instead.
_copymode_mark_prompt() { print -n '\e]133;A\a' }
autoload -Uz add-zsh-hook
add-zsh-hook precmd _copymode_mark_prompt
