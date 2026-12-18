// A private socket carries only the rendered UI for this invocation.
import { execFile } from 'node:child_process';
import { createServer } from 'node:net';
import { terminalText } from './terminal.mjs';

let rows = ['Codex HUD …'];
function paint() {
  // Address each line independently. Long titles cannot scroll other rows away.
  let frame = '\x1b[?25l\x1b[?7l\x1b[H\x1b[2J';
  for (const [index, row] of rows.slice(0, process.stdout.rows).entries()) {
    frame += '\x1b[' + (index + 1) + ';1H' + row;
  }
  process.stdout.write(frame);
}
// tmux redistributes space between panes when its client is resized.
let pending;
process.stdout.on('resize', () => {
  paint();
  clearTimeout(pending);
  if (process.stdout.rows !== 6 && process.env.TMUX_PANE) {
    pending = setTimeout(() => execFile('tmux', ['resize-pane', '-t', process.env.TMUX_PANE, '-y', '6']), 80);
  }
});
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
      const next = terminalText(JSON.parse(json)).split('\n');
      if (next.join('\n') === rows.join('\n')) return;
      rows = next;
      paint();
    } catch { client.destroy(); }
  });
}).listen(process.argv[2]);
