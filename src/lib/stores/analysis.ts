import { get, writable } from 'svelte/store';
import { listen } from '@tauri-apps/api/event';
import { savedConnections, tauriInvoke } from './redis';
import { errorText } from './toast';
import { connRuntime, patchRuntime } from './workspace';
import { blankCache, defaultPolicy, readPolicy, liveCounts, significantChange, saveSummary, speeds, type Counts, type Cache, type Policy, type Summary } from './memoryPolicy';
import type { AnalysisProgress, AnalysisRequest, AnalysisSnapshot, DetailPage, ExportResult, SavedConnection } from '$lib/types';

export type AnalysisUiOptions = Omit<AnalysisRequest, 'connectionId' | 'connectionEpoch'>;
export function optionsFor(speed: Policy['speed']): AnalysisUiOptions {
  return { pattern: '*', mode: 'memory', commandsPerSecond: speeds[speed].rate, topN: 100,
    samples: 5, delimiter: ':', maxDepth: 3, groupIds: true, persistIndex: false, dbs: [] };
}

export interface AnalysisUiState {
  epoch: string;
  jobId: number | null;
  snapshot: AnalysisSnapshot | null;
  progress: Record<number, AnalysisProgress>;
  lastSeq: number;
  starting: boolean;
  automatic: boolean;
  error: string | null;
  sampling: boolean;
  policy: Policy;
  pattern: string;
  cache: Cache;
  ready: boolean;
  nextScan: number | null;
  storageWarning: boolean;
}

export function emptyState(conn?: SavedConnection, epoch = ''): AnalysisUiState {
  return { epoch, jobId: null, snapshot: null, progress: {}, lastSeq: 0,
    starting: false, automatic: false, error: null, sampling: false, pattern: '*',
    cache: blankCache(), ready: false, nextScan: null, storageWarning: false,
    policy: conn ? readPolicy(conn) : defaultPolicy() };
}

export const analysisJobs = writable<Record<string, AnalysisUiState>>({});
const state = (id: string) => get(analysisJobs)[id];
function update(id: string, patch: Partial<AnalysisUiState>) {
  analysisJobs.update(all => ({ ...all, [id]: { ...all[id], ...patch } }));
}

interface Session {
  epoch: string;
  storage: string;
  cache: Cache;
  next: number;
  connectPending: boolean;
  attempted: Set<number>;
  baseline?: { counts: Counts; used: number; at: number };
  generation: number;
  busy: boolean;
  lastEvent: number;
  manual?: AnalysisUiOptions;
  counts: Record<number, number>;
  used: number;
}
const sessions = new Map<string, Session>();
const valid = (id: string, s: Session) => sessions.get(id) === s && get(connRuntime)[id]?.epoch === s.epoch;

function summaries(id: string, s: Session, persist = false) {
  if (!valid(id, s)) return;
  const lastAnalysis: Record<number, Summary> = {};
  for (const db of Object.keys(s.counts)) {
    const latest = s.cache.history[+db]?.[0];
    if (latest) lastAnalysis[+db] = latest;
  }
  patchRuntime(id, { lastAnalysis });
  let storageWarning = !s.storage;
  if (persist && s.storage) {
    try { localStorage.setItem(s.storage, JSON.stringify(s.cache)); } catch { storageWarning = true; }
  }
  update(id, { cache: s.cache, ready: true, nextScan: s.next || null,
    storageWarning: storageWarning || state(id).storageWarning });
}

// 仅按连接目标的摘要读取统计数字，不缓存键名、值或认证内容。
export async function readMemoryCache(conn: SavedConnection) {
  const scope = JSON.stringify([conn.id, conn.url, conn.username, conn.ssh?.host, conn.ssh?.port, conn.sentinel?.masterName]);
  let storage = '';
  try {
    const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(scope));
    storage = 'redisrust-memory-v1-' + Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, '0')).join('');
    const cache: Cache = JSON.parse(localStorage.getItem(storage) || 'null');
    if (cache?.history && cache.counts && Number.isFinite(cache.updated)) return { storage, cache };
  } catch {}
  return { storage, cache: blankCache() };
}

async function makeSession(conn: SavedConnection, epoch: string) {
  const id = conn.id;
  const initial = emptyState(conn, epoch);
  const s: Session = { epoch, cache: initial.cache, storage: '', next: 0, generation: 0,
    counts: {}, used: 0, busy: true, lastEvent: 0, attempted: new Set(),
    connectPending: initial.policy.auto === 'connect' };
  sessions.set(id, s);
  update(id, initial);
  Object.assign(s, await readMemoryCache(conn));
  if (initial.policy.auto === 'timed') s.next = Date.now() + initial.policy.minutes * 60_000;
  s.busy = false;
  return s;
}

export function manualOptions(id: string, speed: Policy['speed']) {
  return { ...(sessions.get(id)?.manual ?? optionsFor(speed)) };
}

export async function configureAnalysis(id: string, policy: Policy) {
  const conn = get(savedConnections).find(c => c.id === id);
  if (!conn) return;
  const s = sessions.get(id);
  const old = state(id)?.policy;
  let storageWarning = false;
  try {
    localStorage.setItem('redisrust-policy-' + id, JSON.stringify({ ...policy, version: 2, env: conn.envTag || 'none' }));
  } catch { storageWarning = true; }
  if (!s || !old || !valid(id, s)) return;
  if (s.manual && policy.speed !== old.speed) s.manual.commandsPerSecond = speeds[policy.speed].rate;
  const changedMode = policy.auto !== old.auto;
  if (changedMode || policy.minutes !== old.minutes) {
    s.next = policy.auto === 'timed' ? Date.now() + policy.minutes * 60_000 : 0;
    s.connectPending = false;
  }
  if (changedMode || old.onChange !== policy.onChange || old.protect !== policy.protect) s.baseline = undefined;
  if (changedMode || old.speed !== policy.speed) s.generation++;
  if (conn.envTag === 'prod' && policy.protect) s.connectPending = false;
  update(id, { policy, storageWarning, nextScan: s.next || null });
  if (old.keepHistory && !policy.keepHistory) {
    for (const [db, list] of Object.entries(s.cache.history)) {
      if (!list.length) continue;
      const latest = { ...list[0] };
      delete latest.previous;
      s.cache.history[+db] = [latest];
    }
    summaries(id, s, true);
  }
  const ui = state(id);
  if (ui.automatic && ui.jobId && !ui.snapshot?.finishedAt &&
      (changedMode || (!old.protect && policy.protect && conn.envTag === 'prod') || (old.onChange && !policy.onChange))) {
    await controlAnalysis(id, 'cancel');
  }
  if (valid(id, s) && !s.busy) await scheduleAnalysis(id);
}

export function detachAnalysis(id: string) {
  sessions.delete(id);
  const old = state(id);
  if (old?.jobId) void tauriInvoke('release_analysis', { jobId: old.jobId }).catch(() => {});
  analysisJobs.update(all => {
    const copy = { ...all };
    delete copy[id];
    return copy;
  });
}

export async function scheduleAnalysis(id: string) {
  const rt = get(connRuntime)[id];
  const conn = get(savedConnections).find(c => c.id === id);
  if (!rt?.epoch || !conn) return;
  let s = sessions.get(id);
  if (!s || s.epoch !== rt.epoch) {
    if (s) detachAnalysis(id);
    s = await makeSession(conn, rt.epoch);
  }
  if (!valid(id, s) || s.busy) return;
  const ui = state(id);
  const counts = liveCounts(rt.dbs, rt.overview);
  const used = rt.overview?.usedMemory ?? 0;
  const now = Date.now();
  s.counts = counts;
  s.used = used;
  summaries(id, s);
  if (ui.jobId && !ui.snapshot?.finishedAt && now - s.lastEvent > 5000) {
    s.lastEvent = now;
    await refreshSnapshot(id);
    return;
  }
  const policy = ui.policy;
  if (!rt.dbs || rt.error || policy.auto === 'off' || ui.starting || (ui.jobId && !ui.snapshot?.finishedAt)) return;
  const dbs = Object.keys(counts).map(Number).sort((a,b) => counts[b] - counts[a]);
  s.baseline ??= { counts, used, at: now };
  const protectedProd = conn.envTag === 'prod' && policy.protect;
  if (protectedProd) s.connectPending = false;
  const timed = policy.auto === 'timed' && s.next > 0 && now >= s.next;
  const change = policy.onChange && now - s.baseline.at >= 60_000 &&
    significantChange(s.baseline.counts, counts, s.baseline.used, used);
  const full = !protectedProd && (s.connectPending || timed || change);
  // 保留完整明细索引和匹配报告，避免无人值守的任务覆盖手动分析。
  const pinned = ui.jobId && !ui.automatic && (ui.snapshot?.mode === 'full' || ui.pattern !== '*');
  if (!dbs.length || (full && pinned)) return;
  const missing = dbs.filter(db => !s.cache.history[db]?.length && !s.attempted.has(db));
  if (!full && (!missing.length || (policy.auto !== 'cache' && !protectedProd))) return;
  s.busy = true;
  const generation = ++s.generation;
  const current = () => valid(id, s) && s.generation === generation;
  try {
    if (full) {
      s.connectPending = false;
      s.baseline = { counts, used, at: now };
      if (policy.auto === 'timed') s.next = now + policy.minutes * 60_000;
      await startAnalysis(id, s.epoch, dbs, optionsFor(policy.speed), true);
      return;
    }
    update(id, { sampling: true, error: null });
    let error: string | null = null;
    for (const db of missing) {
      if (!current()) return;
      s.attempted.add(db);
      try {
        const r = await tauriInvoke<{ bytes: number; samples: number; total: number }>('estimate_db_memory', {
          scope: { connectionId: id, connectionEpoch: s.epoch, db }, protected: protectedProd || policy.speed === 'safe',
        });
        if (!current()) { s.attempted.delete(db); return; }
        if (!r.total || !r.samples) continue;
        saveSummary(s.cache, db, { bytes: r.bytes, samples: r.samples, keys: r.total,
          at: Date.now(), state: 'estimate' }, state(id).policy.keepHistory);
        if (!s.cache.updated) s.cache.used = used;
        summaries(id, s, true);
      } catch (e) { error = errorText(e); }
    }
    if (current()) update(id, { error });
  } finally {
    s.busy = false;
    if (valid(id, s)) {
      update(id, { sampling: false });
      if (!current()) void scheduleAnalysis(id);
    }
  }
}

let unlisten: (() => void) | null = null;
export async function initAnalysisEvents() {
  if (!unlisten) unlisten = await listen<AnalysisProgress>('analysis-progress', ev => handleProgress(ev.payload));
}

export function handleProgress(p: AnalysisProgress) {
  const id = Object.keys(get(analysisJobs)).find(id => state(id).jobId === p.jobId);
  if (!id) return;
  const st = state(id);
  if (p.seq <= st.lastSeq || st.snapshot?.finishedAt) return;
  const s = sessions.get(id);
  if (s) s.lastEvent = Date.now();
  if (p.done) {
    update(id, { lastSeq: p.seq, progress: {} });
    void refreshSnapshot(id);
  } else {
    const snapshot = st.snapshot ? { ...st.snapshot, currentDb: p.db,
      state: p.state === 'paused' ? 'paused' : 'running', queue: st.snapshot.queue.filter(db => db !== p.db) } : null;
    update(id, { progress: { ...st.progress, [p.db]: p }, lastSeq: p.seq, snapshot });
  }
}

export async function refreshSnapshot(id: string) {
  const s = sessions.get(id);
  const st = state(id);
  if (!s || !st?.jobId) return;
  const jobId = st.jobId;
  try {
    const snapshot = await tauriInvoke<AnalysisSnapshot>('get_analysis', { jobId });
    const cur = state(id);
    if (!valid(id, s) || cur?.jobId !== jobId || snapshot.jobId !== jobId || snapshot.connectionId !== id || cur.snapshot?.finishedAt) return;
    if (!snapshot.finishedAt && cur.lastSeq > st.lastSeq) return;
    update(id, { snapshot, ...(snapshot.finishedAt ? { progress: {} } : {}) });
    if (!snapshot.finishedAt) return;
    s.baseline = { counts: s.counts, used: s.used, at: Date.now() };
    if (cur.policy.auto === 'timed') {
      s.next = Date.now() + cur.policy.minutes * 60_000;
      update(id, { nextScan: s.next });
    }
    if (st.pattern !== '*') return;
    const accepted = new Set<number>();
    for (const db of snapshot.dbs) {
      if (db.state !== 'completed' || !db.countComplete || !db.memoryComplete || db.failed) continue;
      accepted.add(db.db);
      saveSummary(s.cache, db.db, { state: 'completed', bytes: db.bytes,
        at: Number(db.finishedAt), keys: db.measured, samples: db.measured, round: jobId + '-' + snapshot.startedAt }, cur.policy.keepHistory);
    }
    if (snapshot.state === 'completed' && accepted.size && Object.keys(s.counts).every(db => accepted.has(+db))) {
      Object.assign(s.cache, { updated: Date.now(), counts: s.counts, used: s.used });
    }
    summaries(id, s, true);
  } catch (e) {
    if (state(id)?.jobId === jobId) update(id, { error: errorText(e) });
  }
}

export async function startAnalysis(id: string, epoch: string, dbs: number[], opts: AnalysisUiOptions, automatic = false) {
  const s = sessions.get(id);
  const old = state(id);
  if (!s || !old || !valid(id, s) || epoch !== s.epoch || old.starting || (old.jobId && !old.snapshot?.finishedAt)) return;
  if (!automatic) {
    s.generation++;
    s.manual = { ...opts, dbs: [...dbs] };
  }
  update(id, { jobId: null, snapshot: null, progress: {}, error: null, lastSeq: 0,
    starting: true, automatic, pattern: opts.pattern || '*', nextScan: s.next || null });
  const request: AnalysisRequest = { ...opts, connectionId: id, connectionEpoch: epoch, dbs,
    pattern: opts.pattern || '*' };
  try {
    if (old.jobId) await tauriInvoke('release_analysis', { jobId: old.jobId });
    if (!valid(id, s)) return;
    const jobId = await tauriInvoke<number>('start_analysis', { request });
    if (!valid(id, s)) {
      await tauriInvoke('release_analysis', { jobId });
      return;
    }
    s.lastEvent = Date.now();
    update(id, { jobId, starting: false });
    await refreshSnapshot(id);
  } catch (e) {
    if (!valid(id, s)) return;
    update(id, { error: errorText(e), starting: false });
  }
}

export async function controlAnalysis(id: string, action: 'pause' | 'resume' | 'cancel') {
  const jobId = state(id)?.jobId;
  if (!jobId) return;
  try {
    await tauriInvoke('control_analysis', { jobId, action });
    await refreshSnapshot(id);
  } catch (e) {
    if (state(id)?.jobId === jobId) update(id, { error: errorText(e) });
  }
}

export async function releaseAnalysis(id: string) {
  const st = state(id);
  if (!st) return;
  const s = sessions.get(id);
  if (s) {
    s.generation++;
    s.baseline = undefined;
    if (st.automatic && st.policy.auto === 'timed') s.next = Date.now() + st.policy.minutes * 60_000;
  }
  update(id, { jobId: null, snapshot: null, progress: {}, automatic: false, error: null, lastSeq: 0,
    sampling: false, nextScan: s?.next || null });
  if (st.jobId) await tauriInvoke('release_analysis', { jobId: st.jobId });
  if (!st.automatic && s && valid(id, s)) void scheduleAnalysis(id);
}

export async function fetchAnalysisPage(
  jobId: number,
  db: number,
  opts: { sort?: string; keyType?: string; minBytes?: number; pageSize?: number; pageToken?: string | null }
): Promise<DetailPage> {
  return await tauriInvoke<DetailPage>('analysis_page', {
    jobId,
    db,
    sort: opts.sort || 'mem_desc',
    keyType: opts.keyType || null,
    minBytes: opts.minBytes ?? null,
    pageSize: opts.pageSize ?? 200,
    pageToken: opts.pageToken || null,
  });
}

export async function exportAnalysisCsv(jobId: number, db: number, opts: { keyType?: string; minBytes?: number } = {}): Promise<ExportResult> {
  return await tauriInvoke<ExportResult>('export_analysis', {
    jobId,
    db,
    keyType: opts.keyType || null,
    minBytes: opts.minBytes ?? null,
  });
}
