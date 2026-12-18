#!/usr/bin/env node
// Use a private tmux server so the user's sessions and configuration are untouched.
import { mkdtempSync, rmSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { join } from 'node:path';

if (!process.stdin.isTTY || !process.stdout.isTTY || process.stdout.rows < 16) {
  console.error('Codex HUD needs an interactive terminal with at least 16 rows.');
  process.exit(1);
}
const home = mkdtempSync('/tmp/codex-hud-');
const socket = join(home, 'panel.sock');
const tmux = ['-S', join(home, 'tmux.sock'), '-f', '/dev/null'];
const env = {...process.env};
delete env.TMUX;
delete env.TMUX_PANE;
function run(...args) {
  const result = spawnSync('tmux', [...tmux, ...args], {stdio:'inherit', env});
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error('tmux ' + args[0] + ' failed');
}
const file = name => join(import.meta.dirname, name);
const overrides = [
  'mcp_servers.codex-hud.command=' + JSON.stringify(process.execPath),
  'mcp_servers.codex-hud.args=' + JSON.stringify([file('server.mjs'), '--panel', socket]),
  'tui.status_line_provider={server="codex-hud",tool="statusline"}',
].flatMap(value => ['-c', value]);
try {
  run('new-session', '-d', '-s', 'hud', '-x', String(process.stdout.columns), '-y', String(process.stdout.rows),
    process.execPath, file('panel.mjs'), socket);
  run('set-option', 'status', 'off', ';', 'set-option', 'prefix', 'None', ';',
    'bind-key', '-n', 'F8', 'send-keys', '-t', '%0', 'n', ';',
    'set-hook', 'pane-exited', 'kill-session -t hud', ';',
    'split-window', '-b', '-v', '-c', process.cwd(), 'codex', '--no-daemon', ...overrides, ...process.argv.slice(2), ';',
    'resize-pane', '-t', '%0', '-y', '1');
  run('attach-session', '-t', 'hud');
} catch (error) {
  console.error('Codex HUD:', error.message);
  process.exitCode = 1;
} finally {
  spawnSync('tmux', [...tmux, 'kill-server'], {stdio:'ignore', env});
  rmSync(home, {recursive:true, force:true});
}
