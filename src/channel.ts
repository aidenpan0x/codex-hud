export type Paths = { config: string; override: string };
export type Probe = 'git.status' | 'git.numstat' | 'git.branch' | 'git.describe';
export type Ask = (probes: Probe[]) => Promise<Partial<Record<Probe, unknown>>>;
