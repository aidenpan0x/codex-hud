# Source from an interactive zsh with codex-hud on PATH.
[[ -o interactive ]] || return 0
(( ! $+aliases[codex] && ! $+functions[codex] )) || return 0
function codex {
  if [[ -t 0 && -t 1 && -t 2 && -z ${TMUX-} && -z ${TMUX_PANE-} ]] &&
     (( $+commands[codex-hud] )) &&
     { (( $# == 0 )) || [[ $1 == resume || $1 == fork ]] ; }; then
    command codex-hud --auto "$@"
  else
    command codex "$@"
  fi
}
