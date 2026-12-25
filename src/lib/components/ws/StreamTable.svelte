<script context="module" lang="ts">
  export interface StreamActions {
    open: (id: string, fields: [string, string][]) => void;
    copy: (text: string, message: string) => void;
    context: (id: string, minutes: number) => void;
    boundary: (id: string, start: boolean) => void;
  }
</script>

<script lang="ts">
  import { onMount } from 'svelte';
  import ContextMenu, { type MenuItem } from '$lib/components/ContextMenu.svelte';
  import { streamTime } from '$lib/search/streamRange';
  import type { ContentRow } from '$lib/search/rowMatcher';

  export let rows: ContentRow[];
  export let actions: StreamActions;
  export let showId: boolean;
  export let showMs: boolean;
  export let anchor = '';

  let container: HTMLDivElement;
  let menu: { x: number; y: number; items: MenuItem[] } | null = null;
  // 进度更新不重复转换已有行。缓存只存当前表格的时间文本。
  const times = new Map<string, string>();
  function timestamp(id: string) {
    if (!times.has(id)) {
      if (times.size >= 200) times.clear();
      times.set(id, streamTime(id));
    }
    return times.get(id) ?? '';
  }

  onMount(() => {
    const center = container.querySelector<HTMLElement>('tr.center');
    if (center) container.scrollTop = center.offsetTop - (container.clientHeight - center.offsetHeight) / 2;
  });

  function openMenu(e: MouseEvent, id: string, fields: [string, string][], button = false) {
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const time = timestamp(id);
    menu = {
      x: button ? rect.left : e.clientX, y: button ? rect.bottom : e.clientY,
      items: [
        { label: '查看消息详情', action: () => actions.open(id, fields) },
        { label: '复制条目 ID', icon: 'copy', action: () => actions.copy(id, '已复制条目 ID') },
        { label: '复制消息时间', disabled: !time, action: () => actions.copy(time, '已复制本地时间') },
        { separator: true },
        ...[1, 5, 30].map(minutes => ({
          label: '查看前后 ' + minutes + ' 分钟', disabled: !time,
          action: () => actions.context(id, minutes),
        })),
        { separator: true },
        { label: '设为起始条目', action: () => actions.boundary(id, true) },
        { label: '设为结束条目', action: () => actions.boundary(id, false) },
      ],
    };
  }
</script>

<div class="stream-grid" bind:this={container}>
  <table>
    <thead>
      <tr>
        <th class="time" class:precise={showMs} title="按条目 ID 的毫秒部分换算为本地时间">消息时间（本地）</th>
        {#if showId}<th class="id">条目 ID</th>{/if}
        <th>字段 / 值</th><th class="actions" aria-label="操作"></th>
      </tr>
    </thead>
    <tbody>
      {#each rows as row (row.id)}
        {@const id = row.id ?? ''}
        {@const time = timestamp(id)}
        {@const fields = row.fields ?? []}
        <tr class:center={id === anchor} on:contextmenu|preventDefault|stopPropagation={(e) => openMenu(e, id, fields)}>
          <td>
            <button class="copy" disabled={!time} title={time ? time + ' · 点击复制' : '此 ID 无法转换为时间'}
              on:click={() => actions.copy(time, '已复制本地时间')}>{time ? time.slice(5, showMs ? undefined : -4) : '—'}</button>
          </td>
          {#if showId}
            <td><button class="copy" title={id + ' · 点击复制'} on:click={() => actions.copy(id, '已复制条目 ID')}>{id}</button></td>
          {/if}
          <td>
            <button class="stream-hit" title="查看消息详情 · 右键查看更多操作" on:click={() => actions.open(id, fields)}>
              {#each fields.slice(0, 3) as [key, value]}
                <span><b>{key.slice(0, 120)}</b> = {value.slice(0, 240)}{value.length > 240 ? '…' : ''}</span>
              {/each}
              {#if fields.length > 3}<span>另有 {fields.length - 3} 个字段</span>{:else if !fields.length}查看详情{/if}
            </button>
          </td>
          <td><button class="more" aria-label={'条目操作 ' + id} title="条目操作" on:click={(e) => openMenu(e, id, fields, true)}>⋯</button></td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>
{#if menu}
  <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={() => menu = null} />
{/if}

<style>
  .stream-grid { position: relative; flex: 1; overflow: auto; min-height: 110px; background: var(--bg-panel); }
  table { border-collapse: collapse; table-layout: fixed; width: 100%; min-width: 330px; font-size: 12px; }
  table:has(.id) { min-width: 490px; }
  th { position: sticky; top: 0; text-align: left; background: var(--bg-raised); color: var(--text-muted); font-size: 11px; font-weight: 600; padding: 5px 6px; }
  th, td { border-bottom: 1px solid var(--border); }
  .time { width: 126px; }
  .time.precise { width: 156px; }
  .id { width: 146px; }
  .actions { width: 30px; }
  tr:hover td { background: var(--bg-hover); }
  tr.center td { background: var(--accent-weak); }
  tr.center td:first-child { box-shadow: inset 3px 0 var(--accent); }
  button { display: block; width: 100%; padding: 5px 6px; color: inherit; border: none; background: transparent; cursor: pointer; text-align: left; font: 11.5px/1.55 var(--font-mono); }
  button span, .copy { display: block; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .copy, .more, .stream-hit:hover { color: var(--accent-text); }
  .copy:hover { text-decoration: underline; }
  .more { text-align: center; font: bold 15px var(--font-sans); }
  b { color: var(--text-secondary); }
</style>
