import { describe, it, expect } from 'vitest';
import type { StreamGroup } from '../../src/lib/types';
import { activity, deliveryProgress, duration, eachGroup, groupTotals } from '../../src/lib/streamGroups';

const group: StreamGroup = {
  name: 'worker', name_b64: 'd29ya2Vy', consumers: 2, pending: 3,
  last_delivered_id: '1000-2', entries_read: 8, lag: 2,
};

describe('Stream 消费者组', () => {
  it('各组分别累计，Lag 未知时不能把部分统计当总量', () => {
    expect(groupTotals([])).toEqual({consumers: 0, pending: 0, lag: 0});
    expect(groupTotals([group, group])).toEqual({consumers: 4, pending: 6, lag: 4});
    expect(groupTotals([group, {...group, lag: null}]).lag).toBeNull();
  });

  it('已投递包含未确认，未知或无基数时不估算，有积压时不显示满进度', () => {
    expect(deliveryProgress(group)).toBe(80);
    expect(deliveryProgress({...group, lag: 0})).toBe(100);
    expect(deliveryProgress({...group, lag: 0, entries_read: 0})).toBeNull();
    expect(deliveryProgress({...group, entries_read: null})).toBeNull();
    expect(deliveryProgress({...group, lag: null})).toBeNull();
    expect(deliveryProgress({...group, entries_read: 1_000_000})).toBeLessThan(100);
  });

  it('空闲时长边界与未知值', () => {
    expect(duration(null)).toBe('—');
    expect(duration(0)).toBe('0 毫秒');
    expect(duration(90_000)).toBe('1 分 30 秒');
    expect(activity(59_999).tone).toBe('recent');
    expect(activity(60_000).tone).toBe('idle');
    expect(activity(3_600_000).tone).toBe('quiet');
    expect(activity(null).tone).toBe('neutral');
  });

  it('跨组查询最多并发三个请求，取消后不再分派新组', async () => {
    let active = 0, peak = 0, calls = 0, current = true;
    await eachGroup([1,2,3,4,5,6], () => current, async () => {
      calls++;
      peak = Math.max(peak, ++active);
      await Promise.resolve();
      current = false;
      active--;
    });
    expect(peak).toBe(3);
    expect(calls).toBe(3);
  });
});
