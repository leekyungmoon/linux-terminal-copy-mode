# linux-terminal-copy-mode: mark each prompt (OSC 133;A) so that [ and ] in
# copy mode jump between prompts. Optional: source it at the end of
# ~/.bashrc, after PS1 is set.
case $PS1 in
  *'133;A'*) ;;
  *) PS1='\[\e]133;A\a\]'$PS1 ;;
esac
