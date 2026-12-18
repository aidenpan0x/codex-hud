import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, mkdtempSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { accountLabel } from '../codex/account.mjs';
import { mergeConfig } from '../src/config.ts';
import { render } from '../codex/render.mjs';
import { terminalText } from '../codex/terminal.mjs';
import sample from '../codex/sample.json' with { type: 'json' };

const config = mergeConfig({ display: {
  fullPanel:true, showAuth:true, showAuthUser:true, authUserFullEmail:true, authUserLength:0,
}});
const email = 'developer+work@example.org';

test('the current account is visible once in Project across HUD layouts', () => {
  for (const panel of [false, true, 'inline']) {
    const tree = render(sample, null, 0, config, panel, {accountLabel:email});
    const lines = terminalText(tree, false).split('\n');
    assert.equal(lines.filter(line => line.includes(email)).length, 1);
    assert.ok(lines.find(line => line.includes('Project'))?.includes(email));
  }
});

test('account visibility is opt-in and independent of workspace metadata', () => {
  const state = structuredClone(sample);
  state.account.workspace = {headline:'Example Workspace'};
  const opts = structuredClone(config);
  opts.display.showAuthUser = false;
  const out = terminalText(render(state, null, 0, opts, 'inline', {accountLabel:email}), false);
  assert.ok(out.includes('Example Workspace'));
  assert.ok(!out.includes(email));
  assert.equal(mergeConfig({}).display.showAuthUser, false);
});

function accountHome(t) {
  const home = mkdtempSync(join(tmpdir(), 'hud-account-'));
  t.after(() => rmSync(home, {recursive:true, force:true}));
  const file = join(home, 'auth.json');
  const login = (email, mode = 'chatgpt') => {
    const payload = Buffer.from(JSON.stringify({email})).toString('base64url');
    const tokens = {id_token:'fake.' + payload + '.test', access_token:'never-show-access', refresh_token:'never-show-refresh'};
    writeFileSync(file + '.tmp', JSON.stringify({auth_mode:mode, tokens}));
    renameSync(file + '.tmp', file);
  };
  return {home, file, login};
}

test('login, account switch and logout refresh the label without exposing credentials', t => {
  const {home, file, login} = accountHome(t);
  const get = () => accountLabel(config.display, home);
  assert.equal(get(), '');
  login(email);
  assert.equal(get(), email);
  login('developer+home@example.org');
  assert.equal(get(), 'developer+home@example.org');
  rmSync(file);
  assert.equal(get(), '');
});

test('privacy options hide, shorten or show the account as configured', t => {
  const {home,login} = accountHome(t);
  login(email);
  const get = overrides => accountLabel({...config.display, ...overrides}, home);
  assert.equal(get({showAuth:false}), '');
  assert.equal(get({showAuthUser:false}), '');
  assert.equal(get({authUserFullEmail:false}), 'developer+work');
  assert.equal(get({authUserFullEmail:false, authUserLength:5}), 'deve…');
  assert.equal(get({}), email);
});

test('unsupported logins, broken files and invalid email claims hide the account', t => {
  const {home,file,login} = accountHome(t);
  const get = () => accountLabel(config.display, home);
  login(email, 'apikey');
  assert.equal(get(), '');
  for (const value of [null, 42, 'invalid', 'user@\x1b[31mexample.org', 'user@ex\u202eample.org']) {
    login(value);
    assert.equal(get(), '');
  }
  for (const data of ['{', '{}', '{"tokens":{"id_token":"invalid.token.here"}}']) {
    writeFileSync(file, data);
    assert.equal(get(), '');
  }
});

test('MCP only emits the selected label from CODEX_HOME when enabled', t => {
  const {home,login} = accountHome(t);
  login(email);
  const root = join(import.meta.dirname, '..');
  const dir = join(home, 'codex');
  cpSync(join(root, 'src'), join(home, 'src'), {recursive:true});
  cpSync(join(root, 'collector.mjs'), join(home, 'collector.mjs'));
  cpSync(join(root, 'codex'), dir, {recursive:true, filter: file =>
    file === join(root, 'codex') || file.endsWith('.mjs') || file === join(root, 'codex', 'config.json')});
  const input = JSON.stringify({
    jsonrpc:'2.0', id:1, method:'resources/read',
    params:{uri:'ui://codex-hud/footer', _meta:{'com.openai/codex-statusline-state':{thread:{model:{provider:'openai'}}}}},
  }) + '\n';
  for (const enabled of [false, true]) {
    if (enabled) writeFileSync(join(dir, 'local.json'), JSON.stringify({display:config.display}));
    const proc = spawnSync(process.execPath, [join(dir, 'server.mjs')], {
      input, encoding:'utf8', timeout:8000, env:{PATH:process.env.PATH, HOME:home, CODEX_HOME:home},
    });
    assert.equal(proc.status, 0, proc.stderr);
    const response = JSON.parse(proc.stdout).result.contents[0].text;
    assert.equal(response.includes(email), enabled);
    assert.doesNotMatch(proc.stdout + proc.stderr, /never-show|fake\.|id_token/);
    assert.ok(!proc.stderr.includes(email));
  }
});
