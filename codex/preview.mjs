import { render, settings } from './render.mjs';
import { panelLayout, terminalText } from './terminal.mjs';
import sample from './sample.json' with { type: 'json' };

if (process.argv.includes('--inline')) settings.config.display.fullPanel = true;
const panel = process.argv.includes('--inline') || process.argv.includes('--panel');
const tree = render(sample, null, Date.now(), undefined, panel && 'inline');
console.log(panel ? panelLayout(tree, process.stdout.columns || 160).lines.join('\n') : terminalText(tree));
