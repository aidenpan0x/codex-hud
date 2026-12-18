import { sanitizeDisplayText } from '../src/utils/sanitize.ts';

const glyphs = { code: '◈', branch: '⑂', 'circle-dashed': '◌', timer: '◷', info: 'ⓘ' };
const colors = { 'status-metadata': '#77909F', 'status-thread': '#B6B1FF', 'status-state': '#83D6A7',
  yellow: '#F8BC66', red: '#FF8396', green: '#83D6A7', magenta: '#B6B1FF', cyan: '#67D4E5' };

export function terminalText(node, useColor = process.stdout.isTTY && !process.env.NO_COLOR) {
  if (typeof node === 'string') return sanitizeDisplayText(node);
  if (node.type === 'icon') return glyphs[node.props.name] ?? '';
  const separator = node.type === 'col' ? '\n' : node.type === 'row' ? ' ' : '';
  const value = node.children.map(child => terminalText(child, useColor)).join(separator);
  const color = colors[node.props.color] ?? node.props.color;
  if (!useColor || !/^#[0-9a-f]{6}$/i.test(color)) return value;
  const rgb = color.slice(1).match(/../g).map(v => parseInt(v, 16));
  return '\x1b[38;2;' + rgb.join(';') + 'm' + value + '\x1b[0m';
}
