import type { StreamEntry } from '../types';

export const shortcuts = [
  ['5m', '5 分钟', 5], ['15m', '15 分钟', 15], ['30m', '30 分钟', 30],
  ['1h', '1 小时', 60], ['6h', '6 小时', 360], ['today', '今天', 0],
] as const;
export type RangeMode = 'all' | 'time' | 'id' | typeof shortcuts[number][0];
export interface RangeInput { mode: RangeMode; from: string; to: string }
export interface StreamBounds { minId?: string; maxId?: string }
export interface StreamSelection extends StreamBounds {
  range: RangeInput;
  ascending: boolean;
  anchor?: string;
}
export interface StreamPageResult {
  entries: StreamEntry[];
  hasMore: boolean;
  nextLimit: number;
}
export interface StreamSlice {
  entries: StreamEntry[];
  previous: boolean;
  next: boolean;
  limit: number;
}
export interface StreamRequest extends StreamBounds {
  afterId?: string;
  ascending: boolean;
  limit: number;
}
const max = '18446744073709551615';

// Redis IDs are unsigned 64-bit pairs. Keep the sequence as text through IPC.
export function streamRange(mode: RangeMode, from: string, to: string, now = Date.now()): StreamBounds {
  if (mode === 'all') return {};
  const preset = shortcuts.find(([key]) => key === mode);
  if (preset) {
    const start = mode === 'today' ? new Date(now).setHours(0, 0, 0, 0) : now - preset[2] * 60_000;
    return msBounds(Math.max(0, start), now);
  }
  function bound(raw: string, end: boolean) {
    const value = raw.trim();
    if (!value) return undefined;
    if (mode === 'time') {
      const ms = new Date(value).getTime();
      if (!Number.isFinite(ms) || ms < 0) throw new Error('请填写有效的本地时间');
      // Include the complete final minute / second selected in the picker.
      const extra = value.length === 16 ? 59999 : value.length === 19 ? 999 : 0;
      return end ? (ms + extra) + '-' + max : ms + '-0';
    }
    if (!/^\d{1,20}(-\d{1,20})?$/.test(value)) throw new Error('条目 ID 应为毫秒或毫秒-序号');
    const [ms, seq = end ? max : '0'] = value.split('-');
    if (BigInt(ms) > BigInt(max) || BigInt(seq) > BigInt(max)) throw new Error('条目 ID 超出范围');
    return BigInt(ms) + '-' + BigInt(seq);
  }
  const minId = bound(from, false), maxId = bound(to, true);
  if (minId && maxId) {
    const [a, b] = minId.split('-').map(BigInt), [c, d] = maxId.split('-').map(BigInt);
    if (a > c || (a === c && b > d)) throw new Error('起始范围不能晚于结束范围');
  }
  return { minId, maxId };
}

function msBounds(start: number, end: number): StreamBounds {
  return { minId: start + '-0', maxId: end + '-' + max };
}

function milliseconds(id: string) {
  if (!/^\d+(?:-\d+)?$/.test(id)) return NaN;
  const ms = Number(id.split('-', 1)[0]);
  return Number.isSafeInteger(ms) && ms >= 0 && ms <= 8_640_000_000_000_000 ? ms : NaN;
}

export function contextRange(id: string, minutes: number): StreamBounds {
  const ms = milliseconds(id);
  if (!Number.isFinite(ms)) throw new Error('当前 ID 超出可显示的时间范围');
  const delta = minutes * 60_000;
  return msBounds(Math.max(0, ms - delta), ms + delta);
}

const pad = (n: number) => String(n).padStart(2, '0');
export function streamTime(id: string): string {
  const ms = milliseconds(id);
  if (!Number.isFinite(ms)) return '';
  const d = new Date(ms);
  return d.getFullYear() + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate()) + ' '
    + pad(d.getHours()) + ':' + pad(d.getMinutes()) + ':' + pad(d.getSeconds()) + '.'
    + String(d.getMilliseconds()).padStart(3, '0');
}

export function rangeLabel({minId, maxId}: StreamBounds, ids = false) {
  if (!minId && !maxId) return '全部消息';
  const show = (id: string) => ids ? id : streamTime(id) || id;
  return (minId ? show(minId) : '最早') + ' 至 ' + (maxId ? show(maxId) : '最新');
}

// 翻页仅使用当前页边界，不累积历史消息。向前翻时反向读取后恢复显示顺序。
export async function readStreamSlice(
  selection: StreamSelection, read: (req: StreamRequest) => Promise<StreamPageResult>,
  current?: StreamSlice, direction: 'previous' | 'next' | 'first' = 'first',
): Promise<StreamSlice> {
  const { minId, maxId, anchor, ascending } = selection;
  if (direction === 'first' && anchor) {
    // 新的一侧排除中心 ID，旧的一侧包含它。即使区间有几万条也能直接看到中心行。
    const [newer, older] = await Promise.all([
      read({ minId: anchor, maxId, ascending: true, afterId: anchor, limit: 100 }),
      read({ minId, maxId: anchor, ascending: false, limit: 100 }),
    ]);
    const rows = newer.entries.slice().reverse().concat(older.entries);
    return {
      entries: ascending ? rows.reverse() : rows,
      previous: ascending ? older.hasMore : newer.hasMore, next: ascending ? newer.hasMore : older.hasMore,
      limit: Math.min(newer.nextLimit, older.nextLimit),
    };
  }
  const back = direction === 'previous';
  const edge = current && current.entries[back ? 0 : current.entries.length - 1];
  const page = await read({ minId, maxId, ascending: back ? !ascending : ascending,
    afterId: direction === 'first' ? undefined : edge?.id, limit: current?.limit ?? 200 });
  // COUNT 正好等于剩余条数时，下一次空响应才确认到达边界。
  if (current && direction !== 'first' && !page.entries.length) return { ...current, [direction]: false };
  return {
    entries: back ? page.entries.slice().reverse() : page.entries,
    previous: back ? page.hasMore : direction === 'next',
    next: back || page.hasMore, limit: page.entries.length ? page.nextLimit : 200,
  };
}
