import { stripVTControlCharacters } from 'node:util';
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
  const weight = node.props.weight === 'bold' ? '1;' : '';
  return '\x1b[' + weight + '38;2;' + rgb.join(';') + 'm' + value + '\x1b[0m';
}

// Keep SGR sequences intact while wrapping wide paths and session titles.
const graphemes = new Intl.Segmenter(undefined, {granularity:'grapheme'});
const wide = /[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe10-\ufe6f\uff01-\uff60\uffe0-\uffe6\u{20000}-\u{3fffd}]|\p{Emoji_Presentation}/u;
export function wrapRow(row, width) {
  if (width < 4) return [row];
  const lines = [];
  let line = '', size = 0, ink = '';
  for (const token of row.split(/(\x1b\[[0-9;]+m)/)) {
    if (token.startsWith('\x1b')) {
      ink = token === '\x1b[0m' ? '' : token;
      line += token;
      continue;
    }
    for (const {segment} of graphemes.segment(token)) {
      const cells = wide.test(segment) ? 2 : 1;
      if (size + cells > width) {
        lines.push(line + (ink ? '\x1b[0m' : ''));
        line = '  ' + ink;
        size = 2;
      }
      line += segment;
      size += cells;
    }
  }
  lines.push(line);
  return lines;
}

// Keep the summary on its own lines. Pair related details when both fit,
// moving a whole field to the next line before wrapping its contents.
const groups = [
  ['Git', 'Context'], ['Tokens', 'Cache'], ['Session', 'Thread', 'Account'],
  ['Access', 'Review'], ['Time', 'Turns'], ['Tools', 'Agents', 'MCP', 'Skills'], ['Tasks', 'Cost'],
];
function cells(value) {
  let size = 0;
  for (const {segment} of graphemes.segment(stripVTControlCharacters(value))) size += wide.test(segment) ? 2 : 1;
  return size;
}

export function panelLayout(tree, width, useColor) {
  const lines = [];
  const column = Math.min(78, Math.floor(width / 2));
  let previous, summary = 0;
  const append = value => lines.push(...wrapRow(value, width).filter(line => stripVTControlCharacters(line).trim()));
  for (const row of tree.children) {
    const title = row.children[0].children.at(-1).trim();
    const group = groups.find(names => names.includes(title));
    const value = terminalText(row, useColor);
    if (group && previous === group) {
      const left = cells(lines.at(-1));
      const right = cells(value);
      if (left + 3 + right <= width) {
        const gap = column + right <= width ? Math.max(3, column - left) : 3;
        lines[lines.length - 1] += ' '.repeat(gap) + value;
        continue;
      }
    }
    // Keep the weekly meter intact on narrower screens.
    if (title === 'Usage' && row.children.length === 4 && cells(value) > width) {
      const [header, five, , week] = row.children;
      append(terminalText({...row, children:[header, five]}, useColor));
      append('          ' + terminalText(week, useColor));
    } else {
      append(value);
    }
    if (title === 'Usage') summary = lines.length;
    previous = group && cells(value) <= width ? group : undefined;
  }
  return {lines, summary};
}

export function panelPage(lines, height, requested, summary = 0) {
  if (height < 2 || lines.length <= height) return lines.slice(0, height);
  const pinned = height >= summary + 3 ? summary : 0;
  const size = height - pinned - 1;
  const pages = Math.ceil((lines.length - pinned) / size);
  const index = requested % pages;
  // Overlap the previous page at the end instead of leaving empty rows.
  const start = Math.min(pinned + index * size, lines.length - size);
  return [...lines.slice(0, pinned), ...lines.slice(start, start + size), '  F8  ›  ' + (index + 1) + '/' + pages];
}
