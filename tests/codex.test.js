import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { render, settings } from '../codex/render.mjs';
import sample from '../codex/sample.json' with {type:'json'};
import { mergeConfig } from '../src/config.ts';
import defaults from '../codex/config.json' with {type:'json'};

const config = mergeConfig(defaults);
function plain(n) {
  if (typeof n === 'string') return n;
  if (n.type === 'icon') return '';
  return n.children.map(plain).join(n.type === 'row' ? ' ' : n.type === 'col' ? '\n' : '');
}
function frame(state, git = null, opts = config) {
  return render(state, git, 0, opts);
}

test('Codex snapshot gives five rows, separate quota levels and coloured icons', () => {
  assert.deepEqual(settings.problems, []);
  const tree = frame(sample);
  assert.equal(tree.type, 'col');
  assert.equal(tree.children.length, 5);
  for (const row of tree.children) {
    assert.equal(row.type, 'row');
    assert.equal(row.props.wrap, 'wrap');
    assert.equal(row.children[0].children[0].type, 'icon');
  }
  const output = plain(tree);
  assert.match(output, /GPT-Demo ◑ high/);
  assert.match(output, /3% \(9k\/258k\) used/);
  assert.match(output, /5h ░{10} 0% left.*Weekly █{8}░░ 81% left/);
  assert.equal(output.match(/Refine the footer/g).length, 1);
  assert.match(JSON.stringify(tree), /#ff8396/);
  assert.match(JSON.stringify(tree), /#83d6a7/);
});

test('Codex numbers remain usable without Claude environment, metadata or context', () => {
  assert.equal(render({}), null);
  const sparse = {thread:{model:{display_name:'GPT'},usage:{context:{used_percentage:17}}}};
  const s = plain(frame(sparse));
  assert.match(s, /17% used/);
  assert.doesNotMatch(s, /0\/|Usage|Session|undefined|Claude|NaN|Daybreak/);
  assert.doesNotMatch(plain(frame({thread:{}})), /Context|Usage|0%/);
});

test('window duration and account ID select quotas, and Unix seconds drive reset times', () => {
  const state = structuredClone(sample);
  state.account.rate_limits.unshift({limit_id:'other',primary_limit:{used_percent:1,window_minutes:300}});
  state.account.rate_limits[1].primary_limit = {used_percent:102,window_minutes:10080,resets_at:3600};
  state.account.rate_limits[1].secondary_limit = null;
  const s = plain(frame(state));
  assert.match(s, /Weekly .*0% left ↻ 1h/);
  assert.doesNotMatch(s, /5h |99%/);
});

test('upstream colour bands, Git and toggles apply to Codex', () => {
  const opts = structuredClone(config);
  opts.display.showSessionName = false;
  opts.display.usageValue = 'percent';
  opts.display.showContextBar = false;
  const git = {branch:'main',isDirty:true,ahead:1,behind:2};
  const s = plain(frame(sample, git, opts));
  assert.match(s, /main\* ↑1 ↓2/);
  assert.match(s, /Weekly ██░{8} 19% used/);
  assert.doesNotMatch(s, /Refine|Context .*░/);
});

test('sanitizes control sequences and bounds UI even for very long titles', () => {
  const state = structuredClone(sample);
  state.thread.name = '\x1b[31mhello\x1b[0m\n\u202e' + '长'.repeat(40000);
  const tree = frame(state);
  const s = plain(tree);
  assert.match(s, /hello长/);
  assert.doesNotMatch(s, /\x1b|\u202e/);
  let count = 0;
  function check(node, depth) {
    count++;
    assert(depth <= 16);
    for (const child of node.children ?? []) check(child, depth + 1);
  }
  check(tree, 0);
  assert(count <= 256);
  assert(Buffer.byteLength(s) <= 16384);
  assert(Buffer.byteLength(JSON.stringify(tree)) <= 65536);
});

test('stdio MCP handles discovery, bad URI, notifications and two different threads', () => {
  const uri = 'ui://codex-hud/footer';
  const read = thread => ({uri,_meta:{'com.openai/codex-statusline-state':{thread}}});
  const calls = [
    ['initialize',{}], ['notifications/initialized',{}], ['tools/list',{}],
    ['resources/read',{uri:'bad'}], ['resources/read',read({name:'A',model:{display_name:'one'}})],
    ['resources/read',read({name:'B',model:{display_name:'two'}})],
  ];
  const input = calls.map(([method,params],id) => JSON.stringify({jsonrpc:'2.0',method,params,id:id===1?undefined:id})).join('\n');
  const server = fileURLToPath(new URL('../codex/server.mjs',import.meta.url));
  const proc = spawnSync(process.execPath,[server],{input,encoding:'utf8',timeout:8000,
    env:{...process.env,CLAUDE_CODE_USE_BEDROCK:'1'}});
  assert.equal(proc.status,0,proc.stderr);
  const out = proc.stdout.trim().split('\n').map(l => JSON.parse(l));
  assert.deepEqual(out.map(x=>x.id),[0,2,3,4,5]);
  assert.equal(out[1].result.tools[0]._meta['openai/ui'].entrypoints[0].resourceUri,uri);
  assert.equal(out[2].error.code,-32602);
  const response = i => plain(JSON.parse(out[i].result.contents[0].text));
  assert.match(response(3),/one/);
  assert.match(response(4),/two/);
  assert.doesNotMatch(response(4),/one|Bedrock/);
});

test('panel splits the quotas, keeps all six rows and does not invent data', async () => {
  const { terminalText } = await import('../codex/terminal.mjs');
  const panel = state => terminalText(render(state, null, 0, config, true), false).split('\n');
  const rows = panel(sample);
  assert.deepEqual(rows.map(s => s.split(/\s+/)[1]), ['Model','Project','Context','5h','Weekly','Session']);
  assert.match(rows[3], /0% left/);
  assert.match(rows[4], /81% left/);
  assert.match(rows[5], /Refine the footer/);
  const empty = panel({thread: {workspace:{cwd:'/work'}, usage:{context:{}}, approval:{policy:'on-request'}}});
  assert.equal(empty.length, 6);
  for (const line of empty.slice(2, 5)) assert.match(line, /—$/);
  assert.doesNotMatch(terminalText(render(sample), false), /\x1b/);
  assert.match(terminalText(render(sample), true), /\x1b\[38;2;/);
});
