// Codex statusline MCP over stdio. No Claude Code process or transcript required.
import { createInterface } from 'node:readline';
import { createConnection } from 'node:net';
import { isAbsolute } from 'node:path';
import { createProbes } from '../collector.mjs';
import { getGitStatus } from '../src/git.ts';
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

let lastGit;
async function gitFor(cwd) {
  if (!settings.config.gitStatus.enabled || typeof cwd !== 'string' || !isAbsolute(cwd)) return null;
  if (lastGit?.cwd !== cwd || Date.now() - lastGit.start >= 3000) {
    const ask = createProbes({ cwd, argv: [] });
    lastGit = { cwd, start: Date.now(), result: getGitStatus(ask).catch(() => null) };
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
      let tree = panel && render(state, git, now, settings.config, true);
      if (tree && await sendPanel(tree)) tree = null;
      else tree = render(state, git, now);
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
