import { beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { dbTabs, startContentSearch, resumeContentSearch, stopContentSearch, type DbTabState } from '../../src/lib/stores/workspace';
import { tauriInvoke } from '../../src/lib/stores/redis';

vi.mock('../../src/lib/stores/redis', async () => {
  const { writable } = await import('svelte/store');
  return { savedConnections: writable([]), tauriInvoke: vi.fn() };
});

describe('内容搜索会话', () => {
  const invoke = vi.mocked(tauriInvoke);
  const id = 'db:test:7';
  const current = () => get(dbTabs)[id].search!;
  const batch = (seq: number, exhausted: boolean, hitBytes = 42) => ({
    seq, rows: [{ id: seq+'-0', fields: [['k', 'v']] }], exhausted,
    bytes: hitBytes, hitBytes, scanned: 1, unchecked: 0, serverPrefilter: false,
  });

  beforeEach(() => {
    invoke.mockReset().mockResolvedValue(null);
    dbTabs.set({ [id]: {
      scope: { connectionId: 'test', connectionEpoch: '2', db: 7 },
      detail: { keyB64: 'aw==', keyType: 'stream' },
    } as DbTabState });
  });

  it('提交范围与方向时把完整的条目 ID 传给 Rust', async () => {
    invoke.mockResolvedValueOnce('s').mockResolvedValueOnce(batch(1,true));
    const selection = { minId:'1000-9', maxId:'1000-18446744073709551615', ascending:true,
      range: {mode:'id' as const, from:'1000-9', to:'1000'} };
    await startContentSearch(id, 'text', 'v', {selection});
    expect(invoke).toHaveBeenCalledWith('start_content_search', {req: expect.objectContaining({
      minId:selection.minId, maxId:selection.maxId, ascending:true, db:7, keyB64:'aw==',
    })});
    expect(current().selection).toEqual(selection);
  });

  it('达到命中数时暂停，继续时按序取下一批', async () => {
    invoke.mockResolvedValueOnce('s').mockResolvedValueOnce(batch(1,false)).mockResolvedValueOnce(batch(2,true));
    await startContentSearch(id,'text','v',{pauseEvery:1});
    expect(current()).toMatchObject({paused:true,total:1,scanned:1,seq:1});
    expect(invoke).toHaveBeenLastCalledWith('read_content_batch', {sessionId:'s',seq:1,limit:1});
    resumeContentSearch(id);
    await vi.waitFor(() => expect(current().exhausted).toBe(true));
    expect(current().hits.map(h=>h.id)).toEqual(['1-0','2-0']);
    expect(invoke).toHaveBeenLastCalledWith('stop_content_search', {sessionId:'s'});
  });

  it('结果达到容量时，确认继续会释放旧结果并保留累计数', async () => {
    invoke.mockResolvedValueOnce('s').mockResolvedValueOnce(batch(1,false,16*1024*1024)).mockResolvedValueOnce(batch(2,true));
    await startContentSearch(id,'text','v');
    expect(current().paused).toBe(true);
    expect(current().note).toBeTruthy();
    resumeContentSearch(id);
    await vi.waitFor(() => expect(current().exhausted).toBe(true));
    expect(current().hits.map(h=>h.id)).toEqual(['2-0']);
    expect(current()).toMatchObject({total:2,scanned:2,hitBytes:42});
  });

  it('停止后不接收已在途的旧批次', async () => {
    let finish!: (b: ReturnType<typeof batch>) => void;
    invoke.mockResolvedValueOnce('s').mockImplementationOnce(() => new Promise<ReturnType<typeof batch>>(r => { finish=r; }));
    const job = startContentSearch(id,'text','old');
    await vi.waitFor(() => expect(finish).toBeDefined());
    await stopContentSearch(id);
    finish(batch(1,true));
    await job;
    expect(current()).toMatchObject({hits:[],sessionId:null,scanning:false,scanned:0});
  });
});
