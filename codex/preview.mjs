import { render } from './render.mjs';
import { terminalText } from './terminal.mjs';
import sample from './sample.json' with { type: 'json' };

console.log(terminalText(render(sample, null, Date.now(), undefined, process.argv.includes('--panel'))));
