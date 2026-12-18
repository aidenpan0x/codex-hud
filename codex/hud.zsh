# Codex HUD: use one terminal footer for interactive sessions.
if (( ! $+aliases[codex] && ! $+functions[codex] )); then
  function codex {
    if [[ -t 0 && -t 1 && ${LINES:-0} -ge 16 && -x "$HOME/.local/bin/codex-hud" ]] &&
       (( $+commands[tmux] )) && [[ $# == 0 || $1 == resume || $1 == fork ]]; then
      "$HOME/.local/bin/codex-hud" "$@"
    else
      command codex "$@"
    fi
  }
fi
# End Codex HUD
