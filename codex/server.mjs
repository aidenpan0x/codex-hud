// Codex statusline MCP over stdio. No Claude Code process or transcript required.
import { createInterface } from 'node:readline';
import { createConnection } from 'node:net';
import { basename, isAbsolute } from 'node:path';
import { createProbes, runGit } from '../collector.mjs';
import { getGitStatus } from '../src/git.ts';
import { accountLabel } from './account.mjs';
import { companion } from './window.mjs';
import { render, settings } from './render.mjs';

const uri = 'ui://codex-hud/footer';
const tool = {
  name: 'statusline', title: 'Codex HUD',
  description: 'Show the active Codex thread in the terminal footer.',
  inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  _meta: { 'openai/ui': { entrypoints: [{ type: 'statusline', resourceUri: uri }] } },
};
const resource = { name: 'footer', uri, mimeType: 'application/json' };

const panel = process.argv[2] === '--panel' && process.argv[3];
function sendPanel(tree) {
  return new Promise(resolve => {
    const client = createConnection(panel);
    client.setTimeout(500, () => client.destroy());
    client.on('error', () => resolve(false));
    client.on('connect', () => client.end(JSON.stringify(tree)));
    client.on('end', () => resolve(true));
    client.on('close', () => resolve(false));
  });
}

const desktop = process.platform === 'darwin' && process.argv[2] === '--window' && companion();
const full = (panel || desktop) && settings.config.display.fullPanel;
const metrics = full && await import('./metrics.mjs');

async function probeGit(cwd) {
  const options = settings.config.gitStatus;
  const status = await getGitStatus(createProbes({cwd, argv:[]}), {lineDiffs:!!full && options.showFileStats});
  if (status && full && options.showWorktree) {
    const root = await runGit(cwd, ['rev-parse', '--show-toplevel'], 1000).catch(() => '');
    status.worktree = basename(root.trim());
  }
  return status;
}

let lastGit;
async function gitFor(cwd) {
  if (!settings.config.gitStatus.enabled || typeof cwd !== 'string' || !isAbsolute(cwd)) return null;
  if (lastGit?.cwd !== cwd || Date.now() - lastGit.start >= 3000) {
    lastGit = { cwd, start: Date.now(), result: probeGit(cwd).catch(() => null) };
  }
  const status = await lastGit.result;
  return status && { ...status, branch: status.branch.slice(0, 96) };
}

async function respond(method, params = {}) {
  switch (method) {
    case 'initialize':
      return { protocolVersion: '2025-06-18', capabilities: { tools: {}, resources: {} },
        serverInfo: { name: 'codex-hud', version: '0.1.0' } };
    case 'ping': return {};
    case 'tools/list': return { tools: [tool] };
    case 'resources/list': return { resources: [resource] };
    case 'resources/templates/list': return { resourceTemplates: [] };
    case 'tools/call':
      if (params.name !== tool.name) break;
      return { content: [{ type: 'text', text: 'Status line resource: ' + uri }] };
    case 'resources/read': {
      if (params.uri !== uri) break;
      const state = params._meta?.['com.openai/codex-statusline-state'];
      const git = await gitFor(state?.thread?.workspace?.cwd);
      const now = Date.now();
      const data = {
        ...(full && metrics.currentMetrics(state?.thread?.id, now)),
        accountLabel: state?.thread && accountLabel(settings.config.display),
      };
      const expanded = (panel || desktop) && render(state, git, now, settings.config, panel ? 'inline' : true, data);
      let tree = null;
      if (!panel || !expanded || !await sendPanel(expanded)) {
        tree = render(state, git, now, settings.config, false, data);
        if (desktop && tree && desktop.update(expanded)) {
          tree.children = tree.children.slice(0, 3);
        }
      }
      return { contents: [{ uri, mimeType: resource.mimeType, text: JSON.stringify(tree) }] };
    }
    default: throw { code: -32601, message: 'Method not found' };
  }
  throw { code: -32602, message: 'Invalid parameters' };
}

for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
  const reply = { jsonrpc: '2.0', id: null };
  try {
    const request = JSON.parse(line);
    if (!request || typeof request.method !== 'string') throw { code: -32600, message: 'Invalid request' };
    if (!Object.hasOwn(request, 'id')) continue;
    reply.id = request.id;
    reply.result = await respond(request.method, request.params);
  } catch (error) {
    reply.error = error instanceof SyntaxError ? { code: -32700, message: 'Parse error' }
      : Number.isInteger(error?.code) ? error : { code: -32603, message: 'HUD render failed' };
  }
  process.stdout.write(JSON.stringify(reply) + '\n');
}

if (desktop) desktop.close();
