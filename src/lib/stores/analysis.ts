import { get, writable } from 'svelte/store';
import { listen } from '@tauri-apps/api/event';
import { tauriInvoke } from './redis';
import { errorText } from './toast';
import type { AnalysisProgress, AnalysisRequest, AnalysisSnapshot, DetailPage, ExportResult } from '$lib/types';

export interface AnalysisUiOptions {
  pattern: string;
  mode: 'memory' | 'full';
  commandsPerSecond: number;
  topN: number;
  samples: number;
  delimiter: string;
  maxDepth: number;
  groupIds: boolean;
  persistIndex: boolean;
  dbs: number[];
}

const LS_OPTIONS = 'redisrust-analysis-options';

export function loadAnalysisOptions(): AnalysisUiOptions {
  const defaults: AnalysisUiOptions = {
    pattern: '*',
    mode: 'memory',
    commandsPerSecond: 2000,
    topN: 100,
    samples: 5,
    delimiter: ':',
    maxDepth: 3,
    groupIds: true,
    persistIndex: true,
    dbs: [],
  };
  try {
    return { ...defaults, ...(JSON.parse(localStorage.getItem(LS_OPTIONS) || 'null') || {}) };
  } catch {
    return defaults;
  }
}

export const analysisOptions = writable<AnalysisUiOptions>(typeof localStorage !== 'undefined' ? loadAnalysisOptions() : loadAnalysisOptions());

export function saveAnalysisOptions(next: AnalysisUiOptions) {
  analysisOptions.set(next);
  try {
    localStorage.setItem(LS_OPTIONS, JSON.stringify(next));
  } catch {}
}

export interface AnalysisUiState {
  connectionId: string | null;
  jobId: number | null;
  snapshot: AnalysisSnapshot | null;
  progress: Record<number, AnalysisProgress>;
  lastSeq: number;
  starting: boolean;
  error: string | null;
  restored: boolean;
}

const emptyState: AnalysisUiState = {
  connectionId: null,
  jobId: null,
  snapshot: null,
  progress: {},
  lastSeq: 0,
  starting: false,
  error: null,
  restored: false,
};

export const analysisUi = writable<AnalysisUiState>(emptyState);

function jobKey(connId: string) {
  return `redisrust-analysis-job-${connId}`;
}

function saveJobId(connId: string, jobId: number) {
  try {
    localStorage.setItem(jobKey(connId), String(jobId));
  } catch {}
}

function clearJobId(connId: string) {
  try {
    localStorage.removeItem(jobKey(connId));
  } catch {}
}

let unlisten: (() => void) | null = null;

/** 在应用启动时注册一次进度事件监听。 */
export async function initAnalysisEvents() {
  if (unlisten) return;
  unlisten = await listen<AnalysisProgress>('analysis-progress', (ev) => {
    handleProgress(ev.payload);
  });
}

export function handleProgress(p: AnalysisProgress) {
  const st = get(analysisUi);
  if (st.jobId !== p.jobId) return;
  if (p.seq <= st.lastSeq) return; // 乱序 / 重复事件直接丢弃
  // 完成事件是跨 DB 的汇总（db 字段为最后一个 DB），不能写入按 DB 索引的进度表，
  // 否则会用汇总值覆盖某个 DB 的真实计数；完成时以快照中的各 DB 报告为准。
  if (p.done) {
    analysisUi.set({ ...st, progress: {}, lastSeq: p.seq, error: p.error && !p.note ? p.error : st.error });
    void refreshSnapshot(p.jobId);
    return;
  }
  const progress = { ...st.progress };
  progress[p.db] = p;
  analysisUi.set({ ...st, progress, lastSeq: p.seq, error: st.error });
}

export async function refreshSnapshot(jobId?: number) {
  const st = get(analysisUi);
  const id = jobId ?? st.jobId;
  if (!id) return;
  try {
    const snapshot = await tauriInvoke<AnalysisSnapshot>('get_analysis', { jobId: id });
    const cur = get(analysisUi);
    if (cur.jobId !== id) return;
    analysisUi.set({ ...cur, snapshot });
  } catch (e) {
    const cur = get(analysisUi);
    if (cur.jobId === id) {
      analysisUi.set({ ...cur, error: errorText(e) });
    }
  }
}

export async function startAnalysis(connectionId: string, connectionEpoch: string, dbs: number[], opts: AnalysisUiOptions) {
  const st = get(analysisUi);
  if (st.jobId) {
    // 释放上一个任务（仅释放本应用登记的任务）
    try {
      await tauriInvoke('release_analysis', { jobId: st.jobId });
    } catch {}
    clearJobId(st.connectionId || '');
  }
  analysisUi.set({ ...emptyState, connectionId, starting: true });
  const req: AnalysisRequest = {
    connectionId,
    connectionEpoch,
    dbs,
    mode: opts.mode,
    pattern: opts.pattern || '*',
    commandsPerSecond: opts.commandsPerSecond,
    topN: opts.topN,
    samples: opts.samples,
    delimiter: opts.delimiter,
    maxDepth: opts.maxDepth,
    groupIds: opts.groupIds,
    persistIndex: opts.persistIndex,
  };
  try {
    const jobId = await tauriInvoke<number>('start_analysis', { request: req });
    saveJobId(connectionId, jobId);
    analysisUi.set({ ...emptyState, connectionId, jobId, starting: false });
    await refreshSnapshot(jobId);
  } catch (e) {
    analysisUi.set({ ...emptyState, connectionId, starting: false, error: errorText(e) });
  }
}

export async function controlAnalysis(action: 'pause' | 'resume' | 'cancel') {
  const st = get(analysisUi);
  if (!st.jobId) return;
  try {
    await tauriInvoke<string>('control_analysis', { jobId: st.jobId, action });
    await refreshSnapshot(st.jobId);
  } catch (e) {
    analysisUi.update((s) => ({ ...s, error: errorText(e) }));
  }
}

/** 重进页面时从注册表恢复当前连接最新任务的快照。 */
export async function restoreAnalysis(connectionId: string) {
  const st = get(analysisUi);
  if (st.connectionId !== connectionId || st.jobId === null) {
    analysisUi.set({ ...emptyState, connectionId });
  }
  let saved: number | null = null;
  try {
    const raw = localStorage.getItem(jobKey(connectionId));
    saved = raw ? Number(raw) : null;
  } catch {}
  if (!saved) {
    analysisUi.update((s) => ({ ...s, restored: true }));
    return;
  }
  try {
    const snapshot = await tauriInvoke<AnalysisSnapshot>('get_analysis', { jobId: saved });
    const progress: Record<number, AnalysisProgress> = {};
    for (const d of snapshot.dbs) {
      progress[d.db] = {
        jobId: snapshot.jobId,
        seq: 0,
        db: d.db,
        scanned: d.scanned,
        unique: d.unique,
        measured: d.measured,
        vanished: d.vanished,
        failed: d.failed,
        bytes: d.bytes,
        state: d.state,
        elapsedMs: d.elapsedMs,
        rate: d.rate,
        totalAtStart: d.totalAtStart,
        queue: snapshot.queue,
        currentDb: snapshot.currentDb,
        note: d.note,
        done: snapshot.state !== 'running' && snapshot.state !== 'paused',
        error: null,
      };
    }
    analysisUi.set({
      connectionId,
      jobId: saved,
      snapshot,
      progress,
      lastSeq: 0,
      starting: false,
      error: null,
      restored: true,
    });
  } catch {
    clearJobId(connectionId);
    analysisUi.update((s) => ({ ...s, restored: true }));
  }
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

export async function releaseAnalysis() {
  const st = get(analysisUi);
  if (st.jobId) {
    try {
      await tauriInvoke('release_analysis', { jobId: st.jobId });
    } catch {}
    clearJobId(st.connectionId || '');
  }
  analysisUi.set({ ...emptyState, connectionId: st.connectionId, restored: true });
}
