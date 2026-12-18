import type { PathLevels } from '../config.ts';
import { DEFAULT_CONFIG } from '../config.ts';
import { formatEffort } from '../effort.ts';
import { formatUsd } from '../cost.ts';
import { formatModelName, getProviderLabel, resolveModelName } from '../stdin.ts';
import { t } from '../i18n/index.ts';
import { getFileHref, safeHyperlink } from '../utils/hyperlinks.ts';
import { sanitizeDisplayText } from '../utils/sanitize.ts';
import { truncateString } from '../utils/truncate.ts';
import type { Frame, Layout } from './frame.ts';
import { dim, label, model as modelColor, project as projectColor } from './colors.ts';
import { effort, sessionCostUsd, sessionName } from './derive.ts';
import { vcsPart } from './vcs.ts';
function effortSuffix(f: Frame): string {
  const display = f.config?.display;
  const info = display?.showEffortLevel ? effort(f) : null;
  return info ? ` ${formatEffort(info, display?.effortFormat)}` : '';
}

/** `[Opus 5.5 ◑ high | Bedrock]`, or with the provider first when showProvider is on. */
export function modelBadge(f: Frame, provider = getProviderLabel(f.stdin)): string {
  const display = f.config?.display;
  const name = sanitizeDisplayText(formatModelName(resolveModelName(f.stdin, f.transcript, display?.modelSource), display?.modelFormat, display?.modelOverride));
  const core = `${name}${effortSuffix(f)}`;
  let text = provider ? `${core} | ${provider}` : core;
  if (display?.showProvider) {
    const shown = display.providerName?.trim() || provider;
    text = shown ? `${shown} | ${core}` : core;
  }
  return modelColor(`[${text}]`, f.config?.colors);
}

const pathSegments = (path: string): string[] => path.split(/[/\\]/).filter(Boolean);

/** An untrusted cwd shown with the configured number of trailing segments, on POSIX and Windows. */
function formatProjectPath(cwd: string, pathLevels: PathLevels): string {
  const safe = sanitizeDisplayText(cwd);
  const segments = pathSegments(safe);
  if (pathLevels !== 'full') {
    return segments.slice(-pathLevels).join('/') || (/^[/\\]/.test(safe) ? '/' : safe);
  }
  if (/^[\\/]{2}/.test(safe)) return segments.length > 0 ? `//${segments.join('/')}` : '//';
  if (/^[A-Za-z]:[\\/]/.test(safe)) return segments.length === 1 ? `${segments[0]}/` : segments.join('/');
  if (/^[\\/]/.test(safe)) return segments.length > 0 ? `/${segments.join('/')}` : '/';
  return segments.join('/') || safe;
}

/**
 * The name of the directory Claude Code was launched in, when the shown path no
 * longer includes it: cwd left it or is pathLevels or more below it.
 */
function launchDirName(cwd: string, launchDir: unknown, pathLevels: PathLevels): string | null {
  if (pathLevels === 'full' || typeof launchDir !== 'string') return null;
  const launch = pathSegments(sanitizeDisplayText(launchDir));
  const current = pathSegments(sanitizeDisplayText(cwd));
  const inside = launch.every((segment, i) => current[i] === segment);
  if (inside && current.length - launch.length < pathLevels) return null;
  return launch.at(-1) ?? null;
}

const MAX_ADDED_DIRS = 5;
const ADDED_DIR_NAME_MAX = 24;

function addedDirNames(f: Frame): Array<{ dir: string; name: string }> {
  const dirs = f.stdin.workspace?.added_dirs;
  if (!Array.isArray(dirs)) return [];
  return dirs
    .filter((dir): dir is string => typeof dir === 'string' && dir.length > 0)
    .map((dir) => {
      const segments = pathSegments(dir);
      const name = sanitizeDisplayText(segments[segments.length - 1] ?? dir);
      return { dir, name: truncateString(name, ADDED_DIR_NAME_MAX, '…') };
    })
    .filter(({ name }) => name.length > 0);
}

/** Linked added-dir names, capped at five; `prefix` is the inline `+`. */
export function addedDirs(f: Frame, prefix: string, joiner: string): string | null {
  const dirs = addedDirNames(f);
  if (dirs.length === 0) return null;
  const shown = dirs.slice(0, MAX_ADDED_DIRS).map(({ dir, name }) => safeHyperlink(getFileHref(dir), dim(`${prefix}${name}`)));
  if (dirs.length > MAX_ADDED_DIRS) shown.push(dim(`+${dirs.length - MAX_ADDED_DIRS} more`));
  return shown.join(joiner);
}

/**
 * The project path with its VCS segment, as one part or, with
 * branchOverflow "wrap", two. Expanded links the path and inlines added dirs.
 */
export function projectParts(f: Frame, layout: Layout): string[] {
  const display = f.config?.display;
  const colors = f.config?.colors;
  let project: string | null = null;
  if (display?.showProject !== false && f.stdin.cwd) {
    const pathLevels = f.config?.pathLevels ?? 1;
    const path = formatProjectPath(f.stdin.cwd, pathLevels);
    const launch = display?.showLaunchDir ? launchDirName(f.stdin.cwd, f.stdin.workspace?.project_dir, pathLevels) : null;
    const text = projectColor(launch ? `${launch} › ${path}` : path, colors);
    project = layout === 'expanded' ? safeHyperlink(getFileHref(f.stdin.cwd), text) : text;
  }
  if (layout === 'expanded' && display?.showAddedDirs !== false && (display?.addedDirsLayout ?? 'inline') === 'inline') {
    const dirs = addedDirs(f, '+', ' ');
    if (dirs) project = project ? `${project} ${dirs}` : dirs;
  }

  const vcs = vcsPart(f, layout);
  if (project && vcs) {
    const overflow = f.config.gitStatus?.branchOverflow ?? DEFAULT_CONFIG.gitStatus.branchOverflow;
    return overflow === 'wrap' ? [project, vcs] : [`${project} ${vcs}`];
  }
  return [project ?? vcs].filter((part): part is string => !!part);
}

const labeled = (f: Frame, text: string | null | undefined): string | null => (text ? label(text, f.config?.colors) : null);

export function sessionNamePart(f: Frame): string | null {
  return f.config?.display?.showSessionName ? labeled(f, sessionName(f)) : null;
}

export function costPart(f: Frame): string | null {
  const display = f.config?.display;
  const costUsd = display?.showCost === true ? sessionCostUsd(f) : null;
  const parts = [
    costUsd !== null ? `${t('label.cost')} ${formatUsd(costUsd)}` : null,
    display?.showDailyCost === true && f.costTotals ? `${t('label.today')} ${formatUsd(f.costTotals.todayUsd)}` : null,
    display?.showWeeklyCost === true && f.costTotals?.weekUsd != null ? `${t('label.week')} ${formatUsd(f.costTotals.weekUsd)}` : null,
  ].filter(Boolean);
  return labeled(f, parts.join(' | '));
}
