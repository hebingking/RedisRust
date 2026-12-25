import { describe, it, expect } from 'vitest';
import { contextRange, readStreamSlice, streamRange, streamTime, type StreamRequest } from '../../src/lib/search/streamRange';

describe('Stream 搜索的闭区间', () => {
  const max = '18446744073709551615';
  it('相对范围在提交时固定，今天从本地零点开始', () => {
    const now = new Date(2026, 11, 25, 15, 8, 6, 901).getTime();
    expect(streamRange('5m', '', '', now)).toEqual({minId:(now-300000)+'-0',maxId:now+'-'+max});
    expect(streamRange('today', '', '', now).minId).toBe(new Date(2026, 11, 25).getTime()+'-0');
    expect(streamTime(now+'-900')).toBe('2026-12-25 15:08:06.901');
    expect(streamTime(max+'-0')).toBe('');
    expect(contextRange('1000-42',1)).toEqual({minId:'0-0',maxId:'61000-'+max});
  });
  it('无界和指定毫秒内的所有消息', () => {
    expect(streamRange('all','1','0')).toEqual({});
    expect(streamRange('id','','7')).toEqual({minId:undefined, maxId:'7-'+max});
    expect(streamRange('id','007','')).toEqual({minId:'7-0', maxId:undefined});
  });
  it('保留 u64 精度，按数值验证先后和边界', () => {
    expect(streamRange('id','1-9','1-10')).toEqual({minId:'1-9',maxId:'1-10'});
    expect(streamRange('id',max+'-'+max,max).minId).toBe(max+'-'+max);
    for (const input of ['-1', max+'0', '1-18446744073709551616', '1-', '2-10']) {
      expect(() => streamRange('id', input, '2-9')).toThrow();
    }
  });
  it('本地时间包含结束分钟或结束秒', () => {
    const t = '2026-01-03T10:12';
    const ms = new Date(2026, 0, 3, 10, 12).getTime();
    expect(streamRange('time', t, t)).toEqual({minId:ms+'-0',maxId:(ms+59999)+'-'+max});
    expect(streamRange('time', '', t+':02').maxId).toBe((ms+2999)+'-'+max);
    expect(() => streamRange('time', 'bad', '')).toThrow();
  });
});

describe('Stream 双向分页', () => {
  const data = Array.from({length: 601}, (_,i) => ({id: '1000-'+i, fields: []}));
  const read = async (req: StreamRequest) => {
    const start = req.afterId ? data.findIndex(d => d.id === req.afterId) : req.ascending ? -1 : data.length;
    const available = req.ascending ? data.slice(start+1) : data.slice(0,start).reverse();
    return { entries:available.slice(0,req.limit),hasMore:available.length>req.limit,nextLimit:200 };
  };
  const range = {mode:'all' as const,from:'',to:''};
  it('正序倒序均能返回上一页，无重复边界', async () => {
    for (const ascending of [false,true]) {
      const selection = {range,ascending};
      const first = await readStreamSlice(selection, read);
      const next = await readStreamSlice(selection, read, first, 'next');
      expect(new Set([...first.entries,...next.entries].map(r=>r.id)).size).toBe(400);
      const back = await readStreamSlice(selection, read, next, 'previous');
      expect(back.entries).toEqual(first.entries);
    }
  });
  it('密集消息也能在第一页显示中心条目且只出现一次', async () => {
    const page = await readStreamSlice({range,ascending:false,anchor:'1000-300'},read);
    expect(page.entries).toHaveLength(200);
    expect(page.entries[100].id).toBe('1000-300');
    expect(new Set(page.entries.map(r=>r.id)).size).toBe(200);
    expect(page.previous && page.next).toBe(true);
  });
});
