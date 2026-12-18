// Claude HUD emits SGR spans. Codex accepts a JSON UI tree, never terminal escapes.
import { sanitizeDisplayText } from '../src/utils/sanitize.ts';

const palette = ['black','red','green','yellow','blue','magenta','cyan','white',
  '#808080','#ff5555','#55ff55','#ffff55','#809fff','#ff80ff','#55ffff','#ffffff'];
const rgb = (...values) => '#' + values.map(n => n.toString(16).padStart(2, '0')).join('');

function color(code) {
  const [n, kind, a, b, c] = code.split(';').map(Number);
  if (n === 2) return 'status-metadata';
  if (n >= 30 && n <= 37) return palette[n - 30];
  if (n >= 90 && n <= 97) return palette[n - 82];
  if (n === 38 && kind === 2) return rgb(a, b, c);
  if (n !== 38 || kind !== 5) return null;
  if (a < 16) return palette[a];
  if (a >= 232) return rgb(...Array(3).fill(8 + 10 * (a - 232)));
  const cube = [0, 95, 135, 175, 215, 255];
  const i = a - 16;
  return rgb(cube[Math.floor(i / 36)], cube[Math.floor(i / 6) % 6], cube[i % 6]);
}

export function text(value, color, weight) {
  return { type: 'text', props: { color, weight, preserveWhitespace: true }, children: [value] };
}

export function spans(ansi) {
  const parts = ansi.split(/\x1b\[([\d;]+)m/);
  const children = [];
  for (let i = 0; i < parts.length; i += 2) {
    const value = sanitizeDisplayText(parts[i]);
    if (!value) continue;
    const ink = i ? color(parts[i - 1]) : null;
    children.push(ink ? text(value, ink) : value);
  }
  return { type: 'text', props: { preserveWhitespace: true }, children };
}

function headerColor(ink) {
  if (typeof ink === 'number') return color('38;5;' + ink);
  return ({ dim: 'status-metadata', brightBlue: palette[12], brightMagenta: palette[13] })[ink] ?? ink;
}

export function line(title, icon, ink, ...fields) {
  const values = fields.filter(Boolean);
  if (!values.length) return null;
  // HUD colour aliases and 256-colour indices aren't Codex UI names.
  const header = text(title.padEnd(7), headerColor(ink), 'bold');
  header.children.unshift({ type: 'icon', props: { name: icon } }, ' ');
  const children = [header];
  for (const [i, field] of values.entries()) {
    if (i) children.push(text('│', 'status-metadata'));
    children.push(typeof field === 'string' ? spans(field) : field);
  }
  return { type: 'row', props: { gap: 1, rowGap: 0, wrap: 'wrap' }, children };
}
