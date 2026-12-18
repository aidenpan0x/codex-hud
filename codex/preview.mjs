// Text preview of the provider's UI tree. Actual icons and wrapping come from Codex.
import { render } from './render.mjs';
import sample from './sample.json' with { type: 'json' };

const glyphs = { code: '◈', branch: '⑂', 'circle-dashed': '◌', timer: '◷', info: 'ⓘ' };
const colors = { 'status-metadata': '#77909F', 'status-thread': '#B6B1FF', 'status-state': '#83D6A7' };
function preview(node) {
  if (typeof node === 'string') return node;
  if (node.type === 'icon') return glyphs[node.props.name];
  const separator = node.type === 'col' ? '\n' : node.type === 'row' ? ' ' : '';
  const value = node.children.map(preview).join(separator);
  const color = colors[node.props.color] ?? node.props.color;
  if (!process.stdout.isTTY || process.env.NO_COLOR || !color?.startsWith('#')) return value;
  const rgb = color.slice(1).match(/../g).map(v => parseInt(v, 16));
  return '\x1b[38;2;' + rgb.join(';') + 'm' + value + '\x1b[0m';
}
console.log(preview(render(sample)));
