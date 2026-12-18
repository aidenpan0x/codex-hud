// Run a disposable app-server. Never inherit a real Codex account, MCP config or log directory.
import { execFileSync, spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { mkdirSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import assert from 'node:assert/strict';
import fixture from './sample.json' with { type: 'json' };

const home = mkdtempSync(join(import.meta.dirname, '.smoke-'));
const tmp = join(home, 'tmpdir');
mkdirSync(tmp);
const server = 'codex-hud';
const entry = join(import.meta.dirname, 'server.mjs');
writeFileSync(join(home, 'config.toml'), `
[mcp_servers.codex-hud]
command = ${JSON.stringify(process.execPath)}
args = [${JSON.stringify(entry)}]
[tui]
status_line = []
status_line_provider = {server="codex-hud",tool="statusline"}
[projects.${JSON.stringify(home)}]
trust_level = "trusted"
`);
const child = spawn('codex', ['app-server','--stdio','--strict-config'], {
  cwd: home, env: { PATH: process.env.PATH, HOME: home, CODEX_HOME: home, TMPDIR: tmp },
  stdio: ['pipe','pipe','inherit'],
});
const exited = new Promise(resolve => child.once('close', resolve));
child.on('error', err => console.error('Could not start Codex:', err.message));
const timer = setTimeout(() => child.kill(), 30000);
const messages = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
let id = 0;
function send(message) {
  child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
}
async function rpc(method, params) {
  send({ id: ++id, method, params });
  for (;;) {
    const next = await messages.next();
    assert(!next.done, 'app-server stopped during ' + method);
    const response = JSON.parse(next.value);
    if (response.id !== id) continue;
    assert(!response.error, JSON.stringify(response.error));
    return response.result;
  }
}
try {
  const clientInfo = { name: 'hud-test', title: 'HUD test', version: '1.0.0' };
  const init = await rpc('initialize', {clientInfo, capabilities:{experimentalApi:true}});
  send({method:'initialized'});
  console.log('Initialized:', init.userAgent);
  const { data } = await rpc('mcpServerStatus/list', {serverName: server});
  const tool = data.find(s => s.name === server)?.tools.statusline;
  assert(tool, JSON.stringify(data));
  const [point] = tool._meta['openai/ui'].entrypoints;
  assert.equal(point.type, 'statusline');
  const uri = point.resourceUri;
  console.log('Discovered:', tool.title, uri);
  async function read(state) {
    const result = await rpc('mcpServer/resource/read', {server, uri,
      _meta: {'com.openai/codex-statusline-state': state}});
    assert.equal(result.contents.length, 1);
    assert.equal(result.contents[0].mimeType, 'application/json');
    return JSON.parse(result.contents[0].text);
  }
  // Exercise the original Git probe in an isolated repository.
  execFileSync('git', ['init', '-q', '-b', 'hud-fixture', home], {
    env: { PATH: process.env.PATH, HOME: home, GIT_CONFIG_NOSYSTEM: '1' },
  });
  fixture.thread.workspace.cwd = home;
  const first = await read(fixture);
  assert.equal(first.type, 'col');
  assert.equal(first.children.length, 5);
  assert.match(JSON.stringify(first), /81%/);
  assert.match(JSON.stringify(first), /hud-fixture/);
  const second = await read({thread:{id:'fixture-b', name:'Second thread', model:{display_name:'Other model'}}});
  assert.match(JSON.stringify(second), /Second thread/);
  assert.doesNotMatch(JSON.stringify(second), /GPT-Demo|81%|Refine|hud-fixture/);
  console.log('OK: two snapshots via Codex MCP resource reads');
} finally {
  child.stdin.end();
  child.kill();
  await exited;
  clearTimeout(timer);
  rmSync(home, { recursive:true, force:true });
}
