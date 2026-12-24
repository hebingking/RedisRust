<script lang="ts">
  import { onDestroy } from 'svelte';
  import Icons from '$lib/components/Icons.svelte';
  import { tauriInvoke } from '$lib/stores/redis';
  import { errorText } from '$lib/stores/toast';
  import { selectKey } from '$lib/stores/workspace';
  import { keyWindow, ROW_HEIGHT } from '$lib/stores/keyWindow';
  import type { Scope, KeyMeta, Metric } from '$lib/types';

  export let tabId: string;
  export let sessionId: number;
  export let scope: Scope;
  export let tree: boolean;
  export let delimiter: string;
  export let folder: string;
  export let loaded: number;
  export let revision: number;
  export let selected: string | null;
  export let folderCount = 0;
  export let metaLoading = false;
  export let enterFolder: (path: string, name: string) => void;

  type Row = { keyB64: string | null; folder: string | null; displayName: string; count: number };
  type WindowResult = { rows: Row[]; total: number; count: number };
  let viewport: HTMLDivElement;
  let height = 0;
  let scrollTop = 0;
  let total = 0;
  let start = 0;
  let rows: Row[] = [];
  let metas = new Map<string, KeyMeta>();
  let windowError = '';
  let metaError = '';
  let frame = 0;
  let fetching = false;
  let destroyed = false;
  let requested = '';
  let timer: ReturnType<typeof setTimeout>;
  let metaBusy = false;
  let metaPending = false;

  $: range = keyWindow(tree ? total : loaded, scrollTop, height);
  $: if (height && loaded) schedule(range.offset, range.limit, loaded);
  $: invalidateMetadata(revision);

  function schedule(offset: number, limit: number, count: number) {
    // 平铺模式只追加尾部，末行已在窗口外时无需重复读取当前页。
    const signature = [offset, limit, tree ? count : Math.min(offset + limit, count)].join('/');
    if (signature === requested || destroyed) return;
    requested = signature;
    if (!frame && !fetching) frame = requestAnimationFrame(readWindow);
  }

  async function readWindow() {
    frame = 0;
    fetching = true;
    const signature = requested;
    const { offset, limit } = range;
    try {
      const page = await tauriInvoke<WindowResult>('browse_window', {
        scope, sessionId, tree, delimiter, folder: tree ? folder : '', offset, limit,
      });
      if (destroyed || Math.abs(offset - range.offset) > 8) return;
      start = offset;
      rows = page.rows;
      folderCount = page.count;
      total = page.total;
      windowError = '';
      const retained = new Map<string, KeyMeta>();
      for (const { keyB64 } of rows) {
        const prior = keyB64 !== null && metas.get(keyB64);
        if (prior) retained.set(prior.keyB64, prior);
      }
      metas = retained;
      scheduleMetadata();
    } catch (e) {
      if (!destroyed) windowError = errorText(e);
    } finally {
      fetching = false;
      if (!destroyed && signature !== requested) frame = requestAnimationFrame(readWindow);
    }
  }

  function invalidateMetadata(_revision: number) {
    metas = new Map();
    scheduleMetadata();
  }

  function scheduleMetadata() {
    clearTimeout(timer);
    timer = setTimeout(readMetadata, 80);
  }

  async function readMetadata() {
    if (destroyed) return;
    if (metaBusy) { metaPending = true; return; }
    const keysB64 = rows.flatMap(r => r.keyB64 !== null && !metas.has(r.keyB64) ? [r.keyB64] : []);
    if (!keysB64.length) return;
    const version = revision;
    metaBusy = metaLoading = true;
    try {
      const list = await tauriInvoke<KeyMeta[]>('get_key_meta_batch', { scope, keysB64, samples: 5 });
      if (destroyed || version !== revision) return;
      const active = new Set(rows.map(r => r.keyB64));
      for (const meta of list) if (active.has(meta.keyB64)) metas.set(meta.keyB64, meta);
      metas = new Map(metas);
      metaError = '';
    } catch (e) {
      if (!destroyed) metaError = errorText(e);
    } finally {
      metaBusy = false;
      if (!destroyed) {
        metaLoading = false;
        if (metaPending) { metaPending = false; scheduleMetadata(); }
      }
    }
  }

  export function openVisible() {
    const key = rows.slice(Math.max(0, range.first - start)).find(r => r.keyB64 !== null);
    if (key?.keyB64 != null) void selectKey(tabId, key.keyB64);
  }

  onDestroy(() => {
    destroyed = true;
    clearTimeout(timer);
    cancelAnimationFrame(frame);
    metaLoading = false;
  });

  function fmtBytes(n: number): string {
    if (!Number.isFinite(n) || n < 0) return '—';
    const u = ['B', 'KB', 'MB', 'GB', 'TB'];
    let v = n;
    let i = 0;
    while (v >= 1024 && i < u.length - 1) {
      v /= 1024;
      i += 1;
    }
    return `${v >= 100 || i === 0 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
  }

  function fmtTtl(ms: string): string {
    const n = Number(ms);
    if (!Number.isFinite(n) || n === -2) return '已过期';
    if (n === -1) return '永久';
    if (n < 0) return '—';
    let s = Math.floor(n / 1000);
    const d = Math.floor(s / 86400);
    s %= 86400;
    const h = Math.floor(s / 3600);
    s %= 3600;
    const m = Math.floor(s / 60);
    s %= 60;
    if (d > 0) return `${d}天 ${h}时`;
    if (h > 0) return `${h}时 ${m}分`;
    if (m > 0) return `${m}分 ${s}秒`;
    return `${s}秒`;
  }

  const UNIT_LABEL: Record<string, string> = {
    bytes: '字节',
    fields: '字段',
    elements: '元素',
    members: '成员',
    messages: '消息',
    unknown: '元素',
  };

  function metricState(m: Metric | undefined): 'ok' | 'loading' | 'missing' | 'denied' | 'unsupported' | 'changed' | 'error' {
    if (!m) return 'loading';
    if (m.state === 'pending') return 'loading';
    return m.state as 'ok' | 'missing' | 'denied' | 'unsupported' | 'changed' | 'error';
  }

  function metricBrief(state: string): string {
    switch (state) {
      case 'loading':
        return '…';
      case 'missing':
        return '已消失';
      case 'denied':
        return '无权限';
      case 'unsupported':
        return '不支持';
      case 'changed':
        return '类型变化';
      case 'error':
        return '失败';
      default:
        return '—';
    }
  }

  function memText(meta?: KeyMeta): { text: string; state: string; title: string } {
    const s = metricState(meta?.memoryBytes);
    if (s === 'ok' && meta?.memoryBytes.value) {
      return { text: fmtBytes(Number(meta.memoryBytes.value)), state: s, title: `MEMORY USAGE = ${meta.memoryBytes.value} 字节` };
    }
    return { text: metricBrief(s), state: s, title: meta?.memoryBytes?.reason || '' };
  }

  function logicalText(meta?: KeyMeta): { text: string; state: string; title: string } {
    const s = metricState(meta?.logical);
    if (s === 'ok' && meta?.logical.value) {
      const unit = UNIT_LABEL[meta.unit] || meta.unit || '';
      return { text: `${meta.logical.value} ${unit === '字节' ? '' : unit}`.trim(), state: s, title: `类型 ${meta.keyType} · 逻辑大小` };
    }
    return { text: metricBrief(s), state: s, title: meta?.logical?.reason || '' };
  }

  function ttlText(meta?: KeyMeta): { text: string; state: string; title: string } {
    const s = metricState(meta?.pttlMs);
    if (s === 'ok' && meta?.pttlMs.value) {
      return { text: fmtTtl(meta.pttlMs.value), state: s, title: `PTTL = ${meta.pttlMs.value} ms` };
    }
    return { text: metricBrief(s), state: s, title: meta?.pttlMs?.reason || '' };
  }

  function typeColor(type: string | null | undefined): string {
    switch (type) {
      case 'string':
        return 'var(--type-string)';
      case 'hash':
        return 'var(--type-hash)';
      case 'list':
        return 'var(--type-list)';
      case 'set':
        return 'var(--type-set)';
      case 'zset':
        return 'var(--type-zset)';
      case 'stream':
        return 'var(--type-stream)';
      case 'array':
        return 'var(--type-array)';
      default:
        return 'var(--type-unknown)';
    }
  }

</script>

{#if windowError}
  <div class="issue">{windowError} <button on:click={() => { requested = ''; schedule(range.offset, range.limit, loaded); }}>重试</button></div>
{:else if metaError}
  <div class="issue">{metaError} <button on:click={scheduleMetadata}>重试元数据</button></div>
{/if}
{#if !tree}
  <div class="columns heading">
    <span>Key 名称</span><span>类型</span><span>键名大小</span><span>逻辑大小</span><span>内存</span><span>TTL</span>
  </div>
{/if}
<div class="key-window" class:tree bind:this={viewport} bind:clientHeight={height}
  on:scroll={() => scrollTop = viewport.scrollTop}>
  <div class="track" style:height={range.track + 'px'}>
    <div class="window" style:top={start * ROW_HEIGHT + range.shift + 'px'}>
      {#each rows as row (row.folder !== null ? 'dir-' + row.folder : 'key-' + row.keyB64)}
        {#if row.folder !== null}
          <button class="row folder" on:click={() => enterFolder(row.folder!, row.displayName || '(空段)')} title={row.displayName}>
            <span class="folder-ic"><Icons name="folder" size={14} /></span>
            <span class="row-name">{row.displayName || '(空段)'}<span class="folder-slash">{delimiter}</span></span>
            <span class="folder-count">{row.count.toLocaleString()} keys</span>
          </button>
        {:else if row.keyB64 !== null}
          {@const key = row.keyB64}
          {@const meta = metas.get(key)}
          {@const type = meta?.keyType ?? '…'}
          {@const mt = memText(meta)}
          {@const lt = logicalText(meta)}
          {@const tt = ttlText(meta)}
          <button class="row key" class:columns={!tree} class:selected={selected === key}
            title={row.displayName} on:click={() => selectKey(tabId, key)}>
            {#if tree}<span class="key-ic" style:color={typeColor(type)}><Icons name="key" size={12} /></span>{/if}
            <span class="row-name mono">{row.displayName || '(空 Key)'}</span>
            <span class="type-tag" style:color={typeColor(type)} style:border-color={typeColor(type)}>{type}</span>
            {#if !tree}
              <span>{meta ? meta.nameBytes + ' B' : '…'}</span>
              <span class:bad={lt.state !== 'ok' && lt.state !== 'loading'} title={lt.title}>{lt.text}</span>
            {/if}
            <span class="metric mem" class:bad={mt.state !== 'ok' && mt.state !== 'loading'} title={mt.title}>{mt.text}</span>
            {#if !tree}<span class:bad={tt.state !== 'ok' && tt.state !== 'loading'} title={tt.title}>{tt.text}</span>{/if}
          </button>
        {/if}
      {/each}
    </div>
  </div>
</div>

<style>
  .key-window { flex: 1; min-height: 0; overflow: auto; overflow-anchor: none; scrollbar-gutter: stable; }
  .tree { padding: 0 6px; }
  .track { position: relative; overflow: clip; }
  .window { position: absolute; left: 0; right: 0; }
  .issue { color: var(--error); font-size: 12px; padding: 5px 10px; }
  .row { display: flex; align-items: center; gap: 7px; width: 100%; height: 28px; padding: 0 8px; border: none; background: transparent; border-radius: var(--radius-sm); cursor: pointer; color: var(--text-primary); text-align: left; font-size: 12.5px; }
  .row:hover { background: var(--bg-hover); }
  .row.selected { background: var(--bg-selected); box-shadow: inset 2px 0 0 var(--accent); }
  .folder .folder-ic { display: inline-flex; color: var(--tag-yellow); }
  .folder .row-name { flex: 1; color: var(--text-primary); font-family: var(--font-mono); font-size: 12.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .folder-slash { color: var(--text-faint); }
  .folder-count { font-size: 10.5px; color: var(--text-muted); flex-shrink: 0; }
  .key .key-ic { display: inline-flex; flex-shrink: 0; }
  .row-name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mono { font-family: var(--font-mono); }
  .type-tag { font-size: 10px; line-height: 15px; padding: 0 5px; border: 1px solid; border-radius: 3px; flex-shrink: 0; font-family: var(--font-mono); }
  .metric.mem { font-size: 11px; color: var(--text-muted); flex-shrink: 0; min-width: 54px; text-align: right; }
  .columns { display: grid; grid-template-columns: minmax(60px, 1fr) 66px repeat(3, minmax(50px, 13%)) minmax(55px, 14%); align-items: center; gap: 7px; padding: 0 8px; border-bottom: 1px solid var(--border); font-size: 12px; }
  .columns > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .columns > span:nth-child(n + 3) { text-align: right; min-width: 0; }
  .columns .type-tag { justify-self: start; max-width: 100%; line-height: 16px; }
  .heading { background: var(--bg-raised); font-size: 11.5px; color: var(--text-muted); font-weight: 600; height: 28px; overflow: hidden; scrollbar-gutter: stable; }
  .row .bad { color: var(--warning); }
</style>
