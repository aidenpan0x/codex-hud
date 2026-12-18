import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync,
  realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { loadConfigFiles } from '../src/config.ts';

const root = join(import.meta.dirname, '..');
const read = path => readFileSync(path, 'utf8');
function fixture(t) {
  const home = mkdtempSync(join(tmpdir(), 'hud install-'));
  t.after(() => rmSync(home, {recursive:true, force:true}));
  const repo = join(home, 'demo checkout');
  const dir = join(repo, 'codex');
  const bin = join(home, '.local/bin');
  const rc = join(home, 'dotfiles/.zshrc');
  for (const path of [dir, bin, join(home, 'dotfiles')]) mkdirSync(path, {recursive:true});
  for (const file of ['install.sh', 'codex/hud.zsh', 'codex/local.example.json', 'codex/codex-hud.mjs']) {
    copyFileSync(join(root, file), join(repo, file));
  }
  for (const name of ['codex','tmux']) symlinkSync('/bin/echo', join(bin, name));
  const env = {HOME:home, ZDOTDIR:join(home, 'dotfiles'), PATH:bin + ':' + process.env.PATH};
  const install = (...args) => spawnSync(join(repo, 'install.sh'), args, {env, cwd:home, encoding:'utf8'});
  return {install, env, home, dir, rc, link:join(bin,'codex-hud'), config:join(dir,'local.json')};
}

test('installer enables full details, preserves overrides and leaves the shell alone by default', t => {
  const {install, home, link, config, dir, rc} = fixture(t);
  const result = install();
  assert.equal(result.status, 0, result.stderr);
  assert.equal(realpathSync(link), realpathSync(join(dir, 'codex-hud.mjs')));
  const loaded = loadConfigFiles({config:join(root,'codex/config.json'), override:config});
  assert.deepEqual(loaded.problems, []);
  assert.equal(loaded.config.display.fullPanel, true);
  assert.equal(loaded.config.display.showTools, true);
  writeFileSync(config, '{"display":{"fullPanel":false}}');
  assert.equal(install().status, 0);
  assert.equal(JSON.parse(read(config)).display.fullPanel, false);
  assert.ok(!existsSync(rc) && !existsSync(join(home,'.zshrc')) && !existsSync(join(home,'.codex')));
});

test('installer refuses a conflicting command before making changes', t => {
  const {install, link, config, rc} = fixture(t);
  writeFileSync(link, 'existing command');
  const result = install('--zsh');
  assert.match(result.stderr, /Refusing to replace/);
  assert.notEqual(result.status, 0);
  assert.equal(read(link), 'existing command');
  assert.ok(!existsSync(config) && !existsSync(rc));
});

test('zsh opt-in backs up once and forwards noninteractive arguments', t => {
  if (spawnSync('zsh',['--version']).error) return t.skip('zsh unavailable');
  const {install, rc, env} = fixture(t);
  writeFileSync(rc, '# existing');
  for (let i = 0; i < 2; i++) {
    const result = install('--zsh');
    assert.equal(result.status, 0, result.stderr);
  }
  assert.equal(read(rc).match(/function codex /g).length, 1);
  const backups = readdirSync(env.ZDOTDIR).filter(n => n.startsWith('.zshrc.before-codex-hud.'));
  assert.equal(backups.length, 1);
  assert.equal(read(join(env.ZDOTDIR,backups[0])), '# existing');
  const result = spawnSync('zsh', ['-fc', 'source "$ZDOTDIR/.zshrc"; whence -w codex; codex exec "a b"'], {env, encoding:'utf8'});
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, 'codex: function\nexec a b\n');
});
