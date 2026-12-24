import { beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { keyWindow, ROW_HEIGHT } from '../../src/lib/stores/keyWindow';
import { browseTab, closeTab, dbTabs, loadMoreKeys, tabs, updateDbTab, type DbTabState } from '../../src/lib/stores/workspace';
import { tauriInvoke } from '../../src/lib/stores/redis';

vi.mock('../../src/lib/stores/redis', async () => {
  const { writable } = await import('svelte/store');
  return { savedConnections: writable([]), tauriInvoke: vi.fn() };
});

describe('虚拟窗口', () => {
  it('百万行滚动及超长轨道都能看到末行', () => {
    for (const total of [1_000_000, 10_000_000]) {
      const height = 479;
      const top = keyWindow(total, 0, height);
      expect(top.offset).toBe(0);
      expect(top.track).toBeLessThanOrEqual(30_000_000);
      for (const y of [0, 10, top.track / 2, top.track - height]) {
        const win = keyWindow(total, y, height);
        expect(win.limit).toBeLessThan(40);
        expect(win.offset * ROW_HEIGHT + win.shift).toBeLessThanOrEqual(y);
        expect((win.offset + win.limit) * ROW_HEIGHT + win.shift).toBeGreaterThanOrEqual(y + height);
      }
      const bottom = keyWindow(total, top.track, height);
      expect(total * ROW_HEIGHT + bottom.shift).toBe(top.track);
    }
  });
});

describe('浏览会话', () => {
  const invoke = vi.mocked(tauriInvoke);
  const id = 'db:test:7';
  const scope = { connectionId: 'test', connectionEpoch: '2', db: 7 };
  const current = () => get(dbTabs)[id];
  beforeEach(() => {
    invoke.mockReset();
    tabs.set([{ id, kind: 'db', connectionId: 'test', db: 7, title: 'test', pinned: false }]);
    dbTabs.set({ [id]: { scope, pattern: '', typeFilter: 'all', mode: 'contains', delimiter: ':' } as DbTabState });
  });

  it('默认只加载一批，翻页沿用提交的条件，只保留统计和会话标识', async () => {
    invoke.mockResolvedValueOnce(12)
      .mockResolvedValueOnce({ loaded: 301, scanned: 301, exhausted: false })
      .mockResolvedValueOnce({ loaded: 1305, scanned: 1305, exhausted: false });
    await browseTab(id, { pattern: 'a*b' });
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenCalledWith('start_browse', expect.objectContaining({ pattern: '*a\\*b*' }));
    updateDbTab(id, { pattern: 'changed' });
    await loadMoreKeys(id);
    expect(invoke).toHaveBeenLastCalledWith('append_browse', { scope, sessionId: 12, count: 1000 });
    expect(current().loaded).toBe(1305);
    for (const k of ['keys', 'metas', 'cursor']) expect(current()).not.toHaveProperty(k);
  });

  it('用户停止后保留完成中的批次，关闭标签释放会话', async () => {
    updateDbTab(id, { sessionId: 30 });
    invoke.mockResolvedValue({ loaded: 4300, scanned: 4300, exhausted: false });
    const running = loadMoreKeys(id, true);
    updateDbTab(id, { loadAll: false });
    await running;
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(current().loaded).toBe(4300);
    closeTab(id);
    expect(invoke).toHaveBeenLastCalledWith('release_browse', { scope, sessionId: 30 });
    expect(current()).toBeUndefined();
  });

  it('较慢的旧搜索不会覆盖新结果，返回后释放旧会话', async () => {
    let finish!: (id: number) => void;
    invoke.mockImplementationOnce(() => new Promise<number>(resolve => { finish = resolve; }))
      .mockResolvedValueOnce(2).mockResolvedValueOnce({ loaded: 1, scanned: 1, exhausted: true })
      .mockResolvedValueOnce(null);
    const slow = browseTab(id, { pattern: 'old' });
    await browseTab(id, { pattern: 'new' });
    finish(1);
    await slow;
    expect(current()).toMatchObject({ sessionId: 2, pattern: 'new', loaded: 1 });
    expect(invoke).toHaveBeenLastCalledWith('release_browse', { scope, sessionId: 1 });
  });
});
