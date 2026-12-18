// Git probes adapted from Claude HUD v0.23.0. See LICENSE.
import { execFile, spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
const SELF = fileURLToPath(import.meta.url);
export const GIT_MAX_OUTPUT_BYTES = 1024 * 1024;
const TREE_KILL_TIMEOUT_MS = 1000;
const WORKER_STARTUP_MS = 1500;
// ---- git

export class GitTimeoutError extends Error {}

export function createGitEnvironment(base = process.env) {
  // GIT_NO_LAZY_FETCH: a partial clone fetches missing blobs on its own, through the repo's own transport config.
  return { ...base, GIT_OPTIONAL_LOCKS: '0', GIT_TERMINAL_PROMPT: '0', GCM_INTERACTIVE: 'Never', GIT_NO_LAZY_FETCH: '1' };
}

/** Run git and resolve with its stdout. Rejects on non-zero exit, timeout, or oversized output. */
export function runGit(cwd, args, timeout, platform = process.platform) {
  if (platform === 'win32') {
    const gitExecutable = resolveWindowsExecutable('git');
    if (!gitExecutable) return Promise.reject(new Error('Unable to resolve an absolute git.exe from PATH'));
    return runGitInWorker(gitExecutable, cwd, args, timeout);
  }
  return new Promise((resolve, reject) => {
    execFile('git', [...args], {
      cwd, timeout, maxBuffer: GIT_MAX_OUTPUT_BYTES, encoding: 'utf8', windowsHide: true, shell: false, env: createGitEnvironment(),
    }, (error, stdout) => {
      if (!error) resolve(stdout);
      else reject(error.killed ? new GitTimeoutError(`git ${args.join(' ')} timed out`) : error);
    });
  });
}

/**
 * Windows does not kill a process's children when it dies, so a statusline cancelled mid-render
 * would orphan git.exe. Git runs under a one-shot worker (this file, run with --git-worker) that
 * tree-kills it when the IPC channel to this process closes, whether because we gave up waiting
 * or because we were killed.
 */
export function runGitInWorker(gitExecutable, cwd, args, timeout) {
  return new Promise((resolve, reject) => {
    const worker = spawn(process.execPath, [SELF, '--git-worker', gitExecutable, cwd, ...args], {
      env: createGitEnvironment(), windowsHide: true, shell: false, stdio: ['ignore', 'pipe', 'ignore', 'ipc'],
    });
    const chunks = [];
    let bytes = 0;
    let settled = false;
    const settle = (error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (!error) return resolve(Buffer.concat(chunks).toString('utf8'));
      if (worker.connected) worker.disconnect();
      worker.stdout?.destroy();
      worker.unref();
      reject(error);
    };
    const timer = setTimeout(() => settle(new GitTimeoutError(`git ${args.join(' ')} timed out`)), timeout + WORKER_STARTUP_MS);
    worker.stdout?.on('data', (chunk) => {
      bytes += chunk.length;
      if (bytes > GIT_MAX_OUTPUT_BYTES) settle(new Error(`git output exceeded ${GIT_MAX_OUTPUT_BYTES} bytes`));
      else chunks.push(chunk);
    });
    worker.once('error', (error) => settle(error));
    worker.once('close', (code) => settle(code === 0 ? null : new Error(`git exited with code ${code}`)));
  });
}

/** Kill the process tree rooted at `child` with taskkill, falling back to killing just the child. */
export async function terminateWindowsProcessTree(child, spawnImpl = spawn, environment = process.env) {
  if (child.exitCode !== null || child.signalCode !== null) return;
  const pid = child.pid;
  const taskkillPath = resolveTaskkillPath(environment);
  if (!pid || !Number.isSafeInteger(pid) || pid <= 0 || !taskkillPath) {
    child.kill();
    return;
  }
  await new Promise((resolve) => {
    let settled = false;
    let timer;
    const finish = (fallback) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (fallback && child.exitCode === null && child.signalCode === null) child.kill();
      resolve();
    };
    let killer;
    try {
      killer = spawnImpl(taskkillPath, ['/PID', String(pid), '/T', '/F'], { windowsHide: true, shell: false, stdio: 'ignore' });
    } catch {
      child.kill();
      return resolve();
    }
    timer = setTimeout(() => {
      killer.kill();
      finish(true);
    }, TREE_KILL_TIMEOUT_MS);
    killer.once('error', () => finish(true));
    killer.once('exit', (code) => finish(code !== 0));
  });
}

/** System32\taskkill.exe under a drive-absolute SystemRoot, never a PATH lookup a repo could plant. */
export function resolveTaskkillPath(environment = process.env) {
  const systemRoot = environment.SystemRoot ?? environment.SYSTEMROOT;
  if (!systemRoot || systemRoot.includes('\0')) return null;
  if (!/^[A-Za-z]:[\\/]/.test(systemRoot) || !path.win32.isAbsolute(systemRoot)) return null;
  return path.win32.join(path.win32.normalize(systemRoot), 'System32', 'taskkill.exe');
}

/**
 * Resolve <name>.exe from absolute PATH entries only. Windows looks for a bare program name in the
 * folder it runs in before PATH, and that folder is the user's repo, so git and jj never run by bare name.
 */
export function resolveWindowsExecutable(name, environment = process.env, resolveCandidate = (candidate) => {
  try {
    const resolved = fs.realpathSync(candidate);
    return fs.statSync(resolved).isFile() ? resolved : null;
  } catch {
    return null;
  }
}) {
  const pathValue = Object.entries(environment).find(([key]) => key.toLowerCase() === 'path')?.[1];
  if (!pathValue) return null;
  for (const rawEntry of pathValue.split(path.win32.delimiter)) {
    const entry = rawEntry.trim().replace(/^"(.*)"$/, '$1');
    if (!entry || entry.includes('\0') || !path.win32.isAbsolute(entry)) continue;
    const resolved = resolveCandidate(path.win32.join(entry, `${name}.exe`));
    if (resolved && path.win32.isAbsolute(resolved)) return resolved;
  }
  return null;
}

/**
 * A repository's own config is as untrusted as its files, and git runs commands it names. Each
 * kind is shut whole rather than key by key:
 *   - the network: protocol.allow=never (and GIT_NO_LAZY_FETCH) stops every transport, so a
 *     partial clone's lazy fetch can't reach core.sshCommand, credential helpers or url rewrites
 *   - core.fsmonitor, which runs on every status
 *   - filter drivers, which run whenever git hashes a changed file. Drivers from the user's
 *     global or system config keep working (git-lfs). A repo driver whose name isn't plain
 *     ([\w.-]) can't be named back in `-c` (bytes that aren't UTF-8, an `=`), so git isn't run.
 * The probes also pass --ignore-submodules=dirty, since git inside a submodule reads its config.
 */
async function untrustedConfigOverrides(cwd) {
  const overrides = ['-c', 'core.quotePath=false', '--no-optional-locks', '-c', 'core.fsmonitor=false', '-c', 'protocol.allow=never'];
  let listed;
  try {
    listed = await runGit(cwd, ['config', '--show-scope', '-z', '--get-regexp', '^filter\\.'], 1000);
  } catch {
    return overrides; // exits 1 when no filter is configured
  }
  const drivers = new Set();
  const fields = listed.split('\0');
  for (let i = 0; i + 1 < fields.length; i += 2) {
    const [scope, entry] = [fields[i], fields[i + 1]];
    if (scope === 'global' || scope === 'system') continue;
    const key = entry.split('\n', 1)[0];
    const name = key.slice('filter.'.length, key.lastIndexOf('.'));
    if (!/^[\w.-]+$/.test(name)) throw new Error('a repo filter driver git could not be told to skip');
    drivers.add(name);
  }
  for (const name of drivers) {
    overrides.push('-c', `filter.${name}.clean=`, '-c', `filter.${name}.process=`, '-c', `filter.${name}.required=false`);
  }
  return overrides;
}


export function createProbes({ cwd }) {
  let overrides;
  const git = async (args, timeout, safe = true) => {
    if (typeof cwd !== 'string' || !cwd) return null;
    try {
      const prefix = safe ? await (overrides ??= untrustedConfigOverrides(cwd)) : [];
      return { stdout: await runGit(cwd, [...prefix, ...args], timeout) };
    } catch (error) {
      return { error: error instanceof GitTimeoutError ? 'timeout' : 'failed' };
    }
  };
  const probes = {
    'git.status': () => git(['status', '--porcelain=v2', '--branch', '-z', '--ignore-submodules=dirty'], 1000),
    // diff-index, not diff: porcelain diff refreshes stale stat data into .git/index whatever
    // --no-optional-locks says, and a timeout mid-write leaves .git/index.lock behind.
    'git.numstat': () => git(['diff-index', '-M', '--numstat', '-z', '--ignore-submodules=dirty', 'HEAD'], 2000),
    'git.branch': () => git(['rev-parse', '--abbrev-ref', 'HEAD'], 1000, false),
    'git.describe': () => git(['describe', '--tags', '--exact-match', 'HEAD'], 1000, false),
  };
  return async names => {
    const answers = {};
    for (const name of new Set(names)) {
      if (Object.hasOwn(probes, name)) answers[name] = await probes[name]();
    }
    return answers;
  };
}

// ---- Windows git worker: node collector.mjs --git-worker <absolute git path> <cwd> <git args...>
// Git writes straight to the stdout pipe this worker inherited from its parent.

if (process.argv[1] && path.resolve(process.argv[1]) === SELF && process.argv[2] === '--git-worker') {
  const [gitExecutable, cwd, ...args] = process.argv.slice(3);
  const gitName = path.basename(gitExecutable ?? '').toLowerCase();
  if (!gitExecutable || gitExecutable.includes('\0') || !path.isAbsolute(gitExecutable)
    || (gitName !== 'git' && gitName !== 'git.exe') || !cwd) {
    process.exit(2);
  }
  const git = spawn(gitExecutable, args, { cwd, env: createGitEnvironment(), windowsHide: true, shell: false, stdio: ['ignore', 'inherit', 'ignore'] });
  git.once('error', () => process.exit(1));
  git.once('exit', (code) => process.exit(code ?? 1));
  process.once('disconnect', () => {
    void terminateWindowsProcessTree(git).finally(() => process.exit(1));
  });
}
