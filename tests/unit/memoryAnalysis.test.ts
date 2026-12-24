import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { blankCache, defaultPolicy, overviewStats, ratioOf, saveSummary } from '../../src/lib/stores/memoryPolicy';
import { analysisJobs, configureAnalysis, detachAnalysis, handleProgress, optionsFor, scheduleAnalysis, startAnalysis } from '../../src/lib/stores/analysis';
import { connRuntime, patchRuntime } from '../../src/lib/stores/workspace';
import { savedConnections, tauriInvoke } from '../../src/lib/stores/redis';
import type { AnalysisProgress, DatabasesInfo } from '../../src/lib/types';

vi.mock('../../src/lib/stores/redis', async () => {
  const { writable } = await import('svelte/store');
  return { savedConnections: writable([]), tauriInvoke: vi.fn() };
});

const invoke = vi.mocked(tauriInvoke);
const dbs = { cluster: false, discovered: [{ db: 7, keys: 250000, expires: null }] } as DatabasesInfo;
const complete = { db: 7, bytes: 400, measured: 250000, state: 'completed', memoryComplete: true, countComplete: true, finishedAt: '102' };
function mockBackend() {
  invoke.mockImplementation(async (cmd) => {
    switch (cmd) {
      case 'estimate_db_memory': return { total: 250000, samples: 1021, bytes: 350 };
      case 'start_analysis': return 10;
      case 'get_analysis': return { connectionId: 'a', jobId: 10, dbs: [complete], state: 'completed', startedAt: '100', finishedAt: '102' };
      case 'release_analysis': return;
      default: throw Error(cmd);
    }
  });
}
beforeEach(() => {
  savedConnections.set([{ id: 'a', name: 'A', url: 'localhost' }, { id: 'b', name: 'B', url: 'localhost', envTag: 'prod' }]);
  for (const id of ['a', 'b']) patchRuntime(id, { epoch: '1', dbs });
  const storage = new Map<string, string>();
  vi.stubGlobal('localStorage', { getItem: (k: string) => storage.get(k), setItem: (k: string, v: string) => storage.set(k, v) });
  invoke.mockReset();
  mockBackend();
});
afterEach(() => {
  for (const id of ['a', 'b']) detachAnalysis(id);
  connRuntime.set({});
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('内存分析调度', () => {
  it('智能缓存仅抽样一次，跨天、重连、数据变化也不自动扫描', async () => {
    localStorage.setItem('redisrust-policy-a', JSON.stringify({ auto: 'scan', speed: 'fast', env: 'none' }));
    await Promise.all([scheduleAnalysis('a'), scheduleAnalysis('a')]);
    expect(get(analysisJobs).a.policy.auto).toBe('cache');
    expect(get(connRuntime).a.lastAnalysis[7]).toMatchObject({ state: 'estimate', bytes: 350 });
    detachAnalysis('a');
    const time = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 86400000);
    patchRuntime('a', { epoch: '2', lastAnalysis: {}, dbs: { ...dbs, discovered: [{ db: 7, keys: 500000, expires: null }] } });
    await scheduleAnalysis('a');
    time.mockReturnValue(Date.now() + 3600000);
    await scheduleAnalysis('a');
    expect(get(connRuntime).a.lastAnalysis[7].keys).toBe(250000);
    expect(invoke.mock.calls.map(c => c[0])).toEqual(['estimate_db_memory']);
  });

  it('连接模式仅在新连接代次全扫一次，切换模式不立即扫描', async () => {
    await scheduleAnalysis('a');
    await configureAnalysis('a', { ...defaultPolicy(), auto: 'connect' });
    expect(invoke).toHaveBeenCalledOnce();
    patchRuntime('a', { epoch: '2' });
    await scheduleAnalysis('a');
    await scheduleAnalysis('a');
    expect(invoke.mock.calls.map(c => c[0])).toEqual(['estimate_db_memory', 'start_analysis', 'get_analysis']);
    expect(invoke.mock.calls[1][1]?.request).toMatchObject({ mode: 'memory', commandsPerSecond: 30000, persistIndex: false, dbs: [7] });
    expect(get(connRuntime).a.lastAnalysis[7]).toMatchObject({ state: 'completed', bytes: 400 });
  });

  it('定时分析等待完整间隔，到期只执行一次', async () => {
    const now = Date.now();
    const time = vi.spyOn(Date, 'now').mockReturnValue(now);
    await configureAnalysis('a', { ...defaultPolicy(), auto: 'timed', minutes: 30 });
    await scheduleAnalysis('a');
    time.mockReturnValue(now + 1799999);
    await scheduleAnalysis('a');
    expect(invoke).not.toHaveBeenCalled();
    time.mockReturnValue(now + 1800000);
    await scheduleAnalysis('a');
    await scheduleAnalysis('a');
    expect(invoke.mock.calls.map(c => c[0])).toEqual(['start_analysis', 'get_analysis']);
  });

  it('仅手动不发请求，生产保护阻止自动全扫', async () => {
    await configureAnalysis('a', { ...defaultPolicy(), auto: 'off' });
    await scheduleAnalysis('a');
    await configureAnalysis('b', { ...defaultPolicy(), auto: 'connect', speed: 'safe' });
    await scheduleAnalysis('b');
    expect(invoke).toHaveBeenCalledOnce();
    expect(invoke).toHaveBeenLastCalledWith('estimate_db_memory', expect.objectContaining({ protected: true }));
    expect(get(connRuntime).b.lastAnalysis[7].state).toBe('estimate');
  });

  it('变化扫描需要主动开启且至少间隔一分钟', async () => {
    const now = Date.now();
    const time = vi.spyOn(Date, 'now').mockReturnValue(now);
    await scheduleAnalysis('a');
    await configureAnalysis('a', { ...defaultPolicy(), onChange: true });
    patchRuntime('a', { dbs: { ...dbs, discovered: [{ db: 7, keys: 275000, expires: null }] } });
    time.mockReturnValue(now + 59000);
    await scheduleAnalysis('a');
    expect(invoke).toHaveBeenCalledOnce();
    time.mockReturnValue(now + 60000);
    await scheduleAnalysis('a');
    expect(invoke.mock.calls.map(c => c[0])).toEqual(['estimate_db_memory', 'start_analysis', 'get_analysis']);
  });

  it('抽样权限失败不回退全扫，也不在轮询中反复重试', async () => {
    invoke.mockRejectedValueOnce(new Error('NOPERM'));
    await scheduleAnalysis('a');
    await scheduleAnalysis('a');
    expect(invoke).toHaveBeenCalledOnce();
    expect(get(analysisJobs).a.error).toContain('NOPERM');
  });

  it('只刷新指定 DB，保留其他库缓存，重连复用全扫值', async () => {
    patchRuntime('a', { dbs: { ...dbs, discovered: [...dbs.discovered, { db: 1, keys: 500, expires: null }] } });
    await scheduleAnalysis('a');
    await startAnalysis('a', '1', [7], optionsFor('smart'));
    expect(invoke.mock.calls[2][1]?.request).toMatchObject({ dbs: [7], pattern: '*' });
    detachAnalysis('a');
    patchRuntime('a', { epoch: '2', lastAnalysis: {} });
    await scheduleAnalysis('a');
    expect(get(connRuntime).a.lastAnalysis[7].state).toBe('completed');
    expect(get(connRuntime).a.lastAnalysis[1].state).toBe('estimate');
    expect(invoke.mock.calls.filter(c => c[0] === 'estimate_db_memory')).toHaveLength(2);
  });

  it('手动前缀报告不能覆盖整库汇总', async () => {
    await scheduleAnalysis('a');
    const last = get(connRuntime).a.lastAnalysis[7];
    await startAnalysis('a', '1', [7], { ...optionsFor('fast'), pattern: 'user:*' });
    expect(get(connRuntime).a.lastAnalysis[7]).toEqual(last);
    expect(get(analysisJobs).a.automatic).toBe(false);
  });

  it('丢弃旧代次返回的估算', async () => {
    let finish!: (v: unknown) => void;
    invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    const pending = scheduleAnalysis('a');
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
    patchRuntime('a', { epoch: '2' });
    finish({ total: 250000, bytes: 42, samples: 10 });
    await pending;
    expect(get(connRuntime).a.lastAnalysis).toEqual({});
    expect(invoke).toHaveBeenCalledOnce();
  });

  it('忽略过期进度，丢失完成事件后用快照恢复', async () => {
    await configureAnalysis('a', { ...defaultPolicy(), auto: 'off', speed: 'fast' });
    await scheduleAnalysis('a');
    invoke.mockImplementationOnce(async () => 11).mockImplementationOnce(async () => ({
      connectionId: 'a', jobId: 11, dbs: [], state: 'running', queue: [7], finishedAt: null,
    }));
    await startAnalysis('a', '1', [7], optionsFor('fast'));
    invoke.mockImplementationOnce(async () => ({
      connectionId: 'a', jobId: 11, dbs: [complete], state: 'completed', startedAt: '100', finishedAt: '102',
    }));
    const p = { seq: 2, jobId: 11, db: 7, state: 'running', measured: 111 } as AnalysisProgress;
    handleProgress(p);
    handleProgress({ ...p, seq: 1, measured: 0 });
    expect(get(analysisJobs).a.progress[7].measured).toBe(111);
    const time = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 12000);
    try {
      await scheduleAnalysis('a');
      expect(get(analysisJobs).a.snapshot?.state).toBe('completed');
    } finally { time.mockRestore(); }
  });
});

describe('内存汇总', () => {
  it('按原始字节汇总，只有同轮完整可比时显示偏差', () => {
    const cache = blankCache();
    cache.used = 3259504792;
    cache.updated = 100;
    const fixture = [[0,95,6596202],[2,43,4216052],[5,16761,9629917],[7,251787,1374073362],
      [9,543227,885475455],[13,39,31888],[14,2091,19560487],[17,402064,973613900]];
    for (const [db,keys,bytes] of fixture) {
      cache.counts[db] = keys;
      saveSummary(cache, db, { at: 99, bytes, keys, samples: keys, state: 'completed', round: 'a' });
    }
    const stats = overviewStats(cache.counts, cache);
    expect(stats.keys).toBe(1216107);
    expect(stats.bytes).toBe(3273197263);
    expect(stats.difference).toBe(13692471);
    expect(stats.deviation).toBeCloseTo(0.00420078, 7);
    expect(stats.ordered.slice(0,3)).toEqual([7,17,9]);
    expect(overviewStats(cache.counts, cache, true).deviation).toBeNull();
    expect(overviewStats({ ...cache.counts, 18: 1 }, cache).deviation).toBeNull();
    cache.history[7][0].round = 'b';
    expect(overviewStats(cache.counts, cache).deviation).toBeNull();
    cache.history[7][0].round = 'a';
    cache.history[7][0].state = 'estimate';
    expect(overviewStats(cache.counts, cache).deviation).toBeNull();
  });
  it('屏蔽跨轮与估算占比，保留最近 12 轮并与上次全扫比较', () => {
    const cache = blankCache();
    for (let i = 1; i <= 15; i++) saveSummary(cache, 7, { at: i, bytes: i, keys: 2, samples: 2, state: 'completed', round: String(i) });
    expect(cache.history[7]).toHaveLength(12);
    const row = cache.history[7][0];
    expect(row.previous).toBe(14);
    expect(ratioOf({ 7: row }, [7, 8], 7)).toBeNull();
    expect(ratioOf({ 7: row, 8: { ...row, state: 'estimate' } }, [7, 8], 7)).toBeNull();
    expect(ratioOf({ 7: row, 8: { ...row, round: 'other' } }, [7, 8], 7)).toBeNull();
    expect(ratioOf({ 7: row, 8: row }, [7, 8], 7)).toBe(0.5);
  });
});
