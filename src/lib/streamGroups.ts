import type { StreamGroup } from './types';

export function duration(ms: number | null) {
  if (ms == null || ms < 0) return '—';
  if (ms < 1000) return ms + ' 毫秒';
  if (ms < 60_000) return (Math.floor(ms / 10) / 100) + ' 秒';
  const min = Math.floor(ms / 60_000);
  if (min < 60) return min + ' 分 ' + Math.floor(ms / 1000 % 60) + ' 秒';
  const hours = Math.floor(min / 60);
  if (hours < 24) return hours + ' 小时 ' + min % 60 + ' 分';
  return Math.floor(hours / 24) + ' 天 ' + hours % 24 + ' 小时';
}

export function activity(ms: number | null) {
  if (ms == null || ms < 0) return {label: '未知', tone: 'neutral'};
  if (ms < 60_000) return {label: '近期活跃', tone: 'recent'};
  if (ms < 3_600_000) return {label: '空闲', tone: 'idle'};
  return {label: '长时间空闲', tone: 'quiet'};
}

export function groupTotals(groups: StreamGroup[]) {
  const consumers = groups.reduce((n, g) => n + g.consumers, 0);
  const pending = groups.reduce((n, g) => n + g.pending, 0);
  const lag = groups.some(g => g.lag == null) ? null : groups.reduce((n, g) => n + (g.lag ?? 0), 0);
  return { consumers, pending, lag };
}

// Lag 描述尚未投递的消息。已投递但尚未 ACK 的消息也在 entries_read 中。
export function deliveryProgress({entries_read: read, lag}: StreamGroup) {
  if (read == null || lag == null || read < 0 || lag < 0 || read + lag === 0) return null;
  return lag === 0 ? 100 : Math.min(99.99, Math.floor(read / (read + lag) * 10_000) / 100);
}

// XINFO CONSUMERS 只能按组查询。显式跨组搜索时限制并发，切换视图后停止排队。
export async function eachGroup<T>(items: T[], current: () => boolean, work: (item: T) => Promise<void>) {
  let index = 0;
  async function worker() {
    while (current() && index < items.length) await work(items[index++]);
  }
  await Promise.all(Array.from({ length: Math.min(3, items.length) }, worker));
}
