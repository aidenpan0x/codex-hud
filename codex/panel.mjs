// A private socket carries only the rendered UI for this invocation.
import { execFile } from 'node:child_process';
import { createServer } from 'node:net';
import { panelLayout, panelPage } from './terminal.mjs';

let tree, previous, pending;
let page = 0, summary = 0, lines = ['Codex HUD …'];
function paint() {
  const visible = panelPage(lines, process.stdout.rows, page, summary);
  let frame = '\x1b[?25l\x1b[?7l\x1b[H\x1b[2J';
  for (const [index, row] of visible.entries()) {
    frame += '\x1b[' + (index + 1) + ';1H' + row;
  }
  process.stdout.write(frame);
}
function fit() {
  clearTimeout(pending);
  if (!process.env.TMUX_PANE) return;
  pending = setTimeout(() => {
    const target = ['-t', process.env.TMUX_PANE];
    execFile('tmux', ['display-message', '-p', ...target, '#{window_height}'], (err, value) => {
      if (err || !Number(value)) return;
      // Reserve nine lines for Codex plus one pane divider.
      const height = Math.min(lines.length, Math.max(2, Number(value) - 10));
      if (height !== process.stdout.rows) execFile('tmux', ['resize-pane', ...target, '-y', String(height)]);
      if (height >= lines.length) page = 0;
    });
  }, 70);
}
function layout(resized = false) {
  const last = lines.length;
  if (tree) ({lines, summary} = panelLayout(tree, process.stdout.columns));
  if (resized || lines.length !== last) fit();
  paint();
}
process.stdout.on('resize', () => layout(true));
if (process.stdin.isTTY) {
  process.stdin.setRawMode(true);
  process.stdin.on('data', data => {
    if (data.toString() === 'n') { page++; paint(); }
  });
}
paint();
createServer(client => {
  let json = '';
  client.setEncoding('utf8').setTimeout(2000, () => client.destroy());
  client.on('error', () => {});
  client.on('data', chunk => {
    json += chunk;
    if (json.length > 65536) client.destroy();
  });
  client.on('end', () => {
    try {
      if (json === previous) return;
      const next = JSON.parse(json);
      if (next?.type !== 'col' || !next.children?.length) return;
      tree = next;
      previous = json;
      layout();
    } catch { client.destroy(); }
  });
}).listen(process.argv[2]);
