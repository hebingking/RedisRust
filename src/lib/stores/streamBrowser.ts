import { writable } from 'svelte/store';
import { tauriInvoke } from './redis';
import { errorText } from './toast';
import type { Scope } from '$lib/types';
import { readStreamSlice, type StreamPageResult, type StreamSelection, type StreamSlice } from '$lib/search/streamRange';

// 每次提交创建独立的页状态。切换 Key 或重新提交后，旧响应只能更新已丢弃的实例。
export function createStreamBrowser(scope: Scope, keyB64: string, selection: StreamSelection) {
  let page: StreamSlice | undefined;
  let loading = false;
  let revision = 0;
  const state = writable<{page?: StreamSlice; loading: boolean; error?: string; revision: number}>({ loading, revision });
  async function load(direction: 'previous' | 'next' | 'first' = 'first') {
    if (loading || (direction !== 'first' && !page?.[direction])) return;
    loading = true;
    state.set({ page, loading, revision });
    try {
      const next = await readStreamSlice(selection,
        req => tauriInvoke<StreamPageResult>('stream_range_page', { scope, keyB64, ...req }), page, direction);
      if (next.entries !== page?.entries) revision++;
      page = next;
      state.set({ page, loading: false, revision });
    } catch (e) {
      state.set({ page, loading: false, revision, error: errorText(e) });
    } finally {
      loading = false;
    }
  }
  void load();
  return { subscribe: state.subscribe, load, selection };
}

export type StreamBrowser = ReturnType<typeof createStreamBrowser>;
