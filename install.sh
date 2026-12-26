#!/bin/sh
set -eu

cd "$(dirname "$0")"
dest="$HOME/.codex/codex-hud"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
echo "Building codex-hud..."
cargo install --quiet --locked --path . --bin codex-hud --root "$stage" --no-track
mkdir -p "$dest"
install -m 755 "$stage/bin/codex-hud" "$dest/codex-hud"
install -m 644 integration/hud.zsh "$dest/hud.zsh"
printf 'Installed in %s\n' "$dest"
printf '%s\n' 'export PATH="$HOME/.codex/codex-hud:$PATH"'
