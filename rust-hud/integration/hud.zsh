# Source from an interactive zsh with the trial binary on PATH.
[[ -o interactive ]] || return 0
(( ! $+aliases[codex] && ! $+functions[codex] )) || return 0
function codex {
  if [[ -t 0 && -t 1 && -t 2 && -z ${TMUX-} && -z ${TMUX_PANE-} ]] &&
     (( $+commands[codex-hud-rs] )) &&
     { (( $# == 0 )) || [[ $1 == resume || $1 == fork ]] ; }; then
    command codex-hud-rs --auto "$@"
  else
    command codex "$@"
  fi
}
