import { displayLabel } from '../src/utils/sanitize.ts';
import { formatTokens, formatSessionDuration } from '../src/utils/format.ts';
import { costPart, sessionNamePart } from '../src/render/parts.ts';
import { vcsPart } from '../src/render/vcs.ts';
import { line } from './ui.mjs';

const valid = n => Number.isFinite(n) && n >= 0;
const count = n => valid(n) ? n.toLocaleString('en-US') : '—';
const clean = s => displayLabel(s, 96, '…');
const field = (name, s) => clean(s) && name + ' ' + clean(s);
const clock = ms => new Date(ms).toLocaleString([], {hourCycle:'h23'});

export function detailRows(f, state, metrics = {}) {
  const {display:d, colors:c, gitStatus:g} = f.config;
  const {usage, id, approval:a, permissions:p} = state.thread;
  const t = usage?.total;
  const row = (name, ...values) => line(name, 'info', c.label, ...values);
  const counts = metrics.counts;
  const {started, elapsed, active, finished, turns, goal} = metrics;
  const busy = (elapsed ?? 0) + (valid(active) ? Math.max(0, f.now - active * 1000) : 0);
  const hit = t?.total_input_tokens > 0 && valid(t.cache_read_input_tokens) &&
    t.cache_read_input_tokens <= t.total_input_tokens
    ? (100 * t.cache_read_input_tokens / t.total_input_tokens).toFixed(1) + '%' : '—';
  const diff = f.gitStatus?.lineDiff;
  const credits = usage?.cost?.total_credits;
  return {
    git: g.enabled && line('Git', 'branch', c.gitBranch, vcsPart(f, 'compact') || '—',
      g.showFileStats && diff && '+' + count(diff.added) + ' −' + count(diff.deleted) + ' lines'),
    tokens: d.showSessionTokens && row('Tokens', '↓ ' + count(t?.total_input_tokens) + ' in',
      '↑ ' + count(t?.output_tokens) + ' out',
      valid(t?.total_input_tokens) && valid(t?.output_tokens) && count(t.total_input_tokens + t.output_tokens) + ' total'),
    cache: row('Cache', d.showPromptCache && 'read ' + count(t?.cache_read_input_tokens),
      d.showPromptCache && 'write ' + count(t?.cache_write_input_tokens),
      d.showPromptCache && 'other ' + count(t?.other_input_tokens),
      d.showCacheHitRate && 'hit ' + hit),
    session: [
      line('Session', 'info', 'status-thread', sessionNamePart(f) || '—', field('profile', state.config?.profile)),
      row('Thread', clean(id), clean(state.app?.display_mode), valid(state.app?.ui_extensions_version) && 'UI v' + state.app.ui_extensions_version),
      d.showAuth && row('Account', clean(state.account?.workspace?.headline)),
      row('Access', clean(p?.display_name), clean(p?.profile_id), clean(p?.type),
        field('FS', p?.file_system?.type), field('net', p?.network)),
      row('Review', clean(a?.policy), field('reviewer', a?.reviewer)),
      row('Time', d.showSessionStartDate && (valid(started) ? clock(started) : '—'),
        d.showDuration && ('age ' + (formatSessionDuration(f.now - started) || '—')),
        d.showLastResponseAt && ('last turn ' + (valid(finished) ? clock(finished * 1000) : '—'))),
      row('Turns', count(turns) + ' turns', d.showDuration && 'active ' + (busy ? formatSessionDuration(busy) : '—'),
        d.showSpeed && 'avg ' + (busy && valid(t?.output_tokens) ? (t.output_tokens * 1000 / busy).toFixed(1) : '—') + ' out/s',
        d.showCompactions && 'compactions ' + count(counts && (counts.contextCompaction ?? 0))),
      d.showTools && row('Tools', ...[['commandExecution','shell'],['fileChange','edits'],['webSearch','search'],
        ['dynamicToolCall','dynamic']].map(([key, name]) => name + ' ' + count(counts && (counts[key] ?? 0)))),
      row('Agents', (d.showAgents || d.showAgentCount) && 'spawned ' + count(metrics.agents)),
      d.showMcp && row('MCP', 'calls ' + count(counts && (counts.mcpToolCall ?? 0))),
      d.showSkills && row('Skills', 'invocations ' + count(counts?.skillInvocation)),
      d.showTodos && row('Tasks', 'plans ' + count(counts && (counts.plan ?? 0)),
        field('goal', goal?.status), valid(goal?.tokens_used) && formatTokens(goal.tokens_used) +
        (valid(goal.token_budget) ? '/' + formatTokens(goal.token_budget) : '') + ' goal tokens'),
      d.showCost && row('Cost', costPart(f) || 'USD —', valid(credits) ? credits + ' credits' : 'credits —'),
    ],
  };
}
