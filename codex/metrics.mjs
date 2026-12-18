// Only select numeric metadata and event kinds for the active thread.
// No message bodies, arguments, outputs, account details or raw rollout files.
import { join } from 'node:path';
import { homedir } from 'node:os';
import { DatabaseSync } from 'node:sqlite';

function read(home, name, query) {
  let db;
  try {
    db = new DatabaseSync(join(home, name + '.sqlite'), {readOnly:true});
    return query(db);
  } catch {
    // Codex can run without local history, or with a different schema.
    return undefined;
  } finally {
    db?.close();
  }
}

export function threadMetrics(id, home = process.env.CODEX_HOME || join(homedir(), '.codex')) {
  if (typeof id !== 'string' || !/^[0-9a-f-]{36}$/i.test(id)) return {};
  const thread = read(home, 'state_5', db => db.prepare(`
    SELECT created_at * 1000 AS started,
      (SELECT count(*) FROM thread_spawn_edges WHERE parent_thread_id = threads.id) AS agents
    FROM threads WHERE id = ?`).get(id));
  const history = read(home, 'thread_history_1', db => {
    const turns = db.prepare(`
      SELECT count(*) AS turns, sum(duration_ms) AS elapsed,
        max(CASE WHEN status='inProgress' THEN started_at END) AS active,
        max(CASE WHEN status='completed' THEN completed_at END) AS finished
      FROM thread_turns WHERE thread_id = ?`).get(id);
    if (!turns.turns) return;
    const events = db.prepare(`
      SELECT item_type, count(*) AS n FROM thread_items WHERE thread_id = ?
      GROUP BY item_type`).all(id);
    return {...turns, counts: Object.fromEntries(events.map(e => [e.item_type, e.n]))};
  });
  const goal = read(home, 'goals_1', db => db.prepare(
    'SELECT status, tokens_used, token_budget FROM thread_goals WHERE thread_id = ?').get(id));
  return {...thread, ...history, goal};
}

// Bound database work across high-frequency status changes. Never reuse data across threads.
let cache;
export function currentMetrics(id, now) {
  if (!cache || cache.id !== id || now - cache.at >= 2000) {
    cache = {id, at:now, value:threadMetrics(id)};
  }
  return cache.value;
}
