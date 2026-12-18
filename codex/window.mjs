// The macOS companion receives rendered labels over a pipe, never a raw snapshot.
import { spawn } from 'node:child_process';
import { join } from 'node:path';
import { terminalText } from './terminal.mjs';

const aliases = {'status-thread':'#B6B1FF', 'status-metadata':'#94ADBA', 'status-state':'#83D6A7'};
const plain = node => terminalText(node, false).trim();
export function windowRows(tree) {
  return tree.children.map(row => {
    const [header, ...fields] = row.children;
    const title = header.children.at(-1).trim();
    const values = fields.map(plain).filter(field => field && field !== '│');
    let color = aliases[header.props.color] ?? header.props.color;
    let meter;
    if (['Context','5h','Weekly'].includes(title) && values.length) {
      // The renderer supplies a bar and a percentage. Use a native track in the window.
      const match = values[0].match(/^(?:[█░]+\s+)?(\d+(?:\.\d+)?)%/);
      if (match) {
        meter = Number(match[1]);
        values[0] = values[0].replace(/^[█░]+\s+/, '');
        const span = fields[0].children?.find(part => typeof part !== 'string' && plain(part).includes('%'));
        if (span?.props?.color) color = span.props.color;
      }
    }
    return {title, values, color, meter};
  });
}

export function companion(executable = join(import.meta.dirname, 'hud-window')) {
  let child, retryAfter = 0;
  return {
    update(tree) {
      if (!tree || Date.now() < retryAfter) return false;
      if (!child) {
        const proc = spawn(executable, [], {stdio:['pipe', 'ignore', 'inherit']});
        child = proc;
        const stopped = () => {
          if (proc !== child) return;
          child = undefined;
          retryAfter = Date.now() + 10000;
        };
        proc.once('error', err => { console.error('Codex HUD window:', err.message); stopped(); });
        proc.once('exit', stopped);
        proc.stdin.on('error', stopped);
      }
      if (!child.stdin.writable || child.stdin.writableNeedDrain) return false;
      child.stdin.write(JSON.stringify(windowRows(tree)) + '\n');
      return true;
    },
    close() { child?.stdin.end(); },
  };
}
