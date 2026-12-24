import type { SavedConnection, DatabasesInfo, InstanceOverview } from '$lib/types';

export const speeds = {
  smart: { name: '智能', rate: 30_000 },
  fast: { name: '极速', rate: 80_000 },
  safe: { name: '生产保护', rate: 2_000 },
};
export const intervals = [30, 60, 360, 720, 1440];
export type Speed = keyof typeof speeds;
export type Policy = {
  speed: Speed;
  auto: 'cache' | 'off' | 'timed' | 'connect';
  minutes: number;
  keepHistory: boolean;
  trend: boolean;
  alerts: boolean;
  protect: boolean;
  onChange: boolean;
};
export type Summary = {
  bytes: number; at: number; keys: number; state: 'estimate' | 'completed';
  samples: number; previous?: number; round?: string;
};
export type History = Record<number, Summary[]>;
export type Counts = Record<number, number>;
export type Cache = { history: History; used: number; updated: number; counts: Counts };

export function defaultPolicy(conn?: SavedConnection): Policy {
  return { speed: conn?.envTag === 'prod' ? 'safe' : 'smart', auto: 'cache', minutes: 60,
    keepHistory: true, trend: true, alerts: true, protect: true, onChange: false };
}

export function readPolicy(conn: SavedConnection): Policy {
  const policy = defaultPolicy(conn);
  try {
    const p = JSON.parse(localStorage.getItem('redisrust-policy-' + conn.id) || 'null');
    if (!p || p.env !== (conn.envTag || 'none')) return policy;
    if (Object.prototype.hasOwnProperty.call(speeds, p.speed)) policy.speed = p.speed;
    // 旧版 scan / estimate 迁移到智能缓存，禁止继承隐式的周期扫描。
    if (p.auto === 'off') policy.auto = 'off';
    if (p.version === 2) {
      if (['cache', 'timed', 'connect'].includes(p.auto)) policy.auto = p.auto;
      if (intervals.includes(p.minutes)) policy.minutes = p.minutes;
      for (const key of ['keepHistory', 'trend', 'alerts', 'protect', 'onChange'] as const) {
        if (typeof p[key] === 'boolean') policy[key] = p[key];
      }
    }
  } catch {}
  return policy;
}

export function blankCache(): Cache {
  return { history: {}, used: 0, updated: 0, counts: {} };
}

export function saveSummary(cache: Cache, db: number, summary: Summary, keepHistory = true) {
  const history = cache.history[db] ?? [];
  const previous = history.find(r => r.state === 'completed');
  if (summary.state === 'completed' && previous && keepHistory) summary.previous = previous.bytes;
  cache.history[db] = [summary, ...history.filter(r => r.state === 'completed' && r.at !== summary.at)].slice(0, keepHistory ? 12 : 1);
}

export function liveCounts(dbs?: DatabasesInfo | null, overview?: InstanceOverview | null): Counts {
  if (!dbs) return {};
  if (dbs.cluster) return overview?.dbSize ? { 0: overview.dbSize } : {};
  return Object.fromEntries(dbs.discovered.filter(d => d.keys > 0).map(d => [d.db, d.keys]));
}

export function significantChange(before: Counts, counts: Counts, oldUsed: number, used: number) {
  const changed = (a: number, b: number) => Math.abs(a - b) >= Math.max(1, b * 0.1);
  if (used > 0 && oldUsed > 0 && changed(used, oldUsed)) return true;
  const ids = new Set([...Object.keys(before), ...Object.keys(counts)]);
  return [...ids].some(id => changed(counts[+id] ?? 0, before[+id] ?? 0));
}

export function sameRound(rows: Record<number, Summary>, ids: number[]) {
  const round = rows[ids[0]]?.round;
  return !!round && ids.every(id => rows[id]?.state === 'completed' && rows[id].round === round);
}

export function ratioOf(rows: Record<number, Summary>, ids: number[], db: number) {
  if (!ids.includes(db) || !sameRound(rows, ids)) return null;
  const total = ids.reduce((sum, id) => sum + rows[id].bytes, 0);
  return total > 0 ? rows[db].bytes / total : null;
}

export function overviewStats(counts: Counts, cache: Cache, cluster = false) {
  const ids = Object.keys(counts).map(Number);
  const rows: Record<number, Summary> = {};
  let bytes = 0, keys = 0, measured = 0, estimated = 0;
  for (const db of ids) {
    keys += counts[db];
    const row = cache.history[db]?.[0];
    if (!row) continue;
    rows[db] = row;
    bytes += row.bytes;
    if (row.state === 'completed') measured++;
    else estimated++;
  }
  const complete = sameRound(rows, ids);
  // 实例用量与上次全扫必须配对，不能拿当前 used_memory 衡量旧报告的误差。
  const comparable = complete && !cluster && cache.used > 0 && cache.updated > 0 &&
    Object.keys(cache.counts).length === ids.length &&
    ids.every(id => id in cache.counts && rows[id].at <= cache.updated);
  const difference = comparable ? bytes - cache.used : null;
  const deviation = difference == null ? null : difference / cache.used;
  const ordered = ids.sort((a,b) => (rows[b]?.bytes ?? -1) - (rows[a]?.bytes ?? -1) || a - b);
  return { rows, ordered, bytes, keys, measured, estimated, complete, difference, deviation };
}
