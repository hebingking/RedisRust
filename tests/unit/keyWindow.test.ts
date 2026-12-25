import { beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { keyWindow, ROW_HEIGHT } from '../../src/lib/stores/keyWindow';
import { browseTab, closeTab, dbTabs, loadMoreKeys, prepareDbTab, tabs, updateDbTab } from '../../src/lib/stores/workspace';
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
    invoke.mockReset().mockResolvedValue(null);
    tabs.set([{ id, kind: 'db', connectionId: 'test', db: 7, title: 'test', pinned: false }]);
    dbTabs.set({});
    prepareDbTab(id);
    updateDbTab(id, { scope });
  });

  it('搜索默认精确，普通浏览先加载一批，空白输入和切换模式不影响翻页', async () => {
    expect(current().mode).toBe('exact');
    invoke.mockResolvedValueOnce(11)
      .mockResolvedValueOnce({ loaded: 300, scanned: 300, exhausted: false })
      .mockResolvedValueOnce({ loaded: 1300, scanned: 1300, exhausted: false });
    await browseTab(id);
    expect(invoke).toHaveBeenCalledWith('start_browse', { scope, pattern: '*', exact: false, keyType: null });
    expect(invoke).toHaveBeenLastCalledWith('append_browse', { scope, sessionId: 11, count: 300 });
    updateDbTab(id, { pattern: 'draft' });
    await browseTab(id, { pattern: '' });
    for (const mode of ['glob', 'contains', 'prefix', 'exact'] as const) {
      await browseTab(id, { mode, pattern: '   ' });
      expect(current()).toMatchObject({ mode, sessionId: 11, loaded: 300, exhausted: false });
    }
    expect(invoke).toHaveBeenCalledTimes(2);
    await loadMoreKeys(id);
    expect(invoke).toHaveBeenLastCalledWith('append_browse', { scope, sessionId: 11, count: 1000 });
    expect(current().loaded).toBe(1300);
  });

  it('精确查找保留首尾空格和星号，清空已提交的搜索恢复普通浏览及类型筛选', async () => {
    invoke.mockResolvedValueOnce(11).mockResolvedValueOnce({ loaded: 1, scanned: 1, exhausted: true });
    await browseTab(id, { pattern: ' a*b ', type: 'hash' });
    expect(invoke).toHaveBeenCalledWith('start_browse', expect.objectContaining({ pattern: ' a*b ', exact: true }));
    invoke.mockClear().mockResolvedValueOnce(null).mockResolvedValueOnce(12)
      .mockResolvedValueOnce({ loaded: 300, scanned: 300, exhausted: false });
    await browseTab(id, { pattern: '' });
    expect(invoke).toHaveBeenCalledWith('release_browse', { scope, sessionId: 11 });
    expect(invoke).toHaveBeenCalledWith('start_browse', { scope, pattern: '*', exact: false, keyType: 'hash' });
    expect(current()).toMatchObject({ mode: 'exact', pattern: '', sessionId: 12, loaded: 300, exhausted: false });
  });

  it('在搜索返回前清空，迟到的会话不覆盖恢复的列表', async () => {
    let finish!: (id: number) => void;
    invoke.mockImplementationOnce(() => new Promise<number>(resolve => { finish = resolve; }))
      .mockResolvedValueOnce(20).mockResolvedValueOnce({ loaded: 301, scanned: 301, exhausted: false });
    const pending = browseTab(id, { pattern: 'test' });
    await browseTab(id, { pattern: '' });
    finish(19);
    await pending;
    expect(invoke).toHaveBeenLastCalledWith('release_browse', { scope, sessionId: 19 });
    expect(current()).toMatchObject({ pattern: '', loading: false, sessionId: 20, loaded: 301 });
  });

  it('默认只加载一批，翻页沿用提交的条件，只保留统计和会话标识', async () => {
    invoke.mockResolvedValueOnce(12)
      .mockResolvedValueOnce({ loaded: 301, scanned: 301, exhausted: false })
      .mockResolvedValueOnce({ loaded: 1305, scanned: 1305, exhausted: false });
    await browseTab(id, { mode: 'contains', pattern: 'a*b' });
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
