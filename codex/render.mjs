import { fileURLToPath } from 'node:url';
import { loadConfigFiles } from '../src/config.ts';
import { getUsageFromStdin } from '../src/stdin.ts';
import { displayLabel } from '../src/utils/sanitize.ts';
import { createFrame } from '../src/render/frame.ts';
import { modelBadge, projectParts, sessionNamePart, costPart } from '../src/render/parts.ts';
import { contextBarAndValue } from '../src/render/context.ts';
import { formatQuotaPercent, label, quotaBar, quotaThresholds } from '../src/render/colors.ts';
import { formatWindowTime, wallClock } from '../src/render/time.ts';
import { formatTokens } from '../src/utils/format.ts';
import { getUsagePace } from '../src/usage-pace.ts';
import { detailRows } from './details.mjs';
import { line, text } from './ui.mjs';

const file = name => fileURLToPath(new URL(name, import.meta.url));
export const settings = loadConfigFiles({ config: file('config.json'), override: file('local.json') });
const clean = (s, n = 64) => displayLabel(s, n, '…');
const valid = n => Number.isFinite(n) && n >= 0;

// Window position alone is unreliable, e.g. a weekly-only plan may use primary_limit.
function limitsFor(account) {
  const all = Array.isArray(account?.rate_limits) ? account.rate_limits : [];
  const pool = all.find(p => p?.limit_id === 'codex') ?? (all.length === 1 ? all[0] : null);
  const result = {};
  for (const w of [pool?.primary_limit, pool?.secondary_limit]) {
    if (!valid(w?.used_percent)) continue;
    const key = w.window_minutes === 300 ? 'five_hour' : w.window_minutes === 10080 ? 'seven_day' : null;
    if (key) result[key] = { used_percentage: w.used_percent, resets_at: w.resets_at };
  }
  return result;
}

function toFrame(state, gitStatus, now, config) {
  const { model = {}, workspace, name, usage = {} } = state.thread;
  const ctx = usage.context ?? {};
  const stdin = {
    model: { display_name: clean(model.display_name || model.id) || 'Codex' },
    effort: { level: clean(model.reasoning_level) },
    cwd: clean(workspace?.cwd, 240), session_name: clean(name, 60),
    cost: usage.cost, workspace: { git_worktree: gitStatus?.worktree },
    context_window: {
      context_window_size: ctx.context_window_size, used_percentage: ctx.used_percentage,
      current_usage: { input_tokens: ctx.used_tokens },
    },
    rate_limits: limitsFor(state.account),
  };
  return createFrame({ stdin, config, transcript: {}, gitStatus,
    usageData: getUsageFromStdin(stdin) }, null, now);
}

// The upstream limit notice hides both windows when one reaches 100%.
// Keep them independent here, with bar and number always pointing the same way.
function quota(f, title, used, at, minutes, showPace) {
  const { colors, display } = f.config;
  if (!display.showUsage || !valid(used)) return null;
  const bands = quotaThresholds(display);
  const mode = display.usageValue;
  const windowMs = minutes * 60000;
  const pace = showPace && display.usagePace ? getUsagePace(used, at, windowMs, f.now) : null;
  const elapsed = pace && windowMs - (at.getTime() - f.now);
  const rate = elapsed && (used * 3600000 / elapsed).toFixed(2) + '%/h';
  const bar = display.usageBarEnabled ? quotaBar(used, f.barWidth, colors, pace, bands, mode) : '';
  const value = formatQuotaPercent(used, colors, mode, pace, bands);
  const reset = formatWindowTime(at, minutes * 60000, display.timeFormat, wallClock(display), f.now);
  const suffix = mode === 'remaining' ? 'left' : 'used';
  const hint = display.showResetLabel && !display.timeFormat.startsWith('elapsed') ? '↻ ' : '';
  return [title, bar, value, suffix, reset && label(hint + reset, colors), rate].filter(Boolean).join(' ');
}

function context(f, ctx) {
  if (!ctx) return null;
  const tokens = valid(ctx.used_tokens);
  const size = valid(ctx.context_window_size) && ctx.context_window_size > 0;
  if (!valid(ctx.used_percentage) && !(tokens && size)) {
    return tokens ? formatTokens(ctx.used_tokens) + ' used' : null;
  }
  const { display } = f.config;
  if (!tokens && ['tokens', 'both'].includes(display.contextValue)) {
    f = { ...f, config: { ...f.config, display: { ...display, contextValue: 'percent' } } };
  }
  const { bar, value } = contextBarAndValue({ ...f, barWidth: 20 });
  return [bar, value, display.contextValue === 'remaining' ? 'left' : 'used'].filter(Boolean).join(' ');
}

export function render(state, gitStatus = null, now = Date.now(), config = settings.config, panel = false, metrics = {}) {
  if (!state?.thread) return null;
  const f = toFrame(state, gitStatus, now, config);
  const { model = {}, agent, usage, permissions, approval } = state.thread;
  const { display, colors } = config;
  const details = panel && display.fullPanel && detailRows(f, state, metrics);
  const limits = f.usageData;
  const run = clean(agent?.state);
  const total = usage?.total;
  const io = display.showSessionTokens && total && [
    valid(total.total_input_tokens) && '↓ ' + formatTokens(total.total_input_tokens) + ' in',
    valid(total.output_tokens) && '↑ ' + formatTokens(total.output_tokens) + ' out',
  ].filter(Boolean).join('  ');
  const program = clean(model.access_program);
  const daybreak = program === 'standard' ? 'Daybreak off' : program.replaceAll('_', ' ');
  const version = clean(state.app?.cli_version, 24);
  const credits = usage?.cost?.total_credits;
  const ctx = context(f, usage?.context);
  const inline = panel === 'inline' && !!details;
  const split = panel && !inline;
  const five = quota(f, split ? '' : '5h', limits?.fiveHour, limits?.fiveHourResetAt, 300, panel);
  const week = quota(f, split ? '' : 'Weekly', limits?.sevenDay, limits?.sevenDayResetAt, 10080, panel);
  const quotas = !display.showUsage ? [] : split ? [
    line('5h', 'timer', colors.usage, five || '—'),
    line('Weekly', 'timer', colors.usage, week || '—'),
  ] : [line('Usage', 'timer', colors.usage, five || (inline && '5h —'), week || (inline && 'Weekly —'))];
  // Keep the two limits visible above the details, even once context data arrives.
  const rows = [
    line('Model', 'code', colors.model,
      display.showModel && modelBadge(f, null), clean(model.service_tier_display_name || model.service_tier),
      daybreak, run && text('● ' + run, run === 'waiting' ? 'yellow' : 'status-state', 'bold')),
    line('Project', 'branch', colors.project, ...projectParts(details ? {...f, gitStatus:null} : f, 'compact'),
      clean(model.provider), display.showAuth && display.showAuthUser && clean(metrics.accountLabel, 254),
      version && label('v' + version, colors)),
    ...(inline ? quotas : []),
    details?.git,
    line('Context', 'circle-dashed', colors.context, ctx || (panel && (details || !io) && '—'), !details && io && label(io, colors)),
    details?.tokens, details?.cache,
    ...(inline ? [] : quotas),
    ...(details ? details.session : [line('Session', 'info', 'status-thread', sessionNamePart(f),
      clean(permissions?.display_name), clean(approval?.policy), costPart(f),
      display.showCost && valid(credits) && credits + ' credits')]),
  ].filter(Boolean);
  return rows.length ? { type: 'col', props: { gap: 0 }, children: rows } : null;
}
