#!/bin/sh
# Run from a persistent checkout. Only --zsh changes shell startup files.
set -eu
usage() { echo 'Usage: ./install.sh [--zsh]'; }
fail() { echo "Codex HUD: $*" >&2; exit 1; }
[ "$#" -le 1 ] || { usage >&2; exit 2; }
case "${1:-}" in
  --help|-h) usage; exit 0 ;;
  --zsh|'') ;;
  *) usage >&2; exit 2 ;;
esac

: "${HOME:?HOME must be set}"
root=$(CDPATH='' cd -P "$(dirname "$0")" && pwd)
launcher="$root/codex/codex-hud.mjs"
link="$HOME/.local/bin/codex-hud"
config="$root/codex/local.json"
rc="${ZDOTDIR:-$HOME}/.zshrc"
for tool in node tmux codex; do
  command -v "$tool" >/dev/null || fail "Install $tool and ensure it is on PATH."
done
node -e 'const [major, minor] = process.versions.node.split(".").map(Number);
  process.exit(major > 22 || (major === 22 && minor >= 18) ? 0 : 1)' ||
  fail 'Node.js 22.18 or newer is required.'
[ -x "$launcher" ] || fail "Missing executable $launcher"
if [ -e "$link" ] || [ -L "$link" ]; then
  [ -L "$link" ] && [ "$link" -ef "$launcher" ] || fail "Refusing to replace $link. Check its target first."
fi
if [ "${1:-}" = --zsh ]; then
  command -v zsh >/dev/null || fail 'Install zsh or omit --zsh.'
  zsh -fn "$root/codex/hud.zsh"
  if [ -e "$rc" ] || [ -L "$rc" ]; then
    [ -f "$rc" ] && [ -r "$rc" ] || fail "Cannot read $rc"
  fi
fi

mkdir -p "$HOME/.local/bin"
if [ -e "$config" ] || [ -L "$config" ]; then
  echo "Keeping $config (set display.fullPanel to true for all details)."
else
  cp "$root/codex/local.example.json" "$config"
fi
if [ ! -L "$link" ]; then
  ln -s "$launcher" "$link"
fi

if [ "${1:-}" = --zsh ]; then
  if [ ! -f "$rc" ] || ! grep -Fqx '# Codex HUD: use one terminal footer for interactive sessions.' "$rc"; then
    if [ -f "$rc" ]; then
      backup=$(mktemp "$rc.before-codex-hud.XXXXXX")
      cat "$rc" > "$backup"
      echo "Backed up $rc to $backup"
    fi
    { printf '\n'; cat "$root/codex/hud.zsh"; } >> "$rc"
  fi
  echo 'Open a new zsh tab and run codex, or use the launcher below in this tab.'
fi
printf 'Run in your project: "%s"\n' "$link"
